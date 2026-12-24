//! Images for drawing (#117, D67): image XObjects, inline images and
//! stencil masks, decoded into [`Raster`]s that a device samples.
//!
//! Every colour space the renderer knows (§8.6), 1–16 bits per component,
//! `/Decode` arrays, stencil masks (`/ImageMask`), colour-key `/Mask`
//! arrays, explicit `/Mask` images and `/SMask` (with `/Matte`) are read
//! here, `DCTDecode` data goes through `zune-jpeg`, and `CCITTFaxDecode`
//! through [`crate::ccitt::decode`] (D110), and `JBIG2Decode` through
//! the render's [`Codecs`] (D112), as is `JPXDecode` (D113), with the
//! JPEG 2000 data's own colour space and alpha (`/SMaskInData`).
//!
//! An image far larger than the area it's drawn on is box-filtered down
//! while it's converted, to whole multiples of that area, so a thumbnail
//! of a scanned page holds a thumbnail-sized raster, not the scan.

use super::colour::{ColourSpace, Intent};
use super::path::Path;
use crate::codecs::Codecs;
use crate::content::number;
use crate::document::Document;
use crate::object::{Dict, Name, Object, Stream};

/// Most source pixels an image (or its mask) may have; larger ones are
/// not drawn.
const MAX_PIXELS: usize = 1 << 28;

/// A decoded image, ready to draw.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Raster {
    pub w: usize,
    pub h: usize,
    /// Premultiplied RGBA, row-major; or, for a stencil mask, one coverage
    /// byte per pixel.
    pub data: Vec<u8>,
    pub stencil: bool,
    /// `/Interpolate`: smooth even when enlarged.
    pub smooth: bool,
    /// The image's width and height in raster pixels. A reduced image whose
    /// size isn't a multiple of its box factor ends in a partial block
    /// (3,507 rows halved are 1,753.5 rows of raster), so it covers a
    /// fraction of its last pixel; drawing over the whole raster instead
    /// would shift rows by up to half a block towards that edge.
    pub extent: (f64, f64),
}

impl Raster {
    /// Bytes held.
    pub fn bytes(&self) -> usize {
        self.data.len()
    }
}

/// Where an image's data is.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Data<'a> {
    Stream(&'a Stream),
    /// Inline image data (`BI … ID … EI`), still encoded.
    Inline(&'a [u8]),
}

/// An image dictionary: an XObject's, or an inline image's with its
/// abbreviated keys (§8.9.7 table 91).
#[derive(Clone, Copy)]
struct Src<'a> {
    doc: &'a Document,
    dict: &'a Dict,
    data: Data<'a>,
    codecs: &'a Codecs,
}

impl<'a> Src<'a> {
    fn get(&self, long: &[u8], short: &[u8]) -> Option<&'a Object> {
        let o = match self.data {
            // The abbreviation wins when both are given, as in viewers.
            Data::Inline(_) => self.dict.get(short).or_else(|| self.dict.get(long)),
            Data::Stream(_) => self.dict.get(long),
        }?;
        self.doc.resolve(o).ok()
    }

    fn int(&self, long: &[u8], short: &[u8]) -> Option<usize> {
        let v = number(self.get(long, short)?)?;
        (v.is_finite() && v >= 0.0).then(|| v.min(1e12) as usize)
    }

    fn flag(&self, long: &[u8], short: &[u8]) -> bool {
        matches!(self.get(long, short), Some(Object::Bool(true)))
    }

    fn nums(&self, long: &[u8], short: &[u8]) -> Option<Vec<f64>> {
        match self.get(long, short)? {
            Object::Array(a) => Some(
                a.iter()
                    .map(|o| self.doc.resolve(o).ok().and_then(number).unwrap_or(0.0))
                    .collect(),
            ),
            _ => None,
        }
    }
}

/// Whether an image dictionary is a stencil mask.
pub(crate) fn is_stencil(doc: &Document, dict: &Dict, data: Data<'_>) -> bool {
    static NONE: Codecs = Codecs::none();
    Src {
        doc,
        dict,
        data,
        codecs: &NONE,
    }
    .flag(b"ImageMask", b"IM")
}

/// An image's samples after its filters.
struct Samples {
    w: usize,
    h: usize,
    /// Components per pixel, when the data says (JPEG).
    n: Option<usize>,
    /// Bits per component, when the data says (JPEG: 8).
    bpc: Option<usize>,
    data: Vec<u8>,
    /// The full size and the scale, when a JPEG was decoded at 1/scale
    /// (D90): `w × h` is then the full size divided by it, rounded up.
    full: Option<(usize, usize, usize)>,
    /// The colour space the data gives (JPEG 2000's JP2 header), used
    /// when the dictionary gives none.
    space: Option<ColourSpace>,
    /// An alpha plane in the data (JPEG 2000), `w × h` samples, for
    /// `/SMaskInData`.
    alpha: Option<Vec<u8>>,
}

impl Samples {
    /// A stencil whose data decoded to 8-bit samples (JPEG 2000, or a
    /// JPEG): the first component of each pixel, at least 128 being 1,
    /// packed as the 1-bit rows a stencil reads. Codecs that give bits
    /// (CCITT, JBIG2) and unfiltered data are left as they are.
    fn pack_bits(&mut self) {
        if self.bpc != Some(8) {
            return;
        }
        let n = self.n.unwrap_or(1).max(1);
        let stride = self.w.div_ceil(8);
        let mut out = vec![0u8; stride.saturating_mul(self.h)];
        for (y, row) in out.chunks_mut(stride.max(1)).enumerate() {
            let start = y.saturating_mul(self.w).saturating_mul(n);
            let px = self.data.get(start..).unwrap_or_default();
            for (x, p) in px.chunks(n).take(self.w).enumerate() {
                if p.first().is_some_and(|v| *v >= 128)
                    && let Some(b) = row.get_mut(x / 8)
                {
                    *b |= 0x80 >> (x % 8);
                }
            }
        }
        self.data = out;
        self.bpc = Some(1);
        self.n = Some(1);
    }
}

/// Names in a `/Filter` or `/DecodeParms` entry, as a list.
fn list(doc: &Document, o: Option<&Object>) -> Vec<Object> {
    match o {
        Some(Object::Array(a)) => a
            .iter()
            .map(|o| doc.resolve(o).cloned().unwrap_or(Object::Null))
            .collect(),
        Some(Object::Null) | None => Vec::new(),
        Some(o) => vec![o.clone()],
    }
}

/// Decode an image's data: every filter, or the filters ahead of a
/// trailing `DCTDecode`, then the JPEG. `None` for codecs not handled
/// yet (#118) and for data that can't be decoded.
/// The image's samples, a JPEG decoded at 1/`scale` (1, 2, 4 or 8) where
/// it can be (D90).
fn samples(src: &Src<'_>, w: usize, h: usize, scale: usize, indexed: bool) -> Option<Samples> {
    let filters = list(src.doc, src.get(b"Filter", b"F"));
    let parms = list(src.doc, src.get(b"DecodeParms", b"DP"));
    let last = filters.last().and_then(Object::as_name).unwrap_or_default();
    let codec = match last {
        b"DCTDecode" | b"DCT" | b"CCITTFaxDecode" | b"CCF" => true,
        b"JBIG2Decode" if src.codecs.has_jbig2() => true,
        b"JPXDecode" if src.codecs.has_jpx() => true,
        b"JPXDecode" | b"JBIG2Decode" => return None,
        _ => false,
    };
    let fax = matches!(last, b"CCITTFaxDecode" | b"CCF");
    let raw: &[u8] = match src.data {
        Data::Stream(s) => src.doc.raw(s).ok()?,
        Data::Inline(d) => d,
    };
    if !codec {
        let data = match src.data {
            Data::Stream(s) => src.doc.decoded(s).ok()?,
            Data::Inline(_) => {
                let mut d = Dict::new();
                d.insert(Name::new(&b"Filter"[..]), Object::Array(filters));
                d.insert(Name::new(&b"DecodeParms"[..]), Object::Array(parms));
                src.doc.decode_bytes(raw, &d, 0).ok()?
            }
        };
        return Some(Samples {
            w,
            h,
            n: None,
            bpc: None,
            data,
            full: None,
            space: None,
            alpha: None,
        });
    }
    let k = filters.len().saturating_sub(1);
    let mut d = Dict::new();
    d.insert(
        Name::new(&b"Filter"[..]),
        Object::Array(filters.get(..k).unwrap_or_default().to_vec()),
    );
    d.insert(
        Name::new(&b"DecodeParms"[..]),
        Object::Array(parms.get(..k.min(parms.len())).unwrap_or_default().to_vec()),
    );
    let jpeg_data = if k == 0 {
        std::borrow::Cow::Borrowed(raw)
    } else {
        std::borrow::Cow::Owned(src.doc.decode_bytes(raw, &d, 0).ok()?)
    };
    if last == b"JPXDecode" {
        // An Indexed colour space in the dictionary looks the samples up
        // itself, so the image's own palette isn't applied (§7.4.9).
        let img = src.codecs.jpx(
            &jpeg_data,
            &crate::codecs::JpxOptions {
                palette: !indexed,
                scale,
            },
        )?;
        let n = img.channels;
        let per = n.checked_add(usize::from(img.alpha))?;
        if img.width == 0
            || img.height == 0
            || n == 0
            || img.width.checked_mul(img.height)? > MAX_PIXELS
            || img.data.len() != img.width.checked_mul(img.height)?.checked_mul(per)?
        {
            return None;
        }
        let (data, alpha) = if img.alpha {
            let mut colour =
                Vec::with_capacity(img.width.saturating_mul(img.height).saturating_mul(n));
            let mut alpha = Vec::with_capacity(img.width.saturating_mul(img.height));
            for px in img.data.chunks_exact(per) {
                let (c, a) = px.split_at(n);
                colour.extend_from_slice(c);
                alpha.extend_from_slice(a);
            }
            (colour, Some(alpha))
        } else {
            (img.data, None)
        };
        let space = match img.space {
            crate::codecs::JpxSpace::Gray => Some(ColourSpace::Gray),
            crate::codecs::JpxSpace::Rgb => Some(ColourSpace::Rgb),
            crate::codecs::JpxSpace::Cmyk => Some(ColourSpace::Cmyk),
            crate::codecs::JpxSpace::Icc(p) => {
                super::icc::Profile::parse(&p).map(|profile| ColourSpace::Icc {
                    intent: Intent::default(),
                    profile: std::sync::Arc::new(profile),
                    alt: Box::new(ColourSpace::by_components(n)),
                })
            }
            crate::codecs::JpxSpace::Unknown => None,
        }
        .filter(|cs| cs.components() == n);
        return Some(Samples {
            w: img.width,
            h: img.height,
            n: Some(n),
            bpc: Some(8),
            data,
            full: None,
            space,
            alpha,
        });
    }
    if last == b"JBIG2Decode" {
        // `/JBIG2Globals`: a stream of segments shared between images.
        let globals = parms
            .get(k)
            .and_then(Object::as_dict)
            .and_then(|d| d.get(b"JBIG2Globals"))
            .and_then(|o| src.doc.resolve(o).ok())
            .and_then(|o| match o {
                Object::Stream(s) => src.doc.decoded(s).ok(),
                _ => None,
            })
            .unwrap_or_default();
        let img = src.codecs.jbig2(&jpeg_data, &globals)?;
        let stride = img.width.div_ceil(8);
        if img.width == 0
            || img.height == 0
            || img.width.checked_mul(img.height)? > MAX_PIXELS
            || img.data.len() < stride.checked_mul(img.height)?
        {
            return None;
        }
        return Some(Samples {
            w: img.width,
            h: img.height,
            n: Some(1),
            bpc: Some(1),
            data: img.data,
            full: None,
            space: None,
            alpha: None,
        });
    }
    if fax {
        let parm = parms.get(k).and_then(Object::as_dict);
        let int = |key: &[u8]| {
            parm.and_then(|d| d.get(key))
                .and_then(|o| src.doc.resolve(o).ok())
                .and_then(Object::as_integer)
        };
        let flag = |key: &[u8]| {
            parm.and_then(|d| d.get(key))
                .and_then(|o| src.doc.resolve(o).ok())
                .is_some_and(|o| matches!(o, Object::Bool(true)))
        };
        let columns = int(b"Columns")
            .and_then(|c| usize::try_from(c).ok())
            .filter(|c| *c > 0)
            .unwrap_or(1728);
        let rows = int(b"Rows")
            .and_then(|r| usize::try_from(r).ok())
            .filter(|r| *r > 0)
            .unwrap_or(h);
        // The decoder makes every row up front, whatever the data holds.
        if columns.checked_mul(rows)? > MAX_PIXELS {
            return None;
        }
        let params = crate::ccitt::FaxParams {
            k: int(b"K").unwrap_or(0),
            columns,
            rows,
            byte_align: flag(b"EncodedByteAlign"),
            black_is_1: flag(b"BlackIs1"),
        };
        let data = crate::ccitt::decode(&jpeg_data, &params)?;
        return Some(Samples {
            w: columns,
            h: rows,
            n: Some(1),
            bpc: Some(1),
            data,
            full: None,
            space: None,
            alpha: None,
        });
    }
    let (jw, jh, n, data, full) = jpeg(&jpeg_data, scale)?;
    Some(Samples {
        w: jw,
        h: jh,
        n: Some(n),
        bpc: Some(8),
        data,
        full,
        space: None,
        alpha: None,
    })
}

