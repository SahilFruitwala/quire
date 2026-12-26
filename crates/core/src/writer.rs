//! Full-rewrite save (D15).
//!
//! Objects reachable from the trailer `/Root` and `/Info` are written,
//! renumbered densely from 1 in breadth-first order, generation 0. Stream
//! bytes are copied raw; streams held decoded in memory are Flate-compressed.
//! Output is deterministic: identical input and options give identical bytes.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, VecDeque};

use crate::document::Document;
use crate::error::{Error, ErrorKind, Result, Warning, WarningCode};
use crate::idhash;
use crate::object::{Dict, IdMap, IdSet, Name, ObjId, Object, PdfString, Stream, StreamData};
use crate::xref::XrefEntry;

/// Default for [`SaveOptions::compress_level`].
pub const DEFAULT_COMPRESS_LEVEL: u8 = 6;

/// The largest decoded page content that mending rewrites (D275). A rewrite
/// holds operands until their operator, in many times the memory of their
/// text, and input without operators is all operands.
const MAX_REWRITE: usize = 4 << 20;

/// Options for [`Document::save`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveOptions {
    /// Write an xref stream with object streams (PDF 1.5+). When false, a
    /// classic xref table is written and no object streams are used.
    pub xref_stream: bool,
    /// Objects per object stream.
    pub objects_per_stream: usize,
    /// Lossless compression (D22): recompress Flate streams at
    /// `compress_level`, Flate-encode unfiltered streams, and merge
    /// duplicate objects. Slower; output is only ever smaller per stream.
    pub compress: bool,
    /// With `compress`: the zlib level (1–9) streams are written at (D92).
    /// Lower is faster with larger output; default 6.
    pub compress_level: u8,
    /// With `compress`: recompress streams that are already Flate-encoded
    /// (D22). True by default. False keeps them byte for byte: much faster
    /// on files with weakly compressed images, but larger output (D93).
    pub recompress_flate: bool,
    /// Lossy image recompression (D23): downsample images drawn above
    /// `max_dpi` and re-encode them as JPEG. `None` (the default) never
    /// changes image data.
    pub images: Option<crate::images::ImageOptions>,
    /// Trim vector precision (#108, D133): round numbers in page content
    /// streams to the fewest decimals that keep what they position within
    /// [`crate::vectors::DEFAULT_TOLERANCE`] on the page. Off by default.
    /// Cannot be combined with `incremental`.
    pub trim_vectors: bool,
    /// Clean (#141, D142): sanitize and combine each page's content
    /// streams, and drop resources nothing draws. Off by default. Cannot
    /// be combined with `incremental`.
    pub clean: bool,
    /// Grayscale content (#207, D146): turn the colours of text, vector
    /// art, shadings and annotations to gray, with D134's mapping. Images
    /// are [`crate::images::ImageOptions::grayscale`]'s. Off by default.
    /// Cannot be combined with `incremental`.
    pub grayscale_content: bool,
    /// Incremental update (D29): keep the original bytes and append only
    /// changed and new objects with a new cross-reference section. Ignores
    /// `xref_stream` (the section matches the file's last one) and cannot
    /// be combined with `compress` or `images`.
    pub incremental: bool,
    /// With `compress`: subset embedded TrueType fonts to the glyphs the
    /// document draws (D41). Rendering is unchanged. Off by default: it
    /// costs a walk of every content stream and pays off mostly after a
    /// split or extraction, where fonts keep glyphs no page draws.
    pub subset_fonts: bool,
    /// Leave out editor data and previews that nothing on a page shows
    /// (D219): `/PieceInfo` of the catalog and pages, `/Thumb` of pages,
    /// and `/Metadata`, `/PieceInfo`, `/Alternates` and `/OPI` of image and
    /// form XObjects. Off by default. Cannot be combined with
    /// `incremental`.
    pub strip_hidden: bool,
    /// Encrypt the output with the standard security handler (D118).
    /// `None` (the default) writes it unencrypted, also when the input was
    /// encrypted. Cannot be combined with `incremental`.
    pub encrypt: Option<crate::encrypt::Encryption>,
}

impl Default for SaveOptions {
    fn default() -> Self {
        SaveOptions {
            xref_stream: true,
            objects_per_stream: 100,
            compress: false,
            compress_level: DEFAULT_COMPRESS_LEVEL,
            recompress_flate: true,
            images: None,
            trim_vectors: false,
            clean: false,
            grayscale_content: false,
            incremental: false,
            subset_fonts: false,
            strip_hidden: false,
            encrypt: None,
        }
    }
}

/// What a save wrote (D212), counted while the objects were prepared. It
/// describes the output only: no save writes anything different because of
/// it. Read it after a save with [`Document::last_save_report`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SaveReport {
    /// Image streams the lossy pass looked at: those drawn on a page, with
    /// `images` set. 0 without it.
    pub images_considered: usize,
    /// Images written as JPEG (`/DCTDecode`) by the lossy pass.
    pub images_jpeg: usize,
    /// Images written over an `/Indexed` palette they did not have.
    pub images_palette: usize,
    /// Images written as Flate (resampled, gray, or a palette kept as it
    /// was) by the lossy pass: no JPEG, palette or 1-bit.
    pub images_lossless: usize,
    /// Images written as 1-bit CCITT G4.
    pub images_bilevel: usize,
    /// Embedded font programs (`/FontFile`, `/FontFile2`, `/FontFile3`)
    /// written. Programs `compress` merges as duplicates count once.
    pub fonts_embedded: usize,
    /// Of `fonts_embedded`, the programs written as a subset (D41).
    pub fonts_subset: usize,
    /// Content streams written as D133's trimmed version.
    pub streams_trimmed: usize,
}

/// What [`SaveOptions::strip_hidden`] takes from image and form XObjects:
/// XMP about the image, an editor's private data, other versions of it and
/// prepress proxies (§8.9.5.4, §14.3, §14.5, §14.11.7).
const HIDDEN_XOBJECT_KEYS: [&[u8]; 4] = [b"Metadata", b"PieceInfo", b"Alternates", b"OPI"];

/// How the lossy pass changed an image, by the dictionary it wrote and the
/// one it replaces (D212).
fn image_kind(doc: &Document, written: &Dict, source: &Dict) -> ImageKind {
    let filter = match written.get(b"Filter") {
        Some(Object::Name(n)) => Some(n.as_bytes()),
        Some(Object::Array(a)) => a.last().and_then(Object::as_name),
        _ => None,
    };
    match filter {
        Some(b"DCTDecode") => return ImageKind::Jpeg,
        Some(b"CCITTFaxDecode") => return ImageKind::Bilevel,
        _ => {}
    }
    let is_indexed = |d: &Dict| {
        let cs = d.get(b"ColorSpace").and_then(|o| doc.resolve(o).ok());
        matches!(cs, Some(Object::Array(a)) if matches!(a.first().and_then(Object::as_name), Some(b"Indexed" | b"I")))
    };
    if is_indexed(written) && !is_indexed(source) {
        ImageKind::Palette
    } else {
        ImageKind::Lossless
    }
}

#[derive(Clone, Copy)]
enum ImageKind {
    Jpeg,
    Palette,
    Lossless,
    Bilevel,
}

/// An object ready to write. References keep their input numbers and are
/// renumbered while serializing, so objects need not be cloned.
pub(crate) enum Prepared<'a> {
    Plain(Cow<'a, Object>),
    Stream { dict: Dict, data: Cow<'a, [u8]> },
}

/// Input object id → output number. Ids missing from it are written `null`.
/// A list by object number, which the writer reads for every reference it
/// writes; numbers past the list, and a second generation of a number, are
/// in a map.
#[derive(Default)]
pub(crate) struct Renum {
    /// By input object number: (generation, output number; 0 = none).
    dense: Vec<(u16, u32)>,
    rest: IdMap<u32>,
}

impl Renum {
    /// A list for object numbers below `len`.
    fn new(len: usize) -> Self {
        Renum {
            dense: vec![(0, 0); len],
            rest: IdMap::default(),
        }
    }

    fn get(&self, id: &ObjId) -> Option<u32> {
        match self.dense.get(id.num as usize) {
            Some(&(_, 0)) => None,
            Some(&(g, n)) if g == id.generation => Some(n),
            _ => self.rest.get(id).copied(),
        }
    }

    /// `n` is not 0.
    fn insert(&mut self, id: ObjId, n: u32) {
        match self.dense.get_mut(id.num as usize) {
            Some(slot) if slot.1 == 0 || slot.0 == id.generation => *slot = (id.generation, n),
            _ => {
                self.rest.insert(id, n);
            }
        }
    }
}

/// Numbered objects still to prepare, each looked up once.
type Queue<'a> = VecDeque<(ObjId, &'a Object)>;

