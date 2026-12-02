//! Lossy image recompression for save (D23): downsample images drawn at more
//! than `max_dpi` and re-encode them as JPEG.
//!
//! Only images whose on-page size is known are touched: the page content
//! streams (and the form XObjects they draw) are walked with the current
//! transformation matrix to find the largest size each image is drawn at.
//! Images used any other way (soft masks, patterns, annotation appearances)
//! are left alone, as is anything this module cannot reproduce exactly
//! apart from the lossy step: 8-bit gray, RGB or CMYK images (device, Cal
//! or ICC-based colour spaces) and Indexed images over those, with a
//! single DCTDecode or FlateDecode filter and no colour-key `/Mask` or
//! `/Matte` (D23, D36). Bilevel images (1-bit gray and image masks) are
//! re-encoded losslessly as CCITT G4 instead, never resampled. With
//! `grayscale`, colour images become DeviceGray on the way (D134).

use std::collections::{HashMap, HashSet};

use crate::document::Document;
use crate::error::Diagnostics;
use crate::lexer::{Lexer, Token};
use crate::object::{Dict, Name, ObjId, Object, Stream};

/// Options for lossy image recompression ([`crate::SaveOptions::images`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageOptions {
    /// JPEG quality, 1–100.
    pub quality: u8,
    /// Downsample images drawn at more than this resolution (pixels per
    /// inch on the page). `None` keeps every image's pixel size.
    pub max_dpi: Option<u32>,
    /// Convert colour images (RGB, CMYK, ICC-based and Indexed over those)
    /// to DeviceGray (D134).
    pub grayscale: bool,
}

impl Default for ImageOptions {
    fn default() -> Self {
        ImageOptions {
            quality: 75,
            max_dpi: Some(150),
            grayscale: false,
        }
    }
}

/// Largest size (in points) an image is drawn at, over all its uses.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct Placement {
    pub w: f64,
    pub h: f64,
}

/// Downsample only when the image is at least this much sharper than
/// `max_dpi`, so images already close to the target are not resampled for
/// a small gain.
const RESAMPLE_ABOVE: f64 = 1.25;
/// A same-size re-encode of a JPEG must save at least this fraction, or the
/// original is kept (another lossy generation for a few percent is not
/// worth it).
const MIN_JPEG_SAVING: f64 = 0.10;
/// Flate images that compress better than this ratio are line art, text or
/// flat colour, where JPEG artefacts show; they are kept.
const MIN_FLATE_RATIO: f64 = 0.15;
/// Form XObject nesting followed when looking for images.
const MAX_FORM_DEPTH: usize = 12;

type Matrix = [f64; 6];
const IDENTITY: Matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

/// `m` applied first, then `ctm` (PDF's `m × ctm`).
fn concat(m: &Matrix, ctm: &Matrix) -> Matrix {
    let [a, b, c, d, e, f] = *m;
    let [a2, b2, c2, d2, e2, f2] = *ctm;
    [
        a * a2 + b * c2,
        a * b2 + b * d2,
        c * a2 + d * c2,
        c * b2 + d * d2,
        e * a2 + f * c2 + e2,
        e * b2 + f * d2 + f2,
    ]
}

fn num(o: &Object) -> Option<f64> {
    match o {
        Object::Integer(i) => Some(*i as f64),
        Object::Real(r) if r.is_finite() => Some(*r),
        _ => None,
    }
}

fn matrix_of(o: Option<&Object>) -> Matrix {
    let Some(Object::Array(a)) = o else {
        return IDENTITY;
    };
    let v: Vec<f64> = a.iter().filter_map(num).collect();
    match v.as_slice() {
        [a, b, c, d, e, f] => [*a, *b, *c, *d, *e, *f],
        _ => IDENTITY,
    }
}

/// Walks page content to find where images are drawn.
struct Walker<'d> {
    doc: &'d Document,
    found: HashMap<ObjId, Placement>,
    /// Form XObjects currently being walked (cycle guard).
    active: HashSet<ObjId>,
}

impl Walker<'_> {
    fn dict<'a>(&'a self, o: Option<&'a Object>) -> Option<&'a Dict> {
        let o = self.doc.resolve(o?).ok()?;
        match o {
            Object::Dict(d) => Some(d),
            Object::Stream(s) => Some(&s.dict),
            _ => None,
        }
    }

    /// Decoded content of a `/Contents` value (stream or array of streams).
    fn contents(&self, o: &Object) -> Vec<u8> {
        let mut out = Vec::new();
        let mut add = |o: &Object| {
            if let Ok(Object::Stream(s)) = self.doc.resolve(o)
                && let Ok(d) = self.doc.decoded(s)
            {
                out.extend_from_slice(&d);
                out.push(b'\n');
            }
        };
        match self.doc.resolve(o) {
            Ok(Object::Array(a)) => a.iter().for_each(&mut add),
            Ok(other) => add(other),
            Err(_) => {}
        }
        out
    }

    fn walk(&mut self, content: &[u8], resources: Option<&Dict>, ctm: Matrix, depth: usize) {
        let xobjects = resources
            .and_then(|r| self.dict(r.get(b"XObject")))
            .cloned();
        let mut diag = Diagnostics::new(false, 0);
        let mut lx = Lexer::new(content);
        let mut ctm = ctm;
        let mut stack: Vec<Matrix> = Vec::new();
        let mut nums: Vec<f64> = Vec::new();
        let mut last_name: Option<Name> = None;
        loop {
            let Ok(tok) = lx.next_token(&mut diag) else {
                return;
            };
            match tok {
                Token::Eof => return,
                Token::Integer(i) => nums.push(i as f64),
                Token::Real(r) => nums.push(r),
                Token::Name(n) => last_name = Some(n),
                Token::Keyword(k) => {
                    match k {
                        b"q" if stack.len() < 256 => stack.push(ctm),
                        b"Q" => ctm = stack.pop().unwrap_or(ctm),
                        b"cm" => {
                            if let [.., a, b, c, d, e, f] = nums.as_slice() {
                                ctm = concat(&[*a, *b, *c, *d, *e, *f], &ctm);
                            }
                        }
                        b"Do" => {
                            if let (Some(name), Some(xo)) = (&last_name, &xobjects) {
                                self.draw(xo.get(name.as_bytes()), resources, ctm, depth);
                            }
                        }
                        b"BI" => skip_inline_image(&mut lx),
                        _ => {}
                    }
                    nums.clear();
                    last_name = None;
                }
                _ => {}
            }
        }
    }

    fn draw(&mut self, xo: Option<&Object>, parent_res: Option<&Dict>, ctm: Matrix, depth: usize) {
        let Some(Object::Ref(id)) = xo else {
            return;
        };
        let Ok(Object::Stream(s)) = self.doc.get(*id) else {
            return;
        };
        match s.dict.get(b"Subtype").and_then(Object::as_name) {
            Some(b"Image") => {
                let w = ctm[0].hypot(ctm[1]);
                let h = ctm[2].hypot(ctm[3]);
                let p = self.found.entry(*id).or_default();
                p.w = p.w.max(w);
                p.h = p.h.max(h);
            }
            Some(b"Form") if depth < MAX_FORM_DEPTH && self.active.insert(*id) => {
                let m = matrix_of(s.dict.get(b"Matrix"));
                let content = self.doc.decoded(s).unwrap_or_default();
                let own = self.dict(s.dict.get(b"Resources")).cloned();
                let res = own.as_ref().or(parent_res);
                self.walk(&content, res, concat(&m, &ctm), depth.saturating_add(1));
                self.active.remove(id);
            }
            _ => {}
        }
    }
}

/// Skip an inline image (`BI … ID <data> EI`): its data is binary.
pub(crate) fn skip_inline_image(lx: &mut Lexer<'_>) {
    let data = lx.data();
    let mut i = lx.pos();
    // Find "ID" followed by one whitespace byte, then the "EI" delimiter.
    let is_ws = crate::lexer::is_whitespace;
    while let Some(w) = data.get(i..i.saturating_add(3)) {
        if w.get(..2) == Some(b"ID") && w.get(2).copied().is_some_and(is_ws) {
            i = i.saturating_add(3);
            break;
        }
        i = i.saturating_add(1);
    }
    while let Some(w) = data.get(i..i.saturating_add(4)) {
        if w.first().copied().is_some_and(is_ws)
            && w.get(1..3) == Some(b"EI")
            && w.get(3)
                .is_none_or(|&b| is_ws(b) || crate::lexer::is_delimiter(b))
        {
            lx.set_pos(i.saturating_add(3));
            return;
        }
        i = i.saturating_add(1);
    }
    lx.set_pos(data.len());
}

/// Every image drawn on a page, with the largest size it is drawn at.
pub(crate) fn placements(doc: &Document) -> HashMap<ObjId, Placement> {
    let mut w = Walker {
        doc,
        found: HashMap::new(),
        active: HashSet::new(),
    };
    let Ok(tree) = doc.page_tree() else {
        return w.found;
    };
    for page in &tree.pages {
        let Some(contents) = page.dict.get(b"Contents") else {
            continue;
        };
        let content = w.contents(contents);
        let res = w.dict(page.dict.get(b"Resources")).cloned();
        w.walk(&content, res.as_ref(), IDENTITY, 0);
    }
    // Images that are also another image's mask must keep their size.
    let masks: Vec<ObjId> = w
        .found
        .keys()
        .filter_map(|id| match doc.get(*id) {
            Ok(Object::Stream(s)) => Some(s),
            _ => None,
        })
        .flat_map(|s| [s.dict.get(b"SMask"), s.dict.get(b"Mask")])
        .filter_map(|o| o.and_then(Object::as_ref_id))
        .collect();
    for m in masks {
        w.found.remove(&m);
    }
    w.found
}

