//! Lossy image recompression for save (D23): downsample images drawn at more
//! than `max_dpi` and re-encode them as JPEG.
//!
//! Only images whose on-page size is known are touched: the page content
//! streams (and the form XObjects they draw) are walked with the current
//! transformation matrix to find the largest size each image is drawn at.
//! Images used any other way (soft masks, patterns, annotation appearances)
//! are left alone, as is anything this module cannot reproduce exactly
//! apart from the lossy step: 8-bit gray, RGB or CMYK images (device, Cal
//! or ICC-based colour spaces) and Indexed images over those, stored as
//! DCT, Flate or unfiltered data, which general filters may wrap, or as
//! JPEG 2000 where the document has a decoder, with no colour-key `/Mask`
//! or `/Matte` (D23, D36, D210, D270). Bilevel images (1-bit gray and image
//! masks) are re-encoded losslessly as CCITT G4 instead, never resampled.
//!
//! With [`ImageOptions::grayscale`], the colour images among those become
//! DeviceGray (D134): photos as gray JPEGs, line art and palettes
//! losslessly.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::document::Document;
use crate::error::Diagnostics;
use crate::lexer::{Lexer, Token};
use crate::object::{Dict, Name, ObjId, Object, Stream};
use crate::work;

/// Options for lossy image recompression ([`crate::SaveOptions::images`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageOptions {
    /// JPEG quality, 1–100 (with `min_ssim`, the highest it may pick).
    pub quality: u8,
    /// Downsample images drawn at more than this resolution (pixels per
    /// inch on the page). `None` keeps every image's pixel size.
    pub max_dpi: Option<u32>,
    /// Convert the RGB, CMYK and Indexed images this pass handles to
    /// DeviceGray (D134).
    pub grayscale: bool,
    /// Store gray and colour images that are really black and white
    /// (scanned text and line drawings) as 1-bit CCITT G4, at no more than
    /// this resolution (pixels per inch on the page) (D135). `None` leaves
    /// them to the rest of this pass.
    pub bilevel: Option<u32>,
    /// Pick each JPEG's quality by similarity (D136): the lowest quality
    /// from `min_quality` up to `quality` whose mean SSIM (8×8 blocks, on
    /// luma) against the image it encodes is at least this, in thousandths
    /// (955 means 0.955). `None` encodes every image at `quality`.
    pub min_ssim: Option<u16>,
    /// The lowest quality the `min_ssim` search may pick, 1–100 (capped at
    /// `quality`). Unused without `min_ssim`.
    pub min_quality: u8,
    /// Offer each colour image a palette (D137): its colours cut to at most
    /// 256 and written as `/Indexed` with Flate data, when that keeps a
    /// PSNR of at least this many tenths of a dB (400 means 40 dB), and is
    /// smaller than the JPEG or at most [`PALETTE_SLACK`] larger. Line art
    /// with 256 colours or fewer gets an exact palette when that is
    /// smaller. `None` makes no palettes.
    pub min_palette_psnr: Option<u16>,
}

impl Default for ImageOptions {
    fn default() -> Self {
        ImageOptions {
            quality: 75,
            max_dpi: Some(150),
            grayscale: false,
            bilevel: None,
            min_ssim: None,
            min_quality: 30,
            min_palette_psnr: None,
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
/// Images drawn at less than this resolution are never made 1-bit: too
/// few pixels per stroke for text to survive thresholding (D135).
const MIN_SCAN_DPI: f64 = 200.0;
/// A palette is preferred to a JPEG up to this fraction larger: it has no
/// JPEG artefacts around edges and text (D137).
pub const PALETTE_SLACK: f64 = 0.10;
/// Rows per band, and one band in how many, of the sample a tall image's
/// palette is first tried on (D137).
const PALETTE_BAND: usize = 16;
const PALETTE_EVERY: usize = 8;
/// A palette whose size, estimated from that sample, is over its limit by
/// more than this factor isn't made in full.
const PALETTE_SAMPLE_MARGIN: f64 = 1.25;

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
        if self.doc.spend(work::parsing(content.len())).is_err() {
            return;
        }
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
            Some(b"Form")
                if depth < MAX_FORM_DEPTH
                    && self.doc.spend(work::FORM).is_ok()
                    && self.active.insert(*id) =>
            {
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
#[inline(never)] // D195: out of line, cold on a first call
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
        // Each page has its own work limit. A walk that ran out saw only
        // part of where images are drawn, so no size is known: all are kept.
        doc.reset_work();
        doc.start_page(page.id);
        let content = w.contents(contents);
        let res = w.dict(page.dict.get(b"Resources")).cloned();
        w.walk(&content, res.as_ref(), IDENTITY, 0);
        if doc.check_work().is_err() {
            w.found.clear();
            break;
        }
    }
    doc.reset_work();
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
    /// Re-encode JPEG data (`DCTDecode`).
    Jpeg(Pixels, Vec<u8>),
    /// Re-encode decoded samples (`FlateDecode`): direct `comps`-channel
    /// samples, or packed `/Indexed` indices with their lookup table.
    Raw(Pixels, Option<Vec<u8>>, Vec<u8>),
    /// Convert an `/Indexed` lookup table of `comps`-component colours to
    /// gray; the indices stay as they are (D134).
    Palette { comps: usize, lookup: Vec<u8> },
    /// Re-encode decoded 1-bit samples as CCITT G4 when smaller than
    /// `keep_below` bytes.
    Bilevel {
        w: usize,
        h: usize,
        keep_below: usize,
        data: Vec<u8>,
    },
}

/// Geometry and targets shared by the JPEG jobs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Pixels {
    w: usize,
    h: usize,
    /// Output components (the base space's for Indexed).
    comps: usize,
    /// Bits per index; 8 for direct samples.
    bpc: usize,
    tw: usize,
    th: usize,
    quality: u8,
    /// With `ssim`, the search's lowest quality (`quality` is its highest).
    min_quality: u8,
    /// Mean SSIM target in thousandths, 0 for a fixed `quality` (D136).
    ssim: u16,
    /// The new data is kept only when smaller than this many bytes.
    keep_below: f64,
    /// Convert to one gray channel before resampling (D134).
    gray: bool,
    /// Line art, with `gray`: written as lossless gray Flate, never JPEG.
    lossless: bool,
    /// `/Decode` pairs applied by a gray or 1-bit conversion (identity when
    /// there are none; colour output keeps `/Decode` in the dictionary).
    decode: [f32; 8],
    /// A gray JPEG of a JPEG at its own size reuses the source's luminance
    /// table (natural order) where it is coarser than the one at the
    /// quality used, so its coefficients barely change (D134).
    table: Option<[u16; 64]>,
    /// Try 1-bit first (D135): written as CCITT G4 when the image is black
    /// and white.
    scan: Option<Scan>,
    /// Lowest PSNR of a palette in tenths of a dB, 0 for none (D137).
    psnr: u16,
    /// Colour line art (D23's guard) offered only an exact palette, never
    /// JPEG or resampling (D137).
    line_art: bool,
    /// With `gray`, a JPEG larger than `keep_below` bytes is encoded again
    /// at lower qualities, down to `min_quality`, until it fits (D147).
    budget: bool,
}

/// The 1-bit target of [`Pixels::scan`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Scan {
    w: usize,
    h: usize,
    /// The G4 data is kept only when smaller than this many bytes.
    keep_below: f64,
}

/// `/Decode` for four components that maps samples as they are.
const NO_DECODE: [f32; 8] = [0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0];

/// What [`run`] produced.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Outcome {
    Keep,
    /// A JPEG, gray (DeviceGray, 8-bit) when `gray`.
    Jpeg {
        w: usize,
        h: usize,
        gray: bool,
        data: Vec<u8>,
    },
    G4(Vec<u8>),
    /// 8-bit DeviceGray samples, zlib-compressed.
    Flate {
        w: usize,
        h: usize,
        data: Vec<u8>,
    },
    /// A gray lookup table for the image's `/Indexed` space; its data stays.
    Palette(Vec<u8>),
    /// A gray or colour image as 1-bit DeviceGray, CCITT G4 (D135), its
    /// 0 and 1 samples drawn as the `levels` grays.
    Scan {
        w: usize,
        h: usize,
        levels: [u8; 2],
        data: Vec<u8>,
    },
    /// `/Indexed` over the image's own (base) colour space, `bpc`-bit
    /// indices zlib-compressed (D137).
    Indexed {
        w: usize,
        h: usize,
        bpc: usize,
        lookup: Vec<u8>,
        data: Vec<u8>,
    },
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
    // /Matte needs the mask and image at the same size, and colours
    // premultiplied by it. A gray conversion of RGB keeps both: luma is
    // linear, so it commutes with the premultiplication, and the mask's
    // /Matte is converted with it ([`matte_plan`], D147).
    let matte = smask_matte(doc, d).is_some();
    if matte && !opts.grayscale {
        return None;
    }
    // JPEG 2000 is decoded here, where the document's decoder is (D147).
    if let Some(data) = behind_general_filters(doc, d, raw, |f| f == b"JPXDecode") {
        return jpx_job(doc, s, &data, place, opts, matte);
    }
    let ix = indexed(doc, cs);
    let comps = match &ix {
        Some(ix) => ix.comps,
        None => components(doc, cs)?,
    };
    let gray = opts.grayscale && comps > 1;
    // A /Decode that maps samples as they are counts as none. Any other
    // maps the indices of an Indexed image, which is left alone. On direct
    // samples it is linear, so it survives averaging and re-encoding and
    // stays in the dictionary (D36, D270); a gray conversion applies it
    // and drops it (D147).
    let map = d.get(b"Decode").filter(|o| match &ix {
        Some(_) => !index_identity(doc, o, bpc.unwrap_or(0)),
        None => decode_pairs(doc, o, comps) != Some(NO_DECODE),
    });
    if map.is_some() && ix.is_some() {
        return None;
    }
    if matte && !(gray && comps == 3 && ix.is_none() && map.is_none()) {
        return None;
    }
    let mut bilevel = opts.bilevel.filter(|&v| v > 0);
    let mut decode = NO_DECODE;
    if let Some(o) = map {
        match decode_pairs(doc, o, comps) {
            Some(v) => decode = v,
            // Malformed: only CMYK goes on, as stored, and not to gray.
            None if gray || comps != 4 => return None,
            None => bilevel = None,
        }
        if comps != 4 {
            bilevel = None; // the 1-bit test reads gray and RGB as stored
        }
    }
    let bpc = bpc?;
    match &ix {
        Some(_) if matches!(bpc, 1 | 2 | 4 | 8) => {}
        None if bpc == 8 => {}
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
    // JPEGs behind other filters or with `/DecodeParms` (D147, D270).
    let wrapped = match &ix {
        None => wrapped_jpeg(doc, d, raw, comps),
        _ => None,
    };
    // ...and samples stored unfiltered or behind other general filters
    // are read as Flate's are (D147 for gray, D210 for the colour and
    // 1-bit passes).
    let plain_flate = matches!(single_filter(d), Some(b"FlateDecode" | b"Fl"));
    let filter: &[u8] = match wrapped {
        Some(_) => b"DCTDecode",
        None => match single_filter(d) {
            Some(f) if general_filter(f) => b"FlateDecode",
            Some(f) => f,
            None if general_filters(doc, d) => b"FlateDecode",
            None => return None,
        },
    };
    let is_jpeg = matches!(filter, b"DCTDecode" | b"DCT");

    let (tw, th) = match matte {
        true => (w, h),
        false => target_size(w, h, place, opts),
    };
    let resized = (tw, th) != (w, h);
    // A wrapped JPEG is measured without its wrapping, which a lossless
    // save can take off: an ASCII one mustn't pay for another generation.
    let len = match &wrapped {
        Some(jpeg) if !gray => jpeg.len().min(raw.len()),
        _ => raw.len(),
    };
    let keep_below = if gray && is_jpeg {
        // Every converted image is written gray, so a document comes out
        // all gray (D134).
        f64::INFINITY
    } else {
        keep_below(len, is_jpeg && !resized)
    };
    let scan = bilevel
        .filter(|_| !matte)
        .and_then(|dpi| scan_target(w, h, place, dpi, len));
    let mut px = Pixels {
        bpc,
        decode,
        scan,
        ..pixels(opts, (w, h), (tw, th), comps, gray, keep_below)
    };
    if map.is_some() {
        // Not over a /Decode (D137).
        px.psnr = 0;
    }
    match filter {
        b"DCTDecode" | b"DCT" if ix.is_none() => {
            let jpeg = match wrapped {
                Some(jpeg) => jpeg,
                // ColorTransform overrides (see `wrapped_jpeg`)
                None if d.get(b"DecodeParms").is_some() || d.get(b"DP").is_some() => return None,
                None => raw.to_vec(),
            };
            // A gray copy is always written, so it shouldn't spend more
            // bits than the source did. At the source's size, each entry
            // of its table is the coarser of the source's and the standard
            // one at `quality`: where the source's is coarser, its
            // coefficients carry over almost unchanged. A resized copy is
            // kept only when smaller than that same-size one, as the
            // colour pass keeps a resize only when it pays.
            if gray {
                px.table = luma_table(&jpeg);
            }
            Some(Job::Jpeg(px, jpeg))
        }
        b"FlateDecode" | b"Fl" => {
            let data = doc.decoded(s).ok()?;
            // Indexed data is judged against its packed size.
            let unpacked = match &ix {
                Some(_) => (w.checked_mul(bpc)?.checked_add(7)? / 8).checked_mul(h)?,
                None => samples,
            };
            // Unfiltered, ASCII-wrapped or LZW samples: their stored size
            // says nothing about how well they compress, and lossless
            // compress would write them as Flate anyway. Judge them by
            // their Flate size, for line art and for what a new encoding
            // must beat (D210). Gray conversion keeps D147's rule.
            let stored = match gray || plain_flate {
                true => raw.len(),
                false => {
                    let len = crate::flate::deflate_zlib(&data).len();
                    px.keep_below = px.keep_below.min(len as f64);
                    if let Some(sc) = px.scan.as_mut() {
                        sc.keep_below = sc.keep_below.min(len as f64 * (1.0 - MIN_JPEG_SAVING));
                    }
                    len
                }
            };
            // Line art stays exact: kept, or with `gray` converted
            // losslessly at its own size. Unless it is sharper than
            // `max_dpi` by more than [`RESAMPLE_ABOVE`] (D216): then it is
            // resampled like any image, and what comes of the new pixels
            // has to beat what it replaces as usual.
            let flat = (stored as f64) < MIN_FLATE_RATIO * unpacked as f64;
            let line_art = flat && !resized;
            if flat && resized && !gray && px.psnr > 0 && ix.is_none() {
                // D227: resampled, but the exact palette at full size is
                // also tried, and the smaller kept ([`run`]).
                px.line_art = true;
            }
            if line_art && !gray {
                if px.psnr > 0 && ix.is_none() {
                    // An exact palette or 1-bit (D135, D137), at its size.
                    (px.tw, px.th, px.line_art) = (w, h, true);
                } else {
                    // Only 1-bit may replace it (D135).
                    px.scan?;
                    px.keep_below = 0.0;
                }
            }
            match ix {
                Some(ix) if line_art && gray => Some(Job::Palette {
                    comps,
                    lookup: ix.lookup,
                }),
                Some(ix) => Some(Job::Raw(px, Some(ix.lookup), data)),
                None => {
                    if data.len() < samples {
                        return None;
                    }
                    let mut data = data;
                    data.truncate(samples);
                    if line_art {
                        (px.tw, px.th, px.lossless) = (w, h, gray);
                    }
                    Some(Job::Raw(px, None, data))
                }
            }
        }
        _ => None,
    }
}