/// A decoded JPEG: width, height, components, samples, and the full size
/// when it was decoded smaller.
type Jpeg = (usize, usize, usize, Vec<u8>, Option<(usize, usize, usize)>);

/// Decode a JPEG to its own components (gray, RGB or CMYK as stored;
/// Adobe YCCK becomes CMYK), 8 bits each; at 1/`scale` through the DCT
/// (D90) when `scale` is 2, 4 or 8 and the JPEG allows it.
pub(super) fn jpeg(raw: &[u8], scale: usize) -> Option<Jpeg> {
    use zune_core::colorspace::ColorSpace;
    use zune_core::options::DecoderOptions;
    use zune_jpeg::JpegDecoder;
    let opts = DecoderOptions::default()
        .set_max_width(65_535)
        .set_max_height(65_535)
        .set_strict_mode(false);
    let mut dec = JpegDecoder::new_with_options(std::io::Cursor::new(raw), opts);
    dec.decode_headers().ok()?;
    let input = dec.input_colorspace()?;
    let info = dec.info()?;
    // By the frame's component count: after the headers alone, zune-jpeg
    // can report CMYK for a three-component image with an Adobe marker
    // whose transform is 0 (untransformed RGB), which it then decodes as
    // RGB; asking for CMYK failed and the image was left out.
    let (out, n) = match (info.components, input) {
        (1, _) | (_, ColorSpace::Luma) => (ColorSpace::Luma, 1),
        (3, _) => (ColorSpace::RGB, 3),
        // Subsampled CMYK and YCCK (Photoshop's usual output) decode in
        // zune-jpeg 0.5; 0.4 asserted on them.
        (4, ColorSpace::CMYK | ColorSpace::YCCK) => (input, 4),
        _ => return None,
    };
    let (w, h) = (usize::from(info.width), usize::from(info.height));
    if w == 0 || h == 0 || w.saturating_mul(h) > MAX_PIXELS {
        return None;
    }
    dec.set_options(
        DecoderOptions::default()
            .set_max_width(65_535)
            .set_max_height(65_535)
            .set_strict_mode(false)
            .jpeg_set_out_colorspace(out),
    );
    let scaled = if scale > 1 {
        dec.decode_scaled(scale).ok()?
    } else {
        None
    };
    let (w, h, mut px, full) = match scaled {
        Some((sw, sh, px)) => (sw, sh, px, Some((w, h, scale))),
        None => (w, h, dec.decode().ok()?, None),
    };
    if px.len() != w.checked_mul(h)?.checked_mul(n)? {
        return None;
    }
    if n == 4 && input == ColorSpace::YCCK {
        // YCbCr of inverted CMY, plus K (as libjpeg's ycck_cmyk_convert).
        for p in px.as_chunks_mut::<4>().0 {
            let [y, cb, cr, _] = p.map(f32::from);
            let (cb, cr) = (cb - 128.0, cr - 128.0);
            let rgb = [
                y + 1.402 * cr,
                y - 0.344_136 * cb - 0.714_136 * cr,
                y + 1.772 * cb,
            ];
            for (o, v) in p.iter_mut().zip(rgb) {
                // Same as rounding for the clamped range, without `roundf`,
                // which was a quarter of decoding such photos (D75).
                *o = !((v + 0.5).clamp(0.0, 255.0) as u8);
            }
        }
    }
    Some((w, h, n, px, full))
}

/// The largest `bpc`-bit sample value.
fn max_value(bpc: usize) -> f64 {
    (2f64).powi(i32::try_from(bpc.min(16)).unwrap_or(16)) - 1.0
}

/// Unpack one row of `bpc`-bit samples into `out` (missing data is 0).
fn unpack(row: &[u8], bpc: usize, out: &mut [u16]) {
    match bpc {
        8 => {
            for (o, b) in out.iter_mut().zip(row) {
                *o = u16::from(*b);
            }
            if let Some(tail) = out.get_mut(row.len()..) {
                tail.fill(0);
            }
        }
        16 => {
            for (i, o) in out.iter_mut().enumerate() {
                let at = i.saturating_mul(2);
                let hi = row.get(at).copied().unwrap_or(0);
                let lo = row.get(at.saturating_add(1)).copied().unwrap_or(0);
                *o = u16::from_be_bytes([hi, lo]);
            }
        }
        // Whole bytes at a time; the same values as the general path.
        1 | 2 | 4 => {
            let per = 8usize.checked_div(bpc).unwrap_or(8);
            let mask = (1u16 << bpc).saturating_sub(1);
            let mut chunks = out.chunks_mut(per);
            for (chunk, byte) in (&mut chunks).zip(row) {
                for (j, o) in chunk.iter_mut().enumerate() {
                    let shift = 8usize.saturating_sub(bpc.saturating_mul(j.saturating_add(1)));
                    *o = (u16::from(*byte) >> shift) & mask;
                }
            }
            for chunk in chunks {
                chunk.fill(0);
            }
        }
        _ => {
            let per = 8usize.checked_div(bpc.clamp(1, 8)).unwrap_or(1);
            let mask = (1u16 << bpc.clamp(1, 8)).saturating_sub(1);
            for (i, o) in out.iter_mut().enumerate() {
                let byte = row
                    .get(i.checked_div(per).unwrap_or(0))
                    .copied()
                    .unwrap_or(0);
                let slot = i.checked_rem(per).unwrap_or(0);
                let shift = 8usize
                    .saturating_sub(bpc.saturating_mul(slot.saturating_add(1)))
                    .min(7);
                *o = (u16::from(byte) >> shift) & mask;
            }
        }
    }
}

/// The `[min, max]` decode range of each component: `/Decode` when it has
/// two numbers per component, else the space's default (§8.9.5.2).
fn decode_ranges(
    given: Option<Vec<f64>>,
    cs: &ColourSpace,
    n: usize,
    bpc: usize,
) -> Vec<(f64, f64)> {
    if let Some(d) = given
        && d.len() >= n.saturating_mul(2)
    {
        return d
            .as_chunks::<2>()
            .0
            .iter()
            .take(n)
            .map(|[a, b]| (*a, *b))
            .collect();
    }
    match cs {
        ColourSpace::Indexed { .. } => {
            vec![(0.0, max_value(bpc))]
        }
        ColourSpace::Lab { range, .. } => {
            vec![(0.0, 100.0), (range[0], range[1]), (range[2], range[3])]
        }
        _ => vec![(0.0, 1.0); n],
    }
}

/// A one-component plane (an `/SMask` or an explicit `/Mask`) at its own
/// size, as 0–255 alpha.
struct Plane {
    w: usize,
    h: usize,
    a: Vec<u8>,
}

impl Plane {
    /// Averaged over `k × k` blocks (partial at the right and bottom) to
    /// `w × h` (its size divided by `k`, rounded up).
    fn shrink(&self, k: usize, w: usize, h: usize) -> Plane {
        let k = k.max(1);
        let mut sums = vec![0u32; w];
        let mut a = Vec::with_capacity(w.saturating_mul(h));
        for by in 0..h {
            let y0 = by.saturating_mul(k);
            let y1 = y0.saturating_add(k).min(self.h);
            sums.fill(0);
            for y in y0..y1 {
                let start = y.saturating_mul(self.w);
                let row = self
                    .a
                    .get(start..start.saturating_add(self.w))
                    .unwrap_or_default();
                for (s, block) in sums.iter_mut().zip(row.chunks(k)) {
                    *s = block
                        .iter()
                        .fold(*s, |t, v| t.saturating_add(u32::from(*v)));
                }
            }
            let rows = u32::try_from(y1.saturating_sub(y0)).unwrap_or(1).max(1);
            for (bx, s) in sums.iter().enumerate() {
                let cols = k.min(self.w.saturating_sub(bx.saturating_mul(k))).max(1);
                let count = u32::try_from(cols).unwrap_or(1).saturating_mul(rows);
                let avg = s.saturating_add(count / 2).checked_div(count).unwrap_or(0);
                a.push(avg.min(255) as u8);
            }
        }
        Plane { w, h, a }
    }

    /// Alpha at image pixel `(x, y)` of a `w × h` image, nearest sample.
    fn at(&self, x: usize, y: usize, w: usize, h: usize) -> u8 {
        // Most masks match their image's size: no scaling, no division.
        let (px, py) = if self.w == w && self.h == h {
            (x, y)
        } else {
            (
                x.saturating_mul(self.w).checked_div(w).unwrap_or(0),
                y.saturating_mul(self.h).checked_div(h).unwrap_or(0),
            )
        };
        self.a
            .get(py.saturating_mul(self.w).saturating_add(px))
            .copied()
            .unwrap_or(255)
    }
}