impl Document {
    /// Serialize the document (D15 full rewrite) into a new buffer.
    pub fn save(&self, opts: &SaveOptions) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        self.save_to(opts, &mut out)?;
        Ok(out)
    }

    /// Serialize the document into `sink` (#53). The output is laid out
    /// first, so the sink learns the exact size before any bytes, and
    /// large stream data goes to it straight from where it lives (the
    /// input, or a recompressed buffer) without an intermediate copy.
    /// Returns the number of bytes written.
    pub fn save_to(&self, opts: &SaveOptions, sink: &mut dyn Sink) -> Result<u64> {
        self.save_to_with(opts, sink, None)
    }

    /// [`Document::save_to`] with lossy image work already done elsewhere
    /// (#54): `images` maps each image's id to its encoded outcome from
    /// [`crate::run_image_job`]. An image without an entry is kept.
    pub(crate) fn save_to_with(
        &self,
        opts: &SaveOptions,
        sink: &mut dyn Sink,
        images: Option<&HashMap<ObjId, Vec<u8>>>,
    ) -> Result<u64> {
        if self.partial.is_some() {
            return Err(Error::new(
                ErrorKind::InvalidArgument,
                "a partial document cannot be saved; finish_partial it first",
            ));
        }
        let _op = self.operation();
        if opts.incremental {
            if opts.encrypt.is_some() {
                return Err(Error::new(
                    ErrorKind::InvalidArgument,
                    "an incremental save cannot encrypt",
                ));
            }
            if opts.compress
                || opts.images.is_some()
                || opts.trim_vectors
                || opts.clean
                || opts.grayscale_content
                || opts.strip_hidden
            {
                return Err(Error::new(
                    ErrorKind::InvalidArgument,
                    "an incremental save cannot compress, recompress images, trim vectors, clean, strip hidden data or convert content to gray",
                ));
            }
            let n = self.save_incremental(sink)?;
            self.last_save.replace(Some(SaveReport::default()));
            return Ok(n);
        }
        // Pages recovered by scanning, and blank stand-ins for missing page
        // objects, are not reachable through the catalog's `/Pages`; writing
        // from `/Root` would drop them. Merge builds a fresh page tree from
        // the page list.
        if let Ok(tree) = self.page_tree()
            && (tree.recovered || tree.placeholders > 0)
            && !tree.pages.is_empty()
        {
            let input = crate::merge::MergeInput {
                doc: self,
                pages: None,
            };
            let merged = crate::merge::merge(&[input])?;
            let n = merged.save_to(opts, sink)?;
            self.last_save.replace(merged.last_save_report());
            return Ok(n);
        }
        let root = self
            .xref()
            .root()
            .ok_or_else(|| Error::new(ErrorKind::Xref, "trailer has no /Root"))?;
        let info = self.trailer().get(b"Info").and_then(Object::as_ref_id);
        // A page tree that is not valid as it stands is written repaired.
        let repair = match self.page_tree() {
            Ok(tree) => self.page_tree_repair(&tree)?,
            Err(_) => Default::default(),
        };

        // 1. Number reachable objects breadth-first.
        // As long as the document's numbers, but at most twice its object
        // count: a hostile file can number one object 4 billion.
        let max = self.overlay().keys().next_back().copied().unwrap_or(0);
        let max = max.max(self.xref().entries.keys().next_back().copied().unwrap_or(0));
        let count = self
            .overlay()
            .len()
            .saturating_add(self.xref().entries.len());
        let mut renum = Renum::new(
            (max as usize)
                .saturating_add(1)
                .min(count.saturating_mul(2).saturating_add(64)),
        );
        let mut order: Vec<ObjId> = Vec::new();
        let mut queue: Queue<'_> = VecDeque::new();
        for start in std::iter::once(root).chain(info) {
            self.enqueue(start, &mut renum, &mut order, &mut queue)?;
        }
        // Kids of a new page tree root are not reached through the catalog.
        for kid in repair.new_root_kids() {
            self.enqueue(*kid, &mut renum, &mut order, &mut queue)?;
        }
        // The zlib level for streams compress writes (D92); `None` without it.
        let level = opts.compress.then_some(opts.compress_level);
        let fonts = if opts.compress && opts.subset_fonts {
            crate::fontsubset::plan(self)
        } else {
            crate::fontsubset::Plan::default()
        };
        let placements = match &opts.images {
            Some(_) => crate::images::placements(self),
            None => Default::default(),
        };
        let cleaned = if opts.clean {
            crate::clean::plan(
                self,
                opts.trim_vectors
                    .then_some(crate::vectors::DEFAULT_TOLERANCE),
                opts.grayscale_content,
            )
        } else {
            crate::clean::Plan::default()
        };
        let trimmed = if opts.trim_vectors {
            crate::vectors::plan(self, crate::vectors::DEFAULT_TOLERANCE, &cleaned.pages)
        } else {
            HashMap::new()
        };
        let recolored = if opts.grayscale_content {
            crate::recolor::plan(self, &cleaned, &trimmed)
        } else {
            crate::recolor::Plan::default()
        };
        let mattes = match &opts.images {
            Some(io) => crate::images::matte_plan(self, &placements, io, images),
            None => crate::images::MattePlan::default(),
        };
        // Page objects, by the page tree (a leaf may lack `/Type`).
        let page_ids: IdSet = self
            .page_tree()
            .map(|t| t.pages.iter().map(|p| p.id).collect())
            .unwrap_or_default();
        let mut prepared: Vec<Prepared> = Vec::new();
        let mut report = SaveReport::default();
        // Font programs seen from a descriptor, and those the plan replaced.
        let mut programs: IdMap<()> = IdMap::default();
        let mut subset: Vec<ObjId> = Vec::new();
        let mut flate_budget = crate::compress::FlateBudget::for_document(self.data().len());
        // One list of each object's references, reused.
        let mut refs = Vec::new();
        while let Some((id, source)) = queue.pop_front() {
            let obj = match fonts
                .objects
                .get(&id)
                .or_else(|| recolored.objects.get(&id))
                .or_else(|| cleaned.objects.get(&id))
                .or_else(|| mattes.smasks.get(&id))
            {
                Some(o) => o,
                None => source,
            };
            if let Object::Dict(d) = obj {
                // One pass over the entries: most dictionaries have none.
                for (key, value) in d.iter() {
                    if let Object::Ref(r) = value
                        && matches!(key.as_bytes(), b"FontFile" | b"FontFile2" | b"FontFile3")
                        && matches!(self.get(*r), Ok(Object::Stream(_)))
                    {
                        programs.insert(*r, ());
                    }
                }
            }
            let p = match obj {
                Object::Stream(s) => {
                    if opts.images.is_some() && placements.contains_key(&id) {
                        report.images_considered = report.images_considered.saturating_add(1);
                    }
                    if fonts.objects.contains_key(&id) {
                        subset.push(id);
                    }
                    let lossy = match (&opts.images, placements.get(&id), images) {
                        // Settled with its mask's /Matte (D147).
                        (Some(_), Some(_), _) if mattes.results.contains_key(&id) => {
                            mattes.results.get(&id).cloned().flatten()
                        }
                        (Some(_), Some(_), Some(done)) => done.get(&id).and_then(|out| {
                            let out = crate::images::Outcome::decode(out)?;
                            let whole = out.checked_whole();
                            crate::images::finish(self, s, out).map(|(d, b)| (d, b, whole))
                        }),
                        (Some(io), Some(place), None) => self
                            .raw(s)
                            .ok()
                            .and_then(|raw| crate::images::recompress(self, s, raw, *place, io)),
                        _ => None,
                    };
                    // Gray content (D146) is written over D133's trimmed
                    // streams, which it starts from.
                    let content = match cleaned.content.get(&id) {
                        Some((c, force)) => Some((c, *force)),
                        None => match recolored.content.get(&id) {
                            Some(c) => Some((c, true)),
                            None => trimmed.get(&id).map(|c| (c, false)),
                        },
                    };
                    let (mut dict, data) = match (lossy, content) {
                        (Some((mut dict, data, whole)), _) => {
                            dict.insert(Name::from("Length"), int(data.len()));
                            // A palette or CCITT image must beat the
                            // original as written here, dictionary and all,
                            // not only its data as read (D137).
                            let plain = match whole {
                                true => Some(self.prepare_stream(
                                    s,
                                    level,
                                    opts.recompress_flate,
                                    &mut flate_budget,
                                )?),
                                false => None,
                            };
                            // Dictionary included: a lookup table or
                            // /DecodeParms is in it.
                            let size = |d: &Dict, n: usize| {
                                let mut b = Vec::new();
                                write_object(&mut b, &Object::Dict(d.clone()));
                                b.len().saturating_add(n)
                            };
                            match plain {
                                Some(plain)
                                    if size(&plain.0, plain.1.len()) <= size(&dict, data.len()) =>
                                {
                                    plain
                                }
                                _ => {
                                    let n = match image_kind(self, &dict, &s.dict) {
                                        ImageKind::Jpeg => &mut report.images_jpeg,
                                        ImageKind::Palette => &mut report.images_palette,
                                        ImageKind::Lossless => &mut report.images_lossless,
                                        ImageKind::Bilevel => &mut report.images_bilevel,
                                    };
                                    *n = n.saturating_add(1);
                                    (dict, Cow::Owned(data))
                                }
                            }
                        }
                        // Kept only when smaller encoded too: the input may
                        // be deflated harder than `level` (#108).
                        // Sanitized or combined content (D142) is always
                        // written.
                        (None, Some((content, true))) => trimmed_stream(&s.dict, content, level),
                        (None, Some((content, false))) => {
                            let trimmed = trimmed_stream(&s.dict, content, level);
                            let plain = self.prepare_stream(
                                s,
                                level,
                                opts.recompress_flate,
                                &mut flate_budget,
                            )?;
                            // Dictionaries included: the rewrite adds a
                            // /Filter a small stream stored plain lacks.
                            let size = |d: &Dict, n: usize| {
                                let mut b = Vec::new();
                                write_object(&mut b, &Object::Dict(d.clone()));
                                b.len().saturating_add(n)
                            };
                            if size(&trimmed.0, trimmed.1.len()) < size(&plain.0, plain.1.len()) {
                                report.streams_trimmed = report.streams_trimmed.saturating_add(1);
                                trimmed
                            } else {
                                plain
                            }
                        }
                        (None, None) => {
                            self.prepare_stream(s, level, opts.recompress_flate, &mut flate_budget)?
                        }
                    };
                    if let Some(res) = recolored
                        .resources
                        .get(&id)
                        .or_else(|| cleaned.dicts.get(&id).and_then(|d| d.get(b"Resources")))
                    {
                        dict.insert(Name::from("Resources"), res.clone());
                    }
                    if let Some(patched) = repair.patch(id, &dict) {
                        dict = patched;
                    }
                    if opts.strip_hidden
                        && matches!(
                            dict.get(b"Subtype").and_then(Object::as_name),
                            Some(b"Image" | b"Form")
                        )
                    {
                        for key in HIDDEN_XOBJECT_KEYS {
                            dict.remove(key);
                        }
                    }
                    collect_refs_dict(&dict, &mut refs);
                    Prepared::Stream { dict, data }
                }
                Object::Dict(d) if id == root && d.get(b"Version").is_some() => {
                    let mut d = d.clone();
                    d.remove(b"Version");
                    if opts.strip_hidden {
                        d.remove(b"PieceInfo");
                    }
                    d = repair.patch(id, &d).unwrap_or(d);
                    collect_refs_dict(&d, &mut refs);
                    Prepared::Plain(Cow::Owned(Object::Dict(d)))
                }
                other => {
                    // A page's `/Contents` keeps only streams (D193).
                    let fixed = match other {
                        Object::Dict(d) if page_ids.contains(&id) => self.stream_contents(d)?,
                        _ => None,
                    };
                    // The catalog's and a page's hidden data (D219).
                    let fixed = match other {
                        Object::Dict(d) if opts.strip_hidden => {
                            let keys: &[&[u8]] = if id == root {
                                &[b"PieceInfo"]
                            } else if page_ids.contains(&id) {
                                &[b"PieceInfo", b"Thumb"]
                            } else {
                                &[]
                            };
                            let now = fixed.as_ref().unwrap_or(d);
                            if keys.iter().any(|k| now.get(k).is_some()) {
                                let mut now = now.clone();
                                for key in keys {
                                    now.remove(key);
                                }
                                Some(now)
                            } else {
                                fixed
                            }
                        }
                        _ => fixed,
                    };
                    // And the page tree's own repairs (see `TreeRepair`).
                    let fixed = match other {
                        Object::Dict(d) => repair.patch(id, fixed.as_ref().unwrap_or(d)).or(fixed),
                        _ => fixed,
                    };
                    match fixed {
                        Some(d) => {
                            collect_refs_dict(&d, &mut refs);
                            Prepared::Plain(Cow::Owned(Object::Dict(d)))
                        }
                        None => {
                            collect_refs(other, &mut refs);
                            Prepared::Plain(Cow::Borrowed(other))
                        }
                    }
                }
            };
            for r in refs.drain(..) {
                self.enqueue(r, &mut renum, &mut order, &mut queue)?;
            }
            prepared.push(p);
        }
        if let Some((id, node)) = repair.new_root() {
            let num = u32::try_from(prepared.len())
                .map_err(|_| Error::new(ErrorKind::Internal, "too many objects"))?
                .saturating_add(1);
            renum.insert(id, num);
            prepared.push(Prepared::Plain(Cow::Owned(node)));
        }
        // Damaged page content is not copied through (D275). Checked only in
        // documents that showed damage: decoding every file's content would
        // add a quarter to the time of a save.
        if self.diag().borrow().damaged {
            self.mend_contents(&renum, &mut prepared, level);
        }
        let mut new_root = renum.get(&root).unwrap_or(1);
        let mut new_info = info.and_then(|i| renum.get(&i));
        // Dedup compares objects by their output form, so compress
        // renumbers up front; a plain save renumbers while writing.
        let mut written_programs: Option<(IdSet, IdSet)> = None;
        let map = if opts.compress {
            for p in &mut prepared {
                match p {
                    Prepared::Plain(o) => remap(o.to_mut(), &renum),
                    Prepared::Stream { dict, .. } => remap_dict(dict, &renum),
                }
            }
            let table;
            (new_root, new_info, table) =
                crate::compress::dedup_mapped(&mut prepared, new_root, new_info);
            // Programs merged as duplicates are written, and counted, once.
            let out = |id: &ObjId| {
                renum
                    .get(id)
                    .and_then(|n| table.get(n as usize).copied())
                    .filter(|n| *n != 0)
                    .map(|n| ObjId::new(n, 0))
            };
            written_programs = Some((
                programs.keys().filter_map(out).collect(),
                subset
                    .iter()
                    .filter(|i| programs.contains_key(i))
                    .filter_map(out)
                    .collect(),
            ));
            None
        } else {
            Some(&renum)
        };
        let mut version = self.output_version(opts.xref_stream);
        let mut first_id = self.first_id();
        let crypt = match &opts.encrypt {
            Some(e) => {
                let c = crate::encrypt::Encrypter::new(e, first_id.take())?;
                version = version.max(c.min_version());
                first_id = Some(c.id0.clone());
                Some(c)
            }
            None => None,
        };

        let mut w = Writer::new(version);
        w.crypt = crypt;
        let count = u32::try_from(prepared.len())
            .map_err(|_| Error::new(ErrorKind::Internal, "too many objects"))?;
        if opts.xref_stream {
            w.write_compressed(prepared, count, opts.objects_per_stream.max(1), map, level);
        } else {
            for (i, p) in prepared.into_iter().enumerate() {
                let num = u32::try_from(i).unwrap_or(u32::MAX).saturating_add(1);
                w.write_indirect(num, p, map);
            }
        }
        w.finish(new_root, new_info, first_id, opts.xref_stream);
        let n = w.out.emit(sink)?;
        if let Some((all, sub)) = written_programs {
            report.fonts_embedded = all.len();
            report.fonts_subset = sub.len();
        } else {
            report.fonts_embedded = programs.len();
            report.fonts_subset = subset.iter().filter(|i| programs.contains_key(i)).count();
        }
        self.last_save.replace(Some(report));
        Ok(n)
    }

    /// Original bytes plus changed and new objects (D29).
    #[inline(never)] // D195: out of line, cold on a first call
    fn save_incremental(&self, sink: &mut dyn Sink) -> Result<u64> {
        let unsupported = |m: &str| Err(Error::new(ErrorKind::Unsupported, m.to_owned()));
        let data = self.data();
        if data.is_empty() {
            return unsupported("incremental save needs a document opened from bytes");
        }
        if self.was_encrypted() {
            return unsupported("incremental save of an encrypted document is not supported");
        }
        if self.object_zero_in_use() {
            return unsupported(
                "incremental save of a document whose cross-reference table marks object 0 in use is not supported",
            );
        }
        if self.xref().reconstructed {
            return unsupported(
                "incremental save of a document whose cross-reference table was rebuilt is not supported",
            );
        }
        if let Ok(tree) = self.page_tree()
            && (tree.recovered || tree.placeholders > 0)
        {
            return unsupported(
                "incremental save of a document with recovered pages is not supported",
            );
        }
        let mut out = Out::new();
        out.data(Cow::Borrowed(data));
        if self.overlay().is_empty() {
            return out.emit(sink);
        }
        let prev = last_startxref(data)
            .ok_or_else(|| Error::new(ErrorKind::Xref, "no startxref to chain from"))?;
        let stream_xref = !data
            .get(prev..)
            .is_some_and(|d| d.trim_ascii_start().starts_with(b"xref"));
        if !data.ends_with(b"\n") && !data.ends_with(b"\r") {
            out.cur.push(b'\n');
        }
        // num → (offset, generation)
        let mut written: BTreeMap<u32, (u64, u16)> = BTreeMap::new();
        for (num, obj) in self.overlay() {
            let generation = match self.xref().get(*num) {
                Some(XrefEntry::InUse { generation, .. }) => generation,
                _ => 0,
            };
            written.insert(*num, (out.offset(), generation));
            out.cur
                .extend_from_slice(format!("{num} {generation} obj\n").as_bytes());
            match obj {
                Object::Stream(st) => {
                    let (dict, bytes) = self.prepare_stream(
                        st,
                        None,
                        false,
                        &mut crate::compress::FlateBudget::none(),
                    )?;
                    write_dict(&mut out.cur, &dict);
                    out.cur.extend_from_slice(b"\nstream\n");
                    out.data(bytes);
                    out.cur.extend_from_slice(b"\nendstream");
                }
                other => write_object(&mut out.cur, other),
            }
            out.cur.extend_from_slice(b"\nendobj\n");
        }
        // The second /ID hashes everything up to here.
        out.hash_mark();
        let old_size = match self.trailer().get(b"Size") {
            Some(Object::Integer(n)) => u32::try_from(*n).unwrap_or(0),
            _ => 0,
        };
        let mut trailer = Dict::new();
        for key in [&b"Root"[..], b"Info"] {
            if let Some(v) = self.trailer().get(key) {
                trailer.insert(Name::new(key), v.clone());
            }
        }
        let first = self
            .first_id()
            .unwrap_or_else(|| idhash::digest(data).to_vec());
        trailer.insert(Name::from("ID"), Object::Null);
        trailer.insert(Name::from("Prev"), int(prev));
        // Contiguous runs of object numbers.
        let runs = |nums: Vec<u32>| -> Vec<(u32, u32)> {
            let mut runs: Vec<(u32, u32)> = Vec::new();
            for n in nums {
                match runs.last_mut() {
                    Some((start, len)) if start.saturating_add(*len) == n => {
                        *len = len.saturating_add(1)
                    }
                    _ => runs.push((n, 1)),
                }
            }
            runs
        };
        let xref_at = out.offset();
        if stream_xref {
            let me = self.next_object_number().max(old_size);
            let size = me.saturating_add(1);
            written.insert(me, (xref_at, 0));
            let mut rows = Vec::new();
            for (off, generation) in written.values() {
                rows.push(1u8);
                rows.extend_from_slice(&u32::try_from(*off).unwrap_or(u32::MAX).to_be_bytes());
                rows.extend_from_slice(&generation.to_be_bytes());
            }
            let index: Vec<Object> = runs(written.keys().copied().collect())
                .into_iter()
                .flat_map(|(s, l)| [Object::Integer(i64::from(s)), Object::Integer(i64::from(l))])
                .collect();
            let body = crate::flate::deflate_zlib(&rows);
            trailer.insert(Name::from("Type"), Object::Name(Name::from("XRef")));
            trailer.insert(Name::from("Size"), Object::Integer(i64::from(size)));
            trailer.insert(Name::from("W"), Object::Array(vec![int(1), int(4), int(2)]));
            trailer.insert(Name::from("Index"), Object::Array(index));
            trailer.insert(
                Name::from("Filter"),
                Object::Name(Name::from("FlateDecode")),
            );
            trailer.insert(Name::from("Length"), int(body.len()));
            out.cur
                .extend_from_slice(format!("{me} 0 obj\n").as_bytes());
            out.id_dict(&trailer, Some(&first));
            out.cur.extend_from_slice(b"\nstream\n");
            out.data(Cow::Owned(body));
            out.cur.extend_from_slice(b"\nendstream\nendobj\n");
        } else {
            let size = self.next_object_number().max(old_size);
            out.cur.extend_from_slice(b"xref\n");
            for (start, len) in runs(written.keys().copied().collect()) {
                out.cur
                    .extend_from_slice(format!("{start} {len}\n").as_bytes());
                for n in start..start.saturating_add(len) {
                    let (off, generation) = written.get(&n).copied().unwrap_or((0, 0));
                    out.cur
                        .extend_from_slice(format!("{off:010} {generation:05} n \n").as_bytes());
                }
            }
            trailer.insert(Name::from("Size"), Object::Integer(i64::from(size)));
            out.cur.extend_from_slice(b"trailer\n");
            out.id_dict(&trailer, Some(&first));
            out.cur.push(b'\n');
        }
        out.cur
            .extend_from_slice(format!("startxref\n{xref_at}\n%%EOF\n").as_bytes());
        out.emit(sink)
    }

    fn enqueue<'a>(
        &'a self,
        id: ObjId,
        renum: &mut Renum,
        order: &mut Vec<ObjId>,
        queue: &mut Queue<'a>,
    ) -> Result<()> {
        if renum.get(&id).is_some() {
            return Ok(());
        }
        // References to null (missing, free, unreadable) are written as
        // `null` rather than getting a number.
        let obj = self.get(id)?;
        if matches!(obj, Object::Null) {
            return Ok(());
        }
        let num = u32::try_from(order.len())
            .map_err(|_| Error::new(ErrorKind::Internal, "too many objects"))?
            .saturating_add(1);
        renum.insert(id, num);
        order.push(id);
        queue.push_back((id, obj));
        Ok(())
    }

    /// The page dictionary `page` with a `/Contents` of only streams, or
    /// `None` when it already is (D193). A reference to a missing, free or
    /// non-stream object, a `null` and any other direct value are dropped
    /// from an array; a single such value, or an array left empty by
    /// dropping, removes the key (a page without `/Contents` is blank,
    /// ISO 32000-1 §7.7.3.3). Qpdf rejects a non-stream in the array.
    fn stream_contents(&self, page: &Dict) -> Result<Option<Dict>> {
        let Some(contents) = page.get(b"Contents") else {
            return Ok(None);
        };
        let kept = match self.resolve(contents)? {
            Object::Stream(_) => return Ok(None),
            Object::Array(a) => {
                let mut kept = Vec::with_capacity(a.len());
                for e in a {
                    if matches!(self.resolve(e)?, Object::Stream(_)) {
                        kept.push(e.clone());
                    }
                }
                if kept.len() == a.len() {
                    return Ok(None);
                }
                kept
            }
            _ => Vec::new(),
        };
        let mut d = page.clone();
        if kept.is_empty() {
            d.remove(b"Contents");
        } else {
            d.insert(Name::from("Contents"), Object::Array(kept));
        }
        Ok(Some(d))
    }

    /// Replace each damaged page content stream in `prepared` with what can
    /// be read of it (D275).
    #[inline(never)] // D195: out of line, cold on a first call
    fn mend_contents(&self, renum: &Renum, prepared: &mut [Prepared], level: Option<u8>) {
        let Ok(tree) = self.page_tree() else {
            return;
        };
        // A stream is alone when no page has another with it, so every page
        // is looked at before the first stream is mended.
        let mut lists = Vec::new();
        let mut shared = IdSet::default();
        for page in &tree.pages {
            let Some(contents) = page.dict.get(b"Contents") else {
                continue;
            };
            let list = match self.resolve(contents) {
                Ok(Object::Array(a)) => a.as_slice(),
                _ => std::slice::from_ref(contents),
            };
            let streams = list
                .iter()
                .filter(|o| matches!(self.resolve(o), Ok(Object::Stream(_))));
            if streams.clone().count() > 1 {
                shared.extend(streams.filter_map(Object::as_ref_id));
            }
            lists.push(list);
        }
        // Pages may share streams: each is decoded once, and all of them
        // within one decode budget.
        let mut seen = IdSet::default();
        let mut left = self.limits().max_total_decoded;
        for id in lists.into_iter().flatten().filter_map(Object::as_ref_id) {
            if !seen.insert(id) {
                continue;
            }
            let Some(Prepared::Stream { dict, data }) = renum
                .get(&id)
                .and_then(|n| prepared.get_mut((n as usize).checked_sub(1)?))
            else {
                continue;
            };
            let alone = !shared.contains(&id);
            if let Some(mended) = self.mend_stream(dict, data, alone, &mut left, level) {
                (*dict, *data) = mended;
            }
        }
    }

    /// A damaged content stream written out again as a valid one. It holds
    /// the operations that can be read: what the damage left open is closed.
    /// But where nothing was cut off and the stream isn't `alone` on its
    /// pages, or it decodes to more than [`MAX_REWRITE`] bytes, the decoded
    /// bytes are kept as they are; in the first case an array or a dictionary
    /// may go on in the next stream. A Flate stream of which nothing can be
    /// read becomes an empty one. `None` leaves the stream as it is: it is
    /// sound, is not page content, has a filter or parameters by reference,
    /// or can't be decoded (an error, such as an unsupported filter). `left`
    /// is what remains of the decode budget.
    fn mend_stream(
        &self,
        dict: &Dict,
        data: &[u8],
        alone: bool,
        left: &mut u64,
        level: Option<u8>,
    ) -> Option<(Dict, Cow<'static, [u8]>)> {
        // A damaged reference may name an image, form or font program.
        if dict.get(b"Subtype").is_some() || dict.get(b"Length1").is_some() {
            return None;
        }
        // What a reference holds isn't looked up, so it can't be decoded by.
        let mut refs = Vec::new();
        for key in [b"Filter".as_slice(), b"DecodeParms", b"DP"] {
            if let Some(value) = dict.get(key) {
                collect_refs(value, &mut refs);
            }
        }
        if !refs.is_empty() {
            return None;
        }
        // The one filter's name, if the stream names exactly one.
        let filter = match dict.get(b"Filter") {
            Some(Object::Array(a)) if a.len() == 1 => a.first(),
            f => f,
        }
        .and_then(Object::as_name);
        // RFC 1950: deflate, and a check value that makes a multiple of 31.
        let zlib = matches!(data, [cmf, flg, ..]
            if cmf & 0x0f == 8 && u16::from_be_bytes([*cmf, *flg]).is_multiple_of(31));
        // A name no filter has, over zlib data, is a damaged /FlateDecode.
        let unknown = !crate::filters::known(dict);
        let mut used = Cow::Borrowed(dict);
        if unknown {
            // Image codecs and /Crypt, by the first three letters of their names.
            let codec = filter.and_then(<[u8]>::first_chunk).is_some_and(|c| {
                [*b"DCT", *b"CCI", *b"CCF", *b"JBI", *b"JPX", *b"Cry"].contains(c)
            });
            if filter.is_none() || !zlib || codec {
                return None;
            }
            set_flate(used.to_mut());
        }
        let cap = (*left).min(self.limits().max_stream_decoded);
        if cap == 0 {
            // Decoding with no room can read as damage with nothing in it.
            return None;
        }
        let mut diag = self.local_diag();
        let Ok(plain) = crate::filters::decode(data, &used, cap, 0, &mut diag) else {
            // It may have been decoded up to the cap for nothing.
            *left = left.saturating_sub(cap);
            return None;
        };
        *left = left.saturating_sub(u64::try_from(plain.len()).unwrap_or(u64::MAX));
        let is_flate = unknown || matches!(filter, Some(b"FlateDecode" | b"Fl"));
        // Cut, unless only the check value is wrong.
        let rewrite = diag.damaged
            && (alone
                || !(is_flate
                    && crate::flate::inflate_raw_capped(
                        data.get(2..).unwrap_or_default(),
                        usize::try_from(cap).unwrap_or(usize::MAX),
                    )
                    .1 == crate::flate::End::Complete));
        // Readers need not have our raw-deflate fallback.
        if is_flate && (unknown || !zlib) {
            let msg = "damaged Flate";
            // A strict document fails to record it, and copies the stream.
            diag.warn(Warning::about(WarningCode::CorruptFlate, None, msg))
                .ok();
        }
        if !diag.damaged {
            return None;
        }
        self.diag().borrow_mut().merge(diag);
        let plain = if rewrite && plain.len() <= MAX_REWRITE {
            crate::content::rewrite(&plain)
        } else {
            plain
        };
        Some(trimmed_stream(dict, &plain, level))
    }

    /// Stream dictionary with a direct `/Length` and the bytes to write.
    fn prepare_stream<'a>(
        &'a self,
        s: &'a Stream,
        compress: Option<u8>,
        flate: bool,
        budget: &mut crate::compress::FlateBudget,
    ) -> Result<(Dict, Cow<'a, [u8]>)> {
        let mut dict = s.dict.clone();
        let data = match &s.data {
            StreamData::Owned {
                bytes,
                encoded: false,
            } => {
                dict.remove(b"DecodeParms");
                dict.remove(b"DP");
                dict.remove(b"F");
                set_flate(&mut dict);
                Cow::Owned(match compress {
                    Some(level) => crate::flate::deflate_zlib_at(bytes, level),
                    None => crate::flate::deflate_zlib(bytes),
                })
            }
            _ if let Some(level) = compress => {
                let cap = usize::try_from(self.limits().max_stream_decoded).unwrap_or(usize::MAX);
                crate::compress::recompress(
                    &mut dict,
                    Cow::Borrowed(self.raw(s)?),
                    cap,
                    level,
                    flate,
                    budget,
                )
            }
            _ => Cow::Borrowed(self.raw(s)?),
        };
        dict.insert(
            Name::from("Length"),
            Object::Integer(i64::try_from(data.len()).unwrap_or(i64::MAX)),
        );
        Ok((dict, data))
    }

    /// Highest input version (header or catalog `/Version`), at least 1.5
    /// when object streams are written.
    fn output_version(&self, xref_stream: bool) -> (u8, u8) {
        let mut v = header_version(self.data(), self.xref().header_offset).unwrap_or((1, 4));
        if let Ok(cat) = self.catalog()
            && let Some(name) = cat.get(b"Version").and_then(Object::as_name)
            && let Some(cv) = parse_version(name)
        {
            v = v.max(cv);
        }
        if xref_stream {
            v = v.max((1, 5));
        }
        v
    }

    fn first_id(&self) -> Option<Vec<u8>> {
        match self.trailer().get(b"ID") {
            Some(Object::Array(a)) => match a.first() {
                Some(Object::String(s)) if !s.bytes.is_empty() => Some(s.bytes.clone()),
                _ => None,
            },
            _ => None,
        }
    }
}

