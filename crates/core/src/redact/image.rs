//! Redact image pixels (#96).
//!
//! For each image the page draws (image XObjects and inline images in the
//! page's own content), the redaction rects are mapped through the inverse
//! of the image's matrix to a pixel region, and the region is painted:
//! black for colour images, unpainted for image masks, with a soft mask
//! made opaque (or a stencil `/Mask` made painted) over the same area so
//! the black shows. The image is copied
//! under a new resource name, never edited in place, so other users of the
//! same object keep the original. CCITT, JBIG2 and JPX images are decoded
//! to plain samples first (D115, [`super::codec`]). An image that can't be
//! decoded or painted safely (unusual colour spaces, a `/Matte` or colour
//! soft mask, JBIG2 or JPX when the document's codecs have no decoder) is
//! removed from the page whole.

use std::collections::HashMap;

use super::{Removed, Target, add_xobject, set_resources};
use crate::content::{InlineImage, Matrix, Op, Rect, transform};
use crate::document::Document;
use crate::error::Result;
use crate::images::{components, decode_jpeg, encode_jpeg, indexed, int_of};
use crate::object::{Dict, Name, ObjId, Object, Stream, StreamData};
use crate::pagetree::Page;
use crate::work;

/// What [`redact_images`] did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ImageRedaction {
    /// Images drawn with a painted copy.
    pub painted: usize,
    /// Images removed from the page because they couldn't be painted.
    pub removed: usize,
}

/// JPEG quality for re-encoding a painted DCT image.
const JPEG_QUALITY: u8 = 92;

/// A pixel region `[x0, x1) × [y0, y1)`, row 0 at the top.
type Region = (usize, usize, usize, usize);

/// The pixels of a `w × h` image under `rect`, for an image drawn with
/// `ctm` (image space is the unit square, row 0 at `v = 1`). `None` when
/// nothing is covered.
fn region(ctm: &Matrix, w: usize, h: usize, rect: &Rect) -> Option<Region> {
    let [a, b, c, d, e, f] = *ctm;
    let det = a * d - b * c;
    if !det.is_finite() || det.abs() < 1e-12 {
        return None;
    }
    // The image's own extent must meet the rect.
    Rect::new(0.0, 0.0, 1.0, 1.0)
        .transform(ctm)
        .intersect(rect)?;
    let inv = [
        d / det,
        -b / det,
        -c / det,
        a / det,
        (c * f - d * e) / det,
        (b * e - a * f) / det,
    ];
    let mut r: Option<Rect> = None;
    for (x, y) in [
        (rect.x0, rect.y0),
        (rect.x1, rect.y0),
        (rect.x0, rect.y1),
        (rect.x1, rect.y1),
    ] {
        let (u, v) = transform(&inv, x, y);
        match &mut r {
            Some(r) => r.include(u, v),
            None => r = Some(Rect::new(u, v, u, v)),
        }
    }
    let r = r?.intersect(&Rect::new(0.0, 0.0, 1.0, 1.0))?;
    let (wf, hf) = (w as f64, h as f64);
    let clamp = |v: f64, n: usize| (v.max(0.0) as usize).min(n);
    let x0 = clamp((r.x0 * wf).floor(), w);
    let x1 = clamp((r.x1 * wf).ceil(), w);
    let y0 = clamp(((1.0 - r.y1) * hf).floor(), h);
    let y1 = clamp(((1.0 - r.y0) * hf).ceil(), h);
    (x0 < x1 && y0 < y1).then_some((x0, x1, y0, y1))
}

/// The largest sample value at `bpc` bits (1–16).
fn max_sample(bpc: usize) -> u32 {
    (1u32 << bpc.min(16)).wrapping_sub(1)
}

/// Pair `i` (`[lo hi]`) of a flat range array.
fn pair(v: &[f64], i: usize) -> Option<(f64, f64)> {
    v.as_chunks::<2>().0.get(i).map(|[lo, hi]| (*lo, *hi))
}

/// Image pixels painted per redaction: the first draw's results, by image
/// and regions.
type Cache = HashMap<(ObjId, Vec<Region>, [u64; 6]), Option<Painted>>;

/// A decoded image's sample layout and the samples to paint.
struct Paint {
    w: usize,
    h: usize,
    /// Samples per pixel.
    ncomp: usize,
    bpc: usize,
    /// Sample value per component.
    values: Vec<u32>,
}

impl Paint {
    fn stride(&self) -> Option<usize> {
        Some(
            self.w
                .checked_mul(self.ncomp)?
                .checked_mul(self.bpc)?
                .checked_add(7)?
                / 8,
        )
    }

    /// Paint `r` in packed, byte-aligned rows.
    fn apply(&self, data: &mut [u8], r: Region) -> Option<()> {
        let stride = self.stride()?;
        if data.len() < stride.checked_mul(self.h)? {
            return None;
        }
        let (x0, x1, y0, y1) = r;
        for y in y0..y1.min(self.h) {
            let row = data.get_mut(y.checked_mul(stride)?..)?;
            for x in x0..x1.min(self.w) {
                for (c, &v) in self.values.iter().enumerate() {
                    let i = x.checked_mul(self.ncomp)?.checked_add(c)?;
                    set_sample(row, i, self.bpc, v)?;
                }
            }
        }
        Some(())
    }
}

/// Set sample `i` of a packed row to `v`.
fn set_sample(row: &mut [u8], i: usize, bpc: usize, v: u32) -> Option<()> {
    match bpc {
        8 => *row.get_mut(i)? = v as u8,
        16 => {
            let at = i.checked_mul(2)?;
            row.get_mut(at..at.checked_add(2)?)?
                .copy_from_slice(&(v as u16).to_be_bytes());
        }
        1 | 2 | 4 => {
            let bit = i.checked_mul(bpc)?;
            let shift = 8usize.checked_sub(bpc)?.checked_sub(bit % 8)?;
            let mask = (max_sample(bpc) << shift) as u8;
            let byte = row.get_mut(bit / 8)?;
            *byte = (*byte & !mask) | (((v << shift) as u8) & mask);
        }
        _ => return None,
    }
    Some(())
}

/// Image dictionary entries under either their full or inline names.
struct Keys<'a> {
    dict: &'a Dict,
    inline: bool,
}

impl<'a> Keys<'a> {
    fn get(&self, full: &[u8], short: &[u8]) -> Option<&'a Object> {
        self.dict
            .get(full)
            .or_else(|| self.inline.then(|| self.dict.get(short)).flatten())
    }
}