/// The `/Matte` of an image's soft mask, when it has one.
fn smask_matte(doc: &Document, d: &Dict) -> Option<Vec<f64>> {
    let Ok(Object::Stream(sm)) = doc.resolve(d.get(b"SMask")?) else {
        return None;
    };
    matte_of(doc, sm)
}

/// A soft mask's `/Matte` values (empty when it isn't an array of
/// numbers).
fn matte_of(doc: &Document, sm: &Stream) -> Option<Vec<f64>> {
    match doc.resolve(sm.dict.get(b"Matte")?).ok()? {
        Object::Array(a) => Some(a.iter().map(num).collect::<Option<_>>().unwrap_or_default()),
        _ => Some(Vec::new()),
    }
}

/// A recompressed image as the writer takes it: dictionary, data, and
/// whether whole objects are compared (see [`recompress`]).
pub(crate) type Recompressed = (Dict, Vec<u8>, bool);

/// Images whose soft mask has a `/Matte`, settled before the save writes
/// anything (D147): their gray outcomes, and their masks with the
/// `/Matte` turned gray too.
#[derive(Default)]
pub(crate) struct MattePlan {
    /// The outcome of each such image (`None` keeps it as it is).
    pub(crate) results: HashMap<ObjId, Option<Recompressed>>,
    /// Masks to write in place of the document's.
    pub(crate) smasks: HashMap<ObjId, Object>,
}

/// With `grayscale`, the placed RGB images whose soft mask has a
/// `/Matte` (D147). A mask's `/Matte` becomes the luma of the colour it
/// names when every image that uses it turns gray; otherwise those images
/// stay in colour, since one mask can't have both. `done` holds outcomes
/// from workers ([`Document::image_jobs`]); without it they are computed
/// here.
#[inline(never)] // D195: out of line, cold on a first call
pub(crate) fn matte_plan(
    doc: &Document,
    places: &HashMap<ObjId, Placement>,
    opts: &ImageOptions,
    done: Option<&HashMap<ObjId, Vec<u8>>>,
) -> MattePlan {
    let mut plan = MattePlan::default();
    if !opts.grayscale {
        return plan;
    }
    // Mask → its images, each with whether it turned gray.
    let mut users: BTreeMap<ObjId, Vec<(ObjId, bool)>> = BTreeMap::new();
    for (&id, place) in places {
        let Ok(Object::Stream(s)) = doc.get(id) else {
            continue;
        };
        let Some(Object::Ref(mask)) = s.dict.get(b"SMask") else {
            continue;
        };
        if smask_matte(doc, &s.dict).is_none() {
            continue;
        }
        let out = match done {
            Some(done) => done.get(&id).and_then(|out| {
                let out = Outcome::decode(out)?;
                let whole = out.checked_whole();
                finish(doc, s, out).map(|(d, b)| (d, b, whole))
            }),
            None => doc
                .raw(s)
                .ok()
                .and_then(|raw| recompress(doc, s, raw, *place, opts)),
        };
        users.entry(*mask).or_default().push((id, out.is_some()));
        plan.results.insert(id, out);
    }
    if users.is_empty() {
        return plan;
    }
    // Images the save doesn't convert may use the same masks: drawn by an
    // annotation, say, or not at all.
    for id in doc.object_ids() {
        if let Ok(Object::Stream(s)) = doc.get(id)
            && let Some(Object::Ref(mask)) = s.dict.get(b"SMask")
            && let Some(list) = users.get_mut(mask)
            && !list.iter().any(|(u, _)| *u == id)
        {
            list.push((id, false));
        }
    }
    for (mask, list) in users {
        let gray = list.iter().all(|(_, g)| *g);
        let new = match (gray, doc.get(mask)) {
            (true, Ok(Object::Stream(sm))) => matte_of(doc, sm).and_then(|m| {
                let [r, g, b]: [f64; 3] = m.as_slice().try_into().ok()?;
                let y = 0.299 * r + 0.587 * g + 0.114 * b;
                let mut sm = sm.clone();
                sm.dict.insert(
                    Name::from("Matte"),
                    Object::Array(vec![Object::Real((y * 1e4).round() / 1e4)]),
                );
                Some(Object::Stream(sm))
            }),
            _ => None,
        };
        match new {
            Some(o) => {
                plan.smasks.insert(mask, o);
            }
            None => {
                for (id, _) in list {
                    if let Some(r) = plan.results.get_mut(&id) {
                        *r = None;
                    }
                }
            }
        }
    }
    plan
}

/// The size to encode a `w×h` image drawn at `place` at: smaller only
/// when it is sharper than `max_dpi` by more than [`RESAMPLE_ABOVE`].
fn target_size(w: usize, h: usize, place: Placement, opts: &ImageOptions) -> (usize, usize) {
    if let Some(dpi) = opts.max_dpi.filter(|&v| v > 0) {
        let need_w = place.w / 72.0 * f64::from(dpi);
        let need_h = place.h / 72.0 * f64::from(dpi);
        let scale = (need_w / w as f64).max(need_h / h as f64);
        if scale.is_finite() && scale * RESAMPLE_ABOVE < 1.0 {
            return (
                ((w as f64 * scale).round() as usize).clamp(1, w),
                ((h as f64 * scale).round() as usize).clamp(1, h),
            );
        }
    }
    (w, h)
}

/// The JPEG data of a `comps`-component DCT image that the plain path
/// leaves alone (D147): behind general filters (`[/FlateDecode
/// /DCTDecode]`, ASCII85 and the like), or with `/DecodeParms`. A
/// `/ColorTransform` there overrides the JPEG's own markers in some
/// readers and not in others (the decoder here follows the markers), so
/// it is taken only where the two agree. `None` for the plain case (one
/// DCT filter, no parameters) and for anything else.
fn wrapped_jpeg(doc: &Document, d: &Dict, raw: &[u8], comps: usize) -> Option<Vec<u8>> {
    let (front, parms) = filter_chain(doc, d)?;
    if front.is_empty() && parms.is_empty() {
        return None;
    }
    let transform = match parms.get(front.len()).map(|o| doc.resolve(o)) {
        None | Some(Ok(Object::Null)) => None,
        Some(Ok(Object::Dict(p))) => match p.get(b"ColorTransform") {
            None => None,
            Some(o) => Some(doc.resolve(o).ok()?.as_integer()?),
        },
        Some(_) => return None,
    };
    let jpeg = behind_general_filters(doc, d, raw, |f| matches!(f, b"DCTDecode" | b"DCT"))?;
    match transform {
        Some(t) if comps > 1 && Some(t != 0) != jpeg_transformed(&jpeg) => None,
        _ => Some(jpeg),
    }
}

/// An image's filters ahead of the last one, and its `/DecodeParms` as a
/// list; `None` unless those filters are all general ([`general_filter`]).
fn filter_chain(doc: &Document, d: &Dict) -> Option<(Vec<Name>, Vec<Object>)> {
    let mut names: Vec<Name> = match doc.resolve(d.get(b"Filter")?).ok()? {
        Object::Name(n) => vec![n.clone()],
        Object::Array(a) => a
            .iter()
            .map(|o| o.as_name().map(Name::new))
            .collect::<Option<_>>()?,
        _ => return None,
    };
    names.pop()?;
    if !names.iter().all(|f| general_filter(f.as_bytes())) {
        return None;
    }
    let parms: Vec<Object> = match d.get(b"DecodeParms").or_else(|| d.get(b"DP")) {
        None => Vec::new(),
        Some(o) => match doc.resolve(o).ok()? {
            Object::Array(a) => a.clone(),
            o => vec![o.clone()],
        },
    };
    Some((names, parms))
}

/// The data for an image's last filter, when `last` accepts it and the
/// filters ahead of it are general: undone here, failing on damage.
fn behind_general_filters(
    doc: &Document,
    d: &Dict,
    raw: &[u8],
    last: impl Fn(&[u8]) -> bool,
) -> Option<Vec<u8>> {
    if !last(last_filter(doc, d)?) {
        return None;
    }
    let (front, parms) = filter_chain(doc, d)?;
    if front.is_empty() {
        return Some(raw.to_vec());
    }
    let mut pd = Dict::new();
    let k = front.len().min(parms.len());
    pd.insert(
        Name::from("Filter"),
        Object::Array(front.into_iter().map(Object::Name).collect()),
    );
    pd.insert(
        Name::from("DecodeParms"),
        Object::Array(parms.get(..k)?.to_vec()),
    );
    doc.decode_bytes_whole(raw, &pd).ok()
}

/// The name of an image's last filter: the one that says what its data is.
fn last_filter<'a>(doc: &'a Document, d: &'a Dict) -> Option<&'a [u8]> {
    match doc.resolve(d.get(b"Filter")?).ok()? {
        Object::Array(a) => a.last()?.as_name(),
        o => o.as_name(),
    }
}

/// The size a new encoding must stay under to replace `len` bytes: by
/// [`MIN_JPEG_SAVING`] when it would be `another` lossy generation at the
/// same size.
fn keep_below(len: usize, another: bool) -> f64 {
    match another {
        true => len as f64 * (1.0 - MIN_JPEG_SAVING),
        false => len as f64,
    }
}