/// Colour components of an image colour space this module can keep as is.
pub(crate) fn components(doc: &Document, cs: Option<&Object>) -> Option<usize> {
    let cs = doc.resolve(cs?).ok()?;
    match cs {
        Object::Name(n) => match n.as_bytes() {
            b"DeviceGray" | b"G" => Some(1),
            b"DeviceRGB" | b"RGB" => Some(3),
            b"DeviceCMYK" | b"CMYK" => Some(4),
            _ => None,
        },
        Object::Array(a) => {
            let family = a.first()?.as_name()?;
            let param = doc.resolve(a.get(1)?).ok()?;
            match family {
                b"ICCBased" => {
                    let Object::Stream(s) = param else {
                        return None;
                    };
                    match doc.resolve(s.dict.get(b"N")?).ok()? {
                        Object::Integer(1) => Some(1),
                        Object::Integer(3) => Some(3),
                        Object::Integer(4) => Some(4),
                        _ => None,
                    }
                }
                b"CalGray" => Some(1),
                b"CalRGB" => Some(3),
                _ => None,
            }
        }
        _ => None,
    }
}

/// The single filter name, or `None` for no filter or a chain.
fn single_filter(dict: &Dict) -> Option<&[u8]> {
    match dict.get(b"Filter")? {
        Object::Name(n) => Some(n.as_bytes()),
        Object::Array(a) if a.len() == 1 => a.first()?.as_name(),
        _ => None,
    }
}

pub(crate) fn int_of(doc: &Document, o: Option<&Object>) -> Option<usize> {
    match doc.resolve(o?).ok()? {
        Object::Integer(i) => usize::try_from(*i).ok(),
        _ => None,
    }
}

/// An `/Indexed` colour space: its base (as written), the base's
/// component count and the lookup table.
pub(crate) struct Indexed {
    pub(crate) base: Object,
    pub(crate) comps: usize,
    pub(crate) lookup: Vec<u8>,
}

pub(crate) fn indexed(doc: &Document, cs: Option<&Object>) -> Option<Indexed> {
    let Object::Array(a) = doc.resolve(cs?).ok()? else {
        return None;
    };
    if !matches!(a.first()?.as_name()?, b"Indexed" | b"I") {
        return None;
    }
    let base = a.get(1)?.clone();
    let comps = components(doc, Some(&base))?;
    let hival = int_of(doc, a.get(2))?;
    let lookup = match doc.resolve(a.get(3)?).ok()? {
        Object::String(s) => s.bytes.clone(),
        Object::Stream(st) => doc.decoded(st).ok()?,
        _ => return None,
    };
    if hival > 255 || lookup.len() < hival.checked_add(1)?.checked_mul(comps)? {
        return None;
    }
    Some(Indexed {
        base,
        comps,
        lookup,
    })
}

/// Expand packed indices (`bpc` 1, 2, 4 or 8, rows byte-aligned) to base
/// colour samples. Out-of-range indices clamp to the last entry, as
/// readers do.
fn expand_indexed(px: &[u8], w: usize, h: usize, bpc: usize, ix: &Indexed) -> Option<Vec<u8>> {
    let stride = w.checked_mul(bpc)?.checked_add(7)? / 8;
    if px.len() < stride.checked_mul(h)? {
        return None;
    }
    let entries = ix.lookup.len().checked_div(ix.comps)?;
    let mut out = Vec::with_capacity(w.checked_mul(h)?.checked_mul(ix.comps)?);
    let mask = (1u16 << bpc).wrapping_sub(1);
    for row in px.chunks_exact(stride.max(1)).take(h) {
        for x in 0..w {
            let bit = x.checked_mul(bpc)?;
            let byte = u16::from(*row.get(bit / 8)?);
            let shift = 8usize.checked_sub(bpc)?.checked_sub(bit % 8)?;
            let i = usize::from((byte >> shift) & mask).min(entries.saturating_sub(1));
            let at = i.checked_mul(ix.comps)?;
            out.extend_from_slice(ix.lookup.get(at..at.checked_add(ix.comps)?)?);
        }
    }
    Some(out)
}

/// One image's lossy work, self-contained so it can run away from the
/// document (another thread or Web Worker, #54): everything that needs the
/// document (colour spaces, palettes, limits, Flate decoding) is done by
/// [`prepare`]; [`run`] only decodes, resamples and encodes.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Job {
    /// Re-encode JPEG data (`DCTDecode`), turned gray first when given.
    Jpeg(Pixels, Option<ToGray>, Vec<u8>),
    /// Re-encode decoded samples (`FlateDecode`): direct `comps`-channel
    /// samples (turned gray first when given), or packed `/Indexed`
    /// indices with their lookup table.
    Raw(Pixels, Option<Vec<u8>>, Option<ToGray>, Vec<u8>),
    /// Re-encode decoded 1-bit samples as CCITT G4 when smaller than
    /// `keep_below` bytes.
    Bilevel {
        w: usize,
        h: usize,
        keep_below: usize,
        data: Vec<u8>,
    },
    /// An `/Indexed` image made gray by its palette alone (D134): this
    /// gray lookup table over DeviceGray, the samples unchanged.
    Palette(Vec<u8>),
}

/// Geometry and targets shared by the JPEG jobs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Pixels {
    w: usize,
    h: usize,
    /// Components of the samples as decoded (the lookup table's for
    /// Indexed: the base space's, or 1 for a gray table).
    comps: usize,
    /// Bits per index; 8 for direct samples.
    bpc: usize,
    tw: usize,
    th: usize,
    quality: u8,
    /// The new data is kept only when smaller than this many bytes.
    keep_below: f64,
    /// Write the (gray) samples with Flate at their size instead of JPEG:
    /// line art and flat colour, where JPEG artefacts show (D134).
    lossless: bool,
    /// The lookup table is gray: when the JPEG isn't smaller, or can't be
    /// made, use it as a gray palette instead of keeping the image (D134).
    palette: bool,
}

/// How a colour image's samples become gray (D134): the sRGB colour the
/// renderer draws them in, weighted 0.3 R + 0.59 G + 0.11 B as its
/// luminosity soft masks are.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ToGray {
    /// DeviceRGB, CalRGB (drawn as DeviceRGB) or an sRGB profile.
    Rgb,
    /// DeviceCMYK, through its `/Decode` ranges.
    Cmyk([f64; 8]),
    /// `ICCBased`: the profile as stored, its component count (3 or 4) and
    /// the `/Decode` ranges.
    Icc(Vec<u8>, usize, [f64; 8]),
}

/// What [`run`] produced.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Outcome {
    Keep,
    /// JPEG data; `gray` when the image became DeviceGray, `deflated` when
    /// the JPEG is Flate-encoded too (`[/FlateDecode /DCTDecode]`, D134).
    Jpeg {
        w: usize,
        h: usize,
        gray: bool,
        deflated: bool,
        data: Vec<u8>,
    },
    G4(Vec<u8>),
    /// 8-bit DeviceGray samples, `w`×`h`, Flate-encoded.
    Flate {
        w: usize,
        h: usize,
        data: Vec<u8>,
    },
    /// A gray lookup table to put over DeviceGray; samples unchanged.
    Palette(Vec<u8>),
}

/// Re-encode a bilevel image (1-bit gray or an image mask) as CCITT G4,
/// sample for sample, when that is smaller.
fn bilevel_job(doc: &Document, s: &Stream, raw: &[u8]) -> Option<Job> {
    let d = &s.dict;
    match d.get(b"Filter") {
        None => {}
        Some(_) if matches!(single_filter(d), Some(b"FlateDecode" | b"Fl")) => {}
        Some(_) => return None,
    }
    let (w, h) = (
        int_of(doc, d.get(b"Width"))?,
        int_of(doc, d.get(b"Height"))?,
    );
    if w == 0 || h == 0 {
        return None;
    }
    let stride = w.checked_add(7)? / 8;
    let cap = usize::try_from(doc.limits().max_stream_decoded).unwrap_or(usize::MAX);
    if stride.checked_mul(h)? > cap {
        return None;
    }
    let data = doc.decoded(s).ok()?;
    Some(Job::Bilevel {
        w,
        h,
        keep_below: raw.len(),
        data,
    })
}