/// Offset after the last `startxref` keyword (anywhere in the file, as the
/// reader looks for it).
fn last_startxref(data: &[u8]) -> Option<usize> {
    let at = data.windows(9).rposition(|w| w == b"startxref")?;
    let rest = data.get(at.saturating_add(9)..)?.trim_ascii_start();
    let digits: Vec<u8> = rest
        .iter()
        .take_while(|c| c.is_ascii_digit())
        .copied()
        .collect();
    std::str::from_utf8(&digits).ok()?.parse().ok()
}

fn header_version(data: &[u8], at: usize) -> Option<(u8, u8)> {
    let rest = data.get(at..)?.strip_prefix(b"%PDF-")?;
    parse_version(rest.get(..3)?)
}

fn parse_version(s: &[u8]) -> Option<(u8, u8)> {
    match s {
        [maj @ b'1'..=b'9', b'.', min @ b'0'..=b'9', ..] => {
            Some((maj.saturating_sub(b'0'), min.saturating_sub(b'0')))
        }
        _ => None,
    }
}

fn collect_refs(o: &Object, out: &mut Vec<ObjId>) {
    match o {
        Object::Ref(id) => out.push(*id),
        Object::Array(a) => a.iter().for_each(|x| collect_refs(x, out)),
        Object::Dict(d) => collect_refs_dict(d, out),
        Object::Stream(s) => collect_refs_dict(&s.dict, out),
        _ => {}
    }
}