/// The targets of a JPEG job, for 8-bit samples of `w×h` encoded at
/// `tw×th`: no `/Decode`, table or 1-bit target.
fn pixels(
    opts: &ImageOptions,
    (w, h): (usize, usize),
    (tw, th): (usize, usize),
    comps: usize,
    gray: bool,
    keep_below: f64,
) -> Pixels {
    let quality = opts.quality.clamp(1, 100);
    Pixels {
        w,
        h,
        comps,
        bpc: 8,
        tw,
        th,
        quality,
        min_quality: opts.min_quality.clamp(1, quality),
        ssim: opts.min_ssim.map_or(0, |v| v.clamp(1, 1000)),
        keep_below,
        gray,
        lossless: false,
        decode: NO_DECODE,
        table: None,
        scan: None,
        // Not with grayscale: D134 has its own lossless choice.
        psnr: match opts.min_palette_psnr {
            Some(v) if !opts.grayscale => v.max(1),
            _ => 0,
        },
        line_art: false,
        budget: false,
    }
}

/// A filter that only packs bytes, which [`Document::decoded`] undoes.
fn general_filter(f: &[u8]) -> bool {
    matches!(
        f,
        b"FlateDecode"
            | b"Fl"
            | b"ASCII85Decode"
            | b"A85"
            | b"ASCIIHexDecode"
            | b"AHx"
            | b"LZWDecode"
            | b"LZW"
            | b"RunLengthDecode"
            | b"RL"
    )
}

/// No `/Filter`, or only general filters.
fn general_filters(doc: &Document, d: &Dict) -> bool {
    match d.get(b"Filter").map(|o| doc.resolve(o)) {
        None | Some(Ok(Object::Null)) => true,
        Some(Ok(Object::Name(n))) => general_filter(n.as_bytes()),
        Some(Ok(Object::Array(a))) => a.iter().all(|f| f.as_name().is_some_and(general_filter)),
        Some(_) => false,
    }
}

/// Whether the JPEG's colour components are stored transformed (YCbCr or
/// YCCK) as its markers say, the way the decoder here reads them.
fn jpeg_transformed(raw: &[u8]) -> Option<bool> {
    use zune_core::colorspace::ColorSpace;
    let mut dec = zune_jpeg::JpegDecoder::new(std::io::Cursor::new(raw));
    dec.decode_headers().ok()?;
    match dec.input_colorspace()? {
        ColorSpace::YCbCr | ColorSpace::YCCK => Some(true),
        ColorSpace::RGB | ColorSpace::CMYK => Some(false),
        _ => None,
    }
}

/// A JPEG 2000 image decoded with the document's codecs (D147, D270) as
/// work on its samples. With `grayscale`, a colour one is written as the
/// smaller of a gray JPEG and lossless gray Flate, as a Flate source is
/// (D134); an `/Indexed` space keeps its indices: the smaller of a gray
/// JPEG and the JPEG 2000 data under a gray palette. Otherwise it is
/// written as a JPEG (or palette or 1-bit) in the dictionary's space, which
/// must fit the data. Left as they are: alpha in the data that is the
/// image's soft mask (`/SMaskInData`), and spaces D134 leaves (Lab,
/// Separation, DeviceN).
fn jpx_job(
    doc: &Document,
    s: &Stream,
    raw: &[u8],
    place: Placement,
    opts: &ImageOptions,
    matte: bool,
) -> Option<Job> {
    use crate::codecs::JpxOptions;
    let d = &s.dict;
    let codecs = doc.codecs();
    if !codecs.has_jpx() || matches!(d.get(b"ImageMask"), Some(Object::Bool(true))) {
        return None;
    }
    let given = d.get(b"ColorSpace");
    let ix = indexed(doc, given);
    let given_n = match given {
        Some(_) if ix.is_none() => Some(components(doc, given)?),
        _ => ix.as_ref().map(|_| 1),
    };
    let scan = |w, h| {
        let dpi = opts.bilevel.filter(|&v| v > 0)?;
        scan_target(w, h, place, dpi, raw.len())
    };
    let gray = opts.grayscale && (ix.is_some() || given_n != Some(1));
    if !gray {
        // Kept without decoding, which is slow: no space to write a JPEG
        // under, a `/Matte`, or a bitrate that no JPEG of the same size
        // beats (measured on tier C, D270).
        let (w, h) = (
            int_of(doc, d.get(b"Width"))?,
            int_of(doc, d.get(b"Height"))?,
        );
        let min_bits = if given_n? == 1 && ix.is_none() { 8 } else { 16 };
        if matte
            || (raw.len().saturating_mul(min_bits) < w.checked_mul(h)?
                && target_size(w, h, place, opts) == (w, h)
                && scan(w, h).is_none())
        {
            return None;
        }
    }
    let img = codecs.jpx(
        raw,
        &JpxOptions {
            palette: ix.is_none(),
            scale: 1,
        },
    )?;
    let (w, h, n) = (img.width, img.height, img.channels);
    let per = n.checked_add(usize::from(img.alpha))?;
    let samples = w.checked_mul(h)?.checked_mul(n)?;
    let cap = usize::try_from(doc.limits().max_stream_decoded).unwrap_or(usize::MAX);
    if w == 0 || h == 0 || samples > cap || img.data.len() != w.checked_mul(h)?.checked_mul(per)? {
        return None;
    }
    let smask_in_data = d
        .get(b"SMaskInData")
        .and_then(|o| doc.resolve(o).ok())
        .and_then(Object::as_integer)
        .unwrap_or(0);
    if img.alpha && smask_in_data != 0 && d.get(b"SMask").is_none() {
        return None;
    }
    let data = if img.alpha {
        img.data
            .chunks_exact(per)
            .flat_map(|p| p.get(..n).unwrap_or_default())
            .copied()
            .collect()
    } else {
        img.data
    };
    // By the data's channels: where the dictionary's space doesn't fit
    // them, the renderer draws the data's own space. ICC-based spaces are
    // taken as their alternate, as D134 takes them.
    let comps = match &ix {
        Some(ix) if n == 1 => ix.comps,
        Some(_) => return None,
        None => n,
    };
    // A gray conversion takes the data's space. Otherwise the JPEG is
    // written under the dictionary's space, which must fit the data.
    let fits = match gray {
        true => matches!(comps, 3 | 4),
        false => given_n == Some(n),
    };
    if !fits {
        return None;
    }
    let (tw, th) = target_size(w, h, place, opts);
    let resized = (tw, th) != (w, h);
    // Indexed line art stays as it is, as Flate's does (D23).
    if !gray && !resized && ix.is_some() && (raw.len() as f64) < MIN_FLATE_RATIO * samples as f64 {
        return None;
    }
    // The JPEG 2000 data's size is the one to beat. For gray, a palette
    // keeps that data, and a gray JPEG shouldn't spend more bits than the
    // source did: low-bitrate JPEG 2000 photos become 3× larger as gray
    // JPEGs at quality 75 on tier C, so a JPEG over this tries lower
    // qualities (`budget`).
    let below = keep_below(raw.len(), !gray && !resized);
    let px = Pixels {
        scan: scan(w, h),
        budget: gray,
        ..pixels(opts, (w, h), (tw, th), comps, gray, below)
    };
    Some(Job::Raw(px, ix.map(|ix| ix.lookup), data))
}

/// The 1-bit size for an image of `w×h` pixels drawn at `place`, at most
/// `dpi` (D135), or `None` when it is drawn at less than [`MIN_SCAN_DPI`]
/// or has fewer than [`SCAN_MIN_PIXELS`].
fn scan_target(w: usize, h: usize, place: Placement, dpi: u32, raw: usize) -> Option<Scan> {
    if w.saturating_mul(h) < SCAN_MIN_PIXELS {
        return None;
    }
    let (pw, ph) = (place.w / 72.0, place.h / 72.0);
    let have = (w as f64 / pw).min(h as f64 / ph);
    // Rounded: a page 1700 pixels across 8.5 inches is 200 dpi.
    if !have.is_finite() || have.round() < MIN_SCAN_DPI {
        return None;
    }
    let scale = f64::from(dpi) / have;
    let (mut sw, mut sh) = (w, h);
    if scale * RESAMPLE_ABOVE < 1.0 {
        sw = ((w as f64 * scale).round() as usize).clamp(1, w);
        sh = ((h as f64 * scale).round() as usize).clamp(1, h);
    }
    Some(Scan {
        w: sw,
        h: sh,
        keep_below: raw as f64 * (1.0 - MIN_JPEG_SAVING),
    })
}

/// A four-component `/Decode` array as pairs, or `None` when malformed.
fn decode_pairs(doc: &Document, o: &Object, comps: usize) -> Option<[f32; 8]> {
    let Object::Array(a) = doc.resolve(o).ok()? else {
        return None;
    };
    let v: Vec<f32> = a.iter().filter_map(num).map(|v| v as f32).collect();
    let n = comps.checked_mul(2)?;
    (n <= 8 && v.len() == n && a.len() == n).then(|| {
        let mut out = NO_DECODE;
        for (o, v) in out.iter_mut().zip(v) {
            *o = v;
        }
        out
    })
}

/// Whether an Indexed image's `/Decode` is `[0 2^bpc−1]`, the default,
/// which maps each index to itself (ISO 32000-1 §8.9.5.2).
fn index_identity(doc: &Document, o: &Object, bpc: usize) -> bool {
    let Ok(Object::Array(a)) = doc.resolve(o) else {
        return false;
    };
    let top = match bpc {
        1 => 1.0,
        2 => 3.0,
        4 => 15.0,
        8 => 255.0,
        _ => return false,
    };
    matches!(a.as_slice(), [lo, hi] if num(lo) == Some(0.0) && num(hi) == Some(top))
}

/// Rec. 601 luma of 8-bit RGB, the weights a JPEG's Y channel uses.
fn luma(r: u8, g: u8, b: u8) -> u8 {
    // At most 255 000 + 500: no overflow.
    let y = 299u32
        .saturating_mul(u32::from(r))
        .saturating_add(587u32.saturating_mul(u32::from(g)))
        .saturating_add(114u32.saturating_mul(u32::from(b)))
        .saturating_add(500);
    u8::try_from(y / 1000).unwrap_or(u8::MAX)
}

/// Gray of an 8-bit CMYK sample after `/Decode`: the renderer's DeviceCMYK
/// conversion with 100% K as black (`cmyk_gray`, D146), as content gets.
fn cmyk_gray(px: [u8; 4], decode: &[f32; 8]) -> u8 {
    let mut v = [0.0f64; 4];
    for ((out, s), pair) in v.iter_mut().zip(px).zip(decode.as_chunks::<2>().0) {
        let [lo, hi] = pair.map(f64::from);
        *out = (lo + f64::from(s) / 255.0 * (hi - lo)).clamp(0.0, 1.0);
    }
    let [c, m, y, k] = v;
    let y = crate::render::colour::cmyk_gray(c, m, y, k) * 255.0;
    y.round().clamp(0.0, 255.0) as u8
}

/// One gray sample per pixel of `comps`-component samples (3 or 4).
fn to_gray(px: &[u8], comps: usize, decode: &[f32; 8]) -> Vec<u8> {
    match comps {
        3 if decode == &NO_DECODE => px
            .as_chunks::<3>()
            .0
            .iter()
            .map(|&[r, g, b]| luma(r, g, b))
            .collect(),
        // `/Decode` first; luma is linear, so the gray of the mapped
        // samples (D147).
        3 => {
            let pairs = decode.as_chunks::<2>().0;
            let map = |s: u8, i: usize| {
                let [lo, hi] = pairs.get(i).copied().unwrap_or([0.0, 1.0]).map(f64::from);
                ((lo + f64::from(s) / 255.0 * (hi - lo)).clamp(0.0, 1.0) * 255.0).round() as u8
            };
            px.as_chunks::<3>()
                .0
                .iter()
                .map(|&[r, g, b]| luma(map(r, 0), map(g, 1), map(b, 2)))
                .collect()
        }
        4 => {
            // Flat colours repeat: a small direct-mapped cache saves most
            // of the conversions. Every slot starts as pixel 0 with its
            // real gray, so no key can hit an empty entry.
            let mut cache = vec![(0u32, cmyk_gray([0; 4], decode)); 4096];
            px.as_chunks::<4>()
                .0
                .iter()
                .map(|&p| {
                    let key = u32::from_be_bytes(p);
                    let slot = (key.wrapping_mul(0x9E37_79B1) >> 20) as usize;
                    match cache.get_mut(slot) {
                        Some((k, g)) if *k == key => *g,
                        Some(e) => {
                            let g = cmyk_gray(p, decode);
                            *e = (key, g);
                            g
                        }
                        None => cmyk_gray(p, decode),
                    }
                })
                .collect()
        }
        _ => px.to_vec(),
    }
}