/// The work for one image stream, or `None` to keep it as it is.
pub(crate) fn prepare(
    doc: &Document,
    s: &Stream,
    raw: &[u8],
    place: Placement,
    opts: &ImageOptions,
) -> Option<Job> {
    let d = &s.dict;
    let truthy = |k: &[u8]| matches!(d.get(k), Some(Object::Bool(true)));
    if matches!(d.get(b"Mask"), Some(Object::Array(_))) || d.get(b"F").is_some() {
        return None;
    }
    let bpc = int_of(doc, d.get(b"BitsPerComponent"));
    let cs = d.get(b"ColorSpace");
    if truthy(b"ImageMask") || (bpc == Some(1) && components(doc, cs) == Some(1)) {
        return bilevel_job(doc, s, raw);
    }
    if let Some(sm) = d.get(b"SMask")
        && let Ok(Object::Stream(sm)) = doc.resolve(sm)
        && sm.dict.get(b"Matte").is_some()
    {
        return None; // /Matte needs the mask and image at the same size
    }
    let ix = indexed(doc, cs);
    let comps = match &ix {
        Some(ix) => ix.comps,
        None => components(doc, cs)?,
    };
    // Grayscale (D134): every colour image this module can read becomes
    // DeviceGray, whatever its size. It reads more than D23's lossy pass:
    // no filter, general filters ahead of the codec, 1-, 2-, 4- and 16-bit
    // direct samples, and /Decode arrays that change nothing.
    let gray = opts.grayscale && comps > 1;
    let bpc = bpc?;
    let decode = d
        .get(b"Decode")
        .filter(|o| !(gray && identity_decode(doc, o, ix.is_some(), comps, bpc)));
    // A /Decode array maps samples linearly, so it survives averaging and
    // re-encoding of direct CMYK samples (Adobe inverted CMYK JPEGs carry
    // one). Elsewhere it is kept out of scope.
    if decode.is_some() && (comps != 4 || ix.is_some()) {
        return None;
    }
    match &ix {
        Some(_) if matches!(bpc, 1 | 2 | 4 | 8) => {}
        None if bpc == 8 => {}
        None if gray && matches!(bpc, 1 | 2 | 4 | 16) => {}
        _ => return None,
    }
    let (w, h) = (
        int_of(doc, d.get(b"Width"))?,
        int_of(doc, d.get(b"Height"))?,
    );
    if w == 0 || h == 0 {
        return None;
    }
    let samples = w.checked_mul(h)?.checked_mul(comps)?;
    let cap = usize::try_from(doc.limits().max_stream_decoded).unwrap_or(usize::MAX);
    if samples > cap {
        return None;
    }
    let chain = filter_chain(doc, d)?;
    let last = chain.last().copied();
    let is_jpeg = matches!(last, Some(b"DCTDecode" | b"DCT"));
    let only_flate = chain.len() == 1 && matches!(last, Some(b"FlateDecode" | b"Fl"));
    let readable = if gray {
        let ahead = chain.len().saturating_sub(usize::from(is_jpeg));
        chain
            .get(..ahead)
            .is_some_and(|c| c.iter().all(|f| general_filter(f)))
    } else {
        chain.len() == 1 && (is_jpeg || only_flate)
    };
    if !readable || (is_jpeg && ix.is_some()) {
        return None;
    }

    // Target size from the largest drawn size.
    let (mut tw, mut th) = (w, h);
    if let Some(dpi) = opts.max_dpi.filter(|&v| v > 0) {
        let need_w = place.w / 72.0 * f64::from(dpi);
        let need_h = place.h / 72.0 * f64::from(dpi);
        let scale = (need_w / w as f64).max(need_h / h as f64);
        if scale.is_finite() && scale * RESAMPLE_ABOVE < 1.0 {
            tw = ((w as f64 * scale).round() as usize).clamp(1, w);
            th = ((h as f64 * scale).round() as usize).clamp(1, h);
        }
    }
    let resized = (tw, th) != (w, h);
    // A gray image that isn't smaller still replaces the colour one, through
    // the fallbacks in `run` (D134).
    let keep_below = if gray || resized || !is_jpeg {
        raw.len() as f64
    } else {
        raw.len() as f64 * (1.0 - MIN_JPEG_SAVING)
    };
    let mut px = Pixels {
        w,
        h,
        comps,
        bpc,
        tw,
        th,
        quality: opts.quality.clamp(1, 100),
        keep_below,
        lossless: false,
        palette: false,
    };
    // How direct samples become gray, and an Indexed image's gray table.
    let (to_gray, gray_lookup) = match (gray, &ix) {
        (false, _) => (None, None),
        (true, None) => (Some(to_gray_of(doc, cs?, d, comps)?), None),
        (true, Some(_)) => (None, Some(gray_palette(doc, cs?)?)),
    };
    if is_jpeg {
        if dct_parms(doc, d, chain.len()) {
            return None; // ColorTransform overrides
        }
        let jpeg = if chain.len() == 1 {
            raw.to_vec()
        } else {
            // The general filters ahead of the JPEG.
            let k = chain.len().checked_sub(1)?;
            let mut ahead = Dict::new();
            let list = |key: &[u8], short: &[u8]| match d.get(key).or_else(|| d.get(short)) {
                Some(Object::Array(a)) => a.get(..k.min(a.len())).unwrap_or_default().to_vec(),
                _ => Vec::new(),
            };
            ahead.insert(Name::from("Filter"), Object::Array(list(b"Filter", b"F")));
            ahead.insert(
                Name::from("DecodeParms"),
                Object::Array(list(b"DecodeParms", b"DP")),
            );
            doc.decode_bytes(raw, &ahead, 0).ok()?
        };
        if gray {
            // Re-encoding above the source's own quality only grows it.
            if let Some(q) = jpeg_quality(&jpeg) {
                px.quality = px.quality.min(q);
            }
        }
        return Some(Job::Jpeg(px, to_gray, jpeg));
    }
    // Line art and flat colour compress to under MIN_FLATE_RATIO of their
    // packed samples. Flate data is its own measure; other data (grayscale
    // only) is deflated to see.
    let per_pixel = if ix.is_some() { 1 } else { comps };
    let packed =
        (w.checked_mul(per_pixel)?.checked_mul(bpc)?.checked_add(7)? / 8).checked_mul(h)?;
    let mut decoded = None;
    let compressed = if only_flate {
        raw.len()
    } else {
        let data = doc.decoded(s).ok()?;
        let n = crate::flate::deflate_zlib(&data).len();
        decoded = Some(data);
        n
    };
    let line_art = (compressed as f64) < MIN_FLATE_RATIO * packed as f64;
    if line_art && !gray {
        return None;
    }
    if line_art && let Some(table) = gray_lookup {
        // Only the palette changes; no samples need decoding.
        return Some(Job::Palette(table));
    }
    let data = match decoded {
        Some(data) => data,
        None => doc.decoded(s).ok()?,
    };
    match (ix, gray_lookup) {
        (Some(_), Some(table)) => {
            // A photo-like palette image: gray JPEG when smaller, else the
            // gray palette.
            px.comps = 1;
            px.palette = true;
            Some(Job::Raw(px, Some(table), None, data))
        }
        (Some(ix), None) => Some(Job::Raw(px, Some(ix.lookup), None, data)),
        (None, _) => {
            let data = if bpc == 8 {
                if data.len() < samples {
                    return None;
                }
                let mut data = data;
                data.truncate(samples);
                data
            } else {
                px.bpc = 8;
                unpack(&data, w, h, comps, bpc)?
            };
            if line_art {
                // Gray line art keeps its size and stays lossless.
                px.lossless = true;
                px.keep_below = f64::INFINITY;
                (px.tw, px.th) = (w, h);
            }
            Some(Job::Raw(px, None, to_gray, data))
        }
    }
}

/// An image's filter names in order (empty without a filter), or `None`
/// when `/Filter` isn't a name or an array of names.
fn filter_chain<'a>(doc: &'a Document, d: &'a Dict) -> Option<Vec<&'a [u8]>> {
    match d.get(b"Filter").map(|o| doc.resolve(o)) {
        None => Some(Vec::new()),
        Some(Ok(Object::Name(n))) => Some(vec![n.as_bytes()]),
        Some(Ok(Object::Array(a))) => a
            .iter()
            .map(|f| doc.resolve(f).ok().and_then(Object::as_name))
            .collect(),
        _ => None,
    }
}

/// Filters `Document::decoded` undoes that aren't image codecs.
fn general_filter(f: &[u8]) -> bool {
    matches!(
        f,
        b"FlateDecode"
            | b"Fl"
            | b"LZWDecode"
            | b"LZW"
            | b"ASCII85Decode"
            | b"A85"
            | b"ASCIIHexDecode"
            | b"AHx"
            | b"RunLengthDecode"
            | b"RL"
    )
}

/// Whether the `DCTDecode` at the end of an `n`-filter chain has decode
/// parameters (a `/ColorTransform` that re-encoding wouldn't carry).
fn dct_parms(doc: &Document, d: &Dict, n: usize) -> bool {
    let Some(p) = d.get(b"DecodeParms").or_else(|| d.get(b"DP")) else {
        return false;
    };
    match doc.resolve(p) {
        Ok(Object::Null) => false,
        Ok(Object::Array(a)) if n > 1 => n
            .checked_sub(1)
            .and_then(|k| a.get(k))
            .is_some_and(|e| !matches!(doc.resolve(e), Ok(Object::Null))),
        _ => true,
    }
}

/// Whether a `/Decode` array maps every sample to itself (D134): `[0 1]`
/// per component, or `[0 2^bpc−1]` for Indexed.
fn identity_decode(doc: &Document, o: &Object, indexed: bool, comps: usize, bpc: usize) -> bool {
    let Ok(Object::Array(a)) = doc.resolve(o) else {
        return false;
    };
    let n = if indexed { 1 } else { comps };
    let hi = if indexed {
        u32::try_from(bpc)
            .ok()
            .and_then(|b| 1u32.checked_shl(b))
            .map_or(f64::NAN, |v| f64::from(v) - 1.0)
    } else {
        1.0
    };
    let value = |e: &Object| doc.resolve(e).ok().and_then(num);
    n.checked_mul(2) == Some(a.len())
        && a.as_chunks::<2>()
            .0
            .iter()
            .all(|[lo, up]| value(lo) == Some(0.0) && value(up) == Some(hi))
}

/// Unpack 1-, 2-, 4- or 16-bit direct samples (rows byte-aligned) to 8
/// bits: lower depths scaled to 0–255 exactly, 16-bit samples by their high
/// byte (D134).
fn unpack(data: &[u8], w: usize, h: usize, comps: usize, bpc: usize) -> Option<Vec<u8>> {
    let per_row = w.checked_mul(comps)?;
    let stride = per_row.checked_mul(bpc)?.checked_add(7)? / 8;
    if stride == 0 || data.len() < stride.checked_mul(h)? {
        return None;
    }
    let mut out = Vec::with_capacity(per_row.checked_mul(h)?);
    let (mask, factor): (u8, u8) = match bpc {
        1 => (1, 255),
        2 => (3, 85),
        4 => (15, 17),
        16 => (0, 0),
        _ => return None,
    };
    for row in data.chunks_exact(stride).take(h) {
        if bpc == 16 {
            out.extend(row.as_chunks::<2>().0.iter().take(per_row).map(|p| p[0]));
            continue;
        }
        for i in 0..per_row {
            let bit = i.checked_mul(bpc)?;
            let byte = *row.get(bit / 8)?;
            let shift = 8usize.checked_sub(bpc)?.checked_sub(bit % 8)?;
            let v = (byte >> shift) & mask;
            out.push(v.checked_mul(factor)?);
        }
    }
    Some(out)
}