/// Read a mask image into a plane. A soft mask's gray values are its
/// alpha; a stencil (`/Mask` stream) paints where its decoded sample is 0.
fn plane(doc: &Document, s: &Stream, stencil: bool, codecs: &Codecs) -> Option<Plane> {
    let src = Src {
        doc,
        dict: &s.dict,
        data: Data::Stream(s),
        codecs,
    };
    let (w, h) = (src.int(b"Width", b"W")?, src.int(b"Height", b"H")?);
    if w == 0 || h == 0 || w.saturating_mul(h) > MAX_PIXELS {
        return None;
    }
    let mut smp = samples(&src, w, h, 1, false)?;
    if stencil {
        smp.pack_bits();
    }
    let (w, h) = (smp.w, smp.h);
    let bpc = if stencil {
        1
    } else {
        smp.bpc.or(src.int(b"BitsPerComponent", b"BPC"))?
    };
    if !matches!(bpc, 1 | 2 | 4 | 8 | 16) || smp.n.is_some_and(|n| n != 1) {
        return None;
    }
    let max = max_value(bpc);
    let (d0, d1) = decode_ranges(src.nums(b"Decode", b"D"), &ColourSpace::Gray, 1, bpc)
        .first()
        .copied()
        .unwrap_or((0.0, 1.0));
    let row_bytes = w.saturating_mul(bpc).div_ceil(8);
    let mut vals = vec![0u16; w];
    let mut a = Vec::new();
    a.try_reserve_exact(w.saturating_mul(h)).ok()?;
    let level = |v: u16| {
        let d = d0 + f64::from(v) * (d1 - d0) / max;
        if stencil {
            if d < 0.5 { 255 } else { 0 }
        } else {
            (d.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
        }
    };
    // Up to 8 bits: one table of every sample's level, the same values as
    // working each out (a large mask spent most of its page's time here).
    let table: Vec<u8> = if bpc <= 8 {
        (0..1u16 << bpc).map(level).collect()
    } else {
        Vec::new()
    };
    // 1 and 8 bits, the usual masks: each byte straight to its levels in
    // the plane, not through a row of u16 first. Missing data is sample 0,
    // as `unpack` leaves it (the plane starts filled with its level).
    if matches!(bpc, 1 | 8) {
        let zero = table.first().copied().unwrap_or(0);
        a.resize(w.saturating_mul(h), zero);
        let by_bits: Vec<[u8; 8]> = if bpc == 1 {
            (0..=255u8)
                .map(|b| {
                    std::array::from_fn(|j| {
                        let bit = usize::from(
                            b.checked_shl(u32::try_from(j).unwrap_or(7)).unwrap_or(0) & 0x80 != 0,
                        );
                        table.get(bit).copied().unwrap_or(0)
                    })
                })
                .collect()
        } else {
            Vec::new()
        };
        for (y, dst) in a.chunks_exact_mut(w.max(1)).enumerate() {
            let start = y.saturating_mul(row_bytes);
            let row = smp.data.get(start..).unwrap_or_default();
            if bpc == 8 {
                for (d, b) in dst.iter_mut().zip(row) {
                    *d = table.get(usize::from(*b)).copied().unwrap_or(0);
                }
            } else {
                for (chunk, byte) in dst.chunks_mut(8).zip(row) {
                    if let Some(l) = by_bits.get(usize::from(*byte)) {
                        let n = chunk.len();
                        chunk.copy_from_slice(l.get(..n).unwrap_or_default());
                    }
                }
            }
        }
        return Some(Plane { w, h, a });
    }
    for y in 0..h {
        let start = y.saturating_mul(row_bytes);
        unpack(smp.data.get(start..).unwrap_or_default(), bpc, &mut vals);
        if table.is_empty() {
            a.extend(vals.iter().map(|v| level(*v)));
        } else {
            a.extend(
                vals.iter()
                    .map(|v| table.get(usize::from(*v)).copied().unwrap_or(0)),
            );
        }
    }
    Some(Plane { w, h, a })
}

/// How a sample's components become sRGB.
enum Conv {
    /// One component of at most 8 bits: a table by sample value.
    Table(Vec<[u8; 3]>),
    /// DeviceRGB of at most 8 bits: each channel converts on its own, so
    /// a table per channel.
    Channels([Vec<u8>; 3]),
    /// Decoded components through the colour space, remembering the last
    /// pixel (flat areas repeat), and with at most 4 components of at most
    /// 8 bits, recent colours in a direct-mapped cache (photos repeat
    /// colours nearby; an ICC or tint transform per pixel is slow, D71).
    Space {
        ranges: Vec<(f64, f64)>,
        max: f64,
        last: Option<(Vec<u16>, [u8; 3])>,
        cache: Vec<(u64, [u8; 3])>,
        /// 8-bit DeviceCMYK with the default `/Decode`: a cache miss in
        /// [`Conv::rgb8`] goes straight to the polynomial (#174).
        cmyk8: bool,
    },
}

/// Entries in a `Conv::Space` colour cache (a power of two).
const CACHE_SIZE: usize = 4096;

fn to_rgb8(cs: &ColourSpace, comps: &[f64]) -> [u8; 3] {
    // DeviceGray and DeviceRGB inline: the same clamp and scale that
    // `to_device` and `to_srgb` apply, without the dispatch (called per
    // output pixel of a reduced image).
    let unit = |v: f64| {
        if v.is_finite() {
            v.clamp(0.0, 1.0)
        } else {
            0.0
        }
    };
    let byte = |v: f64| (unit(v) * 255.0 + 0.5) as u8;
    let at = |i: usize| comps.get(i).copied().unwrap_or(0.0);
    match cs {
        ColourSpace::Gray => return [byte(at(0)); 3],
        ColourSpace::Rgb => return [byte(at(0)), byte(at(1)), byte(at(2))],
        _ => {}
    }
    let c = cs
        .to_device(comps)
        .map_or([0.0; 3], super::colour::DeviceColour::to_srgb);
    c.map(|v| (v * 255.0 + 0.5) as u8)
}

impl Conv {
    fn new(cs: &ColourSpace, ranges: Vec<(f64, f64)>, bpc: usize) -> Conv {
        let max = max_value(bpc);
        if ranges.len() == 1 && bpc <= 8 {
            let (d0, d1) = ranges.first().copied().unwrap_or((0.0, 1.0));
            let n = 1usize << bpc;
            let table = (0..n)
                .map(|v| to_rgb8(cs, &[d0 + v as f64 * (d1 - d0) / max]))
                .collect();
            return Conv::Table(table);
        }
        if matches!(cs, ColourSpace::Rgb) && ranges.len() == 3 && bpc <= 8 {
            let n = 1usize << bpc;
            let channel = |k: usize| -> Vec<u8> {
                let (d0, d1) = ranges.get(k).copied().unwrap_or((0.0, 1.0));
                (0..n)
                    .map(|v| {
                        let mut c = [0.0; 3];
                        if let Some(o) = c.get_mut(k) {
                            *o = d0 + v as f64 * (d1 - d0) / max;
                        }
                        to_rgb8(cs, &c).get(k).copied().unwrap_or(0)
                    })
                    .collect()
            };
            return Conv::Channels([channel(0), channel(1), channel(2)]);
        }
        let cache = if ranges.len() <= 4 && bpc <= 8 {
            vec![(u64::MAX, [0; 3]); CACHE_SIZE]
        } else {
            Vec::new()
        };
        let cmyk8 = matches!(cs, ColourSpace::Cmyk)
            && bpc == 8
            && ranges.len() == 4
            && ranges.iter().all(|r| *r == (0.0, 1.0));
        Conv::Space {
            ranges,
            max,
            last: None,
            cache,
            cmyk8,
        }
    }

    /// [`Conv::rgb`] for 8-bit samples of 2–4 components through the
    /// colour cache, from the bytes: the key straight from them, the cache
    /// probed inline, the colour space only on a miss. Same values.
    ///
    /// 8-bit DeviceCMYK misses skip the general path: with the default
    /// `/Decode`, `d0 + v·(d1 − d0)/max` is exactly `v/255`, DeviceCMYK's
    /// `to_device` passes it on and `to_srgb`'s clamp leaves it, so calling
    /// the polynomial on `v/255` and rounding as `to_rgb8` does gives the
    /// same bytes, without the dispatch, buffers and `last` bookkeeping.
    #[inline]
    fn rgb8(&mut self, cs: &ColourSpace, p: &[u8], key: u64) -> [u8; 3] {
        if let Conv::Space { cache, cmyk8, .. } = self {
            let slot = (key.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 52) as usize;
            if let Some(&(k, c)) = cache.get(slot)
                && k == key
            {
                return c;
            }
            if *cmyk8 && let [c, m, y, k] = *p {
                let unit = |v: u8| f64::from(v) / 255.0;
                let out = super::colour::cmyk_to_srgb(unit(c), unit(m), unit(y), unit(k))
                    .map(|v| (v * 255.0 + 0.5) as u8);
                if let Some(e) = cache.get_mut(slot) {
                    *e = (key, out);
                }
                return out;
            }
        }
        let mut px = [0u16; 4];
        for (o, v) in px.iter_mut().zip(p) {
            *o = u16::from(*v);
        }
        self.rgb(cs, px.get(..p.len()).unwrap_or_default())
    }

    fn rgb(&mut self, cs: &ColourSpace, px: &[u16]) -> [u8; 3] {
        match self {
            Conv::Table(t) => px
                .first()
                .and_then(|v| t.get(usize::from(*v)))
                .copied()
                .unwrap_or([0; 3]),
            Conv::Channels(t) => {
                let mut out = [0u8; 3];
                for ((o, t), v) in out.iter_mut().zip(t).zip(px) {
                    *o = t.get(usize::from(*v)).copied().unwrap_or(0);
                }
                out
            }
            Conv::Space {
                ranges,
                max,
                last,
                cache,
                ..
            } => {
                if let Some((k, c)) = last
                    && k.as_slice() == px
                {
                    return *c;
                }
                // Up to 4 samples of 8 bits packed into a key; `u64::MAX`
                // marks an empty slot and can't be a key.
                let key = px.iter().fold(0u64, |k, v| (k << 8) | u64::from(*v & 0xFF));
                let slot = (key.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 52) as usize;
                if let Some((k, c)) = cache.get(slot)
                    && *k == key
                {
                    return *c;
                }
                let mut comps = [0.0f64; 32];
                for ((o, v), (d0, d1)) in comps.iter_mut().zip(px).zip(ranges.iter()) {
                    *o = d0 + f64::from(*v) * (d1 - d0) / *max;
                }
                let c = to_rgb8(cs, comps.get(..px.len()).unwrap_or_default());
                if let Some(e) = cache.get_mut(slot) {
                    *e = (key, c);
                }
                match last {
                    Some((k, lc)) => {
                        k.clear();
                        k.extend_from_slice(px);
                        *lc = c;
                    }
                    None => *last = Some((px.to_vec(), c)),
                }
                c
            }
        }
    }
}

/// The three channel tables of an 8-bit DeviceRGB conversion, as arrays
/// (their `1 << 8` entries make the lookups by a byte need no check).
fn rgb_tables(conv: &Conv) -> Option<[&[u8; 256]; 3]> {
    let Conv::Channels(t) = conv else {
        return None;
    };
    let [Ok(t0), Ok(t1), Ok(t2)] = t.each_ref().map(|t| <&[u8; 256]>::try_from(t.as_slice()))
    else {
        return None;
    };
    Some([t0, t1, t2])
}

/// One row of 8-bit RGB samples to opaque pixels, each byte through its
/// channel's table: what `unpack` and [`Conv::rgb`] give, without the
/// `u16` copy and the per-pixel dispatch. Pixels past the row's end are
/// left as they are.
fn rgb_row(t: [&[u8; 256]; 3], row: &[u8], out: &mut [[u8; 4]]) {
    let [t0, t1, t2] = t;
    let at = |t: &[u8; 256], v: u8| t.get(usize::from(v)).copied().unwrap_or(0);
    for (d, [r, g, b]) in out.iter_mut().zip(row.as_chunks::<3>().0) {
        *d = [at(t0, *r), at(t1, *g), at(t2, *b), 255];
    }
}

/// The leading blocks of `sums` (one sum each) whose colour `by_sum`
/// already holds: each is written to `out` at alpha 255 and its sum
/// cleared. How many there were.
fn known_blocks(sums: &mut [u64], by_sum: &[Option<[u8; 3]>], out: &mut Vec<u8>) -> usize {
    let mut done = 0usize;
    for s in sums {
        let Some(Some([r, g, b])) = usize::try_from(*s).ok().and_then(|i| by_sum.get(i)) else {
            break;
        };
        out.extend_from_slice(&[*r, *g, *b, 255]);
        *s = 0;
        done = done.saturating_add(1);
    }
    done
}

/// Which of a 1-bit stencil's two sample values paint (§8.9.6.2): those
/// whose decoded value, `s0 + v · (s1 - s0)`, is under a half.
fn stencil_paint((s0, s1): (f64, f64)) -> [bool; 2] {
    [0.0, 1.0].map(|v: f64| s0 + v * (s1 - s0) < 0.5)
}

/// Painted pixels in a block of `valid` pixels holding `ones` set bits (a
/// missing bit is a 0 sample, so counts as a pixel of sample 0).
fn stencil_painted(paint: [bool; 2], ones: u64, valid: u64) -> u64 {
    match paint {
        [false, false] => 0,
        [true, true] => valid,
        [true, false] => valid.saturating_sub(ones),
        [false, true] => ones,
    }
}

/// A block's painted-pixel sum (255 each) over its pixel count: the
/// rounded average, with no division for a single pixel.
fn block_avg(sum: u32, count: u32) -> u8 {
    let avg = if count == 1 {
        sum
    } else {
        sum.saturating_add(count / 2)
            .checked_div(count)
            .unwrap_or(0)
    };
    avg.min(255) as u8
}

/// A 1-bit stencil of `w` × `h` (rows of `w.div_ceil(8)` bytes) averaged
/// down in blocks of `fx` × `fy`, one coverage byte per block: each
/// block's painted pixels are counted from its set bits (`add_bits`)
/// instead of pixel by pixel, which gives the sum the per-pixel path adds
/// up (255 per painted pixel, saturating as its `u32` does). None for a
/// block width `add_bits` declines, for data that doesn't hold every row
/// (the per-pixel path's `unpack` leaves a stale chunk of samples where a
/// short row ends, which is not worth matching), or when the raster can't
/// be reserved.
fn reduce_stencil(
    data: &[u8],
    (w, h): (usize, usize),
    (fx, fy): (usize, usize),
    paint: [bool; 2],
) -> Option<Vec<u8>> {
    let row_bytes = w.div_ceil(8);
    if !bits_supported(fx) || data.len() < row_bytes.saturating_mul(h) {
        return None;
    }
    let (ow, oh) = (w.div_ceil(fx), h.div_ceil(fy));
    let mut out = Vec::new();
    out.try_reserve_exact(ow.saturating_mul(oh)).ok()?;
    let mut ones = vec![0u64; ow];
    // A block's byte from its set-bit count and pixel count, as the
    // per-pixel path ends up with it.
    let block = |o: u64, count: u32| {
        let sum = stencil_painted(paint, o, u64::from(count)).saturating_mul(255);
        block_avg(u32::try_from(sum).unwrap_or(u32::MAX), count)
    };
    // Full-width blocks take theirs from a table by count, made for each
    // band height (the same one for every band but the last).
    let (whole, mut table, mut table_rows) = (w.checked_div(fx).unwrap_or(0), Vec::new(), 0u32);
    let mut rows = 0u32;
    for y in 0..h {
        let row = data.get(y.saturating_mul(row_bytes)..).unwrap_or_default();
        add_bits(row, w, fx, &mut ones);
        rows = rows.saturating_add(1);
        let next = y.saturating_add(1);
        if next.checked_rem(fy) == Some(0) || next == h {
            let count = u32::try_from(fx).unwrap_or(u32::MAX).saturating_mul(rows);
            if rows != table_rows && count <= 1 << 16 {
                table = (0..=u64::from(count)).map(|o| block(o, count)).collect();
                table_rows = rows;
            }
            let (full, edge) = ones.split_at_mut(whole.min(ow));
            if rows == table_rows {
                out.extend(full.iter_mut().map(|o| {
                    let v = usize::try_from(*o).ok().and_then(|o| table.get(o)).copied();
                    let v = v.unwrap_or_else(|| block(*o, count));
                    *o = 0;
                    v
                }));
            } else {
                for o in full {
                    out.push(block(*o, count));
                    *o = 0;
                }
            }
            for (bx, o) in edge.iter_mut().enumerate() {
                let cols = w.saturating_sub(whole.saturating_add(bx).saturating_mul(fx));
                let count = u32::try_from(cols.max(1))
                    .unwrap_or(u32::MAX)
                    .saturating_mul(rows);
                out.push(block(*o, count));
                *o = 0;
            }
            rows = 0;
        }
    }
    Some(out)
}

/// Zero a block's sums (a plain store for the usual one component, not a
/// call to `memset`).
fn clear(sum: &mut [u64]) {
    if let [s] = sum {
        *s = 0;
    } else {
        sum.fill(0);
    }
}

/// Add one row of `n` 8-bit components into `sums`, `fx` pixels to a
/// block (D77): whole pixels at a time for the usual 1, 3 and 4.
fn add_samples(row: &[u8], n: usize, fx: usize, sums: &mut [u64]) {
    fn add<const N: usize>(row: &[u8], fx: usize, sums: &mut [u64]) {
        let (blocks, _) = sums.as_chunks_mut::<N>();
        for (block, sum) in row.as_chunks::<N>().0.chunks(fx.max(1)).zip(blocks) {
            for px in block {
                for (s, v) in sum.iter_mut().zip(px) {
                    *s = s.saturating_add(u64::from(*v));
                }
            }
        }
    }
    match n {
        1 => add::<1>(row, fx, sums),
        3 => add::<3>(row, fx, sums),
        4 => add::<4>(row, fx, sums),
        _ => add_any(row, n, fx, sums),
    }
}

/// Whether [`add_bits`] takes blocks `fx` wide: a multiple of 8 or a
/// divisor of it.
fn bits_supported(fx: usize) -> bool {
    let fx = fx.max(1);
    fx.is_multiple_of(8) || 8usize.checked_rem(fx) == Some(0)
}

/// [`add_samples`] for one-component 1-bit rows (scans, D111): each
/// block's sum is its count of set bits, by whole bytes when `fx` is a
/// multiple of 8 and by bit groups when it divides 8. Bits past `w` don't
/// count and bytes past the row's end count 0. False, adding nothing, for
/// other `fx`.
fn add_bits(row: &[u8], w: usize, fx: usize, sums: &mut [u64]) -> bool {
    let fx = fx.max(1);
    if !bits_supported(fx) {
        return false;
    }
    let bytes = w.div_ceil(8);
    // Bits past `w` in the last byte don't count; bytes past the row's end
    // add nothing, so only those present are visited, the row's last byte
    // (if present) masked.
    let tail = match w % 8 {
        0 => 0xFF,
        r => 0xFFu8 << 8usize.saturating_sub(r),
    };
    let have = row.get(..bytes).unwrap_or(row);
    let (body, last) = match have.split_last() {
        Some((l, body)) if have.len() == bytes => (body, Some(*l & tail)),
        _ => (have, None),
    };
    if fx.is_multiple_of(8) {
        let per = fx / 8;
        if per == 1 {
            for (s, b) in sums.iter_mut().zip(body) {
                *s = s.wrapping_add(u64::from(b.count_ones()));
            }
        } else {
            for (s, bs) in sums.iter_mut().zip(body.chunks(per)) {
                let c: u32 = bs.iter().map(|b| b.count_ones()).sum();
                *s = s.wrapping_add(u64::from(c));
            }
        }
        if let Some(b) = last
            && let Some(s) = sums.get_mut(bytes.saturating_sub(1).checked_div(per).unwrap_or(0))
        {
            *s = s.wrapping_add(u64::from(b.count_ones()));
        }
        return true;
    }
    // The set bits of each `FX`-bit group of a byte, from a small table by
    // the group's value, added to the `G` = 8 / `FX` sums the byte covers.
    // Whole blocks go through fixed-size chunks; a trailing partial block
    // and the masked last byte, at most two bytes, take the same steps on a
    // slice.
    fn groups<const FX: usize, const G: usize>(sums: &mut [u64], body: &[u8], last: Option<u8>) {
        let table: [u8; 16] = [0, 1, 1, 2, 1, 2, 2, 3, 1, 2, 2, 3, 2, 3, 3, 4];
        let mask = (1usize << FX).saturating_sub(1);
        let add = |block: &mut [u64], b: u8| {
            for (g, s) in block.iter_mut().enumerate() {
                let shift = 8usize.saturating_sub(FX.saturating_mul(g.saturating_add(1)));
                let v = usize::from(b >> shift) & mask;
                *s = s.wrapping_add(u64::from(table.get(v).copied().unwrap_or(0)));
            }
        };
        let (chunks, _) = sums.as_chunks_mut::<G>();
        let whole = body.len().min(chunks.len());
        for (b, block) in body.iter().zip(chunks.iter_mut()) {
            add(block, *b);
        }
        for (i, b) in body.iter().copied().chain(last).enumerate().skip(whole) {
            let at = i.saturating_mul(G);
            if let Some(block) = sums.get_mut(at..at.saturating_add(G).min(sums.len())) {
                add(block, b);
            }
        }
    }
    match fx {
        1 => groups::<1, 8>(sums, body, last),
        2 => groups::<2, 4>(sums, body, last),
        _ => groups::<4, 2>(sums, body, last),
    }
    true
}

/// One row of the grid, of `n` 8-bit components, each weighed by its
/// alpha, added into `sums` and the alphas into `alphas`, `fx` grid pixels
/// to a block (D77, D159). Grid pixel `x` takes image pixel `xmap[x]` and
/// alpha `alpha[x]`. Samples past the row's end count as 0 and alphas past
/// the mask's as 255, as `unpack` and [`Plane::at`] read them.
fn add_masked(
    row: &[u8],
    alpha: &[u8],
    xmap: &[usize],
    n: usize,
    fx: usize,
    sums: &mut [u64],
    alphas: &mut [u64],
) {
    // Each sum is at most 255 · 255 per pixel, over at most `MAX_PIXELS`.
    #[allow(clippy::arithmetic_side_effects)]
    fn add<const N: usize>(
        row: &[u8],
        alpha: &[u8],
        xmap: &[usize],
        fx: usize,
        sums: &mut [u64],
        alphas: &mut [u64],
    ) {
        // `xmap` rises, so its last pixel is the furthest read.
        let px = row.as_chunks::<N>().0;
        let (Some(alpha), true) = (
            alpha.get(..xmap.len()),
            xmap.last().is_none_or(|&x| x < px.len()),
        ) else {
            return add_masked_any(row, alpha, xmap, N, fx, sums, alphas);
        };
        let blocks = sums.as_chunks_mut::<N>().0.iter_mut().zip(alphas);
        for ((xs, al), (sum, t)) in xmap
            .chunks(fx.max(1))
            .zip(alpha.chunks(fx.max(1)))
            .zip(blocks)
        {
            for (&x, &a) in xs.iter().zip(al) {
                if a == 0 {
                    continue;
                }
                let a = u64::from(a);
                *t += a;
                let p = px.get(x).unwrap_or(&[0; N]);
                for (s, v) in sum.iter_mut().zip(p) {
                    *s += u64::from(*v) * a;
                }
            }
        }
    }
    match n {
        1 => add::<1>(row, alpha, xmap, fx, sums, alphas),
        3 => add::<3>(row, alpha, xmap, fx, sums, alphas),
        4 => add::<4>(row, alpha, xmap, fx, sums, alphas),
        _ => add_masked_any(row, alpha, xmap, n, fx, sums, alphas),
    }
}

/// [`add_masked`] for any component count, and for short rows.
fn add_masked_any(
    row: &[u8],
    alpha: &[u8],
    xmap: &[usize],
    n: usize,
    fx: usize,
    sums: &mut [u64],
    alphas: &mut [u64],
) {
    for (x, &ix) in xmap.iter().enumerate() {
        let a = u64::from(alpha.get(x).copied().unwrap_or(255));
        if a == 0 {
            continue;
        }
        let ox = x.checked_div(fx).unwrap_or(0);
        if let Some(t) = alphas.get_mut(ox) {
            *t = t.saturating_add(a);
        }
        let at = ox.saturating_mul(n);
        let from = ix.saturating_mul(n);
        if let Some(sum) = sums.get_mut(at..at.saturating_add(n)) {
            for (k, s) in sum.iter_mut().enumerate() {
                let v = row.get(from.saturating_add(k)).copied().unwrap_or(0);
                *s = s.saturating_add(u64::from(v).saturating_mul(a));
            }
        }
    }
}

/// [`add_samples`] for any component count and sample type.
fn add_any<T: Copy + Into<u64>>(row: &[T], n: usize, fx: usize, sums: &mut [u64]) {
    for (block, sum) in row
        .chunks(fx.saturating_mul(n).max(1))
        .zip(sums.chunks_exact_mut(n.max(1)))
    {
        for px in block.chunks_exact(n.max(1)) {
            for (s, v) in sum.iter_mut().zip(px) {
                *s = s.saturating_add((*v).into());
            }
        }
    }
}

/// Box-filter factors for a `w × h` image drawn over `fw × fh` device
/// pixels: powers of two, halving (sizes rounded up) while more than 2
/// image pixels fall on a device pixel, so the bilinear step that follows
/// reduces by more than 1× and at most 2×. This is pdf.js's reduction. A
/// whole factor (⌊3.03⌋ = 3) could leave a step of nearly 1×, which blends
/// neighbouring pixels about half and half: a softer image. Factors are
/// raised further until the raster fits in `budget` bytes. `None` when even
/// a 1×1 raster wouldn't.
fn reduction(
    w: usize,
    h: usize,
    fit: Option<(f64, f64)>,
    chans: usize,
    budget: usize,
) -> Option<(usize, usize)> {
    let factor = |n: usize, f: f64| -> usize {
        if !(f.is_finite() && f > 0.0) {
            return 1;
        }
        let (mut scale, mut size, mut k) = (n as f64 / f.max(1.0), n, 1usize);
        while scale > 2.0 && size > 1 {
            let half = size.div_ceil(2);
            scale /= size as f64 / half as f64;
            size = half;
            k = k.saturating_mul(2);
        }
        k
    };
    let (mut fx, mut fy) = match fit {
        Some((fw, fh)) => (factor(w, fw), factor(h, fh)),
        None => (1, 1),
    };
    loop {
        let bytes = w
            .div_ceil(fx)
            .saturating_mul(h.div_ceil(fy))
            .saturating_mul(chans);
        if bytes <= budget {
            return Some((fx, fy));
        }
        if fx >= w && fy >= h {
            return None;
        }
        fx = fx.saturating_mul(2).min(w.max(1));
        fy = fy.saturating_mul(2).min(h.max(1));
    }
}

/// `rgb` at alpha `a` (not 0), premultiplied, as RGBA: first unmixed from
/// the `matte` it was premultiplied against, if any (§11.6.5.3).
#[inline(always)]
fn premultiply(mut rgb: [u8; 3], a: u8, matte: Option<[u8; 3]>) -> [u8; 4] {
    if a == 255 {
        // (v · 255 + 127) / 255 is v.
        let [r, g, b] = rgb;
        return [r, g, b, 255];
    }
    if let Some(m) = matte {
        let af = f32::from(a) / 255.0;
        for (c, m) in rgb.iter_mut().zip(m) {
            let (cf, mf) = (f32::from(*c), f32::from(m));
            *c = (mf + (cf - mf) / af).round().clamp(0.0, 255.0) as u8;
        }
    }
    let a32 = u32::from(a);
    let p = |v: u8| (u32::from(v).saturating_mul(a32).saturating_add(127) / 255) as u8;
    let [r, g, b] = rgb;
    [p(r), p(g), p(b), a]
}

/// The reductions an image was decoded with: its raster depends on the
/// size it's drawn at and on the budget only through these two (plan 2.9),
/// so it serves any other size and budget that give the same ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Reduced {
    /// The image's own size, and the JPEG scale it was decoded at (D90),
    /// for images that have one (not stencils).
    w: usize,
    h: usize,
    scale: Option<usize>,
    /// The grid reduced, its channels and the factors.
    gw: usize,
    gh: usize,
    chans: usize,
    f: (usize, usize),
    /// The rendering intent its colours were converted under (D184).
    intent: Intent,
}