/// The samples that paint a pixel, in an image's colour space, after its
/// `/Decode` mapping. `cs` is already resolved past resource names.
fn paint_for(
    doc: &Document,
    k: &Keys<'_>,
    cs: Option<&Object>,
    w: usize,
    h: usize,
) -> Option<Paint> {
    let mask = matches!(k.get(b"ImageMask", b"IM"), Some(Object::Bool(true)));
    let bpc = if mask {
        1
    } else {
        int_of(doc, k.get(b"BitsPerComponent", b"BPC"))?
    };
    if !matches!(bpc, 1 | 2 | 4 | 8 | 16) {
        return None;
    }
    let max = f64::from(max_sample(bpc));
    // Targets in decoded space, and the default /Decode per component.
    let (targets, default): (Vec<f64>, (f64, f64)) = if mask {
        // Decoded 1 marks unpainted pixels.
        (vec![1.0], (0.0, 1.0))
    } else if let Some(ix) = indexed(doc, cs) {
        let n = ix.lookup.len().checked_div(ix.comps)?;
        let entries = n.min(1usize << bpc);
        let darkness = |i: usize| -> f64 {
            let e = ix
                .lookup
                .chunks_exact(ix.comps.max(1))
                .nth(i)
                .unwrap_or(&[]);
            let s: f64 = e.iter().map(|&v| f64::from(v)).sum();
            match ix.comps {
                4 => s + 2.0 * f64::from(e.get(3).copied().unwrap_or(0)),
                _ => -s,
            }
        };
        let best = (0..entries).max_by(|&a, &b| darkness(a).total_cmp(&darkness(b)))?;
        (vec![best as f64], (0.0, max))
    } else {
        match components(doc, cs)? {
            1 => (vec![0.0], (0.0, 1.0)),
            3 => (vec![0.0; 3], (0.0, 1.0)),
            4 => (vec![0.0, 0.0, 0.0, 1.0], (0.0, 1.0)),
            _ => return None,
        }
    };
    let decode: Vec<f64> = match k.get(b"Decode", b"D").map(|o| doc.resolve(o)) {
        Some(Ok(Object::Array(a))) => a.iter().filter_map(crate::content::number).collect(),
        _ => Vec::new(),
    };
    let values = targets
        .iter()
        .enumerate()
        .map(|(i, &t)| {
            let (lo, hi) = pair(&decode, i).unwrap_or(default);
            let s = if (hi - lo).abs() < f64::EPSILON {
                0.0
            } else {
                (t - lo) / (hi - lo) * max
            };
            s.round().clamp(0.0, max) as u32
        })
        .collect();
    Some(Paint {
        w,
        h,
        ncomp: targets.len(),
        bpc,
        values,
    })
}

/// The filter names of an image, first to last.
fn filters(k: &Keys<'_>) -> Vec<Vec<u8>> {
    match k.get(b"Filter", b"F") {
        Some(Object::Name(n)) => vec![n.as_bytes().to_vec()],
        Some(Object::Array(a)) => a
            .iter()
            .filter_map(|o| o.as_name().map(<[u8]>::to_vec))
            .collect(),
        _ => Vec::new(),
    }
}

fn is_dct(f: &[u8]) -> bool {
    matches!(f, b"DCTDecode" | b"DCT")
}

/// Decode, paint and re-encode one image's samples. Returns the new data
/// and whether it is JPEG (`false`: raw samples, to be Flate encoded on
/// save). `raw` is the encoded data; `decoded` decodes non-image filters.
fn paint_samples(
    k: &Keys<'_>,
    paint: &Paint,
    raw: &[u8],
    decoded: &dyn Fn() -> Option<Vec<u8>>,
    regions: &[Region],
    cap: u64,
) -> Option<(Vec<u8>, bool)> {
    let fl = filters(k);
    let dct_at = fl.iter().position(|f| is_dct(f));
    let (mut data, jpeg) = match dct_at {
        None => (decoded()?, false),
        Some(at) => {
            // DCT must be last, with no colour-transform override.
            if at.saturating_add(1) != fl.len()
                || paint.bpc != 8
                || paint.values.len() != paint.ncomp
            {
                return None;
            }
            let params: Vec<Object> = match k.get(b"DecodeParms", b"DP") {
                Some(Object::Array(a)) => a.clone(),
                Some(o) => vec![o.clone()],
                None => Vec::new(),
            };
            if let Some(Object::Dict(p)) = params.get(at)
                && p.get(b"ColorTransform").is_some()
            {
                return None;
            }
            let jpeg_bytes = if at == 0 {
                raw.to_vec()
            } else {
                // Undo the filters in front of DCT.
                let mut d = Dict::new();
                let names = fl
                    .get(..at)?
                    .iter()
                    .map(|f| Object::Name(Name::new(f.as_slice())));
                d.insert(Name::from("Filter"), Object::Array(names.collect()));
                if !params.is_empty() {
                    let ps = params.get(..at.min(params.len()))?.to_vec();
                    d.insert(Name::from("DecodeParms"), Object::Array(ps));
                }
                let mut diag = crate::error::Diagnostics::default();
                crate::filters::decode(raw, &d, cap, 0, &mut diag).ok()?
            };
            (
                decode_jpeg(&jpeg_bytes, paint.w, paint.h, paint.ncomp)?,
                true,
            )
        }
    };
    let need = paint.stride()?.checked_mul(paint.h)?;
    if data.len() < need {
        return None;
    }
    data.truncate(need);
    for &r in regions {
        paint.apply(&mut data, r)?;
    }
    if jpeg {
        Some((
            encode_jpeg(&data, paint.w, paint.h, paint.ncomp, JPEG_QUALITY)?,
            true,
        ))
    } else {
        Some((data, false))
    }
}

/// The dictionary for painted data: filters dropped for raw samples
/// (`jpeg == false`), kept as plain `DCTDecode` otherwise.
fn painted_dict(d: &Dict, jpeg: bool, inline: bool) -> Dict {
    let mut nd = d.clone();
    for key in [
        &b"Filter"[..],
        b"DecodeParms",
        b"Length",
        b"DL",
        b"Alternates",
        b"OPI",
    ] {
        nd.remove(key);
    }
    if inline {
        nd.remove(b"F");
        nd.remove(b"DP");
    }
    if jpeg {
        let key = if inline { "F" } else { "Filter" };
        let val = if inline { "DCT" } else { "DCTDecode" };
        nd.insert(Name::from(key), Object::Name(Name::from(val)));
    }
    nd
}

/// Map a region of a `w × h` image onto a `sw × sh` mask.
fn scale_region(r: Region, w: usize, h: usize, sw: usize, sh: usize) -> Region {
    let s = |v: usize, from: usize, to: usize, up: bool| {
        let num = v.saturating_mul(to);
        let q = num.checked_div(from).unwrap_or(0);
        let rem = num.checked_rem(from).unwrap_or(0);
        (if up && rem != 0 {
            q.saturating_add(1)
        } else {
            q
        })
        .min(to)
    };
    (
        s(r.0, w, sw, false),
        s(r.1, w, sw, true),
        s(r.2, h, sh, false),
        s(r.3, h, sh, true),
    )
}

/// A painted image XObject: the image, a painted soft mask or stencil mask
/// if it has one, and an ICC profile stream for its colour space (D115).
type Painted = (Stream, Option<Cover>, Option<Stream>);

/// A painted image's mask: a soft mask (`/SMask`) or a stencil (`/Mask`).
#[derive(Clone)]
enum Cover {
    Soft(Stream),
    Stencil(Stream),
}

/// A soft mask (or an image) as data the painting code reads: its
/// dictionary and a closure for its unfiltered samples, with CCITT, JBIG2
/// and JPX data decoded first. `None` when it can't be decoded.
fn prepared(doc: &Document, s: &Stream) -> Option<(Dict, Option<super::codec::Decoded>)> {
    let raw = doc.raw(s).ok()?;
    match super::codec::decode(doc, &s.dict, raw, false)? {
        Some(dec) => Some((dec.dict.clone(), Some(dec))),
        None => Some((s.dict.clone(), None)),
    }
}

/// An `/ICCBased` colour space over `profile` with `n` components, its
/// stream not yet added to the document.
fn icc_space(profile: &[u8], n: usize) -> Option<(Object, Stream)> {
    let mut d = Dict::new();
    d.insert(Name::from("N"), Object::Integer(i64::try_from(n).ok()?));
    let st = Stream {
        dict: d,
        data: StreamData::Owned {
            bytes: profile.to_vec(),
            encoded: false,
        },
    };
    let cs = Object::Array(vec![
        Object::Name(Name::from("ICCBased")),
        Object::Stream(Box::new(st.clone())),
    ]);
    Some((cs, st))
}