/// The IJG quality a JPEG's luminance quantization table (table 0)
/// matches, from its sum against the ITU T.81 Annex K table's, scaled as
/// libjpeg scales quality (D134). `None` without a readable table.
pub(crate) fn jpeg_quality(raw: &[u8]) -> Option<u8> {
    // Table K.1 (natural order; only the sum is used).
    const LUMA: [u16; 64] = [
        16, 11, 10, 16, 24, 40, 51, 61, 12, 12, 14, 19, 26, 58, 60, 55, 14, 13, 16, 24, 40, 57, 69,
        56, 14, 17, 22, 29, 51, 87, 80, 62, 18, 22, 37, 56, 68, 109, 103, 77, 24, 35, 55, 64, 81,
        104, 113, 92, 49, 64, 78, 87, 103, 121, 120, 101, 72, 92, 95, 98, 112, 100, 103, 99,
    ];
    let mut i = 2usize;
    while let (Some(&0xFF), Some(&m)) = (raw.get(i), raw.get(i.checked_add(1)?)) {
        if m == 0xFF {
            i = i.checked_add(1)?;
            continue;
        }
        if m == 0xDA {
            break; // start of scan: the tables come before it
        }
        let len = usize::from(*raw.get(i.checked_add(2)?)?) << 8
            | usize::from(*raw.get(i.checked_add(3)?)?);
        if m == 0xDB {
            let seg = raw.get(i.checked_add(4)?..i.checked_add(2)?.checked_add(len)?)?;
            let mut at = 0usize;
            while let Some(&pt) = seg.get(at) {
                let wide = pt >> 4 == 1;
                let n = if wide { 128 } else { 64 };
                let table = seg.get(at.checked_add(1)?..at.checked_add(1)?.checked_add(n)?)?;
                if pt & 15 == 0 {
                    let sum: u32 = if wide {
                        table
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .map(|&p| u32::from(u16::from_be_bytes(p)))
                            .sum()
                    } else {
                        table.iter().map(|&v| u32::from(v)).sum()
                    };
                    let std: u32 = LUMA.iter().map(|&v| u32::from(v)).sum();
                    let scale = f64::from(sum) * 100.0 / f64::from(std);
                    let q = if scale <= 100.0 {
                        (200.0 - scale) / 2.0
                    } else {
                        5000.0 / scale
                    };
                    return Some(q.round().clamp(1.0, 100.0) as u8);
                }
                at = at.checked_add(1)?.checked_add(n)?;
            }
        }
        i = i.checked_add(2)?.checked_add(len)?;
    }
    None
}

/// The renderer's colour space for an image's `/ColorSpace` (D134).
fn render_space(doc: &Document, cs: &Object) -> crate::render::colour::ColourSpace {
    crate::render::colour::ColourSpace::resolve(doc, cs, None)
}

/// How a direct 3- or 4-component image becomes gray, or `None` when that
/// isn't known. `/Decode` (allowed only on 4 components, see [`prepare`])
/// is applied by the conversion.
fn to_gray_of(doc: &Document, cs: &Object, d: &Dict, comps: usize) -> Option<ToGray> {
    use crate::render::colour::ColourSpace;
    let mut decode = [0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0];
    if let Some(o) = d.get(b"Decode") {
        let Object::Array(a) = doc.resolve(o).ok()? else {
            return None;
        };
        if a.len() != comps.checked_mul(2)? {
            return None;
        }
        for (slot, v) in decode.iter_mut().zip(a.iter()) {
            *slot = num(doc.resolve(v).ok()?)?;
        }
    }
    match (render_space(doc, cs), comps) {
        (ColourSpace::Rgb, 3) => Some(ToGray::Rgb),
        (ColourSpace::Cmyk, 4) => Some(ToGray::Cmyk(decode)),
        (ColourSpace::Icc { .. }, 3 | 4) => {
            // The profile as stored; the job parses it again where it runs.
            let Object::Array(a) = doc.resolve(cs).ok()? else {
                return None;
            };
            let Object::Stream(s) = doc.resolve(a.get(1)?).ok()? else {
                return None;
            };
            Some(ToGray::Icc(doc.decoded(s).ok()?, comps, decode))
        }
        _ => None,
    }
}

/// An `/Indexed` space's lookup table as gray levels, one byte per entry:
/// each entry's colour as the renderer draws it, then its luminance.
fn gray_palette(doc: &Document, cs: &Object) -> Option<Vec<u8>> {
    use crate::render::colour::ColourSpace;
    let space = render_space(doc, cs);
    let ColourSpace::Indexed { hival, .. } = &space else {
        return None;
    };
    (0..=*hival)
        .map(|i| {
            let c = space.to_device(&[i as f64])?.to_srgb();
            Some(luma(c))
        })
        .collect()
}

/// sRGB (0–1) to a gray level: 0.3 R + 0.59 G + 0.11 B, rounded.
fn luma([r, g, b]: [f64; 3]) -> u8 {
    let y = (0.3 * r + 0.59 * g + 0.11 * b) * 255.0 + 0.5;
    if y.is_finite() {
        y.clamp(0.0, 255.0) as u8
    } else {
        0
    }
}

/// Entries in [`to_gray`]'s colour cache (a power of two).
const GRAY_CACHE: usize = 4096;

/// Convert `comps`-channel 8-bit samples to gray levels (D134).
fn to_gray(px: &[u8], comps: usize, how: &ToGray) -> Option<Vec<u8>> {
    use crate::render::colour::ColourSpace;
    use std::sync::Arc;
    let (space, decode) = match how {
        ToGray::Rgb => {
            if comps != 3 {
                return None;
            }
            let unit = |v: u8| f64::from(v) / 255.0;
            return Some(
                px.as_chunks::<3>()
                    .0
                    .iter()
                    .map(|&[r, g, b]| luma([unit(r), unit(g), unit(b)]))
                    .collect(),
            );
        }
        ToGray::Cmyk(decode) => (ColourSpace::Cmyk, decode),
        ToGray::Icc(profile, n, decode) => {
            let alt = ColourSpace::by_components(*n);
            // As the renderer resolves it: a profile that can't be read, or
            // has another component count, falls back to the device space,
            // and sRGB is drawn as it is.
            let space = match crate::render::icc::Profile::parse(profile)
                .filter(|p| p.components() == *n)
            {
                Some(p) if !p.is_srgb() => ColourSpace::Icc {
                    profile: Arc::new(p),
                    alt: Box::new(alt),
                },
                _ => alt,
            };
            (space, decode)
        }
    };
    if comps != space.components() || !matches!(comps, 3 | 4) {
        return None;
    }
    // Photos repeat colours nearby and flat areas repeat exactly: a
    // direct-mapped cache keyed by the sample bytes (`u64::MAX` marks an
    // empty slot and can't be a key of at most 4 bytes).
    let mut cache = vec![(u64::MAX, 0u8); GRAY_CACHE];
    let mut out = Vec::with_capacity(px.len().checked_div(comps).unwrap_or(0));
    let mut c = [0.0f64; 4];
    for p in px.chunks_exact(comps) {
        let key = p.iter().fold(0u64, |k, v| (k << 8) | u64::from(*v));
        let slot = (key.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 52) as usize;
        if let Some(&(k, g)) = cache.get(slot)
            && k == key
        {
            out.push(g);
            continue;
        }
        for ((o, v), [d0, d1]) in c.iter_mut().zip(p).zip(decode.as_chunks::<2>().0) {
            *o = d0 + f64::from(*v) * (d1 - d0) / 255.0;
        }
        let g = space
            .to_device(c.get(..comps).unwrap_or_default())
            .map_or(0, |d| luma(d.to_srgb()));
        if let Some(e) = cache.get_mut(slot) {
            *e = (key, g);
        }
        out.push(g);
    }
    Some(out)
}

/// Do one job. Pure: needs no document, so it can run on any thread or in
/// any Web Worker with the same result.
pub(crate) fn run(job: &Job) -> Outcome {
    run_inner(job)
        .filter(|o| *o != Outcome::Keep)
        .unwrap_or_else(|| match job {
            // A gray palette image always has its gray palette to fall
            // back on (D134).
            Job::Raw(p, Some(table), ..) if p.palette => Outcome::Palette(table.clone()),
            _ => Outcome::Keep,
        })
}

fn run_inner(job: &Job) -> Option<Outcome> {
    let (p, pixels, to) = match job {
        Job::Bilevel {
            w,
            h,
            keep_below,
            data,
        } => {
            let g4 = crate::ccitt::encode_g4(data, *w, *h)?;
            return (g4.len() < *keep_below).then_some(Outcome::G4(g4));
        }
        Job::Palette(table) => return Some(Outcome::Palette(table.clone())),
        // Gray (D134) decodes as the renderer does, which also reads YCCK
        // and subsampled CMYK; the colour pass keeps the stored samples.
        Job::Jpeg(p, Some(to), raw) => match crate::render::image::jpeg(raw, 1)? {
            (w, h, n, px, None) if (w, h, n) == (p.w, p.h, p.comps) => (p, px, Some(to)),
            _ => return None,
        },
        Job::Jpeg(p, None, raw) => (p, decode_jpeg(raw, p.w, p.h, p.comps)?, None),
        Job::Raw(p, Some(lookup), _, data) => {
            let ix = Indexed {
                base: Object::Null,
                comps: p.comps,
                lookup: lookup.clone(),
            };
            (p, expand_indexed(data, p.w, p.h, p.bpc, &ix)?, None)
        }
        Job::Raw(p, None, to, data) => (p, data.clone(), to.as_ref()),
    };
    let (pixels, comps) = match to {
        Some(how) => (to_gray(&pixels, p.comps, how)?, 1),
        None => (pixels, p.comps),
    };
    let gray = to.is_some() || p.palette;
    let flate = |pixels: &[u8]| Outcome::Flate {
        w: p.tw,
        h: p.th,
        data: crate::flate::deflate_zlib(pixels),
    };
    if p.lossless {
        let out = flate(&pixels);
        return Some(match &out {
            Outcome::Flate { data, .. } if (data.len() as f64) < p.keep_below => out,
            _ => Outcome::Keep,
        });
    }
    let pixels = if (p.tw, p.th) != (p.w, p.h) {
        downsample(&pixels, p.w, p.h, comps, p.tw, p.th)
    } else {
        pixels
    };
    let jpeg = Outcome::Jpeg {
        w: p.tw,
        h: p.th,
        gray,
        deflated: false,
        data: encode_jpeg(&pixels, p.tw, p.th, comps, p.quality)?,
    };
    let size = |o: &Outcome| match o {
        Outcome::Jpeg { data, .. } | Outcome::Flate { data, .. } => data.len(),
        _ => usize::MAX,
    };
    if (size(&jpeg) as f64) < p.keep_below {
        return Some(jpeg);
    }
    if to.is_some() {
        // Gray was asked for: the smallest of the gray JPEG, that JPEG
        // deflated (nearly blank scans are often stored so) and gray Flate,
        // even when none beats the colour original (D134).
        let Outcome::Jpeg { data, .. } = &jpeg else {
            return None;
        };
        let wrapped = Outcome::Jpeg {
            w: p.tw,
            h: p.th,
            gray,
            deflated: true,
            data: crate::flate::deflate_zlib(data),
        };
        let best = if size(&wrapped) < size(&jpeg) {
            wrapped
        } else {
            jpeg
        };
        // Deflating a whole photo costs more than its JPEG and almost never
        // wins: a sample of rows decides whether to try.
        if flate_may_beat(&pixels, p.tw, size(&best)) {
            let z = flate(&pixels);
            if size(&z) < size(&best) {
                return Some(z);
            }
        }
        return Some(best);
    }
    Some(Outcome::Keep)
}