/// Chroma (largest difference between RGB channels) above which a pixel
/// counts as coloured (D135).
const SCAN_CHROMA: u8 = 48;
/// A black-and-white image has at most this share of coloured pixels.
const SCAN_MAX_COLOURED: f64 = 0.002;
/// …and at least this many pixels: small images save little, and logos
/// with a gray part are the false positives that remain (D135).
const SCAN_MIN_PIXELS: usize = 250_000;
/// The most common gray among ink (below the cut) is at most this…
const SCAN_MAX_INK: u8 = 64;
/// …and among paper at least this, so making them black and white moves
/// neither far.
const SCAN_MIN_PAPER: u8 = 160;
/// At most this share of pixels lies in the middle half between ink and
/// paper.
const SCAN_MAX_MID: f64 = 0.08;
/// Off-level pixels (further than an eighth of the ink–paper distance from
/// both, and not on an edge) are counted in tiles of this many pixels
/// square…
const SCAN_TILE: usize = 32;
/// …and no tile may have more than this share of them: an area of gray, a
/// gradient or a photo, which 1-bit would wipe out.
const SCAN_MAX_TILE_OFF: f64 = 0.16;
/// A pixel is on an edge when both ink and paper lie within this many
/// pixels (a square window).
const SCAN_EDGE_REACH: usize = 2;

/// At most this share of pixels is light (no channel under half) with a
/// chroma above [`SCAN_FAINT_CHROMA`]: more is a faint picture or tint
/// behind the text, which 1-bit would wipe out. The scans on tier C have up to 12.4%, such pages 23% and more
/// (D270).
const SCAN_MAX_FAINT: f64 = 0.16;
const SCAN_FAINT_CHROMA: u8 = 8;

/// Whether no more than [`SCAN_MAX_COLOURED`] of `comps`-channel pixels
/// (3 or 4, CMYK after `decode`; gray always passes) have a chroma above
/// [`SCAN_CHROMA`], and no more than [`SCAN_MAX_FAINT`] are light with one
/// above [`SCAN_FAINT_CHROMA`]. Stops counting once there are too many.
fn neutral(px: &[u8], comps: usize, decode: &[f32; 8]) -> bool {
    let n = px.len().checked_div(comps).unwrap_or(0) as f64;
    let mut coloured = (SCAN_MAX_COLOURED * n) as usize;
    let mut faint = (SCAN_MAX_FAINT * n) as usize;
    // Whether there is room for one more pixel.
    let mut fits = |[r, g, b]: [u8; 3]| {
        let low = r.min(g).min(b);
        let chroma = r.max(g).max(b).abs_diff(low);
        for (left, over) in [
            (&mut faint, chroma > SCAN_FAINT_CHROMA && low >= 128),
            (&mut coloured, chroma > SCAN_CHROMA),
        ] {
            if over {
                match left.checked_sub(1) {
                    Some(v) => *left = v,
                    None => return false,
                }
            }
        }
        true
    };
    match comps {
        3 => px.as_chunks::<3>().0.iter().all(|&p| fits(p)),
        4 => px.as_chunks::<4>().0.iter().all(|&p| {
            let mut v = [0.0f64; 4];
            for ((out, s), pair) in v.iter_mut().zip(p).zip(decode.as_chunks::<2>().0) {
                let [lo, hi] = pair.map(f64::from);
                *out = (lo + f64::from(s) / 255.0 * (hi - lo)).clamp(0.0, 1.0);
            }
            let [c, m, y, k] = v;
            fits(
                crate::render::colour::cmyk_to_srgb(c, m, y, k)
                    .map(|x| (x * 255.0).round().clamp(0.0, 255.0) as u8),
            )
        }),
        _ => true,
    }
}

/// How black and white an image's gray samples are (D135).
#[derive(Debug, Clone, Copy, PartialEq)]
struct ScanStats {
    /// Otsu's threshold: samples below it are ink.
    cut: u8,
    /// The most common gray below the cut, and at or above it.
    ink: u8,
    paper: u8,
    /// Share of samples in the middle half between `ink` and `paper`.
    mid: f64,
    /// The largest share of off-level samples in any [`SCAN_TILE`] tile;
    /// 1 without counting when the other checks already fail.
    tile_off: f64,
}

impl ScanStats {
    fn of(gray: &[u8], w: usize, h: usize) -> Option<ScanStats> {
        if w < SCAN_TILE || h < SCAN_TILE || gray.len() != w.checked_mul(h)? {
            return None; // empty, or a strip too thin to judge
        }
        let mut hist = [0u64; 256];
        for &g in gray {
            if let Some(c) = hist.get_mut(usize::from(g)) {
                *c = c.saturating_add(1);
            }
        }
        let total = gray.len() as f64;
        let sum: f64 = hist
            .iter()
            .enumerate()
            .map(|(i, &c)| i as f64 * c as f64)
            .sum();
        // Otsu: the cut maximising the between-class variance.
        let (mut best, mut cut) = (0.0f64, None);
        let (mut n0, mut s0) = (0.0f64, 0.0f64);
        for (i, &c) in hist.iter().enumerate().take(255) {
            n0 += c as f64;
            s0 += i as f64 * c as f64;
            let n1 = total - n0;
            if n0 == 0.0 || n1 == 0.0 {
                continue;
            }
            let d = s0 / n0 - (sum - s0) / n1;
            let v = n0 * n1 * d * d;
            if v > best {
                best = v;
                cut = Some(i.saturating_add(1));
            }
        }
        let cut = cut?;
        // The first most common gray on each side.
        let mode = |r: std::ops::Range<usize>| {
            let mut m = (r.start, 0u64);
            for i in r {
                let c = hist.get(i).copied().unwrap_or(0);
                if c > m.1 {
                    m = (i, c);
                }
            }
            m.0
        };
        let (ink, paper) = (mode(0..cut), mode(cut..256));
        let (inkf, paperf) = (ink as f64, paper as f64);
        let span = paperf - inkf;
        let (lo, hi) = (inkf + span / 4.0, paperf - span / 4.0);
        let mids: u64 = hist
            .iter()
            .enumerate()
            .filter(|&(i, _)| (i as f64) > lo && (i as f64) < hi)
            .map(|(_, &c)| c)
            .sum();
        let mid = mids as f64 / total;
        let (cut8, ink8, paper8) = (
            u8::try_from(cut).ok()?,
            u8::try_from(ink).ok()?,
            u8::try_from(paper).ok()?,
        );
        let stats = |tile_off| ScanStats {
            cut: cut8,
            ink: ink8,
            paper: paper8,
            mid,
            tile_off,
        };
        // The tile pass costs the most; skip it when it can't matter.
        if ink8 > SCAN_MAX_INK || paper8 < SCAN_MIN_PAPER || mid > SCAN_MAX_MID {
            return Some(stats(1.0));
        }
        // Off-level grays, from a table.
        let mut off = [false; 256];
        for (i, o) in off.iter_mut().enumerate() {
            let g = i as f64;
            *o = (g - inkf).abs().min((g - paperf).abs()) > span / 8.0;
        }
        // Each row's ink (bit 0) and paper (bit 1) within reach across.
        let r = SCAN_EDGE_REACH;
        let mut across = vec![0u8; gray.len()];
        for (src, dst) in gray.chunks_exact(w).zip(across.chunks_exact_mut(w)) {
            for (x, d) in dst.iter_mut().enumerate() {
                let end = x.saturating_add(r).saturating_add(1).min(w);
                let span = src.get(x.saturating_sub(r)..end);
                for &g in span.into_iter().flatten() {
                    *d |= if usize::from(g) < cut { 1 } else { 2 };
                }
            }
        }
        let (tx, ty) = (w / SCAN_TILE, h / SCAN_TILE);
        let mut tiles = vec![0usize; tx.saturating_mul(ty)];
        let near_rows: Vec<&[u8]> = across.chunks_exact(w).collect();
        let used_w = tx.saturating_mul(SCAN_TILE);
        for (y, row) in gray
            .chunks_exact(w)
            .take(ty.saturating_mul(SCAN_TILE))
            .enumerate()
        {
            let end = y.saturating_add(r).saturating_add(1).min(h);
            let near_rows = near_rows.get(y.saturating_sub(r)..end).unwrap_or_default();
            let start = (y / SCAN_TILE).saturating_mul(tx);
            let band = tiles.get_mut(start..).unwrap_or_default();
            for (x, &g) in row.iter().enumerate().take(used_w) {
                if !off.get(usize::from(g)).copied().unwrap_or(false) {
                    continue;
                }
                let near = near_rows
                    .iter()
                    .fold(0u8, |a, n| a | n.get(x).copied().unwrap_or(0));
                if near != 3
                    && let Some(t) = band.get_mut(x / SCAN_TILE)
                {
                    *t = t.saturating_add(1);
                }
            }
        }
        let area = (SCAN_TILE * SCAN_TILE) as f64;
        let tile_off = tiles.iter().map(|&c| c as f64 / area).fold(0.0, f64::max);
        Some(stats(tile_off))
    }

    /// Whether these are a black-and-white image's.
    fn bilevel(&self) -> bool {
        self.ink <= SCAN_MAX_INK
            && self.paper >= SCAN_MIN_PAPER
            && self.mid <= SCAN_MAX_MID
            && self.tile_off <= SCAN_MAX_TILE_OFF
    }
}

/// 1-bit CCITT G4 of `px` (`p.comps` channels at `p.w×p.h`) at the size of
/// `sc`, when the image is black and white and the result is small enough
/// (D135).
fn scan_g4(px: &[u8], p: &Pixels, sc: Scan) -> Option<Outcome> {
    if !neutral(px, p.comps, &p.decode) {
        return None;
    }
    let gray = match p.comps {
        1 => std::borrow::Cow::Borrowed(px),
        c => std::borrow::Cow::Owned(to_gray(px, c, &p.decode)),
    };
    let stats = ScanStats::of(&gray, p.w, p.h)?;
    if !stats.bilevel() {
        return None;
    }
    let cut = stats.cut;
    let small = ((sc.w, sc.h) != (p.w, p.h)).then(|| downsample(&gray, p.w, p.h, 1, sc.w, sc.h));
    let gray = small.as_deref().unwrap_or(&gray);
    // Ink is 0, as CCITT's /BlackIs1 false and DeviceGray both read it.
    let stride = sc.w.div_ceil(8);
    let mut bits = vec![0u8; stride.checked_mul(sc.h)?];
    for (src, dst) in gray.chunks_exact(sc.w).zip(bits.chunks_exact_mut(stride)) {
        for (x, &g) in src.iter().enumerate() {
            if g >= cut
                && let Some(b) = dst.get_mut(x / 8)
            {
                *b |= 0x80 >> (x % 8);
            }
        }
    }
    let g4 = crate::ccitt::encode_g4(&bits, sc.w, sc.h)?;
    ((g4.len() as f64) < sc.keep_below).then_some(Outcome::Scan {
        w: sc.w,
        h: sc.h,
        levels: [stats.ink, stats.paper],
        data: g4,
    })
}

/// Do one job. Pure: needs no document, so it can run on any thread or in
/// any Web Worker with the same result.
pub(crate) fn run(job: &Job) -> Outcome {
    let out = run_inner(job).unwrap_or(Outcome::Keep);
    // D227: resampled line art can grow colours at blended edges; the
    // exact full-size palette replaces it when that is smaller.
    if let Job::Raw(p, None, data) = job
        && p.line_art
        && !p.gray
        && (p.tw, p.th) != (p.w, p.h)
    {
        let below = match &out {
            Outcome::Keep => p.keep_below,
            o => o.len() as f64,
        };
        if let Some(pal) = palette_outcome(data, p.w, p.h, p.comps, 0.0, below) {
            return pal;
        }
    }
    out
}