/// A painted copy of an image XObject drawn with `ctm` (see [`Painted`]).
/// `None` to remove the image.
fn redact_xobject(doc: &Document, s: &Stream, ctm: &Matrix, rects: &[Rect]) -> Option<Painted> {
    let od = &s.dict;
    // A stencil `/Mask` is painted below, like a soft mask. Anything else
    // that isn't a colour key can't be.
    let stencil = match od.get(b"Mask").map(|o| doc.resolve(o)) {
        Some(Ok(Object::Stream(ms))) => Some(ms),
        Some(Ok(Object::Array(_))) | None => None,
        Some(_) => return None,
    };
    if od.get(b"F").is_some() {
        return None;
    }
    let (dict, dec) = prepared(doc, s)?;
    let d = &dict;
    let k = Keys {
        dict: d,
        inline: false,
    };
    let (w, h) = (
        int_of(doc, d.get(b"Width"))?,
        int_of(doc, d.get(b"Height"))?,
    );
    // Regions at the size the data decodes to, which for CCITT and JBIG2
    // can differ from the dictionary's: it's drawn over the same area.
    let regions: Vec<Region> = rects.iter().filter_map(|r| region(ctm, w, h, r)).collect();
    let icc = match dec.as_ref().and_then(|x| x.icc.as_ref()) {
        Some((p, n)) => Some(icc_space(p, *n)?),
        None => None,
    };
    let cs = match &icc {
        Some((cs, _)) => Some(cs.clone()),
        None => d
            .get(b"ColorSpace")
            .and_then(|o| doc.resolve(o).ok())
            .cloned(),
    };
    let paint = paint_for(doc, &k, cs.as_ref(), w, h)?;
    if let Some(Object::Array(key)) = d.get(b"Mask") {
        // A colour key that matches the paint would make it transparent.
        let ranges: Vec<f64> = key.iter().filter_map(crate::content::number).collect();
        let keyed = paint.values.iter().enumerate().all(|(i, &v)| {
            let v = f64::from(v);
            matches!(pair(&ranges, i), Some((lo, hi)) if lo <= v && v <= hi)
        });
        if keyed {
            return None;
        }
    }
    let raw = doc.raw(s).ok()?;
    let samples = || match &dec {
        Some(x) => Some(x.data.clone()),
        None => doc.decoded(s).ok(),
    };
    let (data, jpeg) = paint_samples(
        &k,
        &paint,
        raw,
        &samples,
        &regions,
        doc.limits().max_stream_decoded,
    )?;
    let mut nd = painted_dict(d, jpeg, false);
    let alpha_in_data = dec.as_ref().is_some_and(|x| x.alpha.is_some());
    // The soft mask wins over a stencil `/Mask` (the renderer's order,
    // §8.9.6.1), which is then dropped: it would point at the original.
    let has_soft = alpha_in_data || d.get(b"SMask").is_some();
    if stencil.is_some() {
        nd.remove(b"Mask");
    }
    let smask = if let Some(alpha) = dec.as_ref().and_then(|x| x.alpha.as_ref()) {
        // A JPX alpha channel (/SMaskInData) as an 8-bit soft mask, opaque
        // under the rects so the paint shows.
        let mut a = alpha.clone();
        let mp = Paint {
            w,
            h,
            ncomp: 1,
            bpc: 8,
            values: vec![255],
        };
        for &r in &regions {
            mp.apply(&mut a, r)?;
        }
        let mut md = Dict::new();
        md.insert(Name::from("Type"), Object::Name(Name::from("XObject")));
        md.insert(Name::from("Subtype"), Object::Name(Name::from("Image")));
        md.insert(Name::from("Width"), Object::Integer(i64::try_from(w).ok()?));
        md.insert(
            Name::from("Height"),
            Object::Integer(i64::try_from(h).ok()?),
        );
        md.insert(
            Name::from("ColorSpace"),
            Object::Name(Name::from("DeviceGray")),
        );
        md.insert(Name::from("BitsPerComponent"), Object::Integer(8));
        Some(Cover::Soft(Stream {
            dict: md,
            data: StreamData::Owned {
                bytes: a,
                encoded: false,
            },
        }))
    } else {
        match d.get(b"SMask") {
            None => None,
            Some(o) => match doc.resolve(o).ok()? {
                Object::Stream(sm) => Some(Cover::Soft(redact_smask(doc, sm, &regions, w, h)?)),
                _ => None,
            },
        }
    };
    let smask = match (smask, stencil) {
        (None, Some(ms)) if !has_soft => {
            Some(Cover::Stencil(redact_stencil(doc, ms, &regions, w, h)?))
        }
        (m, _) => m,
    };
    Some((
        Stream {
            dict: nd,
            data: StreamData::Owned {
                bytes: data,
                encoded: jpeg,
            },
        },
        smask,
        icc.map(|(_, st)| st),
    ))
}

/// A soft mask made opaque under `regions` (of its `w × h` image).
fn redact_smask(
    doc: &Document,
    sm: &Stream,
    regions: &[Region],
    w: usize,
    h: usize,
) -> Option<Stream> {
    if sm.dict.get(b"Matte").is_some() {
        return None;
    }
    let (sd, sdec) = prepared(doc, sm)?;
    // It's painted as gray below, so with more components its own samples
    // would stay under the rects. No colour space is taken as gray.
    let n = match sdec.as_ref().and_then(|x| x.icc.as_ref()) {
        Some(&(_, n)) => Some(n),
        None => sd
            .get(b"ColorSpace")
            .map_or(Some(1), |cs| components(doc, Some(cs))),
    };
    if n != Some(1) {
        return None;
    }
    let sk = Keys {
        dict: &sd,
        inline: false,
    };
    let (sw, sh) = (
        int_of(doc, sd.get(b"Width"))?,
        int_of(doc, sd.get(b"Height"))?,
    );
    let gray = Object::Name(Name::from("DeviceGray"));
    let mut mp = paint_for(doc, &sk, Some(&gray), sw, sh)?;
    // Opaque: decoded 1, which for gray paints as "white".
    let max = max_sample(mp.bpc);
    let dec: Vec<f64> = match sd.get(b"Decode") {
        Some(Object::Array(a)) => a.iter().filter_map(crate::content::number).collect(),
        _ => vec![0.0, 1.0],
    };
    mp.values = vec![
        if dec.first().copied().unwrap_or(0.0) > dec.get(1).copied().unwrap_or(1.0) {
            0
        } else {
            max
        },
    ];
    let rs: Vec<Region> = regions
        .iter()
        .map(|&r| scale_region(r, w, h, sw, sh))
        .collect();
    let raw = doc.raw(sm).ok()?;
    let samples = || match &sdec {
        Some(x) => Some(x.data.clone()),
        None => doc.decoded(sm).ok(),
    };
    let (data, jpeg) = paint_samples(
        &sk,
        &mp,
        raw,
        &samples,
        &rs,
        doc.limits().max_stream_decoded,
    )?;
    Some(Stream {
        dict: painted_dict(&sd, jpeg, false),
        data: StreamData::Owned {
            bytes: data,
            encoded: jpeg,
        },
    })
}