/// Whether gray samples (`row` bytes per row) might deflate to under
/// `limit` bytes: small images always might; larger ones are judged by
/// bands of rows spread over the image (an eighth of it), with a margin
/// for the estimate.
fn flate_may_beat(pixels: &[u8], row: usize, limit: usize) -> bool {
    const BAND: usize = 16;
    const EVERY: usize = 8;
    if pixels.len() < 256 * 1024 || row == 0 {
        return true;
    }
    let band_len = row.saturating_mul(BAND);
    let mut sample = Vec::with_capacity((pixels.len() / EVERY).saturating_add(band_len));
    for band in pixels.chunks(band_len).step_by(EVERY) {
        sample.extend_from_slice(band);
    }
    let est = crate::flate::deflate_zlib(&sample).len() as f64 * pixels.len() as f64
        / sample.len().max(1) as f64;
    est < limit as f64 * 1.5
}

/// The new dictionary (without `/Length`) and data for an outcome, or
/// `None` to keep the stream as it is.
pub(crate) fn finish(doc: &Document, s: &Stream, out: Outcome) -> Option<(Dict, Vec<u8>)> {
    let d = &s.dict;
    match out {
        Outcome::Keep => None,
        Outcome::G4(g4) => {
            let (w, h) = (
                int_of(doc, d.get(b"Width"))?,
                int_of(doc, d.get(b"Height"))?,
            );
            let mut nd = d.clone();
            nd.remove(b"DP");
            nd.insert(
                Name::from("Filter"),
                Object::Name(Name::from("CCITTFaxDecode")),
            );
            let mut parms = Dict::new();
            parms.insert(Name::from("K"), Object::Integer(-1));
            parms.insert(Name::from("Columns"), int(w));
            parms.insert(Name::from("Rows"), int(h));
            nd.insert(Name::from("DecodeParms"), Object::Dict(parms));
            Some((nd, g4))
        }
        Outcome::Jpeg {
            w,
            h,
            gray,
            deflated,
            data,
        } => {
            let mut nd = d.clone();
            nd.remove(b"DecodeParms");
            nd.remove(b"DP");
            let dct = Object::Name(Name::from("DCTDecode"));
            nd.insert(
                Name::from("Filter"),
                if deflated {
                    Object::Array(vec![Object::Name(Name::from("FlateDecode")), dct])
                } else {
                    dct
                },
            );
            nd.insert(Name::from("Width"), int(w));
            nd.insert(Name::from("Height"), int(h));
            if gray {
                set_gray(&mut nd);
            } else if let Some(ix) = indexed(doc, d.get(b"ColorSpace")) {
                nd.insert(Name::from("ColorSpace"), ix.base);
                nd.insert(Name::from("BitsPerComponent"), int(8));
            }
            Some((nd, data))
        }
        Outcome::Flate { w, h, data } => {
            let mut nd = d.clone();
            nd.remove(b"DecodeParms");
            nd.remove(b"DP");
            nd.insert(
                Name::from("Filter"),
                Object::Name(Name::from("FlateDecode")),
            );
            nd.insert(Name::from("Width"), int(w));
            nd.insert(Name::from("Height"), int(h));
            set_gray(&mut nd);
            Some((nd, data))
        }
        Outcome::Palette(table) => {
            let hival = table.len().checked_sub(1)?;
            let mut nd = d.clone();
            nd.insert(
                Name::from("ColorSpace"),
                Object::Array(vec![
                    Object::Name(Name::from("Indexed")),
                    Object::Name(Name::from("DeviceGray")),
                    int(hival),
                    Object::String(crate::object::PdfString {
                        bytes: table,
                        hex: true,
                    }),
                ]),
            );
            Some((nd, doc.raw(s).ok()?.to_vec()))
        }
    }
}

/// Mark a rewritten image as 8-bit DeviceGray; its samples already went
/// through any `/Decode` (D134).
fn set_gray(nd: &mut Dict) {
    nd.insert(
        Name::from("ColorSpace"),
        Object::Name(Name::from("DeviceGray")),
    );
    nd.insert(Name::from("BitsPerComponent"), int(8));
    nd.remove(b"Decode");
}

/// Recompress one image stream. Returns the new dictionary (without
/// `/Length`) and the new data, or `None` to keep the stream as it is.
pub(crate) fn recompress(
    doc: &Document,
    s: &Stream,
    raw: &[u8],
    place: Placement,
    opts: &ImageOptions,
) -> Option<(Dict, Vec<u8>)> {
    let job = prepare(doc, s, raw, place, opts)?;
    finish(doc, s, run(&job))
}

// Wire format for jobs and outcomes crossing into a worker: a tag byte,
// little-endian u32 sizes, then the data. Malformed input decodes to None.

const JOB_TAG: [u8; 3] = *b"QJ2";

fn put(out: &mut Vec<u8>, n: usize) {
    out.extend_from_slice(&u32::try_from(n).unwrap_or(u32::MAX).to_le_bytes());
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (a, b) = (self.0.get(..n)?, self.0.get(n..)?);
        self.0 = b;
        Some(a)
    }
    fn byte(&mut self) -> Option<u8> {
        self.take(1)?.first().copied()
    }
    fn size(&mut self) -> Option<usize> {
        let b: [u8; 4] = self.take(4)?.try_into().ok()?;
        usize::try_from(u32::from_le_bytes(b)).ok()
    }
    fn bytes(&mut self) -> Option<Vec<u8>> {
        let n = self.size()?;
        Some(self.take(n)?.to_vec())
    }
}

impl Job {
    /// Serialize for another thread or worker ([`Job::decode`]).
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut out = JOB_TAG.to_vec();
        let pix = |out: &mut Vec<u8>, p: &Pixels| {
            for n in [p.w, p.h, p.comps, p.bpc, p.tw, p.th] {
                put(out, n);
            }
            out.push(p.quality);
            out.extend_from_slice(&p.keep_below.to_le_bytes());
            out.push(u8::from(p.lossless) | u8::from(p.palette) << 1);
        };
        let blob = |out: &mut Vec<u8>, b: &[u8]| {
            put(out, b.len());
            out.extend_from_slice(b);
        };
        let gray = |out: &mut Vec<u8>, g: &Option<ToGray>| {
            let ranges = |out: &mut Vec<u8>, d: &[f64; 8]| {
                for v in d {
                    out.extend_from_slice(&v.to_le_bytes());
                }
            };
            match g {
                None => out.push(0),
                Some(ToGray::Rgb) => out.push(1),
                Some(ToGray::Cmyk(d)) => {
                    out.push(2);
                    ranges(out, d);
                }
                Some(ToGray::Icc(profile, n, d)) => {
                    out.push(3);
                    put(out, *n);
                    ranges(out, d);
                    blob(out, profile);
                }
            }
        };
        match self {
            Job::Jpeg(p, to, raw) => {
                out.push(0);
                pix(&mut out, p);
                gray(&mut out, to);
                blob(&mut out, raw);
            }
            Job::Raw(p, lookup, to, data) => {
                out.push(1);
                pix(&mut out, p);
                out.push(u8::from(lookup.is_some()));
                blob(&mut out, lookup.as_deref().unwrap_or_default());
                gray(&mut out, to);
                blob(&mut out, data);
            }
            Job::Palette(table) => {
                out.push(3);
                blob(&mut out, table);
            }
            Job::Bilevel {
                w,
                h,
                keep_below,
                data,
            } => {
                out.push(2);
                for n in [*w, *h, *keep_below] {
                    put(&mut out, n);
                }
                blob(&mut out, data);
            }
        }
        out
    }

    pub(crate) fn decode(bytes: &[u8]) -> Option<Job> {
        let mut r = Reader(bytes);
        if r.take(3)? != JOB_TAG {
            return None;
        }
        let kind = r.byte()?;
        let pix = |r: &mut Reader<'_>| -> Option<Pixels> {
            let (w, h, comps, bpc, tw, th) = (
                r.size()?,
                r.size()?,
                r.size()?,
                r.size()?,
                r.size()?,
                r.size()?,
            );
            let quality = r.byte()?;
            let keep_below = f64::from_le_bytes(r.take(8)?.try_into().ok()?);
            let flags = r.byte()?;
            if flags > 3 {
                return None;
            }
            Some(Pixels {
                w,
                h,
                comps,
                bpc,
                tw,
                th,
                quality,
                keep_below,
                lossless: flags & 1 != 0,
                palette: flags & 2 != 0,
            })
        };
        let gray = |r: &mut Reader<'_>| -> Option<Option<ToGray>> {
            let ranges = |r: &mut Reader<'_>| -> Option<[f64; 8]> {
                let mut d = [0.0; 8];
                for v in &mut d {
                    *v = f64::from_le_bytes(r.take(8)?.try_into().ok()?);
                }
                Some(d)
            };
            Some(match r.byte()? {
                0 => None,
                1 => Some(ToGray::Rgb),
                2 => Some(ToGray::Cmyk(ranges(r)?)),
                3 => {
                    let n = r.size()?;
                    let d = ranges(r)?;
                    Some(ToGray::Icc(r.bytes()?, n, d))
                }
                _ => return None,
            })
        };
        let job = match kind {
            0 => {
                let p = pix(&mut r)?;
                let to = gray(&mut r)?;
                Job::Jpeg(p, to, r.bytes()?)
            }
            1 => {
                let p = pix(&mut r)?;
                let has = match r.byte()? {
                    0 => false,
                    1 => true,
                    _ => return None,
                };
                let lookup = r.bytes()?;
                let to = gray(&mut r)?;
                Job::Raw(p, has.then_some(lookup), to, r.bytes()?)
            }
            3 => {
                let table = r.bytes()?;
                if table.is_empty() || table.len() > 256 {
                    return None;
                }
                Job::Palette(table)
            }
            2 => Job::Bilevel {
                w: r.size()?,
                h: r.size()?,
                keep_below: r.size()?,
                data: r.bytes()?,
            },
            _ => return None,
        };
        r.0.is_empty().then_some(job)
    }
}