fn collect_refs_dict(d: &Dict, out: &mut Vec<ObjId>) {
    d.iter().for_each(|(_, v)| collect_refs(v, out));
}

fn remap(o: &mut Object, renum: &Renum) {
    match o {
        Object::Ref(id) => {
            *o = match renum.get(id) {
                Some(n) => Object::Ref(ObjId::new(n, 0)),
                None => Object::Null,
            }
        }
        Object::Array(a) => a.iter_mut().for_each(|x| remap(x, renum)),
        Object::Dict(d) => remap_dict(d, renum),
        Object::Stream(s) => remap_dict(&mut s.dict, renum),
        _ => {}
    }
}

fn remap_dict(d: &mut Dict, renum: &Renum) {
    d.iter_mut().for_each(|(_, v)| remap(v, renum));
}

// ---- serialization ---------------------------------------------------------

/// Append the PDF syntax for `o`.
pub fn write_object(out: &mut Vec<u8>, o: &Object) {
    write_obj(out, o, None);
}

fn write_int(out: &mut Vec<u8>, i: i64) {
    let mut buf = [0u8; 20];
    let mut pos = buf.len();
    let mut v = i.unsigned_abs();
    loop {
        pos = pos.saturating_sub(1);
        if let Some(d) = buf.get_mut(pos) {
            *d = b'0'.wrapping_add((v % 10) as u8);
        }
        v /= 10;
        if v == 0 {
            break;
        }
    }
    if i < 0 {
        out.push(b'-');
    }
    out.extend_from_slice(buf.get(pos..).unwrap_or_default());
}