fn run_inner(job: &Job) -> Option<Outcome> {
    let (p, pixels) = match job {
        Job::Bilevel {
            w,
            h,
            keep_below,
            data,
        } => {
            let g4 = crate::ccitt::encode_g4(data, *w, *h)?;
            return (g4.len() < *keep_below).then_some(Outcome::G4(g4));
        }
        Job::Palette { comps, lookup } => {
            let usable = lookup.len().checked_div(*comps)?.checked_mul(*comps)?;
            let table = lookup.get(..usable)?;
            return Some(Outcome::Palette(to_gray(table, *comps, &NO_DECODE)));
        }
        // A 1-bit try needs the colour, to rule out colourful images.
        Job::Jpeg(p, raw)
            if p.gray && p.comps == 3 && p.scan.is_none() && p.decode == NO_DECODE =>
        {
            (p, decode_jpeg_luma(raw, p.w, p.h)?)
        }
        // Decoded as the renderer draws (D147, D270): Adobe YCCK,
        // subsampled CMYK, and RGB with an Adobe marker.
        Job::Jpeg(p, raw) => (p, decode_jpeg(raw, p.w, p.h, p.comps)?),
        Job::Raw(p, Some(lookup), data) => {
            let ix = Indexed {
                base: Object::Null,
                comps: p.comps,
                lookup: lookup.clone(),
            };
            (p, expand_indexed(data, p.w, p.h, p.bpc, &ix)?)
        }
        Job::Raw(p, None, data) => (p, data.clone()),
    };
    if let Some(sc) = p.scan {
        if let Some(out) = scan_g4(&pixels, p, sc) {
            return Some(out);
        }
        if p.keep_below <= 0.0 {
            return Some(Outcome::Keep);
        }
        if let Job::Jpeg(_, raw) = job
            && p.gray
            && p.comps == 3
        {
            // The gray conversion's own decode: a colour JPEG's Y channel.
            let q = Pixels { scan: None, ..*p };
            return run_inner(&Job::Jpeg(q, raw.clone()));
        }
    }
    // Gray before resampling: CMYK's conversion isn't linear.
    let (pixels, comps) = match p.gray {
        true if pixels.len() == p.w.checked_mul(p.h)? => (pixels, 1),
        true => (to_gray(&pixels, p.comps, &p.decode), 1),
        false => (pixels, p.comps),
    };
    let full = pixels;
    let resized = (p.tw, p.th) != (p.w, p.h);
    let small = resized.then(|| downsample(&full, p.w, p.h, comps, p.tw, p.th));
    let pixels = small.as_deref().unwrap_or(&full);
    let (w, h, gray) = (p.tw, p.th, p.gray);
    let flate = |px: &[u8]| Outcome::Flate {
        w,
        h,
        data: crate::flate::deflate_zlib_best(px),
    };
    if p.lossless {
        return Some(flate(pixels));
    }
    // Line art gets an exact palette or stays as it is (D137).
    if p.line_art && !resized {
        return Some(
            palette_outcome(pixels, w, h, comps, 0.0, p.keep_below).unwrap_or(Outcome::Keep),
        );
    }
    let table = if resized { None } else { p.table };
    let jpeg = if gray {
        let at = |q| encode_gray_jpeg(pixels, w, h, q, table.map(|t| coarser(&t, q)).as_ref());
        by_ssim(p, pixels, w, h, 1, &at)?
    } else {
        // The search encodes the plain way, which is cheaper and decodes to
        // the same samples; only the quality it finds is written packed.
        by_ssim_then(
            p,
            pixels,
            w,
            h,
            comps,
            &|q| encode_jpeg(pixels, w, h, comps, q),
            Some(&|q| encode_jpeg_packed(pixels, w, h, comps, q)),
        )?
    };
    if gray
        && resized
        && let (Job::Jpeg(..), Some(t)) = (job, p.table)
        && let Some(same) = by_ssim(p, &full, p.w, p.h, 1, &|q| {
            encode_gray_jpeg(&full, p.w, p.h, q, Some(&coarser(&t, q)))
        })
        && same.len() < jpeg.len()
    {
        return Some(Outcome::Jpeg {
            w: p.w,
            h: p.h,
            gray,
            data: same,
        });
    }
    let jpeg = match p.budget {
        true if gray && jpeg.len() as f64 > p.keep_below => {
            within_budget(p, pixels, w, h, jpeg, table.as_ref())?
        }
        _ => jpeg,
    };
    if gray && !matches!(job, Job::Jpeg(..)) {
        // A Flate or Indexed source: the smaller of the gray JPEG and the
        // lossless gray (a gray palette keeps the data's size).
        let lossless = match job {
            Job::Raw(_, Some(lookup), _) => run_inner(&Job::Palette {
                comps: p.comps,
                lookup: lookup.clone(),
            })?,
            _ => flate(pixels),
        };
        let lossless_len = match &lossless {
            Outcome::Flate { data, .. } => data.len() as f64,
            _ => p.keep_below,
        };
        if jpeg.len() as f64 >= lossless_len {
            return Some(lossless);
        }
    } else if p.psnr > 0
        && let Some(pal) = palette_outcome(
            pixels,
            w,
            h,
            comps,
            255.0 * 255.0 / 10f64.powf(f64::from(p.psnr) / 100.0),
            // At most PALETTE_SLACK larger than the JPEG (lengths are whole).
            ((jpeg.len() as f64 * (1.0 + PALETTE_SLACK)).floor() + 1.0).min(p.keep_below),
        )
    {
        return Some(pal);
    } else if jpeg.len() as f64 >= p.keep_below {
        return Some(Outcome::Keep);
    }
    Some(Outcome::Jpeg {
        w,
        h,
        gray,
        data: jpeg,
    })
}

/// A gray JPEG of `px` no larger than `p.keep_below` bytes: the highest
/// quality from `p.min_quality` below `p.quality` that fits, by bisection,
/// or the one at `p.min_quality` when none does (D147). `at_quality` is the
/// encoding at `p.quality`, which didn't fit.
fn within_budget(
    p: &Pixels,
    px: &[u8],
    w: usize,
    h: usize,
    at_quality: Vec<u8>,
    table: Option<&[u16; 64]>,
) -> Option<Vec<u8>> {
    let at = |q| encode_gray_jpeg(px, w, h, q, table.map(|t| coarser(t, q)).as_ref());
    let (mut lo, mut hi) = (p.min_quality.min(p.quality), p.quality);
    let mut best: Option<Vec<u8>> = None;
    // Invariant: `hi` doesn't fit; `lo` may.
    while hi.saturating_sub(lo) > 1 {
        let mid = lo.saturating_add(hi.saturating_sub(lo) / 2);
        let data = at(mid)?;
        if data.len() as f64 <= p.keep_below {
            lo = mid;
            best = Some(data);
        } else {
            hi = mid;
        }
    }
    match best {
        Some(data) => Some(data),
        None if lo < p.quality => {
            let data = at(lo)?;
            Some(if data.len() < at_quality.len() {
                data
            } else {
                at_quality
            })
        }
        None => Some(at_quality),
    }
}

/// An image's palette as an outcome (D137), or `None` when its colours
/// can't be cut to 256 within `max_mse` per sample. The indices are
/// deflated at level 9 with long runs written apart (D211): at level 6
/// miniz can write indices dominated by one value at 3 times that size.
fn palette_outcome(
    px: &[u8],
    w: usize,
    h: usize,
    comps: usize,
    max_mse: f64,
    below: f64,
) -> Option<Outcome> {
    // A tall image is first tried on every 8th band of 16 rows: a palette
    // that misses the target there, or whose size scaled up from there is
    // well over `below`, isn't made for the whole image. That gives up on
    // most losers (scans, photos) at an eighth of the cost.
    if h >= PALETTE_BAND * PALETTE_EVERY * 2 {
        let row = w.checked_mul(comps)?;
        let sample: Vec<u8> = px
            .chunks(row.checked_mul(PALETTE_BAND)?)
            .step_by(PALETTE_EVERY)
            .flatten()
            .copied()
            .collect();
        let rows = sample.len().checked_div(row)?;
        let r = crate::palette::reduce(&sample, w, rows, comps, max_mse)?;
        let len = crate::flate::deflate_zlib_best(&r.indices)
            .len()
            .saturating_add(r.lookup.len());
        if len as f64 * (h as f64 / rows as f64) > below * PALETTE_SAMPLE_MARGIN {
            return None;
        }
    }
    let r = crate::palette::reduce(px, w, h, comps, max_mse)?;
    let data = crate::flate::deflate_zlib_best(&r.indices);
    ((data.len().saturating_add(r.lookup.len()) as f64) < below).then_some(Outcome::Indexed {
        w,
        h,
        bpc: r.bpc,
        data,
        lookup: r.lookup,
    })
}