impl Outcome {
    /// Serialize for the trip back from a worker ([`Outcome::decode`]).
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            Outcome::Keep => out.push(0),
            Outcome::Jpeg {
                w,
                h,
                gray,
                deflated,
                data,
            } => {
                out.push(1);
                put(&mut out, *w);
                put(&mut out, *h);
                out.push(u8::from(*gray) | u8::from(*deflated) << 1);
                out.extend_from_slice(data);
            }
            Outcome::G4(data) => {
                out.push(2);
                out.extend_from_slice(data);
            }
            Outcome::Flate { w, h, data } => {
                out.push(3);
                put(&mut out, *w);
                put(&mut out, *h);
                out.extend_from_slice(data);
            }
            Outcome::Palette(table) => {
                out.push(4);
                out.extend_from_slice(table);
            }
        }
        out
    }

    pub(crate) fn decode(bytes: &[u8]) -> Option<Outcome> {
        let mut r = Reader(bytes);
        Some(match r.byte()? {
            0 if r.0.is_empty() => Outcome::Keep,
            1 => {
                let (w, h) = (r.size()?, r.size()?);
                let flags = r.byte()?;
                if flags > 3 {
                    return None;
                }
                Outcome::Jpeg {
                    w,
                    h,
                    gray: flags & 1 != 0,
                    deflated: flags & 2 != 0,
                    data: r.0.to_vec(),
                }
            }
            2 => Outcome::G4(r.0.to_vec()),
            3 => {
                let (w, h) = (r.size()?, r.size()?);
                Outcome::Flate {
                    w,
                    h,
                    data: r.0.to_vec(),
                }
            }
            4 if !r.0.is_empty() && r.0.len() <= 256 => Outcome::Palette(r.0.to_vec()),
            _ => return None,
        })
    }
}

/// One image's lossy work for [`Document::image_jobs`]: the image's id and
/// the job, encoded for another thread or Web Worker (#54).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageJob {
    pub id: ObjId,
    pub data: Vec<u8>,
}

/// Run one job from [`Document::image_jobs`]. Pure and deterministic, so
/// a pool of threads or workers gives exactly the single-threaded result.
/// The output goes back to [`Document::save_with_images`]; malformed input
/// yields "keep the image".
pub fn run_image_job(job: &[u8]) -> Vec<u8> {
    Job::decode(job).map_or(Outcome::Keep, |j| run(&j)).encode()
}

impl Document {
    /// The lossy image work a save with `images: Some(opts)` would do, as
    /// independent jobs (#54). Run each with [`run_image_job`], on any
    /// thread or worker, then pass the results to
    /// [`Document::save_with_images`]. Empty when there is nothing to do,
    /// and for repaired files whose save rebuilds the page tree (those are
    /// saved single-threaded).
    pub fn image_jobs(&self, opts: &ImageOptions) -> Vec<ImageJob> {
        if let Ok(tree) = self.page_tree()
            && (tree.recovered || tree.placeholders > 0)
        {
            return Vec::new();
        }
        let places: Vec<(ObjId, Placement)> = placements(self).into_iter().collect();
        // In object order, through the crate's shared sort (D99); the key
        // is exact in an f64.
        let keys: Vec<f64> = places
            .iter()
            .map(|(id, _)| f64::from(id.num) * 65_536.0 + f64::from(id.generation))
            .collect();
        let mut slots: Vec<Option<(ObjId, Placement)>> = places.into_iter().map(Some).collect();
        crate::sortkey::order_of(&keys)
            .into_iter()
            .filter_map(|i| slots.get_mut(i).and_then(Option::take))
            .filter_map(|(id, place)| {
                let Ok(Object::Stream(s)) = self.get(id) else {
                    return None;
                };
                let raw = self.raw(s).ok()?;
                let job = prepare(self, s, raw, place, opts)?;
                Some(ImageJob {
                    id,
                    data: job.encode(),
                })
            })
            .collect()
    }

    /// Save as [`Document::save`] would with `opts.images` set, using the
    /// outcomes of [`Document::image_jobs`] (`id` → [`run_image_job`]
    /// output) instead of recompressing here. Images without an outcome are
    /// kept. Repaired files, for which `image_jobs` is empty, recompress
    /// here as usual.
    pub fn save_with_images(
        &self,
        opts: &crate::SaveOptions,
        results: &HashMap<ObjId, Vec<u8>>,
    ) -> crate::Result<Vec<u8>> {
        let mut out = Vec::new();
        self.save_to_with_images(opts, &mut out, results)?;
        Ok(out)
    }

    /// [`Document::save_with_images`] into a sink, as [`Document::save_to`].
    pub fn save_to_with_images(
        &self,
        opts: &crate::SaveOptions,
        sink: &mut dyn crate::Sink,
        results: &HashMap<ObjId, Vec<u8>>,
    ) -> crate::Result<u64> {
        let repaired = self
            .page_tree()
            .is_ok_and(|t| t.recovered || t.placeholders > 0);
        self.save_to_with(opts, sink, (!repaired).then_some(results))
    }
}

fn int(n: usize) -> Object {
    Object::Integer(i64::try_from(n).unwrap_or(i64::MAX))
}

/// Sampling factors (`H << 4 | V`) of each component in a JPEG's frame
/// header.
pub(crate) fn jpeg_sampling(raw: &[u8]) -> Option<Vec<u8>> {
    let mut i = 2usize;
    while let (Some(&0xFF), Some(&m)) = (raw.get(i), raw.get(i.saturating_add(1))) {
        if m == 0xFF {
            i = i.saturating_add(1);
            continue;
        }
        let len = usize::from(*raw.get(i.checked_add(2)?)?) << 8
            | usize::from(*raw.get(i.checked_add(3)?)?);
        if matches!(m, 0xC0..=0xCF) && !matches!(m, 0xC4 | 0xC8 | 0xCC) {
            let n = usize::from(*raw.get(i.checked_add(9)?)?);
            return (0..n)
                .map(|k| {
                    raw.get(i.checked_add(11)?.checked_add(k.checked_mul(3)?)?)
                        .copied()
                })
                .collect();
        }
        i = i.checked_add(2)?.checked_add(len)?;
    }
    None
}

pub(crate) fn decode_jpeg(raw: &[u8], w: usize, h: usize, comps: usize) -> Option<Vec<u8>> {
    use zune_core::colorspace::ColorSpace;
    use zune_core::options::DecoderOptions;
    use zune_jpeg::JpegDecoder;
    let out = match comps {
        1 => ColorSpace::Luma,
        3 => ColorSpace::RGB,
        4 => ColorSpace::CMYK,
        _ => return None,
    };
    let opts = DecoderOptions::default()
        .jpeg_set_out_colorspace(out)
        .set_max_width(w.max(1))
        .set_max_height(h.max(1));
    // The decoder cannot upsample subsampled CMYK (it asserts); only
    // accept four components that share one sampling factor.
    if comps == 4 {
        let s = jpeg_sampling(raw)?;
        if s.len() != 4 || s.iter().any(|f| Some(f) != s.first()) {
            return None;
        }
    }
    let mut dec = JpegDecoder::new_with_options(std::io::Cursor::new(raw), opts);
    dec.decode_headers().ok()?;
    // Gray, YCbCr/RGB, or CMYK stored as is (no Adobe colour transform).
    // CMYK comes back as the stored samples, which PDF readers take as is
    // too; YCCK is not decoded.
    match dec.input_colorspace()? {
        ColorSpace::Luma if comps == 1 => {}
        ColorSpace::YCbCr | ColorSpace::RGB if comps == 3 => {}
        ColorSpace::CMYK if comps == 4 => {}
        _ => return None,
    }
    let info = dec.info()?;
    if usize::from(info.width) != w || usize::from(info.height) != h {
        return None;
    }
    let px = dec.decode().ok()?;
    (px.len() == w.checked_mul(h)?.checked_mul(comps)?).then_some(px)
}

pub(crate) fn encode_jpeg(
    px: &[u8],
    w: usize,
    h: usize,
    comps: usize,
    quality: u8,
) -> Option<Vec<u8>> {
    let (w16, h16) = (u16::try_from(w).ok()?, u16::try_from(h).ok()?);
    if !matches!(comps, 1 | 3 | 4) || px.len() < w.checked_mul(h)?.checked_mul(comps)? {
        return None;
    }
    let mut out = Vec::new();
    let mut enc = jpeg_encoder::Encoder::new(&mut out, quality);
    match comps {
        1 => enc.encode_image(JpegSamples::<1>(px, w16, h16)),
        3 => enc.encode_image(JpegSamples::<3>(px, w16, h16)),
        _ => {
            enc.set_sampling_factor(jpeg_encoder::SamplingFactor::R_4_4_4);
            enc.encode_image(JpegSamples::<4>(px, w16, h16))
        }
    }
    .ok()?;
    Some(out)
}

/// `N`-component samples (gray, RGB or CMYK) for `jpeg_encoder`, width and
/// height. `Encoder::encode` matches on a runtime colour type and so
/// compiles the encoder for all nine of the crate's image types; these
/// three are all Quire uses. The colour type is a constant per `N`, which
/// the encoder's loops rely on for speed (a single type with a runtime
/// count was 14% slower). Output is the same as `encode` with `Luma`,
/// `Rgb` or `Cmyk`, except that CMYK is stored as given: the crate's own
/// CMYK image stores 255 − v with an Adobe marker (transform 0), and PDF
/// readers take stored CMYK samples as is.
struct JpegSamples<'a, const N: usize>(&'a [u8], u16, u16);

