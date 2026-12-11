//! CCITT, JBIG2 and JPEG 2000 images made paintable for redaction (D115).
//!
//! The image is decoded to plain samples and its dictionary rewritten to
//! describe them: no filters, its size and bit depth as decoded, and for
//! JPEG 2000 the data's own colour space, no `/Decode` (ignored for JPX,
//! ISO 32000-1 §8.9.5.2) and the alpha channel given back separately. The
//! painting code then treats it like any unfiltered image, and the painted
//! copy is saved Flate encoded. JBIG2 and JPEG 2000 use the decoders built
//! into this crate ([`Codecs::builtin`]); without them such images are
//! still removed whole.

use crate::document::Document;
use crate::images::int_of;
use crate::object::{Dict, Name, Object};

/// Most samples in one decoded image (as the renderer's limit, 2²⁸).
const MAX_SAMPLES: usize = 1 << 28;

/// A codec image decoded to plain samples.
pub(super) struct Decoded {
    /// The dictionary for `data`: no filters, the decoded size and depth.
    pub(super) dict: Dict,
    /// Unfiltered samples, rows padded to whole bytes.
    pub(super) data: Vec<u8>,
    /// A JPEG 2000 ICC profile to use as the colour space (`/ColorSpace`
    /// is left out of `dict` for the caller to fill in).
    pub(super) icc: Option<(Vec<u8>, usize)>,
    /// A JPEG 2000 alpha channel that `/SMaskInData` makes the soft mask:
    /// 8-bit, one sample a pixel.
    pub(super) alpha: Option<Vec<u8>>,
}

fn filter_list(o: Option<&Object>) -> Vec<Object> {
    match o {
        Some(Object::Array(a)) => a.clone(),
        Some(Object::Null) | None => Vec::new(),
        Some(o) => vec![o.clone()],
    }
}

