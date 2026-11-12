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
//! re-encoded losslessly as CCITT G4 instead, never resampled.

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
}

impl Default for ImageOptions {
    fn default() -> Self {
        ImageOptions {
            quality: 75,
            max_dpi: Some(150),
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
fn components(doc: &Document, cs: Option<&Object>) -> Option<usize> {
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

fn int_of(doc: &Document, o: Option<&Object>) -> Option<usize> {
    match doc.resolve(o?).ok()? {
        Object::Integer(i) => usize::try_from(*i).ok(),
        _ => None,
    }
}

/// An `/Indexed` colour space: its base (as written), the base's
/// component count and the lookup table.
struct Indexed {
    base: Object,
    comps: usize,
    lookup: Vec<u8>,
}

fn indexed(doc: &Document, cs: Option<&Object>) -> Option<Indexed> {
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

/// Re-encode a bilevel image (1-bit gray or an image mask) as CCITT G4,
/// sample for sample, when that is smaller.
fn bilevel(doc: &Document, s: &Stream, raw: &[u8]) -> Option<(Dict, Vec<u8>)> {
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
    let g4 = crate::ccitt::encode_g4(&data, w, h)?;
    if g4.len() >= raw.len() {
        return None;
    }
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

/// Recompress one image stream. Returns the new dictionary (without
/// `/Length`) and the new data, or `None` to keep the stream as it is.
pub(crate) fn recompress(
    doc: &Document,
    s: &Stream,
    raw: &[u8],
    place: Placement,
    opts: &ImageOptions,
) -> Option<(Dict, Vec<u8>)> {
    let d = &s.dict;
    let truthy = |k: &[u8]| matches!(d.get(k), Some(Object::Bool(true)));
    if matches!(d.get(b"Mask"), Some(Object::Array(_))) || d.get(b"F").is_some() {
        return None;
    }
    let bpc = int_of(doc, d.get(b"BitsPerComponent"));
    let cs = d.get(b"ColorSpace");
    if truthy(b"ImageMask") || (bpc == Some(1) && components(doc, cs) == Some(1)) {
        return bilevel(doc, s, raw);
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
    // A /Decode array maps samples linearly, so it survives averaging and
    // re-encoding of direct CMYK samples (Adobe inverted CMYK JPEGs carry
    // one). Elsewhere it is kept out of scope.
    if d.get(b"Decode").is_some() && (comps != 4 || ix.is_some()) {
        return None;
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
    let filter = single_filter(d)?;
    let pixels = match filter {
        b"DCTDecode" | b"DCT" if ix.is_none() => {
            if d.get(b"DecodeParms").is_some() || d.get(b"DP").is_some() {
                return None; // ColorTransform overrides
            }
            decode_jpeg(raw, w, h, comps)?
        }
        b"FlateDecode" | b"Fl" => {
            let px = doc.decoded(s).ok()?;
            // Indexed data is judged against its packed size.
            let unpacked = match &ix {
                Some(_) => (w.checked_mul(bpc)?.checked_add(7)? / 8).checked_mul(h)?,
                None => samples,
            };
            if (raw.len() as f64) < MIN_FLATE_RATIO * unpacked as f64 {
                return None;
            }
            match &ix {
                Some(ix) => expand_indexed(&px, w, h, bpc, ix)?,
                None => {
                    if px.len() < samples {
                        return None;
                    }
                    let mut px = px;
                    px.truncate(samples);
                    px
                }
            }
        }
        _ => return None,
    };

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
    let pixels = if resized {
        downsample(&pixels, w, h, comps, tw, th)
    } else {
        pixels
    };
    let jpeg = encode_jpeg(&pixels, tw, th, comps, opts.quality.clamp(1, 100))?;
    let keep_below = if resized || !matches!(filter, b"DCTDecode" | b"DCT") {
        raw.len() as f64
    } else {
        raw.len() as f64 * (1.0 - MIN_JPEG_SAVING)
    };
    if jpeg.len() as f64 >= keep_below {
        return None;
    }
    let mut nd = d.clone();
    nd.remove(b"DecodeParms");
    nd.remove(b"DP");
    nd.insert(Name::from("Filter"), Object::Name(Name::from("DCTDecode")));
    nd.insert(Name::from("Width"), int(tw));
    nd.insert(Name::from("Height"), int(th));
    if let Some(ix) = ix {
        nd.insert(Name::from("ColorSpace"), ix.base);
        nd.insert(Name::from("BitsPerComponent"), int(8));
    }
    Some((nd, jpeg))
}

fn int(n: usize) -> Object {
    Object::Integer(i64::try_from(n).unwrap_or(i64::MAX))
}

/// Sampling factors (`H << 4 | V`) of each component in a JPEG's frame
/// header.
fn jpeg_sampling(raw: &[u8]) -> Option<Vec<u8>> {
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

fn decode_jpeg(raw: &[u8], w: usize, h: usize, comps: usize) -> Option<Vec<u8>> {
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
    let mut dec = JpegDecoder::new_with_options(raw, opts);
    dec.decode_headers().ok()?;
    // Gray, YCbCr/RGB, or CMYK stored as is (no Adobe colour transform).
    // CMYK comes back as the stored samples, which PDF readers take as is
    // too; YCCK is not decoded.
    match dec.get_input_colorspace()? {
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

fn encode_jpeg(px: &[u8], w: usize, h: usize, comps: usize, quality: u8) -> Option<Vec<u8>> {
    use jpeg_encoder::{ColorType, Encoder};
    let (w16, h16) = (u16::try_from(w).ok()?, u16::try_from(h).ok()?);
    let mut out = Vec::new();
    let enc = Encoder::new(&mut out, quality);
    match comps {
        1 => enc.encode(px, w16, h16, ColorType::Luma).ok()?,
        3 => enc.encode(px, w16, h16, ColorType::Rgb).ok()?,
        // The encoder stores 255 − v with an Adobe marker (transform 0);
        // PDF readers take stored CMYK samples as is, so pass 255 − v to
        // store v itself.
        4 => {
            let inv: Vec<u8> = px.iter().map(|v| !v).collect();
            let mut enc = enc;
            enc.set_sampling_factor(jpeg_encoder::SamplingFactor::R_4_4_4);
            enc.encode(&inv, w16, h16, ColorType::Cmyk).ok()?
        }
        _ => return None,
    }
    Some(out)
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