impl<const N: usize> jpeg_encoder::ImageBuffer for JpegSamples<'_, N> {
    fn get_jpeg_color_type(&self) -> jpeg_encoder::JpegColorType {
        match N {
            1 => jpeg_encoder::JpegColorType::Luma,
            3 => jpeg_encoder::JpegColorType::Ycbcr,
            _ => jpeg_encoder::JpegColorType::Cmyk,
        }
    }

    fn width(&self) -> u16 {
        self.1
    }

    fn height(&self) -> u16 {
        self.2
    }

    fn fill_buffers(&self, y: u16, buffers: &mut [Vec<u8>; 4]) {
        let row = usize::from(self.1).saturating_mul(N);
        let start = usize::from(y).saturating_mul(row);
        let line = self
            .0
            .get(start..start.saturating_add(row))
            .unwrap_or_default();
        let [b0, b1, b2, b3] = buffers;
        match N {
            1 => b0.extend_from_slice(line),
            3 => {
                // 16 pixels at a time into local arrays, which the compiler
                // vectorises, as the crate's own RGB image does.
                let (groups, rest) = line.as_chunks::<48>();
                for group in groups {
                    let (mut ys, mut cbs, mut crs) = ([0u8; 16], [0u8; 16], [0u8; 16]);
                    for (i, &[r, g, b]) in group.as_chunks::<3>().0.iter().enumerate() {
                        let (l, cb, cr) = jpeg_encoder::rgb_to_ycbcr(r, g, b);
                        if let (Some(a), Some(c), Some(d)) =
                            (ys.get_mut(i), cbs.get_mut(i), crs.get_mut(i))
                        {
                            (*a, *c, *d) = (l, cb, cr);
                        }
                    }
                    b0.extend_from_slice(&ys);
                    b1.extend_from_slice(&cbs);
                    b2.extend_from_slice(&crs);
                }
                for &[r, g, b] in rest.as_chunks::<3>().0 {
                    let (l, cb, cr) = jpeg_encoder::rgb_to_ycbcr(r, g, b);
                    b0.push(l);
                    b1.push(cb);
                    b2.push(cr);
                }
            }
            _ => {
                for &[c, m, y, k] in line.as_chunks::<4>().0 {
                    b0.push(c);
                    b1.push(m);
                    b2.push(y);
                    b3.push(k);
                }
            }
        }
    }
}