impl Reduced {
    /// Whether decoding at `fit` within `budget` gives the same raster.
    pub(crate) fn fits(&self, fit: Option<(f64, f64)>, budget: usize, intent: Intent) -> bool {
        self.intent == intent
            && self
                .scale
                .is_none_or(|s| jpeg_scale(self.w, self.h, fit, budget) == s)
            && reduction(self.gw, self.gh, fit, self.chans, budget) == Some(self.f)
    }
}

/// The rendering intent an image is drawn with: its own `/Intent`
/// (§8.9.5, Table 89), else the graphics state's.
pub(crate) fn intent_of(dict: &Dict, current: Intent) -> Intent {
    dict.get(b"Intent")
        .and_then(Object::as_name)
        .and_then(Intent::from_name)
        .unwrap_or(current)
}

/// Most rectangles a stencil mask may be turned into for clipping.
const MAX_STENCIL_RECTS: usize = 1 << 17;

/// A stencil mask's painted pixels (coverage of 128 or more) as a path in
/// the unit square the image is drawn into, one rectangle per run of
/// pixels, merged with the run above it when it has the same extent; so a
/// pattern can be painted through it (D185). `None` when the mask is
/// malformed or would take more than [`MAX_STENCIL_RECTS`].
pub(crate) fn stencil_path(r: &Raster) -> Option<Path> {
    let (ew, eh) = r.extent;
    if r.w == 0 || r.h == 0 || r.data.len() < r.w.checked_mul(r.h)? || !(ew > 0.0 && eh > 0.0) {
        return None;
    }
    let mut path = Path::default();
    let rects = std::cell::Cell::new(0usize);
    let add = |path: &mut Path, (x0, x1, y0): (usize, usize, usize), y1: usize| {
        let u = |x: usize| (x as f64 / ew).min(1.0);
        let v = |y: usize| 1.0 - (y as f64 / eh).min(1.0);
        path.rect(u(x0), v(y1), u(x1) - u(x0), v(y0) - v(y1));
        rects.set(rects.get().saturating_add(1));
    };
    // Runs of the row above that are still growing: (first x, past-last x,
    // first row).
    let mut open: Vec<(usize, usize, usize)> = Vec::new();
    for (y, row) in r.data.chunks_exact(r.w).take(r.h).enumerate() {
        let mut next = Vec::new();
        let mut j = 0;
        let mut x = 0;
        while x < r.w {
            if row.get(x).is_none_or(|v| *v < 128) {
                x = x.saturating_add(1);
                continue;
            }
            let a = x;
            while row.get(x).is_some_and(|v| *v >= 128) {
                x = x.saturating_add(1);
            }
            while let Some(o) = open.get(j).filter(|o| o.0 < a) {
                add(&mut path, *o, y);
                j = j.saturating_add(1);
            }
            match open.get(j) {
                Some(o) if o.0 == a && o.1 == x => {
                    next.push(*o);
                    j = j.saturating_add(1);
                }
                Some(o) if o.0 == a => {
                    add(&mut path, *o, y);
                    j = j.saturating_add(1);
                    next.push((a, x, y));
                }
                _ => next.push((a, x, y)),
            }
        }
        for o in open.get(j..).unwrap_or_default() {
            add(&mut path, *o, y);
        }
        open = next;
        if rects.get() > MAX_STENCIL_RECTS {
            return None;
        }
    }
    for o in &open {
        add(&mut path, *o, r.h);
    }
    (rects.get() <= MAX_STENCIL_RECTS).then_some(path)
}