/// Serialize `o`, renumbering references through `map` when given.
fn write_obj(out: &mut Vec<u8>, o: &Object, map: Option<&Renum>) {
    match o {
        Object::Null => out.extend_from_slice(b"null"),
        Object::Bool(b) => out.extend_from_slice(if *b { b"true" } else { b"false" }),
        Object::Integer(i) => write_int(out, *i),
        Object::Real(r) => write_real(out, *r),
        Object::Name(n) => write_name(out, n),
        Object::String(s) => write_string(out, s),
        Object::Array(a) => {
            out.push(b'[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(b' ');
                }
                write_obj(out, x, map);
            }
            out.push(b']');
        }
        Object::Dict(d) => write_dict_m(out, d, map),
        // A stream can only be written as an indirect object; inside another
        // object, keep its dictionary (never produced by the parser).
        Object::Stream(s) => write_dict_m(out, &s.dict, map),
        Object::Ref(id) => {
            let (num, generation) = match map {
                None => (id.num, id.generation),
                Some(m) => match m.get(id) {
                    Some(n) => (n, 0),
                    None => {
                        out.extend_from_slice(b"null");
                        return;
                    }
                },
            };
            write_int(out, i64::from(num));
            if generation == 0 {
                out.extend_from_slice(b" 0 R");
            } else {
                out.push(b' ');
                write_int(out, i64::from(generation));
                out.extend_from_slice(b" R");
            }
        }
    }
}