/// Area-average (box filter) downsampling from `w×h` to `tw×th`, exact for
/// fractional ratios: each output pixel averages the source area it covers.
fn downsample(px: &[u8], w: usize, h: usize, c: usize, tw: usize, th: usize) -> Vec<u8> {
    // Horizontal pass into f32 rows, then vertical pass.
    let spans = |from: usize, to: usize| -> Vec<Vec<(usize, f32)>> {
        let ratio = from as f64 / to as f64;
        (0..to)
            .map(|o| {
                let x0 = o as f64 * ratio;
                let x1 = (x0 + ratio).min(from as f64);
                let mut v = Vec::new();
                let mut x = x0.floor() as usize;
                while (x as f64) < x1 && x < from {
                    let lo = x0.max(x as f64);
                    let hi = x1.min(x as f64 + 1.0);
                    if hi > lo {
                        v.push((x, ((hi - lo) / ratio) as f32));
                    }
                    x = x.saturating_add(1);
                }
                v
            })
            .collect()
    };
    let xs = spans(w, tw);
    let ys = spans(h, th);
    let row_len = tw.saturating_mul(c);
    let src_len = w.saturating_mul(c).max(1);
    let mut rows: Vec<f32> = vec![0.0; row_len.saturating_mul(h)];
    for (src, dst) in px
        .chunks_exact(src_len)
        .zip(rows.chunks_exact_mut(row_len.max(1)))
    {
        for (span, out_px) in xs.iter().zip(dst.chunks_exact_mut(c.max(1))) {
            for (k, d) in out_px.iter_mut().enumerate() {
                let mut acc = 0.0f32;
                for &(x, wt) in span {
                    let i = x.wrapping_mul(c).wrapping_add(k);
                    acc += f32::from(src.get(i).copied().unwrap_or(0)) * wt;
                }
                *d = acc;
            }
        }
    }
    let mut out = vec![0u8; row_len.saturating_mul(th)];
    for (span, dst) in ys.iter().zip(out.chunks_exact_mut(row_len.max(1))) {
        for (i, d) in dst.iter_mut().enumerate() {
            let mut acc = 0.0f32;
            for &(y, wt) in span {
                let at = y.wrapping_mul(row_len).wrapping_add(i);
                acc += rows.get(at).copied().unwrap_or(0.0) * wt;
            }
            *d = acc.round().clamp(0.0, 255.0) as u8;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixels() -> Pixels {
        Pixels {
            w: 4,
            h: 2,
            comps: 1,
            bpc: 8,
            tw: 2,
            th: 1,
            quality: 70,
            keep_below: 1e9,
            lossless: false,
            palette: false,
        }
    }

    #[test]
    fn jobs_round_trip_their_wire_format() {
        let px = [0u8, 100, 200, 255, 50, 150, 0, 255].to_vec();
        let jobs = [
            Job::Raw(pixels(), None, None, px.clone()),
            Job::Raw(
                pixels(),
                Some(vec![0, 255]),
                None,
                vec![0b1010_0000, 0b0101_0000],
            ),
            Job::Jpeg(pixels(), None, vec![0xFF, 0xD8, 0xFF, 0xD9]),
            Job::Bilevel {
                w: 8,
                h: 1,
                keep_below: 100,
                data: vec![0xF0],
            },
        ];
        for job in &jobs {
            let bytes = job.encode();
            assert_eq!(Job::decode(&bytes).as_ref(), Some(job));
            // Truncated or padded input is rejected, never misread.
            assert_eq!(
                Job::decode(bytes.get(..bytes.len() - 1).unwrap_or_default()),
                None
            );
            let mut long = bytes.clone();
            long.push(0);
            assert_eq!(Job::decode(&long), None);
        }
        for out in [
            Outcome::Keep,
            Outcome::G4(vec![1, 2, 3]),
            Outcome::Jpeg {
                w: 3,
                h: 4,
                gray: false,
                deflated: false,
                data: vec![9; 10],
            },
        ] {
            assert_eq!(Outcome::decode(&out.encode()), Some(out));
        }
        assert_eq!(Outcome::decode(&[7]), None);
    }

    #[test]
    fn running_a_job_is_deterministic_and_safe_on_garbage() {
        let job = Job::Raw(
            pixels(),
            None,
            None,
            [0u8, 100, 200, 255, 50, 150, 0, 255].to_vec(),
        );
        let a = run_image_job(&job.encode());
        assert_eq!(a, run_image_job(&job.encode()));
        assert!(matches!(
            Outcome::decode(&a),
            Some(Outcome::Jpeg { w: 2, h: 1, .. })
        ));
        // A job whose output would not be smaller keeps the image.
        let mut p = pixels();
        p.keep_below = 1.0;
        assert_eq!(run(&Job::Raw(p, None, None, vec![0; 8])), Outcome::Keep);
        // Malformed bytes keep the image instead of failing.
        assert_eq!(run_image_job(b"not a job"), Outcome::Keep.encode());
        assert_eq!(run_image_job(&[]), Outcome::Keep.encode());
    }

    #[test]
    fn gray_jobs_round_trip_their_wire_format() {
        let ranges = [1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0];
        let mut p = pixels();
        p.lossless = true;
        let mut q = pixels();
        q.palette = true;
        let jobs = [
            Job::Jpeg(pixels(), Some(ToGray::Rgb), vec![0xFF, 0xD8, 0xFF, 0xD9]),
            Job::Raw(p, None, Some(ToGray::Cmyk(ranges)), vec![1, 2, 3, 4]),
            Job::Raw(q, Some(vec![0, 77, 255]), None, vec![0b0110_0000]),
            Job::Raw(
                pixels(),
                None,
                Some(ToGray::Icc(vec![9; 7], 3, ranges)),
                vec![],
            ),
            Job::Palette(vec![0, 128, 255]),
        ];
        for job in &jobs {
            let bytes = job.encode();
            assert_eq!(Job::decode(&bytes).as_ref(), Some(job));
            assert_eq!(
                Job::decode(bytes.get(..bytes.len() - 1).unwrap_or_default()),
                None
            );
        }
        // A palette of no entries or more than 256 is never read.
        assert_eq!(Job::decode(&Job::Palette(vec![]).encode()), None);
        assert_eq!(Job::decode(&Job::Palette(vec![0; 257]).encode()), None);
        for out in [
            Outcome::Jpeg {
                w: 3,
                h: 4,
                gray: true,
                deflated: true,
                data: vec![9; 10],
            },
            Outcome::Flate {
                w: 2,
                h: 1,
                data: vec![1, 2],
            },
            Outcome::Palette(vec![0, 255]),
        ] {
            assert_eq!(Outcome::decode(&out.encode()), Some(out));
        }
        assert_eq!(Outcome::decode(&[4]), None);
        assert_eq!(Outcome::decode(&[1, 1, 0, 0, 0, 1, 0, 0, 0, 4]), None);
    }

    #[test]
    fn colours_become_their_luminance() {
        // RGB: 0.3 R + 0.59 G + 0.11 B, rounded.
        let rgb = [255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255, 0, 0, 0];
        assert_eq!(
            to_gray(&rgb, 3, &ToGray::Rgb).unwrap(),
            vec![77, 150, 28, 255, 0]
        );
        // CMYK through the renderer's conversion: no ink is white; black ink
        // alone is a dark gray (pdf.js's fitted polynomial, D71), not 0. An
        // inverting /Decode swaps them.
        let cmyk = [0, 0, 0, 0, 0, 0, 0, 255];
        let plain = [0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0];
        let g = to_gray(&cmyk, 4, &ToGray::Cmyk(plain)).unwrap();
        assert_eq!(g[0], 255);
        assert!((30..60).contains(&g[1]), "{g:?}");
        let inverted = [1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0];
        let g = to_gray(&[255, 255, 255, 255], 4, &ToGray::Cmyk(inverted)).unwrap();
        assert_eq!(g, vec![255]);
        // Wrong component counts are refused, not misread.
        assert_eq!(to_gray(&rgb, 4, &ToGray::Rgb), None);
        assert_eq!(to_gray(&cmyk, 3, &ToGray::Cmyk(plain)), None);
    }

    #[test]
    fn icc_images_become_gray_through_their_profile() {
        use crate::render::icc::tests::{gamma, profile, xyz};
        // Linear (gamma 1) RGB primaries: a stored 50% gray is linear 0.5,
        // which is sRGB 0.735, so it turns lighter than the samples say.
        let linear = profile(
            b"RGB ",
            b"XYZ ",
            &[
                (b"rXYZ", xyz([0.4361, 0.2225, 0.0139])),
                (b"gXYZ", xyz([0.3851, 0.7169, 0.0971])),
                (b"bXYZ", xyz([0.1431, 0.0606, 0.7141])),
                (b"rTRC", gamma(1.0)),
                (b"gTRC", gamma(1.0)),
                (b"bTRC", gamma(1.0)),
            ],
        );
        let plain = [0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0];
        let g = to_gray(&[128, 128, 128], 3, &ToGray::Icc(linear.clone(), 3, plain)).unwrap();
        assert!((185..=190).contains(&g[0]), "{g:?}");
        // A profile that can't be read falls back to the device space, as
        // the renderer does; so does one with the wrong component count.
        let g = to_gray(&[128, 128, 128], 3, &ToGray::Icc(vec![1, 2, 3], 3, plain)).unwrap();
        assert_eq!(g, vec![128]);
        let g = to_gray(&[0, 0, 0, 0], 4, &ToGray::Icc(linear, 4, plain)).unwrap();
        assert_eq!(g, vec![255]);
    }

    #[test]
    fn gray_palette_jobs_fall_back_to_the_palette() {
        // A JPEG that can't beat the samples (keep_below 1 byte) or can't be
        // made leaves the gray palette, never the colour image.
        let mut p = pixels();
        p.palette = true;
        p.keep_below = 1.0;
        p.bpc = 8;
        let table = vec![0, 128, 255];
        let job = Job::Raw(p, Some(table.clone()), None, vec![0, 1, 2, 1, 0, 1, 2, 1]);
        assert_eq!(run(&job), Outcome::Palette(table.clone()));
        let bad = Job::Raw(p, Some(table.clone()), None, vec![0]);
        assert_eq!(run(&bad), Outcome::Palette(table.clone()));
        assert_eq!(run(&Job::Palette(table.clone())), Outcome::Palette(table));
    }

    #[test]
    fn jpeg_quality_is_estimated_from_the_luma_table() {
        // jpeg_encoder scales the Annex K tables as libjpeg does.
        let px = vec![128u8; 16 * 16 * 3];
        for q in [20u8, 40, 50, 60, 75, 90] {
            let j = encode_jpeg(&px, 16, 16, 3, q).unwrap();
            let got = jpeg_quality(&j).unwrap();
            assert!(got.abs_diff(q) <= 2, "quality {q} read as {got}");
        }
        assert_eq!(jpeg_quality(&[0xFF, 0xD8, 0xFF, 0xD9]), None);
        assert_eq!(jpeg_quality(b"not a jpeg"), None);
    }

    #[test]
    fn low_depth_samples_unpack_to_8_bits() {
        // 1 bit: 0 → 0, 1 → 255; 2 bits ×85; 4 bits ×17; rows byte-aligned.
        assert_eq!(
            unpack(&[0b1010_0000], 3, 1, 1, 1).unwrap(),
            vec![255, 0, 255]
        );
        assert_eq!(
            unpack(&[0b0001_1011], 2, 1, 2, 2).unwrap(),
            vec![0, 85, 170, 255]
        );
        assert_eq!(
            unpack(&[0xF0, 0x80, 0x00], 1, 1, 3, 4).unwrap(),
            vec![255, 0, 136]
        );
        assert_eq!(
            unpack(&[0x12, 0x34, 0xAB, 0xCD], 1, 1, 2, 16).unwrap(),
            vec![0x12, 0xAB]
        );
        // Two rows of 3 one-bit samples: one byte each.
        assert_eq!(
            unpack(&[0x80, 0x20], 3, 2, 1, 1).unwrap(),
            vec![255, 0, 0, 0, 0, 255]
        );
        assert_eq!(unpack(&[0x80], 3, 2, 1, 1), None);
        assert_eq!(unpack(&[0x80], 1, 1, 1, 3), None);
    }

    #[test]
    fn identity_decodes_are_recognised() {
        let doc = Document::empty(crate::OpenOptions::default());
        let arr = |v: &[f64]| Object::Array(v.iter().map(|x| Object::Real(*x)).collect());
        assert!(identity_decode(
            &doc,
            &arr(&[0.0, 1.0, 0.0, 1.0, 0.0, 1.0]),
            false,
            3,
            8
        ));
        assert!(identity_decode(&doc, &arr(&[0.0, 255.0]), true, 3, 8));
        assert!(identity_decode(&doc, &arr(&[0.0, 15.0]), true, 3, 4));
        assert!(!identity_decode(
            &doc,
            &arr(&[1.0, 0.0, 0.0, 1.0, 0.0, 1.0]),
            false,
            3,
            8
        ));
        assert!(!identity_decode(&doc, &arr(&[0.0, 1.0]), true, 3, 8));
        assert!(!identity_decode(
            &doc,
            &arr(&[0.0, 1.0, 0.0, 1.0]),
            false,
            3,
            8
        ));
    }

    #[test]
    fn gray_flate_is_tried_only_where_a_sample_says_it_may_win() {
        // Small images are always tried.
        assert!(flate_may_beat(&[7; 1000], 10, 1));
        // A flat 1024 x 1024 image deflates to almost nothing.
        assert!(flate_may_beat(&vec![200; 1 << 20], 1024, 10_000));
        // Noise doesn't deflate: not worth trying against a 100 KB JPEG.
        let mut x = 1u32;
        let noise: Vec<u8> = (0..1 << 20)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x as u8
            })
            .collect();
        assert!(!flate_may_beat(&noise, 1024, 100_000));
        assert!(flate_may_beat(&noise, 1024, 2_000_000));
    }

    #[test]
    fn gray_line_art_is_flate_at_its_size() {
        let mut p = pixels();
        p.comps = 3;
        p.lossless = true;
        (p.tw, p.th) = (p.w, p.h);
        let red = [255u8, 0, 0].repeat(8);
        let Outcome::Flate { data: z, .. } = run(&Job::Raw(p, None, Some(ToGray::Rgb), red)) else {
            panic!("not flate");
        };
        assert_eq!(crate::flate::inflate_capped(&z, 1 << 20).0, vec![77; 8]);
    }

    #[test]
    fn jpeg_encoding_matches_the_crates_encode() {
        // The one-type encoder gives exactly the bytes `Encoder::encode`
        // did: gray, RGB, and CMYK passed as 255 − v (the old way).
        use jpeg_encoder::{ColorType, Encoder, SamplingFactor};
        let mut seed = 0x2545_F491u32;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed >> 24) as u8
        };
        for (w, h) in [(1, 1), (7, 3), (16, 16), (33, 9), (100, 37)] {
            for quality in [40, 75, 92] {
                for (comps, ct) in [
                    (1, ColorType::Luma),
                    (3, ColorType::Rgb),
                    (4, ColorType::Cmyk),
                ] {
                    let px: Vec<u8> = (0..w * h * comps).map(|_| next()).collect();
                    let mut want = Vec::new();
                    let mut enc = Encoder::new(&mut want, quality);
                    let data: Vec<u8> = if comps == 4 {
                        enc.set_sampling_factor(SamplingFactor::R_4_4_4);
                        px.iter().map(|v| !v).collect()
                    } else {
                        px.clone()
                    };
                    enc.encode(&data, w as u16, h as u16, ct).unwrap();
                    assert_eq!(
                        encode_jpeg(&px, w, h, comps, quality).unwrap(),
                        want,
                        "{comps} components, {w}×{h}, quality {quality}"
                    );
                }
            }
        }
        // Too little data, or an unsupported component count: none.
        assert_eq!(encode_jpeg(&[0; 5], 2, 3, 1, 90), None);
        assert_eq!(encode_jpeg(&[0; 8], 2, 2, 2, 90), None);
    }

    #[test]
    fn downsample_averages_areas() {
        // 4x2 gray -> 2x1: each output averages a 2x2 block.
        let px = [0u8, 100, 200, 255, 50, 150, 0, 255];
        assert_eq!(downsample(&px, 4, 2, 1, 2, 1), vec![75, 178]);
        // Fractional: 3 -> 2 pixels; weights 1, .5 | .5, 1 (over 1.5).
        assert_eq!(downsample(&[0, 90, 180], 3, 1, 1, 2, 1), vec![30, 150]);
        // RGB keeps channels apart.
        assert_eq!(
            downsample(&[10, 20, 30, 30, 40, 50], 2, 1, 3, 1, 1),
            vec![20, 30, 40]
        );
    }

    #[test]
    fn matrices_concatenate_like_pdf() {
        // Scale 2 then translate (10, 0): point (1,0) -> (12, 0).
        let m = concat(
            &[2.0, 0.0, 0.0, 2.0, 0.0, 0.0],
            &[1.0, 0.0, 0.0, 1.0, 10.0, 0.0],
        );
        assert_eq!(m, [2.0, 0.0, 0.0, 2.0, 10.0, 0.0]);
    }

    #[test]
    fn jpeg_roundtrip_gray_and_rgb() {
        let gray: Vec<u8> = (0..64 * 48).map(|i| (i % 64 * 4) as u8).collect();
        let j = encode_jpeg(&gray, 64, 48, 1, 80).unwrap();
        assert_eq!(decode_jpeg(&j, 64, 48, 1).unwrap().len(), 64 * 48);
        let rgb: Vec<u8> = (0..32 * 16 * 3).map(|i| (i % 251) as u8).collect();
        let j = encode_jpeg(&rgb, 32, 16, 3, 80).unwrap();
        assert_eq!(decode_jpeg(&j, 32, 16, 3).unwrap().len(), 32 * 16 * 3);
        // Wrong declared size is refused.
        assert!(decode_jpeg(&j, 31, 16, 3).is_none());
    }

    #[test]
    fn skips_inline_images() {
        let src = b"q BI /W 2 /H 1 /BPC 8 /CS /G ID \x00EI\xff EI Q 1 0 0 1 0 0 cm";
        let mut lx = Lexer::new(src);
        let mut diag = Diagnostics::new(false, 0);
        while lx.next_token(&mut diag).unwrap() != Token::Keyword(b"BI") {}
        skip_inline_image(&mut lx);
        assert_eq!(lx.next_token(&mut diag).unwrap(), Token::Keyword(b"Q"));
    }
}