/// A stencil `/Mask` made painted (decoded 0) under `regions` (of its
/// `w × h` image), so the black the image is painted with shows there.
fn redact_stencil(
    doc: &Document,
    ms: &Stream,
    regions: &[Region],
    w: usize,
    h: usize,
) -> Option<Stream> {
    // The renderer reads any stream in `/Mask` as a stencil, so this does
    // too, with or without `/ImageMask`.
    let mut st = ms.clone();
    st.dict.insert(Name::from("ImageMask"), Object::Bool(true));
    let (sd, sdec) = prepared(doc, &st)?;
    let sk = Keys {
        dict: &sd,
        inline: false,
    };
    let (sw, sh) = (
        int_of(doc, sd.get(b"Width"))?,
        int_of(doc, sd.get(b"Height"))?,
    );
    let mut mp = paint_for(doc, &sk, None, sw, sh)?;
    // `paint_for` gives the sample that leaves a stencil pixel unpainted;
    // the other one paints it.
    mp.values = vec![1u32.saturating_sub(mp.values.first().copied().unwrap_or(0))];
    let rs: Vec<Region> = regions
        .iter()
        .map(|&r| scale_region(r, w, h, sw, sh))
        .collect();
    let raw = doc.raw(&st).ok()?;
    let samples = || match &sdec {
        Some(x) => Some(x.data.clone()),
        None => doc.decoded(&st).ok(),
    };
    let (data, jpeg) = paint_samples(
        &sk,
        &mp,
        raw,
        &samples,
        &rs,
        doc.limits().max_stream_decoded,
    )?;
    let mut nd = painted_dict(&sd, jpeg, false);
    nd.remove(b"ColorSpace");
    Some(Stream {
        dict: nd,
        data: StreamData::Owned {
            bytes: data,
            encoded: jpeg,
        },
    })
}

/// A painted inline image, or `None` to remove it.
fn redact_inline(
    doc: &Document,
    img: &InlineImage,
    colour_spaces: Option<&Dict>,
    ctm: &Matrix,
    rects: &[Rect],
) -> Option<Option<InlineImage>> {
    let k = Keys {
        dict: &img.dict,
        inline: true,
    };
    let (w, h) = (
        int_of(doc, k.get(b"Width", b"W"))?,
        int_of(doc, k.get(b"Height", b"H"))?,
    );
    if rects.iter().all(|r| region(ctm, w, h, r).is_none()) {
        return Some(None);
    }
    paint_inline(doc, img, &k, colour_spaces, ctm, rects).map(Some)
}

fn paint_inline(
    doc: &Document,
    img: &InlineImage,
    k: &Keys<'_>,
    colour_spaces: Option<&Dict>,
    ctm: &Matrix,
    rects: &[Rect],
) -> Option<InlineImage> {
    let cs = match k.get(b"ColorSpace", b"CS") {
        Some(Object::Name(n))
            if !matches!(
                n.as_bytes(),
                b"G" | b"RGB"
                    | b"CMYK"
                    | b"DeviceGray"
                    | b"DeviceRGB"
                    | b"DeviceCMYK"
                    | b"I"
                    | b"Indexed"
            ) =>
        {
            colour_spaces
                .and_then(|c| c.get(n.as_bytes()))
                .and_then(|o| doc.resolve(o).ok())
        }
        o => o,
    };
    // CCITT and JBIG2 data decoded to plain samples first (D115).
    let dec = super::codec::decode(doc, &img.dict, &img.data, true)?;
    let ndict;
    let k = match &dec {
        None => k,
        Some(x) => {
            ndict = Keys {
                dict: &x.dict,
                inline: true,
            };
            &ndict
        }
    };
    // Regions at the size the data decodes to (see `redact_xobject`).
    let (w, h) = (
        int_of(doc, k.get(b"Width", b"W"))?,
        int_of(doc, k.get(b"Height", b"H"))?,
    );
    let regions: Vec<Region> = rects.iter().filter_map(|r| region(ctm, w, h, r)).collect();
    let regions = regions.as_slice();
    let paint = paint_for(doc, k, cs, w, h)?;
    let decoded = || {
        if let Some(x) = &dec {
            return Some(x.data.clone());
        }
        let mut diag = crate::error::Diagnostics::default();
        crate::filters::decode(
            &img.data,
            &img.dict,
            doc.limits().max_stream_decoded,
            0,
            &mut diag,
        )
        .ok()
    };
    let (data, jpeg) = paint_samples(
        k,
        &paint,
        &img.data,
        &decoded,
        regions,
        doc.limits().max_stream_decoded,
    )?;
    let dict = painted_dict(k.dict, jpeg, true);
    Some(InlineImage { dict, data })
}

/// What happens to one page operation.
enum Change {
    Remove,
    Inline(InlineImage),
    /// Draw this new image XObject instead.
    Draw(Stream, Option<Cover>, Option<Stream>),
}

/// Paint the image pixels under `rects` (default user space) in images
/// drawn by `page`'s own content.
pub fn redact_images(doc: &mut Document, page: &Page, rects: &[Rect]) -> Result<ImageRedaction> {
    doc.in_operation(|doc| redact_images_within(doc, page, rects))
}

fn redact_images_within(doc: &mut Document, page: &Page, rects: &[Rect]) -> Result<ImageRedaction> {
    let mut t = Target::of_page(doc, page)?;
    let mut removed = Removed::new();
    let report = image_pass(doc, &mut t, rects, &mut removed)?;
    if report != ImageRedaction::default() {
        t.drop_unseen_patterns(doc, true);
        t.prune_resources(doc, removed.spans > 0, &mut removed.unread)?;
        let used = super::shared::used(doc, page.id)?;
        doc.set_page_ops(page.id, &t.ops)?;
        set_resources(doc, page.id, t.res)?;
        super::tags::finish(doc, page.id, &removed)?;
        super::shared::prune(doc, used, &mut removed.unread)?;
    }
    Ok(report)
}