fn write_dict(out: &mut Vec<u8>, d: &Dict) {
    write_dict_m(out, d, None);
}

fn write_dict_m(out: &mut Vec<u8>, d: &Dict, map: Option<&Renum>) {
    out.extend_from_slice(b"<<");
    for (k, v) in d.iter() {
        write_name(out, k);
        out.push(b' ');
        write_obj(out, v, map);
    }
    out.extend_from_slice(b">>");
}

/// Out of line: three callers share it.
#[inline(never)]
fn set_flate(dict: &mut Dict) {
    dict.insert(
        Name::from("Filter"),
        Object::Name(Name::from("FlateDecode")),
    );
}

/// A content stream with new decoded content (#108), encoded as the save
/// would encode it: Flate at `level`, or, without compress, left unfiltered
/// when the input was (a plain save copies such streams as they are) and
/// Flate at zlib's default otherwise. Its other filters are dropped.
#[inline(never)] // D195: out of line, cold on a first call
fn trimmed_stream(source: &Dict, content: &[u8], level: Option<u8>) -> (Dict, Cow<'static, [u8]>) {
    let mut dict = source.clone();
    let unfiltered = source
        .get(b"Filter")
        .is_none_or(|f| matches!(f, Object::Null));
    for k in [
        &b"Filter"[..],
        b"DecodeParms",
        b"DP",
        b"F",
        b"FFilter",
        b"FDecodeParms",
    ] {
        dict.remove(k);
    }
    let data = match level {
        Some(level) => crate::flate::deflate_zlib_at(content, level),
        None if unfiltered => content.to_vec(),
        None => crate::flate::deflate_zlib(content),
    };
    if level.is_some() || !unfiltered {
        set_flate(&mut dict);
    }
    dict.insert(Name::from("Length"), int(data.len()));
    (dict, Cow::Owned(data))
}

/// Reals in plain decimal notation (PDF has no exponent form).
fn write_real(out: &mut Vec<u8>, r: f64) {
    // Negative zero too: "-0" would read back as the integer 0 and be
    // written as "0" the next time (found by the `content` fuzz target).
    if !r.is_finite() || r == 0.0 {
        out.push(b'0');
        return;
    }
    // Rust's `Display` for f64 never uses exponent notation and prints the
    // shortest representation that round-trips.
    let s = r.to_string();
    // Drop a trailing ".0" only while the value fits an integer comfortably;
    // a huge whole number written without a point would read back as an
    // out-of-range integer.
    let s = s.strip_suffix(".0").unwrap_or(&s);
    out.extend_from_slice(s.as_bytes());
    if r.abs() >= 1e15 && !s.contains('.') {
        out.extend_from_slice(b".0");
    }
}

#[allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)]
const PLAIN_NAME_BYTE: [bool; 256] = {
    let mut t = [false; 256];
    let mut b = 0x21usize;
    while b <= 0x7e {
        t[b] = !matches!(
            b as u8,
            b'#' | b'/' | b'%' | b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}'
        );
        b += 1;
    }
    t
};

#[inline]
fn is_plain_name_byte(b: u8) -> bool {
    PLAIN_NAME_BYTE
        .get(usize::from(b))
        .copied()
        .unwrap_or(false)
}

fn write_name(out: &mut Vec<u8>, n: &Name) {
    let bytes = n.as_bytes();
    out.push(b'/');
    if bytes.iter().all(|&b| is_plain_name_byte(b)) {
        out.extend_from_slice(bytes);
        return;
    }
    for &b in bytes {
        if is_plain_name_byte(b) {
            out.push(b);
        } else {
            out.extend_from_slice(&[b'#', hex_digit(b >> 4), hex_digit(b & 15)]);
        }
    }
}

fn hex_digit(n: u8) -> u8 {
    b"0123456789ABCDEF"
        .get(usize::from(n))
        .copied()
        .unwrap_or(b'0')
}

fn write_string(out: &mut Vec<u8>, s: &PdfString) {
    if s.hex {
        out.push(b'<');
        for &b in &s.bytes {
            out.extend_from_slice(&[hex_digit(b >> 4), hex_digit(b & 15)]);
        }
        out.push(b'>');
        return;
    }
    out.push(b'(');
    for &b in &s.bytes {
        match b {
            b'\\' => out.extend_from_slice(b"\\\\"),
            b'(' => out.extend_from_slice(b"\\("),
            b')' => out.extend_from_slice(b"\\)"),
            // A raw CR would be read back as LF.
            b'\r' => out.extend_from_slice(b"\\r"),
            _ => out.push(b),
        }
    }
    out.push(b')');
}

/// Where [`Document::save_to`] sends the file (#53).
pub trait Sink {
    /// Called once, before any [`Sink::write`], with the exact output size.
    fn begin(&mut self, total: u64) -> Result<()>;
    /// The next bytes of the file, in order.
    fn write(&mut self, bytes: &[u8]) -> Result<()>;
}

impl Sink for Vec<u8> {
    fn begin(&mut self, total: u64) -> Result<()> {
        self.reserve_exact(usize::try_from(total).unwrap_or(0));
        Ok(())
    }

    fn write(&mut self, bytes: &[u8]) -> Result<()> {
        self.extend_from_slice(bytes);
        Ok(())
    }
}

/// Stream data at least this long is referenced, not copied, until emitted.
const BORROW_MIN: usize = 4096;
/// Decoded size at which a shared object stream is closed (well under the
/// readers' per-stream decode limits).
const OBJSTM_MAX_BYTES: usize = 256 * 1024;
/// The largest object that shares an object stream; a larger one gets a
/// stream of its own (see `OBJSTM_MAX_LONE`).
const OBJSTM_MAX_OBJECT: usize = 64 * 1024;
/// The largest object given an object stream of its own: half the 1 MiB
/// tightest per-stream decode limit the writer is tested against, so such a
/// stream still decodes under it. Larger objects are written directly.
const OBJSTM_MAX_LONE: usize = 512 * 1024;
/// Hex digits of the `/ID` hash.
const ID_HEX: usize = 32;

enum Piece<'a> {
    Bytes(Vec<u8>),
    Data(Cow<'a, [u8]>),
    /// The second `/ID` element hashes every byte before this mark.
    HashMark,
    /// Bytes with holes (offsets) for the `/ID` hash in hex.
    Id {
        bytes: Vec<u8>,
        holes: Vec<usize>,
    },
}

/// A file laid out before it is written (#53): every size is known up
/// front, and large stream data stays where it is until [`Out::emit`].
struct Out<'a> {
    pieces: Vec<Piece<'a>>,
    /// Small bytes not yet moved into `pieces`.
    cur: Vec<u8>,
    /// Bytes in `pieces`.
    done: u64,
}

impl<'a> Out<'a> {
    fn new() -> Self {
        Out {
            pieces: Vec::new(),
            cur: Vec::new(),
            done: 0,
        }
    }

    fn offset(&self) -> u64 {
        self.done
            .saturating_add(u64::try_from(self.cur.len()).unwrap_or(u64::MAX))
    }

    fn flush(&mut self) {
        if !self.cur.is_empty() {
            let b = std::mem::take(&mut self.cur);
            self.done = self
                .done
                .saturating_add(u64::try_from(b.len()).unwrap_or(u64::MAX));
            self.pieces.push(Piece::Bytes(b));
        }
    }

    fn data(&mut self, d: Cow<'a, [u8]>) {
        if d.len() < BORROW_MIN {
            self.cur.extend_from_slice(&d);
            return;
        }
        self.flush();
        self.done = self
            .done
            .saturating_add(u64::try_from(d.len()).unwrap_or(u64::MAX));
        self.pieces.push(Piece::Data(d));
    }