/// The scale a JPEG that would be reduced anyway is decoded at (D90).
fn jpeg_scale(w: usize, h: usize, fit: Option<(f64, f64)>, budget: usize) -> usize {
    reduction(w, h, fit, 4, budget).map_or(1, |(fx, fy)| fx.min(fy).min(8))
}

/// Decode an image for drawing. `fit` is the size it's drawn at in device
/// pixels (width, height), when known; `budget` bounds the raster's bytes.
/// `None` when it can't or shouldn't be drawn. `used` gets the reductions
/// the raster was made with.
#[allow(clippy::too_many_arguments)]
pub(crate) fn load(
    doc: &Document,
    dict: &Dict,
    data: Data<'_>,
    res: Option<&Dict>,
    fit: Option<(f64, f64)>,
    budget: usize,
    codecs: &Codecs,
    used: &mut Option<Reduced>,
    intent: Intent,
) -> Option<Raster> {
    let src = Src {
        doc,
        dict,
        data,
        codecs,
    };
    let stencil = src.flag(b"ImageMask", b"IM");
    let (w, h) = (src.int(b"Width", b"W")?, src.int(b"Height", b"H")?);
    if w == 0 || h == 0 || w.saturating_mul(h) > MAX_PIXELS {
        return None;
    }
    // A JPEG that would be reduced by k anyway is decoded at 1/k (D90).
    let scale = if stencil {
        1
    } else {
        jpeg_scale(w, h, fit, budget)
    };
    let (w0, h0) = (w, h);
    let given = if stencil {
        None
    } else {
        src.get(b"ColorSpace", b"CS")
            .map(|o| ColourSpace::resolve(doc, o, res).with_intent(intent))
    };
    let indexed = matches!(given, Some(ColourSpace::Indexed { .. }));
    let mut smp = samples(&src, w, h, scale, indexed)?;
    if stencil {
        smp.pack_bits();
    }
    let (w, h) = (smp.w, smp.h);
    let bpc = if stencil {
        1
    } else {
        smp.bpc.or(src.int(b"BitsPerComponent", b"BPC"))?
    };
    if !matches!(bpc, 1 | 2 | 4 | 8 | 16) {
        return None;
    }
    // The data's own colour space (JPEG 2000) where the dictionary gives
    // none or one that doesn't fit, else by the component count.
    let own = smp.space.take().map(|c| c.with_intent(intent));
    let cs = if stencil {
        ColourSpace::Gray
    } else {
        match (given, smp.n) {
            (Some(cs), Some(n)) if cs.components() != n => {
                own.unwrap_or_else(|| ColourSpace::device(doc, n).with_intent(intent))
            }
            (Some(cs), _) => cs,
            (None, Some(n)) => {
                own.unwrap_or_else(|| ColourSpace::device(doc, n).with_intent(intent))
            }
            (None, None) => return None,
        }
    };
    let n = cs.components();
    if n == 0 || n > 32 {
        return None;
    }
    // JPEG 2000 data ignores `/Decode` unless it's a stencil (§8.9.5.2).
    let jpx = !stencil
        && list(doc, src.get(b"Filter", b"F"))
            .last()
            .and_then(Object::as_name)
            .is_some_and(|f| f == b"JPXDecode");
    let decode = if jpx { None } else { src.nums(b"Decode", b"D") };
    let ranges = decode_ranges(decode, &cs, n, bpc);
    let smooth = src.flag(b"Interpolate", b"I");
    let chans = if stencil { 1 } else { 4 };
    // Alpha: a soft mask, else an explicit mask, else a colour key.
    let (mut soft, mut hard, mut key, mut matte) = (None, None, None, None);
    if !stencil && let Data::Stream(_) = data {
        if let Some(Object::Stream(s)) = src.get(b"SMask", b"SMask") {
            soft = plane(doc, s, false, codecs);
            matte = doc
                .resolve(s.dict.get(b"Matte").unwrap_or(&Object::Null))
                .ok()
                .and_then(|o| match o {
                    Object::Array(a) => {
                        let v: Vec<f64> = a.iter().filter_map(number).collect();
                        (v.len() == n).then(|| to_rgb8(&cs, &v))
                    }
                    _ => None,
                });
        }
        // `/SMaskInData` 1 or 2: the JPEG 2000 data's alpha is the soft
        // mask, where there's no `/SMask` (§8.9.5.2; 2's premultiplied
        // colour is drawn as given).
        if soft.is_none()
            && src
                .int(b"SMaskInData", b"SMaskInData")
                .is_some_and(|v| v > 0)
            && let Some(a) = smp.alpha.take()
        {
            soft = Some(Plane { w, h, a });
        }
        if soft.is_none() {
            match src.get(b"Mask", b"Mask") {
                Some(Object::Stream(s)) => hard = plane(doc, s, true, codecs),
                Some(Object::Array(a)) => {
                    let v: Vec<u32> = a
                        .iter()
                        .filter_map(|o| number(doc.resolve(o).ok()?))
                        .map(|v| v.clamp(0.0, 65_535.0) as u32)
                        .collect();
                    if v.len() >= n.saturating_mul(2) {
                        key = Some(v);
                    }
                }
                _ => {}
            }
        }
    }

    // A mask the size of a JPEG decoded smaller is averaged down to it, so
    // the two still match (D90).
    if let Some((fw, fh, k)) = smp.full {
        for p in [&mut soft, &mut hard].into_iter().flatten() {
            if (p.w, p.h) == (fw, fh) {
                *p = p.shrink(k, w, h);
            }
        }
    }

    // A mask finer than its image (text exported as a solid-colour image
    // whose shape is all in the mask) is drawn at the mask's size, each
    // pixel taking the colour of the image pixel it falls in, as viewers
    // do. Otherwise the grid is the image itself.
    let (gw, gh) = match soft.as_ref().or(hard.as_ref()) {
        Some(p) if (p.w > w || p.h > h) && p.w.saturating_mul(p.h) <= MAX_PIXELS => {
            (p.w.max(w), p.h.max(h))
        }
        _ => (w, h),
    };
    // The image pixel a grid column or row falls in.
    let ix = |x: usize| {
        if gw == w {
            x
        } else {
            x.saturating_mul(w).checked_div(gw).unwrap_or(0)
        }
    };
    let iy = |y: usize| {
        if gh == h {
            y
        } else {
            y.saturating_mul(h).checked_div(gh).unwrap_or(0)
        }
    };
    let (fx, fy) = reduction(gw, gh, fit, chans, budget)?;
    *used = Some(Reduced {
        w: w0,
        h: h0,
        scale: (!stencil).then_some(scale),
        gw,
        gh,
        chans,
        f: (fx, fy),
        intent,
    });
    // The image pixel of each grid column, worked out once.
    let xmap: Vec<usize> = (0..gw).map(ix).collect();
    let (ow, oh) = (gw.div_ceil(fx), gh.div_ceil(fy));
    let extent = (gw as f64 / fx as f64, gh as f64 / fy as f64);

    let row_bytes = w.saturating_mul(n).saturating_mul(bpc).div_ceil(8);
    let mut vals = vec![0u16; w.saturating_mul(n)];
    let mut conv = Conv::new(&cs, ranges.clone(), bpc);

    // A reduced image is averaged in its own samples and each output pixel
    // converted once, rather than converting every source pixel (D75): up
    // to fx × fy fewer colour conversions. Not for Indexed images (an
    // average of indices is no colour), nor with a colour key or a matte.
    // With a soft or explicit mask, samples are weighed by their alpha
    // (D77), so transparent pixels add no colour.
    let in_samples = !stencil
        && (fx > 1 || fy > 1)
        && key.is_none()
        && matte.is_none()
        && !matches!(cs, ColourSpace::Indexed { .. });
    if in_samples {
        let mask = soft.as_ref().or(hard.as_ref());
        let mut out = Vec::new();
        out.try_reserve_exact(ow.saturating_mul(oh).saturating_mul(4))
            .ok()?;
        let mut sums = vec![0u64; ow.saturating_mul(n)];
        let mut alphas = vec![0u64; ow];
        let mut avg = vec![0.0f64; n];
        let max = max_value(bpc);
        // One component, opaque: a full block's colour depends only on its
        // sum, which takes at most `max · fx · fy + 1` values (few for 1-bit
        // scans). Each is worked out once, the same way, on first use
        // (#174). Edge blocks, with fewer pixels, take the general path.
        let full = (fx as u64).saturating_mul(fy as u64);
        let mut by_sum: Vec<Option<[u8; 3]>> = Vec::new();
        if n == 1 && mask.is_none() {
            let len = (max as u64).saturating_mul(full).saturating_add(1);
            if len <= 1 << 16 {
                by_sum = vec![None; len as usize];
            }
        }
        // Other colour spaces convert through `to_device` (ICC profiles,
        // Indexed bases, tint transforms): a cache of averaged colours, as
        // `Conv::Space` keeps for unreduced pixels (#174, D155).
        let slow_cs = !matches!(cs, ColourSpace::Gray | ColourSpace::Rgb);
        let mut space_cache: Vec<Option<([u64; 4], [u8; 3])>> = if slow_cs {
            vec![None; CACHE_SIZE]
        } else {
            Vec::new()
        };
        let mut rows = 0u64;
        for y in 0..gh {
            let start = iy(y).saturating_mul(row_bytes);
            let row = smp.data.get(start..).unwrap_or_default();
            match mask {
                // 8-bit samples (every JPEG) are summed straight from the
                // bytes (D77).
                None if bpc == 8 => {
                    add_samples(
                        row.get(..w.saturating_mul(n)).unwrap_or(row),
                        n,
                        fx,
                        &mut sums,
                    );
                }
                None if bpc == 1 && n == 1 && add_bits(row, w, fx, &mut sums) => {}
                None => {
                    unpack(row, bpc, &mut vals);
                    add_any(&vals, n, fx, &mut sums);
                }
                // 8-bit samples and a mask of the grid's size: by whole
                // blocks from the bytes (#174, D159).
                Some(p) if bpc == 8 && (p.w, p.h) == (gw, gh) => {
                    let alpha = p.a.get(y.saturating_mul(gw)..).unwrap_or_default();
                    add_masked(row, alpha, &xmap, n, fx, &mut sums, &mut alphas);
                }
                Some(p) => {
                    unpack(row, bpc, &mut vals);
                    for x in 0..gw {
                        let at = ix(x).saturating_mul(n);
                        let px = vals.get(at..at.saturating_add(n)).unwrap_or_default();
                        let a = u64::from(p.at(x, y, gw, gh));
                        if a == 0 {
                            continue;
                        }
                        let ox = x.checked_div(fx).unwrap_or(0);
                        if let Some(t) = alphas.get_mut(ox) {
                            *t = t.saturating_add(a);
                        }
                        let at = ox.saturating_mul(n);
                        if let Some(sum) = sums.get_mut(at..at.saturating_add(n)) {
                            for (s, v) in sum.iter_mut().zip(px) {
                                *s = s.saturating_add(u64::from(*v).saturating_mul(a));
                            }
                        }
                    }
                }
            }
            rows = rows.saturating_add(1);
            let next = y.saturating_add(1);
            if next.checked_rem(fy) == Some(0) || next == gh {
                // One component, opaque, a band of `fy` rows: each block of
                // `fx` columns is a full block, so one whose sum has its
                // colour in `by_sum` is written at once (`known_blocks`).
                let known = n == 1 && mask.is_none() && rows == fy as u64 && !by_sum.is_empty();
                let whole = gw.checked_div(fx).unwrap_or(0);
                let mut bx = 0usize;
                while bx < ow {
                    if known {
                        let run = sums.get_mut(bx..whole).unwrap_or_default();
                        bx = bx.saturating_add(known_blocks(run, &by_sum, &mut out));
                    }
                    let at = bx.saturating_mul(n);
                    let (Some(sum), Some(alpha)) =
                        (sums.get_mut(at..at.saturating_add(n)), alphas.get_mut(bx))
                    else {
                        break;
                    };
                    let cols = fx.min(gw.saturating_sub(bx.saturating_mul(fx))).max(1);
                    bx = bx.saturating_add(1);
                    let count = (cols as u64).saturating_mul(rows).max(1);
                    // Opaque: the plain average. Masked: the average weighed
                    // by alpha, drawn at the block's mean alpha.
                    let (weight, cover) = match mask {
                        None => (count, 255),
                        Some(_) => (
                            *alpha,
                            alpha
                                .saturating_add(count / 2)
                                .checked_div(count)
                                .unwrap_or(0),
                        ),
                    };
                    *alpha = 0;
                    if weight == 0 {
                        clear(sum);
                        out.extend_from_slice(&[0, 0, 0, 0]);
                        continue;
                    }
                    let memo = if weight == full {
                        sum.first()
                            .and_then(|s| usize::try_from(*s).ok())
                            .filter(|_| n == 1)
                            .and_then(|s| by_sum.get(s).map(|c| (s, *c)))
                    } else {
                        None
                    };
                    if let Some((_, Some(rgb))) = memo {
                        clear(sum);
                        out.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
                        continue;
                    }
                    // The average keeps its fraction: a 1-bit checkerboard
                    // is mid gray, not black or white.
                    for ((a, s), (d0, d1)) in avg.iter_mut().zip(sum.iter_mut()).zip(&ranges) {
                        *a = d0 + (*s as f64 / weight as f64) * (d1 - d0) / max;
                        *s = 0;
                    }
                    let rgb = if slow_cs && n <= 4 {
                        // Exact: the same components give the same colour.
                        let mut key = [u64::MAX; 4];
                        for (k, a) in key.iter_mut().zip(&avg) {
                            *k = a.to_bits();
                        }
                        let h = key
                            .iter()
                            .fold(0u64, |h, k| (h ^ k).wrapping_mul(0x9E37_79B9_7F4A_7C15));
                        let slot = (h >> 52) as usize;
                        match space_cache.get(slot) {
                            Some(Some((k, c))) if *k == key => *c,
                            _ => {
                                let c = to_rgb8(&cs, &avg);
                                if let Some(e) = space_cache.get_mut(slot) {
                                    *e = Some((key, c));
                                }
                                c
                            }
                        }
                    } else {
                        to_rgb8(&cs, &avg)
                    };
                    if let Some((s, None)) = memo
                        && let Some(slot) = by_sum.get_mut(s)
                    {
                        *slot = Some(rgb);
                    }
                    let c = cover.min(255) as u32;
                    let [r, g, b] = rgb
                        .map(|v| (u32::from(v).saturating_mul(c).saturating_add(127) / 255) as u8);
                    out.extend_from_slice(&[r, g, b, c as u8]);
                }
                rows = 0;
            }
        }
        return Some(Raster {
            w: ow,
            h: oh,
            data: out,
            stencil,
            smooth,
            extent,
        });
    }
    // An unreduced 1-bit stencil: each bit is painted (255) or not (0) by
    // its decoded value, as the general path below decides it, eight
    // pixels to a byte (#124, D160).
    if stencil && bpc == 1 && fx == 1 && fy == 1 && (gw, gh) == (w, h) {
        let (s0, s1) = ranges.first().copied().unwrap_or((0.0, 1.0));
        let paint = [0.0, 1.0].map(|v: f64| if s0 + v * (s1 - s0) < 0.5 { 255u8 } else { 0 });
        let mut out = Vec::new();
        let len = w.saturating_mul(h);
        out.try_reserve_exact(len).ok()?;
        out.resize(len, paint[0]);
        for (y, dst) in out.chunks_exact_mut(w).enumerate() {
            let start = y.saturating_mul(row_bytes);
            let row = smp
                .data
                .get(start..start.saturating_add(row_bytes))
                .unwrap_or_else(|| smp.data.get(start..).unwrap_or_default());
            // Missing bytes stay 0 samples (the fill above).
            for (d, byte) in dst.chunks_mut(8).zip(row) {
                for (j, d) in d.iter_mut().enumerate() {
                    let bit = byte.checked_shl(u32::try_from(j).unwrap_or(7)).unwrap_or(0) & 0x80;
                    *d = if bit != 0 { paint[1] } else { paint[0] };
                }
            }
        }
        return Some(Raster {
            w: ow,
            h: oh,
            data: out,
            stencil,
            smooth,
            extent,
        });
    }
    // A reduced 1-bit stencil: the painted pixels of each block counted
    // from its bits, as the general path below adds them up.
    if stencil
        && bpc == 1
        && (fx > 1 || fy > 1)
        && (gw, gh) == (w, h)
        && let Some(out) = reduce_stencil(
            &smp.data,
            (w, h),
            (fx, fy),
            stencil_paint(ranges.first().copied().unwrap_or((0.0, 1.0))),
        )
    {
        return Some(Raster {
            w: ow,
            h: oh,
            data: out,
            stencil,
            smooth,
            extent,
        });
    }

    let mut out = Vec::new();
    out.try_reserve_exact(ow.saturating_mul(oh).saturating_mul(chans))
        .ok()?;
    // Unreduced and opaque (the usual image at preview size): each pixel is
    // its colour at alpha 255, which is what the general path below works
    // out through its accumulators, without them.
    if fx == 1
        && fy == 1
        && (gw, gh) == (w, h)
        && !stencil
        && soft.is_none()
        && hard.is_none()
        && key.is_none()
    {
        let cached = matches!(&conv, Conv::Space { cache, .. } if !cache.is_empty());
        let rgb8 = bpc == 8 && n == 3;
        let mut last = (u64::MAX, [0u8; 3]);
        // Every row gives `w` pixels, filled in place (D159).
        out.resize(w.saturating_mul(h).saturating_mul(4), 0);
        for (y, orow) in out.chunks_exact_mut(w.saturating_mul(4).max(1)).enumerate() {
            let orow = orow.as_chunks_mut::<4>().0;
            let start = y.saturating_mul(row_bytes);
            // 8-bit RGB: from the bytes through the channel tables. A row
            // cut short takes the general path below, which reads the
            // missing samples as 0.
            if rgb8
                && let Some(t) = rgb_tables(&conv)
                && let Some(row) = smp.data.get(start..start.saturating_add(row_bytes))
            {
                rgb_row(t, row, orow);
                continue;
            }
            // 8-bit CMYK, Lab, ICC and the like: from the bytes, keyed as
            // the colour cache keys them (one call per pixel was most of a
            // CMYK photo's time).
            if cached
                && bpc == 8
                && (2..=4).contains(&n)
                && let Some(row) = smp.data.get(start..start.saturating_add(row_bytes))
            {
                for (d, p) in orow.iter_mut().zip(row.chunks_exact(n)) {
                    let key = p.iter().fold(0u64, |k, v| (k << 8) | u64::from(*v));
                    if key != last.0 {
                        last = (key, conv.rgb8(&cs, p, key));
                    }
                    let [r, g, b] = last.1;
                    *d = [r, g, b, 255];
                }
                continue;
            }
            unpack(smp.data.get(start..).unwrap_or_default(), bpc, &mut vals);
            // One component of up to 8 bits: straight through its table.
            if let Conv::Table(t) = &conv {
                for (d, v) in orow.iter_mut().zip(&vals) {
                    let [r, g, b] = t.get(usize::from(*v)).copied().unwrap_or([0; 3]);
                    *d = [r, g, b, 255];
                }
                continue;
            }
            for (d, px) in orow.iter_mut().zip(vals.chunks_exact(n)) {
                let [r, g, b] = conv.rgb(&cs, px);
                *d = [r, g, b, 255];
            }
        }
        return Some(Raster {
            w: ow,
            h: oh,
            data: out,
            stencil,
            smooth,
            extent,
        });
    }
    // Unreduced with a soft or explicit mask: each pixel is its colour
    // premultiplied by its alpha, which the general path below works out
    // through its accumulators, without them (#174, D159).
    if fx == 1
        && fy == 1
        && !stencil
        && key.is_none()
        && let Some(p) = soft.as_ref().or(hard.as_ref())
    {
        let cached = matches!(&conv, Conv::Space { cache, .. } if !cache.is_empty());
        let mut last = (u64::MAX, [0u8; 3]);
        let same = (p.w, p.h) == (gw, gh);
        // Filled in place, transparent to start: a pixel at a time onto
        // the end was most of this in WASM.
        out.resize(gw.saturating_mul(gh).saturating_mul(4), 0);
        for (y, orow) in out
            .chunks_exact_mut(gw.saturating_mul(4).max(1))
            .enumerate()
        {
            let arow = p.a.get(y.saturating_mul(gw)..).unwrap_or_default();
            let alpha = |x: usize| {
                if same {
                    arow.get(x).copied().unwrap_or(255)
                } else {
                    p.at(x, y, gw, gh)
                }
            };
            let pixels = orow
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(&xmap)
                .enumerate();
            let start = iy(y).saturating_mul(row_bytes);
            if cached
                && bpc == 8
                && (2..=4).contains(&n)
                && let Some(row) = smp.data.get(start..start.saturating_add(row_bytes))
            {
                for (x, (d, &ix)) in pixels {
                    let a = alpha(x);
                    if a == 0 {
                        continue;
                    }
                    let at = ix.saturating_mul(n);
                    let px = row.get(at..at.saturating_add(n)).unwrap_or_default();
                    let key = px.iter().fold(0u64, |k, v| (k << 8) | u64::from(*v));
                    if key != last.0 {
                        last = (key, conv.rgb8(&cs, px, key));
                    }
                    *d = premultiply(last.1, a, matte);
                }
                continue;
            }
            unpack(smp.data.get(start..).unwrap_or_default(), bpc, &mut vals);
            for (x, (d, &ix)) in pixels {
                let a = alpha(x);
                if a == 0 {
                    continue;
                }
                let at = ix.saturating_mul(n);
                let px = vals.get(at..at.saturating_add(n)).unwrap_or_default();
                *d = premultiply(conv.rgb(&cs, px), a, matte);
            }
        }
        return Some(Raster {
            w: ow,
            h: oh,
            data: out,
            stencil,
            smooth,
            extent,
        });
    }
    let mut acc = vec![0u32; ow.saturating_mul(chans)];
    let (s0, s1) = ranges.first().copied().unwrap_or((0.0, 1.0));
    let mut rows = 0u32;
    for y in 0..gh {
        let start = iy(y).saturating_mul(row_bytes);
        unpack(smp.data.get(start..).unwrap_or_default(), bpc, &mut vals);
        for x in 0..gw {
            let at = ix(x).saturating_mul(n);
            let px = vals.get(at..at.saturating_add(n)).unwrap_or_default();
            let ox = x.checked_div(fx).unwrap_or(0);
            if stencil {
                // Painted where the decoded sample is 0 (§8.9.6.2).
                let v = f64::from(px.first().copied().unwrap_or(0));
                let a: u32 = if s0 + v * (s1 - s0) < 0.5 { 255 } else { 0 };
                if let Some(c) = acc.get_mut(ox) {
                    *c = c.saturating_add(a);
                }
                continue;
            }
            let mut a: u8 = 255;
            if let Some(p) = &soft {
                a = p.at(x, y, gw, gh);
            } else if let Some(p) = &hard {
                a = p.at(x, y, gw, gh);
            } else if let Some(k) = &key {
                let masked = px.iter().zip(k.as_chunks::<2>().0).all(|(v, [lo, hi])| {
                    let v = u32::from(*v);
                    *lo <= v && v <= *hi
                });
                if masked {
                    a = 0;
                }
            }
            if a == 0 {
                continue;
            }
            let rgb = premultiply(conv.rgb(&cs, px), a, matte);
            let at = ox.saturating_mul(4);
            if let Some(c) = acc.get_mut(at..at.saturating_add(4)) {
                for (d, v) in c.iter_mut().zip(rgb) {
                    *d = d.saturating_add(u32::from(v));
                }
            }
        }
        rows = rows.saturating_add(1);
        let next = y.saturating_add(1);
        if next.checked_rem(fy) == Some(0) || next == gh {
            for (i, v) in acc.iter_mut().enumerate() {
                let ox = i.checked_div(chans).unwrap_or(0);
                let cols = fx.min(gw.saturating_sub(ox.saturating_mul(fx))).max(1);
                let count = u32::try_from(cols).unwrap_or(u32::MAX).saturating_mul(rows);
                // Unreduced (the usual case at preview size): no division.
                out.push(block_avg(*v, count));
                *v = 0;
            }
            rows = 0;
        }
    }
    Some(Raster {
        w: ow,
        h: oh,
        data: out,
        stencil,
        smooth,
        extent,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `add_masked` by whole blocks gives what the per-pixel path gives,
    /// for 1 to 5 components, any block width, repeated image pixels, and
    /// rows and masks cut short.
    #[test]
    fn add_masked_matches_the_general_path() {
        for n in 1..=5usize {
            for fx in 1..=5usize {
                for (w, gw) in [(9usize, 9usize), (4, 13)] {
                    let xmap: Vec<usize> = (0..gw).map(|x| x * w / gw).collect();
                    let full: Vec<u8> = (0..w * n).map(|i| (i * 37 % 256) as u8).collect();
                    let alpha: Vec<u8> = (0..gw).map(|i| [0, 255, 17, 128][i % 4]).collect();
                    for (row, alpha) in [
                        (&full[..], &alpha[..]),
                        (&full[..full.len() - 1], &alpha[..]),
                        (&full[..], &alpha[..gw - 2]),
                    ] {
                        let ow = gw.div_ceil(fx);
                        let (mut s1, mut a1) = (vec![0u64; ow * n], vec![0u64; ow]);
                        let (mut s2, mut a2) = (s1.clone(), a1.clone());
                        add_masked(row, alpha, &xmap, n, fx, &mut s1, &mut a1);
                        add_masked_any(row, alpha, &xmap, n, fx, &mut s2, &mut a2);
                        assert_eq!((s1, a1), (s2, a2), "n {n}, fx {fx}, gw {gw}");
                    }
                }
            }
        }
    }

    /// The per-channel DeviceRGB tables and the inline Gray/RGB conversion
    /// give exactly what the general colour-space path gives.
    #[test]
    fn fast_conversions_match_the_general_path() {
        let general = |cs: &ColourSpace, c: &[f64]| -> [u8; 3] {
            cs.to_device(c)
                .map_or([0.0; 3], super::super::colour::DeviceColour::to_srgb)
                .map(|v| (v * 255.0 + 0.5) as u8)
        };
        for bpc in [1usize, 2, 4, 8] {
            let ranges = vec![(1.0, 0.0), (0.0, 1.0), (0.2, 0.8)];
            let mut conv = Conv::new(&ColourSpace::Rgb, ranges.clone(), bpc);
            assert!(matches!(conv, Conv::Channels(_)));
            let max = max_value(bpc);
            for v in 0..1u16 << bpc {
                let px = [v, (1u16 << bpc) - 1 - v, v / 2];
                let comps: Vec<f64> = px
                    .iter()
                    .zip(&ranges)
                    .map(|(p, (d0, d1))| d0 + f64::from(*p) * (d1 - d0) / max)
                    .collect();
                assert_eq!(
                    conv.rgb(&ColourSpace::Rgb, &px),
                    general(&ColourSpace::Rgb, &comps)
                );
            }
        }
        // 8-bit DeviceCMYK's direct path (#174): every value of each
        // component with the others at a spread of levels, and a
        // pseudo-random sample of whole pixels, against the general path,
        // both on a miss and on the cached hit after it.
        let ranges = vec![(0.0, 1.0); 4];
        let mut conv = Conv::new(&ColourSpace::Cmyk, ranges.clone(), 8);
        assert!(matches!(conv, Conv::Space { cmyk8: true, .. }));
        let mut pixels: Vec<[u8; 4]> = Vec::new();
        for v in 0..=255u8 {
            for o in [0u8, 1, 77, 128, 254, 255] {
                pixels.extend([[v, o, o, o], [o, v, o, o], [o, o, v, o], [o, o, o, v]]);
            }
        }
        let mut x = 0x2545_F491_4F6C_DD1Du64;
        for _ in 0..20_000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            pixels.push(x.to_le_bytes()[..4].try_into().unwrap_or([0; 4]));
        }
        for p in pixels {
            let comps: Vec<f64> = p
                .iter()
                .map(|v| 0.0 + f64::from(*v) * (1.0 - 0.0) / 255.0)
                .collect();
            let want = general(&ColourSpace::Cmyk, &comps);
            let key = p.iter().fold(0u64, |k, v| (k << 8) | u64::from(*v));
            assert_eq!(conv.rgb8(&ColourSpace::Cmyk, &p, key), want, "{p:?}");
            assert_eq!(conv.rgb8(&ColourSpace::Cmyk, &p, key), want, "{p:?} cached");
        }
        // A `/Decode` other than the default keeps the general path.
        let inverted = Conv::new(&ColourSpace::Cmyk, vec![(1.0, 0.0); 4], 8);
        assert!(matches!(inverted, Conv::Space { cmyk8: false, .. }));
        for c in [[-0.5, 0.25, 1.5], [0.123_456, 0.999, f64::NAN], [0.5; 3]] {
            assert_eq!(
                to_rgb8(&ColourSpace::Rgb, &c),
                general(&ColourSpace::Rgb, &c)
            );
            assert_eq!(
                to_rgb8(&ColourSpace::Gray, &c),
                general(&ColourSpace::Gray, &c)
            );
        }
    }

    /// JPEGs decoded at 1/2, 1/4 and 1/8 through the DCT (D90) match the
    /// full decode averaged over the same blocks closely, for gray and
    /// every usual chroma subsampling, at sizes that aren't whole blocks;
    /// and a scale the sampling can't reach falls back to the full size.
    #[test]
    fn scaled_jpeg_decoding() {
        use jpeg_encoder::{ColorType, Encoder, SamplingFactor};
        let image = |w: usize, h: usize, n: usize| -> Vec<u8> {
            let mut v = Vec::new();
            for y in 0..h {
                for x in 0..w {
                    for c in 0..n {
                        let (xf, yf) = (x as f64, y as f64);
                        let t = 128.0
                            + 90.0 * ((xf * (0.05 + 0.03 * c as f64)) + yf * 0.04).sin()
                            + 30.0 * (yf * 0.11 - xf * 0.02 * c as f64).cos();
                        v.push(t.clamp(0.0, 255.0) as u8);
                    }
                }
            }
            v
        };
        let sizes = [(37, 29), (64, 48), (9, 5), (301, 17), (120, 161)];
        let rgb = ColorType::Rgb;
        let samplings = [
            (Some(SamplingFactor::R_4_4_4), rgb),
            (Some(SamplingFactor::R_4_2_0), rgb),
            (Some(SamplingFactor::R_4_2_2), rgb),
            (Some(SamplingFactor::R_4_4_0), rgb),
            (Some(SamplingFactor::F_4_1), rgb),
            (None, ColorType::Luma),
            // Four components, stored as is and as Adobe YCCK.
            (Some(SamplingFactor::R_4_4_4), ColorType::Cmyk),
            (Some(SamplingFactor::R_4_2_0), ColorType::CmykAsYcck),
        ];
        for (w, h) in sizes {
            for (sampling, ct) in samplings {
                let n = match ct {
                    ColorType::Luma => 1,
                    ColorType::Rgb => 3,
                    _ => 4,
                };
                let px = image(w, h, n);
                let mut raw = Vec::new();
                let mut enc = Encoder::new(&mut raw, 95);
                if let Some(s) = sampling {
                    enc.set_sampling_factor(s);
                }
                enc.encode(&px, w as u16, h as u16, ct).unwrap();
                if n == 1 && w == 37 {
                    // A gray JPEG whose frame claims 2×2 sampling: one block
                    // per MCU all the same (seen on tier C, 0000867).
                    let sof = raw.windows(2).position(|p| p == [0xFF, 0xC0]).unwrap();
                    raw[sof + 11] = 0x22;
                }
                let (fw, fh, fn_, full, none) = jpeg(&raw, 1).unwrap();
                assert_eq!((fw, fh, fn_, none), (w, h, n, None));
                for k in [2usize, 4, 8] {
                    let (sw, sh, sn, data, f) = jpeg(&raw, k).unwrap();
                    assert_eq!(sn, n);
                    let Some(f) = f else {
                        // jpeg-encoder writes 4:1:1 one component per
                        // scan, which is decoded at full size.
                        // The decoder declined before changing anything: the
                        // full decode that follows is the plain one.
                        assert_eq!(sampling, Some(SamplingFactor::F_4_1));
                        assert_eq!((sw, sh), (w, h));
                        assert!(data == full);
                        continue;
                    };
                    assert_eq!(f, (w, h, k));
                    assert_eq!((sw, sh), (w.div_ceil(k), h.div_ceil(k)));
                    let (mut err, mut worst) = (0.0f64, 0i32);
                    for by in 0..sh {
                        for bx in 0..sw {
                            for c in 0..n {
                                let (mut sum, mut count) = (0u32, 0u32);
                                for y in by * k..((by + 1) * k).min(h) {
                                    for x in bx * k..((bx + 1) * k).min(w) {
                                        sum += u32::from(full[(y * w + x) * n + c]);
                                        count += 1;
                                    }
                                }
                                let avg = ((sum + count / 2) / count) as i32;
                                let d = (i32::from(data[(by * sw + bx) * n + c]) - avg).abs();
                                err += f64::from(d);
                                worst = worst.max(d);
                            }
                        }
                    }
                    let mean = err / (sw * sh * n) as f64;
                    assert!(
                        mean < 2.5 && worst <= 16,
                        "{w}x{h} {sampling:?} 1/{k}: mean {mean:.2} worst {worst}"
                    );
                }
            }
        }
    }

    /// A xorshift stream of bytes, for rows.
    fn bytes(x: &mut u64, len: usize) -> Vec<u8> {
        (0..len)
            .map(|_| {
                *x ^= *x << 13;
                *x ^= *x >> 7;
                *x ^= *x << 17;
                *x as u8
            })
            .collect()
    }

    /// Set-bit counts per block are exactly the sums of unpacked samples,
    /// added onto what the sums hold: every width to 257, the block widths
    /// the reduction picks, the row's width and 3 (declined), whole rows,
    /// ones with extra bytes and ones cut short.
    #[test]
    fn bit_sums_match_unpacked_sums() {
        let mut x = 0x2545_F491_4F6C_DD1Du64;
        for w in 1..=257usize {
            let bytes_w = w.div_ceil(8);
            let full = bytes(&mut x, bytes_w + 2);
            for len in [bytes_w + 2, bytes_w, bytes_w - 1, bytes_w / 2, 0] {
                let row = &full[..len];
                let mut vals = vec![0u16; w];
                unpack(row, 1, &mut vals);
                for fx in [1usize, 2, 4, 8, 16, 32, 64, 3, w] {
                    let ow = w.div_ceil(fx);
                    let start: Vec<u64> = (0..ow as u64).map(|i| i * 5).collect();
                    let mut want = start.clone();
                    add_any(&vals, 1, fx, &mut want);
                    let mut got = start.clone();
                    if add_bits(row, w, fx, &mut got) {
                        assert_eq!(got, want, "w {w} fx {fx} len {len}");
                        assert!(bits_supported(fx));
                    } else {
                        assert_eq!(got, start, "w {w} fx {fx} declined");
                        assert!(!bits_supported(fx));
                        assert!(!(fx % 8 == 0 || 8 % fx == 0));
                    }
                }
            }
        }
    }

    /// A reduced 1-bit stencil's blocks, counted from the bits, are what
    /// the per-pixel path gives (the path `load` still takes for block
    /// widths `add_bits` declines): both `/Decode` orders, and the ones
    /// that paint everything or nothing, widths to 40, blocks of 2, 4 and
    /// 8 either way, heights that aren't whole blocks, and data cut short.
    #[test]
    fn stencil_blocks_match_the_per_pixel_path() {
        // The general path's computation, as it was.
        let general =
            |data: &[u8], (w, h): (usize, usize), (fx, fy): (usize, usize), r: (f64, f64)| {
                let (s0, s1) = r;
                let (ow, oh) = (w.div_ceil(fx), h.div_ceil(fy));
                let row_bytes = w.div_ceil(8);
                let mut vals = vec![0u16; w];
                let mut acc = vec![0u32; ow];
                let mut out = Vec::new();
                let mut rows = 0u32;
                for y in 0..h {
                    unpack(data.get(y * row_bytes..).unwrap_or_default(), 1, &mut vals);
                    for (xi, v) in vals.iter().enumerate() {
                        let a: u32 = if s0 + f64::from(*v) * (s1 - s0) < 0.5 {
                            255
                        } else {
                            0
                        };
                        acc[xi / fx] = acc[xi / fx].saturating_add(a);
                    }
                    rows += 1;
                    if (y + 1) % fy == 0 || y + 1 == h {
                        for (i, v) in acc.iter_mut().enumerate() {
                            let cols = fx.min(w - i * fx);
                            let count = cols as u32 * rows;
                            let avg = if count == 1 {
                                *v
                            } else {
                                (*v + count / 2) / count
                            };
                            out.push(avg.min(255) as u8);
                            *v = 0;
                        }
                        rows = 0;
                    }
                }
                assert_eq!(out.len(), ow * oh);
                out
            };
        let mut x = 0x9E37_79B9_7F4A_7C15u64;
        for r in [(0.0, 1.0), (1.0, 0.0), (0.0, 0.0), (1.0, 1.0), (0.2, 0.9)] {
            for w in 1..=40usize {
                for h in [1usize, 3, 8, 13, 17] {
                    let row_bytes = w.div_ceil(8);
                    let need = row_bytes * h;
                    let full = bytes(&mut x, need + 3);
                    // Whole, with bytes to spare, and cut short.
                    for len in [need + 3, need, need - 1, need - row_bytes, need / 2, 1] {
                        let data = &full[..len];
                        for fx in [1usize, 2, 4, 8] {
                            for fy in [1usize, 2, 4, 8] {
                                if fx == 1 && fy == 1 {
                                    continue;
                                }
                                let got = reduce_stencil(data, (w, h), (fx, fy), stencil_paint(r));
                                // Cut short: left to the per-pixel path.
                                let want =
                                    (len >= need).then(|| general(data, (w, h), (fx, fy), r));
                                assert_eq!(got, want, "{r:?} {w}x{h} / {fx}x{fy}, {len} bytes");
                            }
                        }
                        // A block width `add_bits` declines.
                        assert!(reduce_stencil(data, (w, h), (3, 2), stencil_paint(r)).is_none());
                    }
                }
            }
        }
    }

    /// 8-bit RGB rows through the channel tables give what `unpack` and
    /// `Conv::rgb` give, for a `/Decode` that inverts, swaps ranges and
    /// narrows; rows with no table (other depths) and rows cut short are
    /// left to the general path.
    #[test]
    fn rgb_rows_match_the_general_path() {
        let ranges = vec![(1.0, 0.0), (0.0, 1.0), (0.2, 0.8)];
        let conv = Conv::new(&ColourSpace::Rgb, ranges.clone(), 8);
        let mut reference = Conv::new(&ColourSpace::Rgb, ranges.clone(), 8);
        let t = rgb_tables(&conv).expect("tables");
        let mut x = 0x1234_5678_9ABC_DEF1u64;
        for w in [1usize, 2, 3, 17, 256, 300] {
            let mut row = bytes(&mut x, w * 3);
            // Every value in every channel.
            for (i, b) in row.iter_mut().take(256 * 3).enumerate() {
                *b = (i / 3) as u8;
            }
            let mut vals = vec![0u16; w * 3];
            unpack(&row, 8, &mut vals);
            let mut want = vec![[0u8; 4]; w];
            for (d, px) in want.iter_mut().zip(vals.as_chunks::<3>().0) {
                let [r, g, b] = reference.rgb(&ColourSpace::Rgb, px);
                *d = [r, g, b, 255];
            }
            let mut got = vec![[0u8; 4]; w];
            rgb_row(t, &row, &mut got);
            assert_eq!(got, want, "w {w}");
        }
        // Fewer than 8 bits has shorter tables: none as arrays.
        let four = Conv::new(&ColourSpace::Rgb, ranges, 4);
        assert!(rgb_tables(&four).is_none());
    }

    /// Colours already known for a block's sum are written at once and
    /// stop at the first one that isn't.
    #[test]
    fn known_blocks_stop_at_a_miss() {
        let by_sum = [Some([1, 2, 3]), None, Some([4, 5, 6])];
        let mut sums = [2u64, 0, 1, 2];
        let mut out = Vec::new();
        assert_eq!(known_blocks(&mut sums, &by_sum, &mut out), 2);
        assert_eq!(
            (out.as_slice(), sums),
            (&[4, 5, 6, 255, 1, 2, 3, 255][..], [0, 0, 1, 2])
        );
        let mut sums = [1u64, 2];
        assert_eq!(known_blocks(&mut sums, &by_sum, &mut out), 0);
        assert_eq!(sums, [1, 2]);
        // A sum past the table, as for an edge block, is not known.
        assert_eq!(known_blocks(&mut [7u64], &by_sum, &mut out), 0);
    }

    #[test]
    fn unpacks() {
        let mut out = [0u16; 8];
        unpack(&[0b1010_0001], 1, &mut out);
        assert_eq!(out, [1, 0, 1, 0, 0, 0, 0, 1]);
        let mut out = [0u16; 3];
        unpack(&[0x1F, 0xC0], 4, &mut out);
        assert_eq!(out, [1, 15, 12]);
        let mut out = [0u16; 4];
        unpack(&[0b1110_0100], 2, &mut out);
        assert_eq!(out, [3, 2, 1, 0]);
        let mut out = [0u16; 2];
        unpack(&[0x12, 0x34, 0xAB], 16, &mut out);
        assert_eq!(out, [0x1234, 0xAB00]);
    }

    /// A three-component JPEG with an Adobe marker whose transform is 0
    /// (RGB stored as it is) decodes as RGB.
    #[test]
    fn adobe_untransformed_rgb_jpeg() {
        // 8 × 8 of one colour, written without conversion (labelled
        // YCbCr), then given an Adobe APP14 marker with transform 0 in
        // place of its JFIF APP0.
        let px: Vec<u8> = (0..64).flat_map(|_| [200u8, 40, 90]).collect();
        let mut jpg = Vec::new();
        jpeg_encoder::Encoder::new(&mut jpg, 95)
            .encode(&px, 8, 8, jpeg_encoder::ColorType::Ycbcr)
            .unwrap();
        assert_eq!(&jpg[2..4], &[0xFF, 0xE0], "JFIF APP0 first");
        let app0_len = usize::from(u16::from_be_bytes([jpg[4], jpg[5]]));
        let adobe = [
            0xFF, 0xEE, 0x00, 0x0E, b'A', b'd', b'o', b'b', b'e', 0x00, 0x64, 0x80, 0x00, 0x00,
            0x00, 0x00,
        ];
        let mut patched = jpg[..2].to_vec();
        patched.extend_from_slice(&adobe);
        patched.extend_from_slice(&jpg[4 + app0_len..]);
        let (w, h, n, data, _) = jpeg(&patched, 1).expect("decodes");
        assert_eq!((w, h, n), (8, 8, 3));
        let mid = &data[(4 * 8 + 4) * 3..(4 * 8 + 4) * 3 + 3];
        assert!(
            mid.iter()
                .zip([200u8, 40, 90])
                .all(|(a, b)| a.abs_diff(b) <= 3),
            "{mid:?}"
        );
    }

    #[test]
    fn reductions() {
        // A 3000-pixel-wide scan drawn 100 pixels wide: halved while more
        // than 2 pixels fall on one (30× → 16, 33.3× → 32).
        assert_eq!(
            reduction(3000, 4000, Some((100.0, 120.0)), 4, 1 << 30),
            Some((16, 32))
        );
        // 3.03×: halved once, leaving 1.52× for bilinear, not ⌊3.03⌋ = 3,
        // which would leave a softening step of 1.01× (tier-C 0000219).
        assert_eq!(
            reduction(2874, 4072, Some((948.3, 1343.5)), 4, 1 << 30),
            Some((2, 2))
        );
        // At most 2× is left alone; just over 2× is halved.
        assert_eq!(
            reduction(200, 401, Some((100.0, 200.0)), 4, 1 << 30),
            Some((1, 2))
        );
        // Odd sizes round up as they're halved, as in pdf.js: 5 pixels over
        // 1.43 is 3.5×; 5 → 3 leaves 2.1×, so 3 → 2 as well.
        assert_eq!(reduction(5, 5, Some((1.43, 5.0)), 4, 1 << 30), Some((4, 1)));
        // Enlarged: kept.
        assert_eq!(
            reduction(10, 10, Some((500.0, 500.0)), 4, 1 << 30),
            Some((1, 1))
        );
        // Over budget: halved until it fits.
        assert_eq!(reduction(100, 100, None, 4, 10_000), Some((2, 2)));
        assert_eq!(reduction(100, 100, None, 4, 0), None);
    }
}