/// The image pass over one stream's own operations, updating `t` in
/// place (painted copies are added to its `/XObject` resources).
pub(crate) fn image_pass(
    doc: &mut Document,
    t: &mut Target,
    rects: &[Rect],
    removed_content: &mut Removed,
) -> Result<ImageRedaction> {
    let mut report = ImageRedaction::default();
    if rects.is_empty() {
        return Ok(report);
    }
    let xobjects = t.sub(doc, b"XObject");
    let colour_spaces = t.sub(doc, b"ColorSpace");

    let mut changes: HashMap<usize, Change> = HashMap::new();
    let mut cache: Cache = HashMap::new();
    // The image XObject each changed `Do` drew.
    let mut originals: HashMap<usize, ObjId> = HashMap::new();
    t.walk(doc, &mut |v| {
        if v.location.form.is_some() || doc.spend(rects.len() as u64).is_err() {
            return;
        }
        let ctm = &v.state.ctm;
        match v.op {
            Op::InlineImage(img) => {
                match redact_inline(doc, img, colour_spaces.as_ref(), ctm, rects) {
                    Some(None) => {}
                    Some(Some(new)) => {
                        changes.insert(v.location.index, Change::Inline(new));
                    }
                    None => {
                        // Undecodable or unpaintable: remove it if it is under
                        // a rect at all.
                        let under = rects.iter().any(|r| {
                            Rect::new(0.0, 0.0, 1.0, 1.0)
                                .transform(ctm)
                                .intersect(r)
                                .is_some()
                        });
                        if under {
                            changes.insert(v.location.index, Change::Remove);
                        }
                    }
                }
            }
            op if op.operator() == b"Do" => {
                let Some(Object::Name(n)) = op.operands().first() else {
                    return;
                };
                let Some(Object::Ref(id)) = xobjects.as_ref().and_then(|x| x.get(n.as_bytes()))
                else {
                    return;
                };
                let Ok(Object::Stream(s)) = doc.get(*id) else {
                    return;
                };
                if s.dict.get(b"Subtype").and_then(Object::as_name) != Some(b"Image") {
                    return;
                }
                let k = Keys {
                    dict: &s.dict,
                    inline: false,
                };
                originals.insert(v.location.index, *id);
                let wh =
                    int_of(doc, k.get(b"Width", b"W")).zip(int_of(doc, k.get(b"Height", b"H")));
                let under = rects.iter().any(|r| {
                    Rect::new(0.0, 0.0, 1.0, 1.0)
                        .transform(ctm)
                        .intersect(r)
                        .is_some()
                });
                let regions: Vec<Region> = match wh {
                    Some((w, h)) => rects.iter().filter_map(|r| region(ctm, w, h, r)).collect(),
                    None => Vec::new(),
                };
                if regions.is_empty() {
                    if under && wh.is_none() {
                        changes.insert(v.location.index, Change::Remove);
                    }
                    return;
                }
                let done = cache
                    .entry((*id, regions.clone(), ctm.map(f64::to_bits)))
                    .or_insert_with(|| {
                        // Decoding, painting and encoding it again.
                        let (w, h) = wh.unwrap_or_default();
                        let _ = doc.spend(work::times(w.saturating_mul(h), 16));
                        redact_xobject(doc, s, ctm, rects)
                    })
                    .clone();
                changes.insert(
                    v.location.index,
                    match done {
                        Some((img, smask, icc)) => Change::Draw(img, smask, icc),
                        None => Change::Remove,
                    },
                );
            }
            _ => {}
        }
    })?;
    if changes.is_empty() {
        return Ok(report);
    }
    removed_content.hit(doc, t, &|i| changes.contains_key(&i));

    let ops = std::mem::take(&mut t.ops);
    let mut out = Vec::with_capacity(ops.len());
    for (index, op) in ops.into_iter().enumerate() {
        match changes.remove(&index) {
            None => out.push(op),
            Some(Change::Remove) => {
                report.removed = report.removed.saturating_add(1);
                if let Some(old) = originals.get(&index) {
                    removed_content.replaced.insert(*old, None);
                }
            }
            Some(Change::Inline(img)) => {
                report.painted = report.painted.saturating_add(1);
                out.push(Op::InlineImage(img));
            }
            Some(Change::Draw(mut img, smask, icc)) => {
                if let Some(p) = icc {
                    let pid = doc.add(Object::Stream(Box::new(p)))?;
                    img.dict.insert(
                        Name::from("ColorSpace"),
                        Object::Array(vec![Object::Name(Name::from("ICCBased")), Object::Ref(pid)]),
                    );
                }
                match smask {
                    Some(Cover::Soft(sm)) => {
                        let sid = doc.add(Object::Stream(Box::new(sm)))?;
                        img.dict.insert(Name::from("SMask"), Object::Ref(sid));
                    }
                    Some(Cover::Stencil(sm)) => {
                        let sid = doc.add(Object::Stream(Box::new(sm)))?;
                        img.dict.insert(Name::from("Mask"), Object::Ref(sid));
                    }
                    None => {}
                }
                let id = doc.add(Object::Stream(Box::new(img)))?;
                if let Some(old) = originals.get(&index) {
                    removed_content.replaced.insert(*old, Some(id));
                }
                let name = add_xobject(doc, &mut t.res, id);
                report.painted = report.painted.saturating_add(1);
                out.push(Op::new(b"Do", vec![Object::Name(name)]));
            }
        }
    }
    t.ops = out;
    Ok(report)
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::panic,
    clippy::arithmetic_side_effects
)]
mod tests {
    use super::*;
    use crate::document::OpenOptions;
    use crate::writer::SaveOptions;

    fn stream(dict: &str, data: &[u8]) -> Vec<u8> {
        let mut o = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
        o.extend_from_slice(data);
        o.extend_from_slice(b"\nendstream");
        o
    }