/// Decode `raw` (the image's encoded data) when its last filter is
/// CCITT, JBIG2 or JPX. `Some(None)` for any other image, `None` when it
/// is one of these and can't be decoded.
pub(super) fn decode(
    doc: &Document,
    dict: &Dict,
    raw: &[u8],
    inline: bool,
) -> Option<Option<Decoded>> {
    let key = |full: &[u8], short: &[u8]| {
        dict.get(full)
            .or_else(|| inline.then(|| dict.get(short)).flatten())
            .and_then(|o| doc.resolve(o).ok())
    };
    let filters = filter_list(key(b"Filter", b"F"));
    let parms = filter_list(key(b"DecodeParms", b"DP"));
    let last = filters.last().and_then(Object::as_name).unwrap_or_default();
    let kind = match last {
        b"CCITTFaxDecode" | b"CCF" => Kind::Fax,
        b"JBIG2Decode" => Kind::Jbig2,
        // JPX isn't allowed in inline images (§8.9.7).
        b"JPXDecode" if !inline => Kind::Jpx,
        _ => return Some(None),
    };
    let k = filters.len().saturating_sub(1);
    // Undo any filters in front of the codec.
    let data = if k == 0 {
        std::borrow::Cow::Borrowed(raw)
    } else {
        let mut d = Dict::new();
        d.insert(
            Name::from("Filter"),
            Object::Array(filters.get(..k)?.to_vec()),
        );
        d.insert(
            Name::from("DecodeParms"),
            Object::Array(parms.get(..k.min(parms.len()))?.to_vec()),
        );
        let mut diag = crate::error::Diagnostics::default();
        let cap = doc.limits().max_stream_decoded;
        std::borrow::Cow::Owned(crate::filters::decode(raw, &d, cap, 0, &mut diag).ok()?)
    };
    let parm = parms
        .get(k)
        .and_then(|o| doc.resolve(o).ok())
        .and_then(Object::as_dict);
    let mut nd = dict.clone();
    for f in [
        &b"Filter"[..],
        b"DecodeParms",
        b"F",
        b"DP",
        b"Length",
        b"DL",
    ] {
        nd.remove(f);
    }
    let (wk, hk, bk) = if inline {
        ("W", "H", "BPC")
    } else {
        ("Width", "Height", "BitsPerComponent")
    };
    let size = |nd: &mut Dict, w: usize, h: usize, bpc: i64| -> Option<()> {
        nd.remove(b"Width");
        nd.remove(b"Height");
        nd.remove(b"W");
        nd.remove(b"H");
        nd.insert(Name::from(wk), Object::Integer(i64::try_from(w).ok()?));
        nd.insert(Name::from(hk), Object::Integer(i64::try_from(h).ok()?));
        if !matches!(key(b"ImageMask", b"IM"), Some(Object::Bool(true))) {
            nd.remove(b"BitsPerComponent");
            nd.remove(b"BPC");
            nd.insert(Name::from(bk), Object::Integer(bpc));
        }
        Some(())
    };
    match kind {
        Kind::Fax => {
            let int = |key: &[u8]| {
                parm.and_then(|d| d.get(key))
                    .and_then(|o| doc.resolve(o).ok())
                    .and_then(Object::as_integer)
            };
            let flag = |key: &[u8]| {
                parm.and_then(|d| d.get(key))
                    .and_then(|o| doc.resolve(o).ok())
                    .is_some_and(|o| matches!(o, Object::Bool(true)))
            };
            let h = int_of(doc, key(b"Height", b"H"))?;
            let columns = int(b"Columns")
                .and_then(|c| usize::try_from(c).ok())
                .filter(|c| *c > 0)
                .unwrap_or(1728);
            let rows = int(b"Rows")
                .and_then(|r| usize::try_from(r).ok())
                .filter(|r| *r > 0)
                .unwrap_or(h);
            if columns.checked_mul(rows)? > MAX_SAMPLES {
                return None;
            }
            let params = crate::ccitt::FaxParams {
                k: int(b"K").unwrap_or(0),
                columns,
                rows,
                byte_align: flag(b"EncodedByteAlign"),
                black_is_1: flag(b"BlackIs1"),
            };
            let out = crate::ccitt::decode(&data, &params)?;
            size(&mut nd, columns, rows, 1)?;
            Some(Some(Decoded {
                dict: nd,
                data: out,
                icc: None,
                alpha: None,
            }))
        }
        Kind::Jbig2 => {
            let codecs = crate::codecs::Codecs::builtin();
            if !codecs.has_jbig2() {
                return None;
            }
            let globals = parm
                .and_then(|d| d.get(b"JBIG2Globals"))
                .and_then(|o| doc.resolve(o).ok())
                .and_then(|o| match o {
                    Object::Stream(s) => doc.decoded(s).ok(),
                    _ => None,
                })
                .unwrap_or_default();
            let img = codecs.jbig2(&data, &globals)?;
            let need = img.width.div_ceil(8).checked_mul(img.height)?;
            if img.width == 0
                || img.height == 0
                || img.width.checked_mul(img.height)? > MAX_SAMPLES
                || img.data.len() < need
            {
                return None;
            }
            size(&mut nd, img.width, img.height, 1)?;
            let mut out = img.data;
            out.truncate(need);
            Some(Some(Decoded {
                dict: nd,
                data: out,
                icc: None,
                alpha: None,
            }))
        }
        Kind::Jpx => {
            use crate::codecs::{JpxOptions, JpxSpace};
            use crate::images::{components, indexed};
            let codecs = crate::codecs::Codecs::builtin();
            if !codecs.has_jpx() {
                return None;
            }
            let mask = matches!(key(b"ImageMask", b"IM"), Some(Object::Bool(true)));
            let given = key(b"ColorSpace", b"CS").cloned();
            let given_n = given.as_ref().and_then(|cs| {
                if indexed(doc, Some(cs)).is_some() {
                    Some(1)
                } else {
                    components(doc, Some(cs))
                }
            });
            let is_indexed = given
                .as_ref()
                .is_some_and(|cs| indexed(doc, Some(cs)).is_some());
            let img = codecs.jpx(
                &data,
                &JpxOptions {
                    palette: !is_indexed,
                    scale: 1,
                },
            )?;
            let n = img.channels;
            let per = n.checked_add(usize::from(img.alpha))?;
            let px = img.width.checked_mul(img.height)?;
            if px == 0
                || n == 0
                || px.checked_mul(per)? > MAX_SAMPLES
                || img.data.len() != px.checked_mul(per)?
            {
                return None;
            }
            let (colour, alpha) = if img.alpha {
                let mut colour = Vec::with_capacity(px.saturating_mul(n));
                let mut alpha = Vec::with_capacity(px);
                for p in img.data.chunks_exact(per) {
                    let (c, a) = p.split_at(n);
                    colour.extend_from_slice(c);
                    alpha.extend_from_slice(a);
                }
                (colour, Some(alpha))
            } else {
                (img.data, None)
            };
            if mask {
                // A JPX stencil: the first channel's samples of 128 or
                // more are 1, packed to the 1-bit rows a stencil has, as
                // the renderer reads it. `/Decode` still applies.
                let stride = img.width.div_ceil(8);
                let mut bits = vec![0u8; stride.checked_mul(img.height)?];
                for (row, px) in bits
                    .chunks_mut(stride)
                    .zip(colour.chunks(img.width.checked_mul(n)?))
                {
                    for (x, p) in px.chunks(n).enumerate() {
                        if p.first().is_some_and(|v| *v >= 128)
                            && let Some(b) = row.get_mut(x / 8)
                        {
                            *b |= 0x80 >> (x % 8);
                        }
                    }
                }
                size(&mut nd, img.width, img.height, 1)?;
                nd.remove(b"SMaskInData");
                nd.remove(b"ColorSpace");
                return Some(Some(Decoded {
                    dict: nd,
                    data: bits,
                    icc: None,
                    alpha: None,
                }));
            }
            size(&mut nd, img.width, img.height, 8)?;
            // /Decode is ignored for JPX colour images (§8.9.5.2).
            nd.remove(b"Decode");
            nd.remove(b"SMaskInData");
            let mut icc = None;
            if given_n != Some(n) {
                // The data's own colour space, as the renderer uses it.
                nd.remove(b"ColorSpace");
                let name = match (&img.space, n) {
                    (JpxSpace::Icc(p), _) => {
                        icc = Some((p.clone(), n));
                        None
                    }
                    (JpxSpace::Gray, 1) | (JpxSpace::Unknown, 1) => Some("DeviceGray"),
                    (JpxSpace::Rgb, 3) | (JpxSpace::Unknown, 3) => Some("DeviceRGB"),
                    (JpxSpace::Cmyk, 4) | (JpxSpace::Unknown, 4) => Some("DeviceCMYK"),
                    _ => match n {
                        1 => Some("DeviceGray"),
                        3 => Some("DeviceRGB"),
                        4 => Some("DeviceCMYK"),
                        _ => return None,
                    },
                };
                if let Some(name) = name {
                    nd.insert(Name::from("ColorSpace"), Object::Name(Name::from(name)));
                }
            }
            // Alpha is the soft mask with /SMaskInData 1 or 2, unless an
            // /SMask is given (§8.9.5.2, §11.6.5.3).
            let smid = dict
                .get(b"SMaskInData")
                .and_then(|o| doc.resolve(o).ok())
                .and_then(Object::as_integer)
                .unwrap_or(0);
            let alpha = alpha.filter(|_| smid != 0 && dict.get(b"SMask").is_none());
            Some(Some(Decoded {
                dict: nd,
                data: colour,
                icc,
                alpha,
            }))
        }
    }
}

enum Kind {
    Fax,
    Jbig2,
    Jpx,
}