    fn hash_mark(&mut self) {
        self.flush();
        self.pieces.push(Piece::HashMark);
    }

    /// A trailer dictionary whose `/ID` entry (any value) becomes
    /// `[<first> <hash>]`; `first` `None` means the hash too.
    fn id_dict(&mut self, d: &Dict, first: Option<&[u8]>) {
        self.flush();
        let mut bytes = Vec::new();
        let mut holes = Vec::new();
        bytes.extend_from_slice(b"<<");
        for (k, v) in d.iter() {
            write_name(&mut bytes, k);
            bytes.push(b' ');
            if k.as_bytes() == b"ID" {
                bytes.push(b'[');
                match first {
                    Some(f) => write_string(
                        &mut bytes,
                        &PdfString {
                            bytes: f.to_vec(),
                            hex: true,
                        },
                    ),
                    None => {
                        bytes.push(b'<');
                        holes.push(bytes.len());
                        bytes.resize(bytes.len().saturating_add(ID_HEX), b'0');
                        bytes.push(b'>');
                    }
                }
                bytes.extend_from_slice(b" <");
                holes.push(bytes.len());
                bytes.resize(bytes.len().saturating_add(ID_HEX), b'0');
                bytes.extend_from_slice(b">]");
            } else {
                write_obj(&mut bytes, v, None);
            }
        }
        bytes.extend_from_slice(b">>");
        self.done = self
            .done
            .saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
        self.pieces.push(Piece::Id { bytes, holes });
    }

    /// Write every piece to `sink`, filling in the `/ID` hash.
    fn emit(mut self, sink: &mut dyn Sink) -> Result<u64> {
        self.flush();
        let total = self.done;
        sink.begin(total)?;
        let mut hasher = Some(idhash::Hasher::new());
        let mut hash: Option<[u8; 16]> = None;
        for piece in self.pieces {
            match piece {
                Piece::Bytes(b) => {
                    if let Some(h) = &mut hasher {
                        h.update(&b);
                    }
                    sink.write(&b)?;
                }
                Piece::Data(d) => {
                    if let Some(h) = &mut hasher {
                        h.update(&d);
                    }
                    sink.write(&d)?;
                }
                Piece::HashMark => hash = hasher.take().map(idhash::Hasher::finish),
                Piece::Id { mut bytes, holes } => {
                    let h = hash
                        .or_else(|| hasher.clone().map(idhash::Hasher::finish))
                        .unwrap_or_default();
                    for at in holes {
                        if let Some(dst) = bytes.get_mut(at..at.saturating_add(ID_HEX)) {
                            for (pair, b) in dst.as_chunks_mut::<2>().0.iter_mut().zip(h) {
                                *pair = [hex_digit(b >> 4), hex_digit(b & 15)];
                            }
                        }
                    }
                    if let Some(hs) = &mut hasher {
                        hs.update(&bytes);
                    }
                    sink.write(&bytes)?;
                }
            }
        }
        Ok(total)
    }
}

struct Writer<'a> {
    out: Out<'a>,
    /// Object number → xref entry (type, field2, field3), indexed by object
    /// number (`0` is unused/free).
    entries: Vec<(u8, u64, u64)>,
    /// Encrypts each object's strings and streams (D118).
    crypt: Option<crate::encrypt::Encrypter>,
}

impl<'a> Writer<'a> {
    fn new((maj, min): (u8, u8)) -> Self {
        let mut out = Out::new();
        out.cur = format!("%PDF-{maj}.{min}\n").into_bytes();
        out.cur.extend_from_slice(b"%\xE2\xE3\xCF\xD3\n");
        Writer {
            out,
            entries: Vec::new(),
            crypt: None,
        }
    }

    fn set_entry(&mut self, num: u32, entry: (u8, u64, u64)) {
        let idx = num as usize;
        if idx >= self.entries.len() {
            self.entries.resize(idx.saturating_add(1), (0, 0, 0));
        }
        if let Some(slot) = self.entries.get_mut(idx) {
            *slot = entry;
        }
    }

    fn last_num(&self) -> u32 {
        u32::try_from(self.entries.len().saturating_sub(1)).unwrap_or(u32::MAX)
    }

    fn offset(&self) -> u64 {
        self.out.offset()
    }

    fn write_indirect(&mut self, num: u32, p: Prepared<'a>, map: Option<&Renum>) {
        let p = match &mut self.crypt {
            Some(c) => match p {
                Prepared::Plain(o) => {
                    let mut o = o.into_owned();
                    c.encrypt_strings(num, &mut o);
                    Prepared::Plain(Cow::Owned(o))
                }
                Prepared::Stream { mut dict, data } => {
                    c.encrypt_dict(num, &mut dict);
                    let data = c.encrypt(num, &data);
                    dict.insert(Name::from("Length"), int(data.len()));
                    Prepared::Stream {
                        dict,
                        data: Cow::Owned(data),
                    }
                }
            },
            None => p,
        };
        self.write_plain(num, p, map);
    }

    /// [`Writer::write_indirect`] without encryption.
    fn write_plain(&mut self, num: u32, p: Prepared<'a>, map: Option<&Renum>) {
        self.set_entry(num, (1, self.offset(), 0));
        write_int(&mut self.out.cur, i64::from(num));
        self.out.cur.extend_from_slice(b" 0 obj\n");
        match p {
            Prepared::Plain(o) => write_obj(&mut self.out.cur, &o, map),
            Prepared::Stream { dict, data } => self.stream_body(&dict, data, map),
        }
        self.out.cur.extend_from_slice(b"\nendobj\n");
    }

    fn stream_body(&mut self, dict: &Dict, data: Cow<'a, [u8]>, map: Option<&Renum>) {
        write_dict_m(&mut self.out.cur, dict, map);
        self.out.cur.extend_from_slice(b"\nstream\n");
        self.out.data(data);
        self.out.cur.extend_from_slice(b"\nendstream");
    }

    /// Streams written directly; every other object packed into object
    /// streams numbered after the content objects.
    fn write_compressed(
        &mut self,
        prepared: Vec<Prepared<'a>>,
        count: u32,
        per: usize,
        map: Option<&Renum>,
        best: Option<u8>,
    ) {
        // Each object serialized once into one shared buffer. An object too
        // large to share a stream gets a stream of its own up to
        // OBJSTM_MAX_LONE and is written directly beyond that; a shared
        // stream is closed at `per` objects or OBJSTM_MAX_BYTES, so no
        // object stream decodes past what a reader with tight limits accepts.
        let mut all_bodies: Vec<u8> = Vec::with_capacity(prepared.len().saturating_mul(64));
        let mut chunks: Vec<Vec<(u32, usize, usize)>> = Vec::new();
        let mut cur: Vec<(u32, usize, usize)> = Vec::new();
        let mut cur_bytes = 0usize;
        for (i, p) in prepared.into_iter().enumerate() {
            let num = u32::try_from(i).unwrap_or(u32::MAX).saturating_add(1);
            match p {
                Prepared::Plain(o) => {
                    let start = all_bodies.len();
                    write_obj(&mut all_bodies, &o, map);
                    all_bodies.push(b'\n');
                    let len = all_bodies.len().saturating_sub(start);
                    if len > OBJSTM_MAX_LONE {
                        all_bodies.truncate(start);
                        self.write_indirect(num, Prepared::Plain(o), map);
                        continue;
                    }
                    if len > OBJSTM_MAX_OBJECT {
                        chunks.push(vec![(num, start, len)]);
                        continue;
                    }
                    if !cur.is_empty()
                        && (cur.len() >= per || cur_bytes.saturating_add(len) > OBJSTM_MAX_BYTES)
                    {
                        chunks.push(std::mem::take(&mut cur));
                        cur_bytes = 0;
                    }
                    cur_bytes = cur_bytes.saturating_add(len);
                    cur.push((num, start, len));
                }
                s @ Prepared::Stream { .. } => self.write_indirect(num, s, map),
            }
        }
        if !cur.is_empty() {
            chunks.push(cur);
        }
        let mut next = count.saturating_add(1);
        let mut header = Vec::new();
        let mut body = Vec::new();
        for chunk in &chunks {
            let stm = next;
            next = next.saturating_add(1);
            header.clear();
            body.clear();
            for (index, &(num, start, len)) in chunk.iter().enumerate() {
                write_int(&mut header, i64::from(num));
                header.push(b' ');
                write_int(&mut header, i64::try_from(body.len()).unwrap_or(i64::MAX));
                header.push(b' ');
                if let Some(bytes) = all_bodies.get(start..start.saturating_add(len)) {
                    body.extend_from_slice(bytes);
                }
                self.set_entry(num, (2, u64::from(stm), index as u64));
            }
            let first = header.len();
            header.extend_from_slice(&body);
            let data = match best {
                Some(level) => crate::flate::deflate_zlib_at(&header, level),
                None => crate::flate::deflate_zlib(&header),
            };
            let mut dict = Dict::new();
            dict.insert(Name::from("Type"), Object::Name(Name::from("ObjStm")));
            dict.insert(Name::from("N"), int(chunk.len()));
            dict.insert(Name::from("First"), int(first));
            dict.insert(
                Name::from("Filter"),
                Object::Name(Name::from("FlateDecode")),
            );
            dict.insert(Name::from("Length"), int(data.len()));
            self.write_indirect(
                stm,
                Prepared::Stream {
                    dict,
                    data: Cow::Owned(data),
                },
                None,
            );
        }
    }