/// The new dictionary (without `/Length`) and data for an outcome, or
/// `None` to keep the stream as it is.
#[inline(never)] // D195: out of line, cold on a first call
pub(crate) fn finish(doc: &Document, s: &Stream, out: Outcome) -> Option<(Dict, Vec<u8>)> {
    let d = &s.dict;
    match out {
        Outcome::Keep => None,
        Outcome::G4(g4) => {
            let (w, h) = (
                int_of(doc, d.get(b"Width"))?,
                int_of(doc, d.get(b"Height"))?,
            );
            Some((g4_dict(d, w, h), g4))
        }
        Outcome::Scan { w, h, levels, data } => {
            let mut nd = g4_dict(d, w, h);
            nd.insert(Name::from("Width"), int(w));
            nd.insert(Name::from("Height"), int(h));
            nd.insert(Name::from("BitsPerComponent"), int(1));
            nd.remove(b"Decode");
            // Ink and paper keep their grays, so the page stays as bright:
            // a two-entry palette, not `/Decode [ink paper]`, which pdf.js
            // reads as `[1 0]` on 1-bit gray and so draws the page inverted.
            let cs = if levels == [0, 255] {
                Object::Name(Name::from("DeviceGray"))
            } else {
                Object::Array(vec![
                    Object::Name(Name::from("Indexed")),
                    Object::Name(Name::from("DeviceGray")),
                    Object::Integer(1),
                    Object::String(crate::object::PdfString {
                        bytes: levels.to_vec(),
                        hex: true,
                    }),
                ])
            };
            nd.insert(Name::from("ColorSpace"), cs);
            Some((nd, data))
        }
        Outcome::Jpeg { w, h, gray, data } => {
            let mut nd = d.clone();
            nd.remove(b"DecodeParms");
            nd.remove(b"DP");
            nd.insert(Name::from("Filter"), Object::Name(Name::from("DCTDecode")));
            nd.insert(Name::from("Width"), int(w));
            nd.insert(Name::from("Height"), int(h));
            if gray {
                set_gray(&mut nd);
            } else {
                let ix = indexed(doc, d.get(b"ColorSpace"));
                // An Indexed /Decode (the identity) maps indices, and JPEG
                // 2000 data ignores its own: neither applies to a JPEG of
                // the samples (D270).
                if ix.is_some() || last_filter(doc, d) == Some(b"JPXDecode") {
                    nd.remove(b"Decode");
                }
                if let Some(ix) = ix {
                    nd.insert(Name::from("ColorSpace"), ix.base);
                }
                // JPEG 2000 need not name its depth.
                nd.insert(Name::from("BitsPerComponent"), int(8));
                nd.remove(b"SMaskInData");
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
        Outcome::Indexed {
            w,
            h,
            bpc,
            lookup,
            data,
        } => {
            // Over the source's own space, or its palette's base.
            let cs = d.get(b"ColorSpace")?;
            let base = match indexed(doc, Some(cs)) {
                Some(ix) => ix.base,
                None => cs.clone(),
            };
            let hival = lookup.len().checked_div(components(doc, Some(&base))?)?;
            let mut nd = d.clone();
            nd.remove(b"DecodeParms");
            nd.remove(b"DP");
            nd.remove(b"Decode");
            nd.remove(b"SMaskInData");
            nd.insert(
                Name::from("Filter"),
                Object::Name(Name::from("FlateDecode")),
            );
            nd.insert(Name::from("Width"), int(w));
            nd.insert(Name::from("Height"), int(h));
            nd.insert(Name::from("BitsPerComponent"), int(bpc));
            nd.insert(
                Name::from("ColorSpace"),
                Object::Array(vec![
                    Object::Name(Name::from("Indexed")),
                    base,
                    int(hival.checked_sub(1)?),
                    // Literal, not hex: about half the size in the
                    // dictionary, which no Flate covers.
                    Object::String(crate::object::PdfString {
                        bytes: lookup,
                        hex: false,
                    }),
                ]),
            );
            Some((nd, data))
        }
        Outcome::Palette(lookup) => {
            let Some(Object::Array(cs)) = d.get(b"ColorSpace").and_then(|o| doc.resolve(o).ok())
            else {
                return None;
            };
            let hival = cs.get(2)?.clone();
            let mut nd = d.clone();
            nd.insert(
                Name::from("ColorSpace"),
                Object::Array(vec![
                    Object::Name(Name::from("Indexed")),
                    Object::Name(Name::from("DeviceGray")),
                    hival,
                    Object::String(crate::object::PdfString {
                        bytes: lookup,
                        hex: true,
                    }),
                ]),
            );
            Some((nd, doc.raw(s).ok()?.to_vec()))
        }
    }
}

/// `d` as CCITT G4 data of `w×h`, sample 0 black.
fn g4_dict(d: &Dict, w: usize, h: usize) -> Dict {
    let mut nd = d.clone();
    nd.remove(b"DP");
    nd.remove(b"SMaskInData");
    nd.insert(
        Name::from("Filter"),
        Object::Name(Name::from("CCITTFaxDecode")),
    );
    let mut parms = Dict::new();
    parms.insert(Name::from("K"), Object::Integer(-1));
    parms.insert(Name::from("Columns"), int(w));
    parms.insert(Name::from("Rows"), int(h));
    nd.insert(Name::from("DecodeParms"), Object::Dict(parms));
    nd
}

/// DeviceGray, 8 bits, no `/Decode` (a gray conversion applied it).
fn set_gray(nd: &mut Dict) {
    nd.insert(
        Name::from("ColorSpace"),
        Object::Name(Name::from("DeviceGray")),
    );
    nd.insert(Name::from("BitsPerComponent"), int(8));
    nd.remove(b"Decode");
    nd.remove(b"SMaskInData");
}

/// Recompress one image stream. Returns the new dictionary (without
/// `/Length`), the new data and whether the writer must compare whole
/// objects (see [`Outcome::checked_whole`]), or `None` to keep the stream
/// as it is.
#[inline(never)] // D195: out of line, cold on a first call
pub(crate) fn recompress(
    doc: &Document,
    s: &Stream,
    raw: &[u8],
    place: Placement,
    opts: &ImageOptions,
) -> Option<(Dict, Vec<u8>, bool)> {
    let job = prepare(doc, s, raw, place, opts)?;
    let out = run(&job);
    let whole = out.checked_whole();
    finish(doc, s, out).map(|(d, data)| (d, data, whole))
}

// Wire format for jobs and outcomes crossing into a worker: a tag byte,
// little-endian u32 sizes, then the data. Malformed input decodes to None.

const JOB_TAG: [u8; 3] = *b"QJ6";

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

impl Outcome {
    /// The bytes it writes: data and lookup table.
    fn len(&self) -> usize {
        match self {
            Outcome::Keep => 0,
            Outcome::G4(d) | Outcome::Palette(d) => d.len(),
            Outcome::Jpeg { data, .. }
            | Outcome::Flate { data, .. }
            | Outcome::Scan { data, .. } => data.len(),
            Outcome::Indexed { data, lookup, .. } => data.len().saturating_add(lookup.len()),
        }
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
            out.push(p.min_quality);
            out.extend_from_slice(&p.ssim.to_le_bytes());
            out.extend_from_slice(&p.psnr.to_le_bytes());
            out.extend_from_slice(&p.keep_below.to_le_bytes());
            out.push(
                u8::from(p.gray)
                    | u8::from(p.lossless) << 1
                    | u8::from(p.table.is_some()) << 2
                    | u8::from(p.scan.is_some()) << 3
                    | u8::from(p.line_art) << 4
                    | u8::from(p.budget) << 5,
            );
            for v in p.decode {
                out.extend_from_slice(&v.to_le_bytes());
            }
            for v in p.table.iter().flatten() {
                out.extend_from_slice(&v.to_le_bytes());
            }
            if let Some(sc) = p.scan {
                put(out, sc.w);
                put(out, sc.h);
                out.extend_from_slice(&sc.keep_below.to_le_bytes());
            }
        };
        let blob = |out: &mut Vec<u8>, b: &[u8]| {
            put(out, b.len());
            out.extend_from_slice(b);
        };
        match self {
            Job::Jpeg(p, raw) => {
                out.push(0);
                pix(&mut out, p);
                blob(&mut out, raw);
            }
            Job::Raw(p, lookup, data) => {
                out.push(1);
                pix(&mut out, p);
                out.push(u8::from(lookup.is_some()));
                blob(&mut out, lookup.as_deref().unwrap_or_default());
                blob(&mut out, data);
            }
            Job::Palette { comps, lookup } => {
                out.push(3);
                put(&mut out, *comps);
                blob(&mut out, lookup);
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
            let min_quality = r.byte()?;
            let ssim = u16::from_le_bytes(r.take(2)?.try_into().ok()?);
            let psnr = u16::from_le_bytes(r.take(2)?.try_into().ok()?);
            let keep_below = f64::from_le_bytes(r.take(8)?.try_into().ok()?);
            let flags = r.byte()?;
            if flags > 63 {
                return None;
            }
            let mut decode = NO_DECODE;
            for v in &mut decode {
                *v = f32::from_le_bytes(r.take(4)?.try_into().ok()?);
            }
            let table = if flags & 4 != 0 {
                let mut t = [0u16; 64];
                for v in &mut t {
                    *v = u16::from_le_bytes(r.take(2)?.try_into().ok()?);
                }
                Some(t)
            } else {
                None
            };
            let scan = if flags & 8 != 0 {
                Some(Scan {
                    w: r.size()?,
                    h: r.size()?,
                    keep_below: f64::from_le_bytes(r.take(8)?.try_into().ok()?),
                })
            } else {
                None
            };
            Some(Pixels {
                w,
                h,
                comps,
                bpc,
                tw,
                th,
                quality,
                min_quality,
                ssim,
                keep_below,
                gray: flags & 1 != 0,
                lossless: flags & 2 != 0,
                decode,
                table,
                scan,
                psnr,
                line_art: flags & 16 != 0,
                budget: flags & 32 != 0,
            })
        };
        let job = match kind {
            0 => {
                let p = pix(&mut r)?;
                Job::Jpeg(p, r.bytes()?)
            }
            1 => {
                let p = pix(&mut r)?;
                let has = r.byte()? == 1;
                let lookup = r.bytes()?;
                Job::Raw(p, has.then_some(lookup), r.bytes()?)
            }
            2 => Job::Bilevel {
                w: r.size()?,
                h: r.size()?,
                keep_below: r.size()?,
                data: r.bytes()?,
            },
            3 => Job::Palette {
                comps: r.size()?,
                lookup: r.bytes()?,
            },
            _ => return None,
        };
        r.0.is_empty().then_some(job)
    }
}

impl Outcome {
    /// Whether the writer must compare whole objects before using this:
    /// it replaces the image only when its dictionary and data together
    /// are smaller than the original as the save writes it. A palette
    /// (D137) carries its lookup table in the dictionary, and compress may
    /// deflate the original harder than its input was; CCITT data adds
    /// `/DecodeParms`, which outweighs the few bytes G4 saves on a small
    /// image mask (tier-C 0000347.pdf grew by 345 bytes).
    pub(crate) fn checked_whole(&self) -> bool {
        matches!(
            self,
            Outcome::Indexed { .. } | Outcome::G4(_) | Outcome::Scan { .. }
        )
    }

    /// Serialize for the trip back from a worker ([`Outcome::decode`]).
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            Outcome::Keep => out.push(0),
            Outcome::Jpeg { w, h, gray, data } => {
                out.push(1);
                put(&mut out, *w);
                put(&mut out, *h);
                out.push(u8::from(*gray));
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
            Outcome::Palette(data) => {
                out.push(4);
                out.extend_from_slice(data);
            }
            Outcome::Scan { w, h, levels, data } => {
                out.push(5);
                put(&mut out, *w);
                put(&mut out, *h);
                out.extend_from_slice(levels);
                out.extend_from_slice(data);
            }
            Outcome::Indexed {
                w,
                h,
                bpc,
                lookup,
                data,
            } => {
                out.push(6);
                for n in [*w, *h, *bpc, lookup.len()] {
                    put(&mut out, n);
                }
                out.extend_from_slice(lookup);
                out.extend_from_slice(data);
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
                let gray = match r.byte()? {
                    0 => false,
                    1 => true,
                    _ => return None,
                };
                Outcome::Jpeg {
                    w,
                    h,
                    gray,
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
            4 => Outcome::Palette(r.0.to_vec()),
            5 => {
                let (w, h) = (r.size()?, r.size()?);
                let levels = [r.byte()?, r.byte()?];
                Outcome::Scan {
                    w,
                    h,
                    levels,
                    data: r.0.to_vec(),
                }
            }
            6 => {
                let (w, h, bpc) = (r.size()?, r.size()?, r.size()?);
                if !matches!(bpc, 1 | 2 | 4 | 8) {
                    return None;
                }
                let lookup = r.bytes()?;
                Outcome::Indexed {
                    w,
                    h,
                    bpc,
                    lookup,
                    data: r.0.to_vec(),
                }
            }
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
        let _op = self.operation();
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

/// The IJG luminance quantization table (JPEG Annex K) in zigzag order,
/// as DQT segments store tables.
const STD_LUMA: [u16; 64] = [
    16, 11, 12, 14, 12, 10, 16, 14, 13, 14, 18, 17, 16, 19, 24, 40, 26, 24, 22, 22, 24, 49, 35, 37,
    29, 40, 58, 51, 61, 60, 57, 51, 56, 55, 64, 72, 92, 78, 64, 68, 87, 69, 55, 56, 80, 109, 81,
    87, 95, 98, 103, 104, 103, 62, 77, 113, 121, 112, 100, 120, 92, 101, 103, 99,
];

/// The first quantization table with id 0 (the luminance one) in a JPEG,
/// in zigzag order as stored, and whether it has 16-bit entries.
fn dqt_luma(raw: &[u8]) -> Option<(Vec<u16>, bool)> {
    let mut i = 2usize;
    while let (Some(&0xFF), Some(&m)) = (raw.get(i), raw.get(i.saturating_add(1))) {
        if m == 0xFF {
            i = i.saturating_add(1);
            continue;
        }
        if matches!(m, 0xDA | 0xD9) {
            return None; // scan data: no table came first
        }
        let len = usize::from(*raw.get(i.checked_add(2)?)?) << 8
            | usize::from(*raw.get(i.checked_add(3)?)?);
        if m == 0xDB {
            let body = raw.get(i.checked_add(4)?..i.checked_add(2)?.checked_add(len)?)?;
            let mut at = 0usize;
            while let Some(&pq_tq) = body.get(at) {
                let wide = pq_tq >> 4 != 0;
                let n = if wide { 128 } else { 64 };
                let table = body.get(at.checked_add(1)?..at.checked_add(1)?.checked_add(n)?)?;
                if pq_tq & 0x0F == 0 {
                    let values = if wide {
                        table
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .map(|&[a, b]| u16::from_be_bytes([a, b]))
                            .collect()
                    } else {
                        table.iter().map(|&v| u16::from(v)).collect()
                    };
                    return Some((values, wide));
                }
                at = at.checked_add(1)?.checked_add(n)?;
            }
        }
        i = i.checked_add(2)?.checked_add(len)?;
    }
    None
}

/// Zigzag position → natural (row-major) position in an 8 × 8 block.
const ZIGZAG: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// A JPEG's 8-bit luminance table in natural order, for reuse by the
/// encoder.
fn luma_table(raw: &[u8]) -> Option<[u16; 64]> {
    let (values, wide) = dqt_luma(raw)?;
    if wide {
        return None;
    }
    let mut out = [0u16; 64];
    for (&v, &at) in values.iter().zip(&ZIGZAG) {
        *out.get_mut(usize::from(at))? = v.max(1);
    }
    Some(out)
}

/// Below this width of the quality range the SSIM search stops and takes
/// the range's top, which is known to pass (D136).
const SSIM_STEP: u8 = 3;

/// The JPEG `encode` makes of `px` (`w×h`, `comps` components): at
/// `p.quality`, or with `p.ssim` at the lowest quality from
/// `p.min_quality` up whose mean SSIM against `px` reaches the target,
/// found by bisection (about four encodes). When none does, `p.quality`.
fn by_ssim(
    p: &Pixels,
    px: &[u8],
    w: usize,
    h: usize,
    comps: usize,
    encode: &dyn Fn(u8) -> Option<Vec<u8>>,
) -> Option<Vec<u8>> {
    by_ssim_then(p, px, w, h, comps, encode, None)
}

/// [`by_ssim`] where the search is made with `probe` and the JPEG returned
/// is `write`'s at the quality found (`None`: the probe's own). A `write`
/// that stores the same coefficients as `probe` (D215) decodes to the same
/// samples, so the quality and SSIM are what searching with `write` would
/// have found, with cheaper encodes and decodes.
fn by_ssim_then(
    p: &Pixels,
    px: &[u8],
    w: usize,
    h: usize,
    comps: usize,
    probe: &dyn Fn(u8) -> Option<Vec<u8>>,
    write: Option<&dyn Fn(u8) -> Option<Vec<u8>>>,
) -> Option<Vec<u8>> {
    let written = |q: u8| write.map_or_else(|| probe(q), |w| w(q));
    if p.ssim == 0 {
        return written(p.quality);
    }
    let target = f64::from(p.ssim) / 1000.0;
    let reference = gray_of(px, comps);
    let (mut lo, mut hi) = (p.min_quality.min(p.quality), p.quality);
    let mut best = None;
    while hi.saturating_sub(lo) > SSIM_STEP {
        let mid = lo.saturating_add(hi.saturating_sub(lo) / 2);
        let data = probe(mid)?;
        let got = decoded_gray(&data, w, h, comps).map_or(0.0, |g| ssim(&reference, &g, w, h));
        if got >= target {
            hi = mid;
            best = Some((mid, data));
        } else {
            lo = mid.saturating_add(1);
        }
    }
    match best {
        // The probe's own JPEG is the one written.
        Some((_, data)) if write.is_none() => Some(data),
        Some((q, _)) => written(q),
        None => written(p.quality),
    }
}

/// One gray sample per pixel: `px` itself for one component.
fn gray_of(px: &[u8], comps: usize) -> std::borrow::Cow<'_, [u8]> {
    match comps {
        1 => std::borrow::Cow::Borrowed(px),
        _ => std::borrow::Cow::Owned(to_gray(px, comps, &NO_DECODE)),
    }
}

/// The gray of a JPEG made by [`by_ssim`]'s encoders, as [`gray_of`]
/// takes it from the source (a colour JPEG's Y channel is that luma).
fn decoded_gray(data: &[u8], w: usize, h: usize, comps: usize) -> Option<Vec<u8>> {
    match comps {
        1 => decode_jpeg(data, w, h, 1),
        3 => decode_jpeg_luma(data, w, h),
        _ => Some(to_gray(&decode_jpeg(data, w, h, comps)?, comps, &NO_DECODE)),
    }
}

/// Mean SSIM of two `w×h` gray images over non-overlapping 8×8 blocks,
/// with the constants of Wang, Bovik, Sheikh and Simoncelli, "Image
/// quality assessment: from error visibility to structural similarity"
/// (IEEE Trans. Image Processing, 2004): K1 0.01, K2 0.03, L 255, and
/// sample (n − 1) variances. 0 when the sizes don't match or there is no
/// full block, so the search keeps its top quality.
fn ssim(a: &[u8], b: &[u8], w: usize, h: usize) -> f64 {
    const C1: f64 = (0.01 * 255.0) * (0.01 * 255.0);
    const C2: f64 = (0.03 * 255.0) * (0.03 * 255.0);
    let Some(n) = w.checked_mul(h) else {
        return 0.0;
    };
    let Some(band) = w.checked_mul(8) else {
        return 0.0;
    };
    if a.len() != n || b.len() != n || w < 8 || h < 8 {
        return 0.0;
    }
    let mut sums = vec![[0.0f64; 5]; w / 8];
    let (mut total, mut blocks) = (0.0, 0.0);
    for (ba, bb) in a.chunks_exact(band).zip(b.chunks_exact(band)) {
        sums.fill([0.0; 5]);
        for (ra, rb) in ba.chunks_exact(w).zip(bb.chunks_exact(w)) {
            for (s, (ca, cb)) in sums
                .iter_mut()
                .zip(ra.as_chunks::<8>().0.iter().zip(rb.as_chunks::<8>().0))
            {
                for (&x, &y) in ca.iter().zip(cb) {
                    let (x, y) = (f64::from(x), f64::from(y));
                    let [sx, sy, sxx, syy, sxy] = s;
                    *sx += x;
                    *sy += y;
                    *sxx += x * x;
                    *syy += y * y;
                    *sxy += x * y;
                }
            }
        }
        for &[sx, sy, sxx, syy, sxy] in &sums {
            let (mx, my) = (sx / 64.0, sy / 64.0);
            let vx = (sxx - sx * mx) / 63.0;
            let vy = (syy - sy * my) / 63.0;
            let cov = (sxy - sx * my) / 63.0;
            total += (2.0 * mx * my + C1) * (2.0 * cov + C2)
                / ((mx * mx + my * my + C1) * (vx + vy + C2));
            blocks += 1.0;
        }
    }
    if blocks > 0.0 { total / blocks } else { 0.0 }
}

/// Each entry the larger of `source`'s and the standard luminance table
/// scaled to `quality` as the encoder scales it (both natural order).
fn coarser(source: &[u16; 64], quality: u8) -> [u16; 64] {
    let q = u32::from(quality.clamp(1, 100));
    let scale = if q < 50 {
        5000u32.checked_div(q).unwrap_or(5000)
    } else {
        200u32.saturating_sub(q.saturating_mul(2))
    };
    let mut std = [0u16; 64];
    for (&v, &at) in STD_LUMA.iter().zip(&ZIGZAG) {
        let v = (u32::from(v).saturating_mul(scale).saturating_add(50) / 100).clamp(1, 255);
        if let Some(slot) = std.get_mut(usize::from(at)) {
            *slot = u16::try_from(v).unwrap_or(255);
        }
    }
    let mut out = *source;
    for (o, s) in out.iter_mut().zip(std) {
        *o = (*o).max(s);
    }
    out
}

/// A gray JPEG for the grayscale conversion (D134): `table` (natural order)
/// or the standard table at `quality`, with optimised Huffman tables.
fn encode_gray_jpeg(
    px: &[u8],
    w: usize,
    h: usize,
    quality: u8,
    table: Option<&[u16; 64]>,
) -> Option<Vec<u8>> {
    let (w16, h16) = (u16::try_from(w).ok()?, u16::try_from(h).ok()?);
    if px.len() < w.checked_mul(h)? {
        return None;
    }
    let mut out = Vec::new();
    let mut enc = jpeg_encoder::Encoder::new(&mut out, quality.clamp(1, 100));
    if let Some(t) = table {
        use jpeg_encoder::QuantizationTableType::{Custom, Default};
        enc.set_quantization_tables(Custom(Box::new(*t)), Default);
    }
    enc.set_optimized_huffman_tables(true);
    enc.encode_image(JpegSamples::<1>(px, w16, h16)).ok()?;
    Some(out)
}

/// A `w×h` JPEG of `comps` components decoded as the renderer draws it.
pub(crate) fn decode_jpeg(raw: &[u8], w: usize, h: usize, comps: usize) -> Option<Vec<u8>> {
    // zune-jpeg misplaces the samples of a CMYK JPEG that samples another
    // component more finely than its first (D270).
    if comps == 4 {
        let f = jpeg_sampling(raw)?;
        let first = *f.first()?;
        if f.iter()
            .any(|&v| v >> 4 > first >> 4 || v & 15 > first & 15)
        {
            return None;
        }
    }
    let (jw, jh, n, px) = crate::render::decode_jpeg(raw, (w, h))?;
    ((jw, jh, n) == (w, h, comps)).then_some(px)
}

/// A colour JPEG's gray: the Y channel of YCbCr data (Rec. 601 luma,
/// which is what [`luma`] computes); RGB-stored data is decoded and
/// converted.
fn decode_jpeg_luma(raw: &[u8], w: usize, h: usize) -> Option<Vec<u8>> {
    use zune_core::colorspace::ColorSpace;
    use zune_core::options::DecoderOptions;
    use zune_jpeg::JpegDecoder;
    let probe = DecoderOptions::default()
        .set_max_width(w.max(1))
        .set_max_height(h.max(1));
    let mut dec = JpegDecoder::new_with_options(std::io::Cursor::new(raw), probe);
    dec.decode_headers().ok()?;
    if dec.input_colorspace()? != ColorSpace::YCbCr {
        let rgb = decode_jpeg(raw, w, h, 3)?;
        return Some(to_gray(&rgb, 3, &NO_DECODE));
    }
    let info = dec.info()?;
    if usize::from(info.width) != w || usize::from(info.height) != h {
        return None;
    }
    let opts = probe.jpeg_set_out_colorspace(ColorSpace::Luma);
    let mut dec = JpegDecoder::new_with_options(std::io::Cursor::new(raw), opts);
    let px = dec.decode().ok()?;
    (px.len() == w.checked_mul(h)?).then_some(px)
}

pub(crate) fn encode_jpeg(
    px: &[u8],
    w: usize,
    h: usize,
    comps: usize,
    quality: u8,
) -> Option<Vec<u8>> {
    encode_samples(px, w, h, comps, quality, false)
}

/// [`encode_jpeg`]'s coefficients written smaller (D215): optimised Huffman
/// tables, and for colour, progressive in two scans per component (the DC
/// coefficients, then the other 63). A decoder gives the same samples as it
/// does for [`encode_jpeg`]'s data at the same quality, so that is what a
/// quality search can use. Colour is progressive because the encoder
/// writes optimised tables of a baseline image as one scan per component,
/// which the renderer's decoder reads as zeros for 4:2:0 images. The
/// encoder's default of four scans is larger than two.
pub(crate) fn encode_jpeg_packed(
    px: &[u8],
    w: usize,
    h: usize,
    comps: usize,
    quality: u8,
) -> Option<Vec<u8>> {
    encode_samples(px, w, h, comps, quality, true)
}

/// Both of the above: the second when `packed`.
fn encode_samples(
    px: &[u8],
    w: usize,
    h: usize,
    comps: usize,
    quality: u8,
    packed: bool,
) -> Option<Vec<u8>> {
    let (w16, h16) = (u16::try_from(w).ok()?, u16::try_from(h).ok()?);
    if !matches!(comps, 1 | 3 | 4) || px.len() < w.checked_mul(h)?.checked_mul(comps)? {
        return None;
    }
    let mut out = Vec::new();
    let mut enc = jpeg_encoder::Encoder::new(&mut out, quality);
    enc.set_optimized_huffman_tables(packed);
    if packed && comps > 1 {
        enc.set_progressive_scans(2);
    }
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
            min_quality: 40,
            ssim: 955,
            keep_below: 1e9,
            gray: false,
            lossless: false,
            decode: NO_DECODE,
            table: None,
            scan: None,
            psnr: 0,
            line_art: false,
            budget: false,
        }
    }

    #[test]
    fn ssim_is_one_for_equal_images_and_falls_with_noise() {
        let (w, h) = (64, 48);
        let img: Vec<u8> = (0..w * h)
            .map(|i| ((i % w) * 3 + (i / w) * 2) as u8)
            .collect();
        assert!((ssim(&img, &img, w, h) - 1.0).abs() < 1e-9);
        let noisy: Vec<u8> = img
            .iter()
            .enumerate()
            .map(|(i, &v)| v.saturating_add(((i * 7919) % 31) as u8))
            .collect();
        let s = ssim(&img, &noisy, w, h);
        assert!(s > 0.0 && s < 0.99, "{s}");
        // Sizes that don't match, or no full block: 0, so nothing passes.
        assert_eq!(ssim(&img, &img[1..], w, h), 0.0);
        assert_eq!(ssim(&img[..7 * w], &img[..7 * w], w, 7), 0.0);
    }

    #[test]
    fn ssim_search_bisects_within_its_range() {
        let (w, h) = (96, 64);
        let px: Vec<u8> = (0..w * h * 3)
            .map(|i| {
                (128.0 + 60.0 * ((i / 3 % w) as f64 * 0.1).sin() + ((i * 7919) % 9) as f64) as u8
            })
            .collect();
        let p = Pixels {
            w,
            h,
            comps: 3,
            tw: w,
            th: h,
            quality: 90,
            min_quality: 20,
            ssim: 950,
            ..pixels()
        };
        let calls = std::cell::RefCell::new(Vec::new());
        let encode = |q: u8| {
            calls.borrow_mut().push(q);
            encode_jpeg(&px, w, h, 3, q)
        };
        let out = by_ssim(&p, &px, w, h, 3, &encode).unwrap();
        let tried = calls.borrow().clone();
        // About four encodes over a range of 70, each inside it; the result
        // is one of them and similar enough.
        assert!(tried.len() <= 6, "{tried:?}");
        assert!(tried.iter().all(|q| (20..=90).contains(q)), "{tried:?}");
        let q = tried
            .iter()
            .copied()
            .find(|&q| encode_jpeg(&px, w, h, 3, q).as_ref() == Some(&out))
            .unwrap();
        let got = ssim(
            &to_gray(&px, 3, &NO_DECODE),
            &decode_jpeg_luma(&out, w, h).unwrap(),
            w,
            h,
        );
        assert!(got >= 0.95 && q < 90, "quality {q}, SSIM {got}");
        // Without a target, one encode at `quality`.
        calls.borrow_mut().clear();
        let fixed = Pixels { ssim: 0, ..p };
        assert_eq!(
            by_ssim(&fixed, &px, w, h, 3, &encode),
            encode_jpeg(&px, w, h, 3, 90)
        );
        assert_eq!(*calls.borrow(), [90]);
    }

    #[test]
    fn jobs_round_trip_their_wire_format() {
        let px = [0u8, 100, 200, 255, 50, 150, 0, 255].to_vec();
        let jobs = [
            Job::Raw(pixels(), None, px.clone()),
            Job::Raw(
                Pixels {
                    gray: true,
                    table: Some([7; 64]),
                    ..pixels()
                },
                None,
                px.clone(),
            ),
            Job::Palette {
                comps: 3,
                lookup: vec![1, 2, 3, 4, 5, 6],
            },
            Job::Raw(pixels(), Some(vec![0, 255]), vec![0b1010_0000, 0b0101_0000]),
            Job::Jpeg(pixels(), vec![0xFF, 0xD8, 0xFF, 0xD9]),
            Job::Jpeg(
                Pixels {
                    scan: Some(Scan {
                        w: 3,
                        h: 1,
                        keep_below: 77.5,
                    }),
                    ..pixels()
                },
                vec![0xFF, 0xD8, 0xFF, 0xD9],
            ),
            Job::Bilevel {
                w: 8,
                h: 1,
                keep_below: 100,
                data: vec![0xF0],
            },
            Job::Raw(
                Pixels {
                    psnr: 400,
                    line_art: true,
                    ..pixels()
                },
                None,
                px.clone(),
            ),
            Job::Raw(
                Pixels {
                    gray: true,
                    budget: true,
                    keep_below: 1234.0,
                    ..pixels()
                },
                None,
                px.clone(),
            ),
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
                gray: true,
                data: vec![9; 10],
            },
            Outcome::Flate {
                w: 5,
                h: 6,
                data: vec![1; 4],
            },
            Outcome::Palette(vec![0, 128, 255]),
            Outcome::Scan {
                w: 7,
                h: 8,
                levels: [12, 240],
                data: vec![2; 5],
            },
            Outcome::Indexed {
                w: 9,
                h: 2,
                bpc: 4,
                lookup: vec![1, 2, 3, 4, 5, 6],
                data: vec![3; 7],
            },
        ] {
            assert_eq!(Outcome::decode(&out.encode()), Some(out));
        }
        assert_eq!(Outcome::decode(&[7]), None);
        // An Indexed outcome with a bit depth images can't have.
        let mut bad = Outcome::Indexed {
            w: 1,
            h: 1,
            bpc: 3,
            lookup: vec![0; 3],
            data: vec![0],
        }
        .encode();
        assert_eq!(Outcome::decode(&bad), None);
        bad.truncate(10);
        assert_eq!(Outcome::decode(&bad), None);
    }

    /// A 640×480 page of text-like strokes: ink 20 and paper 235, each
    /// stroke edge one anti-aliased pixel, with `noise` added.
    #[allow(clippy::arithmetic_side_effects, clippy::indexing_slicing)]
    fn page(noise: i32) -> Vec<u8> {
        let (w, h) = (640usize, 480usize);
        let mut seed = 0x2545_F491u32;
        let mut rnd = move |n: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed % n
        };
        let mut px = vec![235i32; w * h];
        for line in 0..h / 30 {
            let mut x = 8;
            while x + 16 < w {
                let (gw, y0) = (rnd(9) as usize + 4, line * 30 + 4);
                for y in y0..y0 + 10 {
                    for xx in x - 1..=x + gw {
                        let edge = xx < x || xx == x + gw;
                        if let Some(v) = px.get_mut(y * w + xx) {
                            *v = if edge { 128 } else { 20 };
                        }
                    }
                }
                x += gw + rnd(7) as usize + 4;
            }
        }
        px.iter()
            .map(|&v| {
                let n = if noise > 0 {
                    rnd(2 * noise as u32 + 1) as i32 - noise
                } else {
                    0
                };
                (v + n).clamp(0, 255) as u8
            })
            .collect()
    }

    #[test]
    #[allow(clippy::arithmetic_side_effects, clippy::indexing_slicing)]
    fn scan_stats_accept_text_and_reject_gray_areas_and_photos() {
        let (w, h) = (640, 480);
        for noise in [0, 12] {
            let st = ScanStats::of(&page(noise), w, h).unwrap();
            assert!(st.bilevel(), "noise {noise}: {st:?}");
            assert!(st.ink <= 40 && st.paper >= 220, "{st:?}");
            assert!((40..200).contains(&st.cut), "{st:?}");
        }
        // A 40-pixel square of mid gray: one tile is off-level throughout.
        let mut px = page(0);
        for y in 100..140 {
            for x in 300..340 {
                px[y * w + x] = 140;
            }
        }
        let st = ScanStats::of(&px, w, h).unwrap();
        assert!(
            !st.bilevel() && st.tile_off > 0.5 && st.mid < SCAN_MAX_MID,
            "{st:?}"
        );
        // A light gray fill next to white paper is off-level too.
        let mut px = page(0);
        for y in 200..260 {
            for x in 0..200 {
                px[y * w + x] = 200;
            }
        }
        assert!(!ScanStats::of(&px, w, h).unwrap().bilevel());
        // A smooth gradient.
        let ramp: Vec<u8> = (0..w * h).map(|i| ((i % w) * 255 / w) as u8).collect();
        assert!(!ScanStats::of(&ramp, w, h).unwrap().bilevel());
        // Gray ink: too far from black to become it.
        let light: Vec<u8> = page(0).iter().map(|&v| v.max(100)).collect();
        assert!(!ScanStats::of(&light, w, h).unwrap().bilevel());
        // One gray level, or a strip narrower than a tile: no verdict.
        assert_eq!(ScanStats::of(&[200u8; 64 * 64], 64, 64), None);
        assert_eq!(ScanStats::of(&page(0)[..20 * 480], 20, 480), None);
        assert_eq!(ScanStats::of(&[0, 255], 3, 1), None);
    }

    #[test]
    #[allow(clippy::indexing_slicing)]
    fn neutral_allows_a_few_colourful_pixels() {
        // 1,000 pixels: two may be colourful.
        let mut px = vec![200u8; 3000];
        assert!(neutral(&px, 3, &NO_DECODE));
        px[0] = 255; // (255, 200, 200): chroma 55
        px[3] = 255;
        px[6] = 230; // chroma 30: neutral enough
        assert!(neutral(&px, 3, &NO_DECODE));
        px[9] = 255;
        assert!(!neutral(&px, 3, &NO_DECODE));
        // CMYK through the renderer's conversion: pure cyan is colourful,
        // pure black isn't.
        let mut cmyk = [0u8, 0, 0, 255].repeat(1000);
        assert!(neutral(&cmyk, 4, &NO_DECODE));
        cmyk[..12].copy_from_slice(&[255, 0, 0, 0].repeat(3));
        assert!(!neutral(&cmyk, 4, &NO_DECODE));
        assert!(neutral(&[9; 4], 1, &NO_DECODE));
        // A faint tint: on 160 pixels, not on more, but dark ones are ink.
        let page = |n: usize, tint: [u8; 3]| [tint.repeat(n), vec![240; 3 * (1000 - n)]].concat();
        assert!(neutral(&page(160, [240, 235, 225]), 3, &NO_DECODE));
        assert!(!neutral(&page(161, [240, 235, 225]), 3, &NO_DECODE));
        assert!(neutral(&page(900, [30, 25, 15]), 3, &NO_DECODE));
    }

    #[test]
    fn running_a_job_is_deterministic_and_safe_on_garbage() {
        let job = Job::Raw(
            pixels(),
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
        assert_eq!(run(&Job::Raw(p, None, vec![0; 8])), Outcome::Keep);
        // Malformed bytes keep the image instead of failing.
        assert_eq!(run_image_job(b"not a job"), Outcome::Keep.encode());
        assert_eq!(run_image_job(&[]), Outcome::Keep.encode());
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
    fn packed_jpegs_decode_to_the_same_samples_and_are_smaller() {
        // D215. The renderer's decoder reads a baseline 4:2:0 image with
        // optimised tables as zeros, so colour is written progressive; for
        // every kind and size the samples must still be the plain
        // encoding's.
        let mut seed = 0x9E37_79B9u32;
        let mut noise = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            i32::from((seed >> 24) as u8 % 17) - 8
        };
        let mut total = (0usize, 0usize);
        for (w, h) in [(1, 1), (7, 3), (16, 16), (33, 9), (97, 61), (160, 120)] {
            for comps in [1, 3, 4] {
                for quality in [30, 75, 95] {
                    let px: Vec<u8> = (0..w * h * comps)
                        .map(|i| {
                            let (x, y, c) = (i / comps % w, i / comps / w, i % comps);
                            let v = 40 * c as i32 + (x * 3 + y * 2) as i32 % 200 + noise();
                            v.clamp(0, 255) as u8
                        })
                        .collect();
                    let plain = encode_jpeg(&px, w, h, comps, quality).unwrap();
                    let packed = encode_jpeg_packed(&px, w, h, comps, quality).unwrap();
                    let want = decode_jpeg(&plain, w, h, comps).unwrap();
                    let got = decode_jpeg(&packed, w, h, comps).unwrap();
                    assert!(
                        got == want,
                        "{comps} components, {w}×{h}, quality {quality}"
                    );
                    if w * h >= 16 * 16 {
                        total = (total.0 + plain.len(), total.1 + packed.len());
                    }
                }
            }
        }
        assert!(
            (total.1 as f64) < 0.95 * total.0 as f64,
            "{} against {}",
            total.1,
            total.0
        );
        // The same refusals as `encode_jpeg`.
        assert_eq!(encode_jpeg_packed(&[0; 5], 2, 3, 1, 90), None);
        assert_eq!(encode_jpeg_packed(&[0; 8], 2, 2, 2, 90), None);
    }

    #[test]
    fn ssim_search_writes_the_packed_jpeg_at_the_quality_it_found() {
        let (w, h) = (96, 64);
        let px: Vec<u8> = (0..w * h * 3)
            .map(|i| {
                (128.0 + 60.0 * ((i / 3 % w) as f64 * 0.1).sin() + ((i * 7919) % 9) as f64) as u8
            })
            .collect();
        let p = Pixels {
            w,
            h,
            comps: 3,
            tw: w,
            th: h,
            quality: 90,
            min_quality: 20,
            ssim: 950,
            ..pixels()
        };
        let plain = |q| encode_jpeg(&px, w, h, 3, q);
        let packed = |q| encode_jpeg_packed(&px, w, h, 3, q);
        let out = by_ssim_then(&p, &px, w, h, 3, &plain, Some(&packed)).unwrap();
        // The quality is the one searching with the plain encoding finds.
        let q = (20..=90)
            .find(|&q| packed(q).as_ref() == Some(&out))
            .unwrap();
        let by_plain = by_ssim(&p, &px, w, h, 3, &plain).unwrap();
        assert_eq!(plain(q), Some(by_plain));
        assert!(q < 90);
        // Without a target, one write at `quality`.
        let fixed = Pixels { ssim: 0, ..p };
        assert_eq!(
            by_ssim_then(&fixed, &px, w, h, 3, &plain, Some(&packed)),
            packed(90)
        );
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
    fn source_tables_are_read_back_and_reused() {
        let px: Vec<u8> = (0..32 * 32).map(|i| (i * 7 % 256) as u8).collect();
        assert_eq!(luma_table(&[0xFF, 0xD8, 0xFF, 0xD9]), None);
        assert_eq!(luma_table(b"not a jpeg"), None);
        // The table read back in natural order re-encodes to the same table.
        let j = encode_jpeg(&px, 32, 32, 1, 60).unwrap();
        let t = luma_table(&j).unwrap();
        let again = encode_gray_jpeg(&px, 32, 32, 90, Some(&t)).unwrap();
        assert_eq!(luma_table(&again), Some(t));
        // The coarser of a quality-60 source and quality 75 is the source;
        // of the source and quality 40, quality 40's table.
        assert_eq!(coarser(&t, 75), t);
        let q40 = luma_table(&encode_jpeg(&px, 32, 32, 1, 40).unwrap()).unwrap();
        assert_eq!(coarser(&t, 40), q40);
    }

    #[test]
    fn cmyk_gray_follows_decode_and_the_cache_never_misreads() {
        let inv = [1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0];
        // Stored 255 with an inverting /Decode is no ink: white.
        assert_eq!(cmyk_gray([255; 4], &inv), 255);
        assert!(cmyk_gray([255, 255, 255, 0], &inv) < 64, "K is near black");
        // Every key, including 0 and u32::MAX, converts as it would uncached.
        let px = [
            0, 0, 0, 0, 255, 255, 255, 255, 0, 0, 0, 0, 10, 20, 30, 40, 255, 255, 255, 255,
        ];
        let want: Vec<u8> = px
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&p| cmyk_gray(p, &NO_DECODE))
            .collect();
        assert_eq!(to_gray(&px, 4, &NO_DECODE), want);
        assert_eq!(
            to_gray(&[255, 0, 0, 0, 255, 0], 3, &NO_DECODE),
            vec![76, 150]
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