    /// One 200×200 page drawing `body`, with XObjects `/Im1`.. as objects
    /// 5.. (`images`), plus `extra` objects after them.
    fn pdf(body: &str, images: &[Vec<u8>], extra: &[Vec<u8>]) -> Vec<u8> {
        let names: String = (0..images.len())
            .map(|i| format!("/Im{} {} 0 R ", i + 1, i + 5))
            .collect();
        let mut objs: Vec<Vec<u8>> = vec![
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R \
                 /Resources << /XObject << {names}>> >> >>"
            )
            .into_bytes(),
            stream("", body.as_bytes()),
        ];
        objs.extend(images.iter().cloned());
        objs.extend(extra.iter().cloned());
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
            out.extend_from_slice(o);
            out.extend_from_slice(b"\nendobj\n");
        }
        let xref = out.len();
        out.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes(),
        );
        for off in offsets {
            out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objs.len() + 1
            )
            .as_bytes(),
        );
        out
    }

    fn image(extra: &str, w: usize, h: usize, data: &[u8]) -> Vec<u8> {
        stream(
            &format!("/Type /XObject /Subtype /Image /Width {w} /Height {h} {extra}"),
            data,
        )
    }

    /// Redact, save, reopen; returns the document and the report.
    fn run(bytes: Vec<u8>, rect: Rect) -> (Document, ImageRedaction) {
        let mut doc = Document::open(bytes, OpenOptions::default()).unwrap();
        let page = doc.pages().unwrap()[0].clone();
        let r = redact_images(&mut doc, &page, &[rect]).unwrap();
        let saved = doc.save(&SaveOptions::default()).unwrap();
        (Document::open(saved, OpenOptions::default()).unwrap(), r)
    }

    /// The decoded data of the XObject the page draws as `name`.
    fn drawn(doc: &Document, name: &str) -> (Dict, Vec<u8>) {
        let page = &doc.pages().unwrap()[0];
        let res = doc
            .resolve(page.dict.get(b"Resources").unwrap())
            .unwrap()
            .as_dict()
            .unwrap();
        let xo = doc
            .resolve(res.get(b"XObject").unwrap())
            .unwrap()
            .as_dict()
            .unwrap();
        let Object::Stream(s) = doc.resolve(xo.get(name.as_bytes()).unwrap()).unwrap() else {
            panic!("no {name}");
        };
        (s.dict.clone(), doc.decoded(s).unwrap_or_default())
    }

    fn content(doc: &Document) -> String {
        String::from_utf8_lossy(&doc.page_content(&doc.pages().unwrap()[0]).unwrap()).into_owned()
    }

    #[test]
    fn region_maps_through_the_inverse_matrix() {
        let ctm = [100.0, 0.0, 0.0, 100.0, 50.0, 50.0];
        // Top-left quarter of the image (rows at the top are high y).
        assert_eq!(
            region(&ctm, 4, 4, &Rect::new(0.0, 100.0, 100.0, 200.0)),
            Some((0, 2, 0, 2))
        );
        assert_eq!(region(&ctm, 4, 4, &Rect::new(0.0, 0.0, 40.0, 40.0)), None);
        // Rotated 90°: x maps to rows.
        let rot = [0.0, 100.0, -100.0, 0.0, 150.0, 50.0];
        assert_eq!(
            region(&rot, 4, 4, &Rect::new(50.0, 50.0, 150.0, 100.0)),
            Some((0, 2, 0, 4))
        );
    }

    #[test]
    fn rgb_pixels_painted_and_original_kept() {
        let px = vec![200u8; 4 * 4 * 3];
        let img = image("/ColorSpace /DeviceRGB /BitsPerComponent 8", 4, 4, &px);
        // Drawn twice: under the rect and away from it.
        let body = "q 100 0 0 100 0 0 cm /Im1 Do Q q 50 0 0 50 140 140 cm /Im1 Do Q";
        let (doc, r) = run(pdf(body, &[img], &[]), Rect::new(0.0, 0.0, 50.0, 100.0));
        assert_eq!(
            r,
            ImageRedaction {
                painted: 1,
                removed: 0
            }
        );
        let c = content(&doc);
        assert!(c.contains("/QRedact1 Do") && c.contains("/Im1 Do"), "{c}");
        let (_, data) = drawn(&doc, "QRedact1");
        for y in 0..4 {
            for x in 0..4 {
                let p = &data[(y * 4 + x) * 3..][..3];
                assert_eq!(p, if x < 2 { [0, 0, 0] } else { [200; 3] }, "{x},{y}");
            }
        }
        assert_eq!(drawn(&doc, "Im1").1, px);
    }

    #[test]
    fn decode_indexed_and_masks() {
        // Gray with an inverted /Decode: black is sample 255.
        let gray = image(
            "/ColorSpace /DeviceGray /BitsPerComponent 8 /Decode [1 0]",
            2,
            1,
            &[7, 7],
        );
        // 4-bit indexed: entry 2 is the darkest.
        let ix = image(
            "/ColorSpace [/Indexed /DeviceRGB 2 <ffffff808080000000>] /BitsPerComponent 4",
            2,
            1,
            &[0x11],
        );
        // Image mask: 0 paints, so redacted pixels become 1.
        let mask = image("/ImageMask true", 8, 1, &[0x00]);
        let body = "q 200 0 0 200 0 0 cm /Im1 Do /Im2 Do /Im3 Do Q";
        let (doc, r) = run(
            pdf(body, &[gray, ix, mask], &[]),
            Rect::new(0.0, 0.0, 99.0, 200.0),
        );
        assert_eq!(r.painted, 3);
        assert_eq!(drawn(&doc, "QRedact1").1, [255, 7]);
        assert_eq!(drawn(&doc, "QRedact2").1, [0x21]);
        assert_eq!(drawn(&doc, "QRedact3").1, [0xF0]);
    }

    #[test]
    fn soft_mask_made_opaque() {
        let img = image(
            "/ColorSpace /DeviceGray /BitsPerComponent 8 /SMask 6 0 R",
            2,
            2,
            &[9; 4],
        );
        let sm = image("/ColorSpace /DeviceGray /BitsPerComponent 8", 1, 1, &[0]);
        let body = "q 200 0 0 200 0 0 cm /Im1 Do Q";
        let (doc, _) = run(pdf(body, &[img, sm], &[]), Rect::new(0.0, 0.0, 99.0, 99.0));
        let (d, data) = drawn(&doc, "QRedact1");
        assert_eq!(data, [9, 9, 0, 9]);
        let Object::Stream(sm) = doc.resolve(d.get(b"SMask").unwrap()).unwrap() else {
            panic!()
        };
        assert_eq!(doc.decoded(sm).unwrap(), [255]);
    }

    /// The decoded data of the stream `dict`'s `key` points to.
    fn linked(doc: &Document, dict: &Dict, key: &[u8]) -> (Dict, Vec<u8>) {
        let Object::Stream(s) = doc.resolve(dict.get(key).unwrap()).unwrap() else {
            panic!("/{} isn't a stream", String::from_utf8_lossy(key));
        };
        (s.dict.clone(), doc.decoded(s).unwrap())
    }

    /// Whether any stream saved in `doc` decodes to `data`.
    fn holds(doc: &Document, data: &[u8]) -> bool {
        doc.object_ids().into_iter().any(|id| {
            matches!(doc.get(id), Ok(Object::Stream(s)) if doc.decoded(s).is_ok_and(|d| d == data))
        })
    }

    #[test]
    fn stencil_mask_painted() {
        // A 2 × 1 gray image under an 8 × 2 stencil (finer than the image)
        // whose rows are 10100101; the left half is redacted. Mask
        // pixels 0-3 are painted (0), the base's left pixel is black.
        let img = image(
            "/ColorSpace /DeviceGray /BitsPerComponent 8 /Mask 6 0 R",
            2,
            1,
            &[9, 9],
        );
        let mask = image("/ImageMask true", 8, 2, &[0xA5, 0xA5]);
        let body = "q 100 0 0 100 0 0 cm /Im1 Do Q";
        let (doc, r) = run(
            pdf(body, &[img, mask], &[]),
            Rect::new(0.0, 0.0, 49.0, 100.0),
        );
        one_painted(r);
        let (d, data) = drawn(&doc, "QRedact1");
        assert_eq!(data, [0, 9]);
        let (md, mdata) = linked(&doc, &d, b"Mask");
        assert_eq!(mdata, [0x05, 0x05]);
        assert_eq!(md.get(b"ImageMask"), Some(&Object::Bool(true)));
        // Nothing left in the file holds the unredacted mask.
        assert!(!holds(&doc, &[0xA5, 0xA5]));

        // `/Decode [1 0]` swaps the senses: painted is 1.
        let img = image(
            "/ColorSpace /DeviceGray /BitsPerComponent 8 /Mask 6 0 R",
            2,
            1,
            &[9, 9],
        );
        let mask = image("/ImageMask true /Decode [1 0]", 8, 2, &[0xA5, 0xA5]);
        let (doc, r) = run(
            pdf(body, &[img, mask], &[]),
            Rect::new(0.0, 0.0, 49.0, 100.0),
        );
        one_painted(r);
        let (d, data) = drawn(&doc, "QRedact1");
        assert_eq!(data, [0, 9]);
        assert_eq!(linked(&doc, &d, b"Mask").1, [0xF5, 0xF5]);

        // A stream in `/Mask` without `/ImageMask` is a stencil too, as
        // the renderer reads it.
        let img = image(
            "/ColorSpace /DeviceGray /BitsPerComponent 8 /Mask 6 0 R",
            2,
            1,
            &[9, 9],
        );
        let mask = image("", 8, 2, &[0xA5, 0xA5]);
        let (doc, r) = run(
            pdf(body, &[img, mask], &[]),
            Rect::new(0.0, 0.0, 49.0, 100.0),
        );
        one_painted(r);
        let (d, _) = drawn(&doc, "QRedact1");
        assert_eq!(linked(&doc, &d, b"Mask").1, [0x05, 0x05]);

        // Away from the rect the image is left alone.
        let img = image(
            "/ColorSpace /DeviceGray /BitsPerComponent 8 /Mask 6 0 R",
            2,
            1,
            &[9, 9],
        );
        let mask = image("/ImageMask true", 8, 2, &[0xA5, 0xA5]);
        let (_, r) = run(
            pdf(body, &[img, mask], &[]),
            Rect::new(150.0, 150.0, 160.0, 160.0),
        );
        assert_eq!(r, ImageRedaction::default());
    }

    #[test]
    fn stencil_mask_under_a_soft_mask_is_dropped() {
        // `/SMask` wins over `/Mask` (§8.9.6.1): the painted copy keeps
        // the soft mask and no longer points at the unredacted stencil.
        let img = image(
            "/ColorSpace /DeviceGray /BitsPerComponent 8 /SMask 6 0 R /Mask 7 0 R",
            2,
            1,
            &[9, 9],
        );
        let sm = image("/ColorSpace /DeviceGray /BitsPerComponent 8", 2, 1, &[0, 0]);
        let mask = image("/ImageMask true", 8, 1, &[0xA5]);
        let body = "q 100 0 0 100 0 0 cm /Im1 Do Q";
        let (doc, r) = run(
            pdf(body, &[img, sm, mask], &[]),
            Rect::new(0.0, 0.0, 49.0, 100.0),
        );
        one_painted(r);
        let (d, _) = drawn(&doc, "QRedact1");
        assert_eq!(d.get(b"Mask"), None);
        assert_eq!(linked(&doc, &d, b"SMask").1, [255, 0]);
        assert!(!holds(&doc, &[0xA5]));
    }

    #[test]
    fn ccitt_stencil_mask_painted() {
        // An 8 × 8 Group 4 stencil, every pixel 1 (unpainted), its
        // dictionary claiming 1 × 1; the image is 2 × 2.
        let g4 = crate::ccitt::encode_g4(&[0xFF; 8], 8, 8).unwrap();
        let img = image(
            "/ColorSpace /DeviceGray /BitsPerComponent 8 /Mask 6 0 R",
            2,
            2,
            &[9; 4],
        );
        let mask = image(
            "/ImageMask true /Filter /CCITTFaxDecode \
             /DecodeParms << /K -1 /Columns 8 /Rows 8 >>",
            1,
            1,
            &g4,
        );
        let body = "q 100 0 0 100 0 0 cm /Im1 Do Q";
        let (doc, r) = run(
            pdf(body, &[img, mask], &[]),
            Rect::new(0.0, 0.0, 49.0, 100.0),
        );
        one_painted(r);
        let (d, data) = drawn(&doc, "QRedact1");
        assert_eq!(data, [0, 9, 0, 9]);
        let (md, mdata) = linked(&doc, &d, b"Mask");
        assert_eq!(md.get(b"Width"), Some(&Object::Integer(8)));
        // The left four columns are painted, in every row.
        assert_eq!(mdata, [0x0F; 8]);
    }

    #[cfg(feature = "jpx")]
    #[test]
    fn jpx_stencil_masks_painted() {
        // `jpx-rgb.jp2` as a stencil: 16 × 8, its first channel 255 (bit 1,
        // unpainted) on the left half and 0 (painted) on the right.
        let body = "q 100 0 0 100 0 0 cm /Im1 Do Q";
        let rect = Rect::new(0.0, 0.0, 100.0, 50.0); // the bottom half
        let mask = image(
            "/Filter /JPXDecode /ImageMask true",
            16,
            8,
            &fixture("jpx-rgb.jp2"),
        );
        let img = image(
            "/ColorSpace /DeviceGray /BitsPerComponent 8 /Mask 6 0 R",
            2,
            2,
            &[9; 4],
        );
        let (doc, r) = run(pdf(body, &[img, mask], &[]), rect);
        one_painted(r);
        let (d, data) = drawn(&doc, "QRedact1");
        assert_eq!(data, [9, 9, 0, 0]);
        let (md, mdata) = linked(&doc, &d, b"Mask");
        assert_eq!(md.get(b"BitsPerComponent"), None);
        let mut want = [0xFF, 0x00].repeat(4);
        want.extend([0x00; 8]);
        assert_eq!(mdata, want);
        // The same data drawn as the stencil itself: the bottom half
        // becomes unpainted (1).
        let mask = image(
            "/Filter /JPXDecode /ImageMask true",
            16,
            8,
            &fixture("jpx-rgb.jp2"),
        );
        let (doc, r) = run(pdf(body, &[mask], &[]), rect);
        one_painted(r);
        let (d, data) = drawn(&doc, "QRedact1");
        assert_eq!(d.get(b"ImageMask"), Some(&Object::Bool(true)));
        let mut want = [0xFF, 0x00].repeat(4);
        want.extend([0xFF; 8]);
        assert_eq!(data, want);
    }

    #[test]
    fn jpeg_repainted() {
        let px = vec![230u8; 16 * 16];
        let jpg = encode_jpeg(&px, 16, 16, 1, 90).unwrap();
        let img = image(
            "/ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /DCTDecode",
            16,
            16,
            &jpg,
        );
        let body = "q 160 0 0 160 0 0 cm /Im1 Do Q";
        let (doc, r) = run(pdf(body, &[img], &[]), Rect::new(0.0, 0.0, 80.0, 160.0));
        assert_eq!(r.painted, 1);
        let page = &doc.pages().unwrap()[0];
        let res = doc
            .resolve(page.dict.get(b"Resources").unwrap())
            .unwrap()
            .as_dict()
            .unwrap();
        let xo = doc
            .resolve(res.get(b"XObject").unwrap())
            .unwrap()
            .as_dict()
            .unwrap();
        let Object::Stream(s) = doc.resolve(xo.get(b"QRedact1").unwrap()).unwrap() else {
            panic!()
        };
        let out = decode_jpeg(doc.raw(s).unwrap(), 16, 16, 1).unwrap();
        assert!(out[16 * 8 + 2] < 20 && out[16 * 8 + 13] > 200);
    }

    #[test]
    fn undecodable_image_removed() {
        let img = image(
            "/ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /JPXDecode",
            8,
            8,
            &[0; 4],
        );
        let body = "q 100 0 0 100 0 0 cm /Im1 Do Q";
        let (doc, r) = run(pdf(body, &[img], &[]), Rect::new(10.0, 10.0, 20.0, 20.0));
        assert_eq!(
            r,
            ImageRedaction {
                painted: 0,
                removed: 1
            }
        );
        assert!(!content(&doc).contains("Do"));
    }

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(format!("{}/tests/data/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    fn one_painted(r: ImageRedaction) {
        assert_eq!(
            r,
            ImageRedaction {
                painted: 1,
                removed: 0
            }
        );
    }

    #[test]
    fn ccitt_images_painted() {
        // 8 × 8 white (1 bits), Group 4; the left half is redacted.
        let g4 = crate::ccitt::encode_g4(&[0xFF; 8], 8, 8).unwrap();
        let img = image(
            "/ColorSpace /DeviceGray /BitsPerComponent 1 /Filter /CCITTFaxDecode \
             /DecodeParms << /K -1 /Columns 8 /Rows 8 >>",
            8,
            8,
            &g4,
        );
        let body = "q 100 0 0 100 0 0 cm /Im1 Do Q";
        let (doc, r) = run(pdf(body, &[img], &[]), Rect::new(0.0, 0.0, 50.0, 100.0));
        one_painted(r);
        let (d, data) = drawn(&doc, "QRedact1");
        assert_eq!(data, vec![0x0F; 8]);
        assert_eq!(d.get(b"DecodeParms"), None);
        // Inline, with /BlackIs1 (coded 0s are white once decoded); the
        // right half is redacted.
        let inv = crate::ccitt::encode_g4(&[0x00; 2], 8, 2).unwrap();
        let hex: String = inv.iter().map(|b| format!("{b:02X}")).collect();
        let body = format!(
            "q 100 0 0 100 0 0 cm BI /W 8 /H 2 /CS /G /BPC 1 /F [/AHx /CCF] \
             /DP [null << /K -1 /Columns 8 /Rows 2 /BlackIs1 true >>] ID {hex}> EI Q"
        );
        let (doc, r) = run(pdf(&body, &[], &[]), Rect::new(50.0, 0.0, 100.0, 100.0));
        one_painted(r);
        let c = doc.page_content(&doc.pages().unwrap()[0]).unwrap();
        let ops = crate::content::parse(&c);
        let Some(Op::InlineImage(img)) = ops.iter().find(|o| matches!(o, Op::InlineImage(_)))
        else {
            panic!("no inline image");
        };
        let mut diag = crate::error::Diagnostics::default();
        let data = crate::filters::decode(&img.data, &img.dict, 1 << 20, 0, &mut diag).unwrap();
        assert_eq!(data, [0xF0, 0xF0]);
    }

    #[cfg(feature = "jbig2")]
    #[test]
    fn jbig2_images_painted() {
        // 8 × 2, MMR coded, the left half black; the right half redacted.
        let mut j = Vec::new();
        j.extend([0, 0, 0, 0, 48, 0, 1, 0, 0, 0, 19]);
        j.extend([0, 0, 0, 8, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        j.extend([0, 0, 0, 1, 38, 0, 1, 0, 0, 0, 21]);
        j.extend([0, 0, 0, 8, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);
        j.extend([0x26, 0xAF, 0xC0]);
        j.extend([0, 0, 0, 2, 49, 0, 1, 0, 0, 0, 0]);
        let img = image(
            "/ColorSpace /DeviceGray /BitsPerComponent 1 /Filter /JBIG2Decode",
            8,
            2,
            &j,
        );
        let body = "q 100 0 0 100 0 0 cm /Im1 Do Q";
        let (doc, r) = run(pdf(body, &[img], &[]), Rect::new(0.0, 0.0, 100.0, 100.0));
        one_painted(r);
        assert_eq!(drawn(&doc, "QRedact1").1, [0, 0]);
        // Away from the rect: the original is untouched.
        let img = image(
            "/ColorSpace /DeviceGray /BitsPerComponent 1 /Filter /JBIG2Decode",
            8,
            2,
            &j,
        );
        let (_, r) = run(
            pdf(body, &[img], &[]),
            Rect::new(150.0, 150.0, 160.0, 160.0),
        );
        assert_eq!(r, ImageRedaction::default());
        // A dictionary claiming 1 × 1: the data's own 8 × 2 is drawn over
        // the area, so the rect is mapped at that size, not the claimed one
        // (tier-C 0000231, a stencil mask).
        let img = image("/ImageMask true /Filter /JBIG2Decode", 1, 1, &j);
        let (doc, r) = run(pdf(body, &[img], &[]), Rect::new(0.0, 0.0, 25.0, 100.0));
        one_painted(r);
        let (d, data) = drawn(&doc, "QRedact1");
        assert_eq!(d.get(b"Width"), Some(&Object::Integer(8)));
        // Only the left quarter is made unpainted (1 bits), not the whole
        // image as the claimed 1 × 1 would give.
        assert_eq!(data, [0xCF, 0xCF]);
    }

    #[cfg(feature = "jpx")]
    #[test]
    fn jpx_images_painted() {
        // 16 × 8, red then blue, no colour space in the dictionary and a
        // /Decode that JPX ignores; the bottom half is redacted.
        let img = image(
            "/Filter /JPXDecode /Decode [1 0 1 0 1 0]",
            16,
            8,
            &fixture("jpx-rgb.jp2"),
        );
        let body = "q 100 0 0 100 0 0 cm /Im1 Do Q";
        let (doc, r) = run(pdf(body, &[img], &[]), Rect::new(0.0, 0.0, 100.0, 50.0));
        one_painted(r);
        let (d, data) = drawn(&doc, "QRedact1");
        assert_eq!(
            d.get(b"ColorSpace").and_then(Object::as_name),
            Some(&b"DeviceRGB"[..])
        );
        assert_eq!(d.get(b"BitsPerComponent"), Some(&Object::Integer(8)));
        assert_eq!(d.get(b"Decode"), None);
        assert_eq!(data.len(), 16 * 8 * 3);
        let at = |x: usize, y: usize| &data[(y * 16 + x) * 3..][..3];
        assert!(at(2, 1)[0] > 240 && at(2, 1)[2] < 15, "{:?}", at(2, 1));
        assert!(at(13, 1)[2] > 240 && at(13, 1)[0] < 15, "{:?}", at(13, 1));
        assert_eq!(at(2, 6), [0, 0, 0]);
        assert_eq!(at(13, 6), [0, 0, 0]);
        // Alpha as the soft mask (/SMaskInData): opaque under the rect.
        let img = image(
            "/Filter /JPXDecode /SMaskInData 1",
            16,
            8,
            &fixture("jpx-rgba.jp2"),
        );
        let (doc, r) = run(pdf(body, &[img], &[]), Rect::new(0.0, 0.0, 100.0, 50.0));
        one_painted(r);
        let (d, _) = drawn(&doc, "QRedact1");
        assert_eq!(d.get(b"SMaskInData"), None);
        let Object::Stream(sm) = doc.resolve(d.get(b"SMask").unwrap()).unwrap() else {
            panic!("no soft mask");
        };
        let a = doc.decoded(sm).unwrap();
        assert_eq!(a.len(), 16 * 8);
        // The fixture is transparent on its right half.
        assert!(a[2] > 240 && a[13] < 15, "{:?}", &a[..16]);
        assert!(a[16 * 6..16 * 7].iter().all(|&v| v == 255));
    }

    #[test]
    fn inline_images() {
        let body = "q 100 0 0 100 0 0 cm BI /W 2 /H 1 /CS /G /BPC 8 /F /AHx ID 6464> EI Q \
                    q 100 0 0 100 0 100 cm BI /W 2 /H 1 /CS /G /BPC 8 /F /JBIG2Decode ID xx EI Q";
        let (doc, r) = run(pdf(body, &[], &[]), Rect::new(0.0, 0.0, 49.0, 200.0));
        assert_eq!(
            r,
            ImageRedaction {
                painted: 1,
                removed: 1
            }
        );
        let ops = crate::content::parse(&doc.page_content(&doc.pages().unwrap()[0]).unwrap());
        let imgs: Vec<_> = ops
            .iter()
            .filter_map(|o| match o {
                Op::InlineImage(i) => Some(i),
                _ => None,
            })
            .collect();
        assert_eq!(imgs.len(), 1);
        assert_eq!(imgs[0].data, [0, 100]);
        assert!(imgs[0].dict.get(b"F").is_none());
    }

    #[test]
    fn images_away_from_the_rect_untouched() {
        let img = image("/ColorSpace /DeviceGray /BitsPerComponent 8", 1, 1, &[1]);
        let body = "q 10 0 0 10 0 0 cm /Im1 Do Q";
        let mut doc = Document::open(pdf(body, &[img], &[]), OpenOptions::default()).unwrap();
        let page = doc.pages().unwrap()[0].clone();
        let r = redact_images(&mut doc, &page, &[Rect::new(100.0, 100.0, 120.0, 120.0)]).unwrap();
        assert_eq!(r, ImageRedaction::default());
        assert!(
            matches!(doc.pages().unwrap()[0].dict.get(b"Contents"), Some(Object::Ref(id)) if id.num == 4)
        );
    }

    #[test]
    fn flate_in_front_of_dct() {
        let px = vec![230u8; 16 * 16];
        let jpg = crate::flate::deflate_zlib(&encode_jpeg(&px, 16, 16, 1, 90).unwrap());
        let img = image(
            "/ColorSpace /DeviceGray /BitsPerComponent 8 /Filter [/FlateDecode /DCTDecode] \
             /DecodeParms [null << /Quality 65 >>]",
            16,
            16,
            &jpg,
        );
        let body = "q 160 0 0 160 0 0 cm /Im1 Do Q";
        let (doc, r) = run(pdf(body, &[img], &[]), Rect::new(0.0, 0.0, 80.0, 160.0));
        assert_eq!(
            r,
            ImageRedaction {
                painted: 1,
                removed: 0
            }
        );
        let (d, _) = drawn(&doc, "QRedact1");
        assert_eq!(
            d.get(b"Filter").and_then(Object::as_name),
            Some(&b"DCTDecode"[..])
        );
        assert!(d.get(b"DecodeParms").is_none());
    }
}