    fn finish(&mut self, root: u32, info: Option<u32>, first_id: Option<Vec<u8>>, stream: bool) {
        // The /Encrypt dictionary is never encrypted itself.
        let encrypt = self.crypt.take().map(|c| {
            let num = self.last_num().saturating_add(1);
            self.write_plain(num, Prepared::Plain(Cow::Owned(Object::Dict(c.dict))), None);
            num
        });
        // The second /ID hashes everything before the cross-reference data.
        self.out.hash_mark();
        let first = first_id.as_deref();
        let mut trailer = Dict::new();
        if stream {
            let xref_num = self.last_num().saturating_add(1);
            let size = xref_num.saturating_add(1);
            let xref_off = self.offset();
            self.set_entry(xref_num, (1, xref_off, 0));
            let mut rows = Vec::with_capacity((size as usize).saturating_mul(7));
            for num in 0..size {
                let (t, f2, f3) = if num == 0 {
                    (0, 0, 65535)
                } else {
                    self.entries.get(num as usize).copied().unwrap_or((0, 0, 0))
                };
                rows.push(t);
                rows.extend_from_slice(&f2.to_be_bytes()[4..]);
                rows.extend_from_slice(&f3.to_be_bytes()[6..]);
            }
            let predicted = predicted_rows(&rows);
            let data = match &predicted {
                // Level 1 does as well as 6 on the differences, at a tenth
                // of the time.
                Some(up) if up.len() > crate::flate::SMALL_INPUT => {
                    crate::flate::deflate_zlib_level(up, 1)
                }
                Some(up) => crate::flate::deflate_zlib(up),
                None => crate::flate::deflate_zlib(&rows),
            };
            trailer.insert(Name::from("Type"), Object::Name(Name::from("XRef")));
            trailer.insert(Name::from("Size"), Object::Integer(i64::from(size)));
            trailer.insert(Name::from("W"), Object::Array(vec![int(1), int(4), int(2)]));
            Self::trailer_keys(&mut trailer, root, info, encrypt);
            trailer.insert(
                Name::from("Filter"),
                Object::Name(Name::from("FlateDecode")),
            );
            if predicted.is_some() {
                let parms = vec![
                    ("Columns", int(XREF_ROW)),
                    // PNG predictors; each row names its own.
                    ("Predictor", int(12)),
                ];
                trailer.insert(Name::from("DecodeParms"), Object::Dict(Dict::of(parms)));
            }
            trailer.insert(Name::from("Length"), int(data.len()));
            self.out
                .cur
                .extend_from_slice(format!("{xref_num} 0 obj\n").as_bytes());
            self.out.id_dict(&trailer, first);
            self.out.cur.extend_from_slice(b"\nstream\n");
            self.out.data(Cow::Owned(data));
            self.out.cur.extend_from_slice(b"\nendstream");
            self.out.cur.extend_from_slice(b"\nendobj\n");
            self.out
                .cur
                .extend_from_slice(format!("startxref\n{xref_off}\n%%EOF\n").as_bytes());
        } else {
            let size = self.last_num().saturating_add(1);
            let xref_off = self.offset();
            let mut table = format!("xref\n0 {size}\n0000000000 65535 f \n");
            for num in 1..size {
                match self.entries.get(num as usize) {
                    Some((1, off, _)) => table.push_str(&format!("{off:010} 00000 n \n")),
                    _ => table.push_str("0000000000 00000 f \n"),
                }
            }
            self.out.cur.extend_from_slice(table.as_bytes());
            trailer.insert(Name::from("Size"), Object::Integer(i64::from(size)));
            Self::trailer_keys(&mut trailer, root, info, encrypt);
            self.out.cur.extend_from_slice(b"trailer\n");
            self.out.id_dict(&trailer, first);
            self.out
                .cur
                .extend_from_slice(format!("\nstartxref\n{xref_off}\n%%EOF\n").as_bytes());
        }
    }

    fn trailer_keys(t: &mut Dict, root: u32, info: Option<u32>, encrypt: Option<u32>) {
        t.insert(Name::from("Root"), Object::Ref(ObjId::new(root, 0)));
        if let Some(i) = info {
            t.insert(Name::from("Info"), Object::Ref(ObjId::new(i, 0)));
        }
        if let Some(e) = encrypt {
            t.insert(Name::from("Encrypt"), Object::Ref(ObjId::new(e, 0)));
        }
        // Filled in by `Out::id_dict`.
        t.insert(Name::from("ID"), Object::Null);
    }
}

/// Bytes per cross-reference stream row: `/W [1 4 2]`.
const XREF_ROW: usize = 7;
/// Below this many row bytes the predictor saves too little to be worth its
/// `/DecodeParms`.
const PREDICT_MIN: usize = 4096;

/// `rows` as differences from the row above (PNG "Up", ISO 32000-1
/// §7.4.4.4), when that compresses them better: in a table mostly of objects
/// in object streams, neighbouring rows differ only in the index. `None`
/// for a small table, or one with many file offsets, whose differences
/// compress worse than the offsets themselves.
fn predicted_rows(rows: &[u8]) -> Option<Vec<u8>> {
    let (table, _) = rows.as_chunks::<XREF_ROW>();
    let compressed = table.iter().filter(|r| r[0] == 2).count();
    if rows.len() < PREDICT_MIN || compressed < table.len().saturating_sub(table.len() / 4) {
        return None;
    }
    let mut out = Vec::with_capacity(table.len().saturating_mul(XREF_ROW + 1));
    let mut above = [0u8; XREF_ROW];
    for row in table {
        out.push(2);
        out.extend(row.iter().zip(above).map(|(b, a)| b.wrapping_sub(a)));
        above = *row;
    }
    Some(out)
}

fn int(n: usize) -> Object {
    Object::Integer(i64::try_from(n).unwrap_or(i64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(o: &Object) -> String {
        let mut v = Vec::new();
        write_object(&mut v, o);
        String::from_utf8_lossy(&v).into_owned()
    }

    /// The list holds the first generation seen of a number below its
    /// length; other generations and larger numbers go to the map.
    #[test]
    fn renum_by_list_and_map() {
        let mut r = Renum::new(8);
        let ids = [
            ObjId::new(3, 0),
            ObjId::new(3, 5),
            ObjId::new(7, 2),
            ObjId::new(8, 0),
            ObjId::new(u32::MAX, 0),
        ];
        assert!(ids.iter().all(|id| r.get(id).is_none()));
        for (i, id) in ids.iter().enumerate() {
            r.insert(*id, i as u32 + 1);
            assert_eq!(r.get(id), Some(i as u32 + 1));
        }
        for (i, id) in ids.iter().enumerate() {
            assert_eq!(r.get(id), Some(i as u32 + 1), "{id:?}");
        }
        assert_eq!(r.get(&ObjId::new(3, 1)), None);
        assert_eq!(r.get(&ObjId::new(7, 0)), None);
        assert_eq!(r.get(&ObjId::new(9, 0)), None);
        assert_eq!(r.rest.len(), 3);
    }

    #[test]
    fn serializes_atoms() {
        assert_eq!(s(&Object::Real(1.5)), "1.5");
        assert_eq!(s(&Object::Real(2.0)), "2");
        assert_eq!(s(&Object::Real(1e-7)), "0.0000001");
        assert_eq!(s(&Object::Real(f64::NAN)), "0");
        assert_eq!(s(&Object::Real(-0.0)), "0");
        assert_eq!(
            s(&Object::Real(1.844_674_407_338_646e19)),
            "18446744073386460000.0"
        );
        assert_eq!(
            s(&Object::Name(Name::new(&b"A B#/\x01"[..]))),
            "/A#20B#23#2F#01"
        );
        assert_eq!(
            s(&Object::String(PdfString {
                bytes: b"a(b)\\\r".to_vec(),
                hex: false
            })),
            "(a\\(b\\)\\\\\\r)"
        );
        assert_eq!(
            s(&Object::String(PdfString {
                bytes: vec![0, 255],
                hex: true
            })),
            "<00FF>"
        );
    }
}
