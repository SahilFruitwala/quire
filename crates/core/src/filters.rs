//! Stream filter decoding needed by the skeleton: none and FlateDecode with
//! PNG / TIFF predictors (ISO 32000-1 §7.4.4). Anything else is a typed
//! `Unsupported` error.

use crate::error::{Diagnostics, Error, ErrorKind, LimitKind, Result, Warning, WarningCode};
use crate::flate::{End, inflate_capped};
use crate::object::{Dict, Object};

/// Decode `raw` according to the stream dictionary's `/Filter` and `/DecodeParms`.
/// `cap` bounds the decoded size; `offset` is used for diagnostics.
pub fn decode(
    raw: &[u8],
    dict: &Dict,
    cap: u64,
    offset: usize,
    diag: &mut Diagnostics,
) -> Result<Vec<u8>> {
    let filters = as_list(dict.get(b"Filter").or_else(|| dict.get(b"F")));
    let params = as_list(dict.get(b"DecodeParms").or_else(|| dict.get(b"DP")));
    let cap = usize::try_from(cap).unwrap_or(usize::MAX);

    let mut data = raw.to_vec();
    for (i, filter) in filters.iter().enumerate() {
        let name = filter.as_name().unwrap_or_default();
        let parms = params.get(i).and_then(|p| p.as_dict());
        data = match name {
            b"FlateDecode" | b"Fl" => {
                let (out, end) = inflate_capped(&data, cap);
                match end {
                    End::Complete => {}
                    End::LimitExceeded => {
                        return Err(Error::limit(
                            LimitKind::StreamDecoded,
                            format!("stream decodes to more than {cap} bytes"),
                        )
                        .at(offset));
                    }
                    End::Truncated | End::Corrupt => diag.warn(Warning::new(
                        WarningCode::CorruptFlate,
                        offset,
                        format!("Flate data {end:?}; using {} recovered bytes", out.len()),
                    ))?,
                }
                apply_predictor(out, parms, offset)?
            }
            other => {
                return Err(Error::new(
                    ErrorKind::Unsupported,
                    format!(
                        "filter /{} is not supported here",
                        String::from_utf8_lossy(other)
                    ),
                )
                .at(offset));
            }
        };
    }
    Ok(data)
}

fn as_list(obj: Option<&Object>) -> Vec<Object> {
    match obj {
        None | Some(Object::Null) => Vec::new(),
        Some(Object::Array(items)) => items.clone(),
        Some(other) => vec![other.clone()],
    }
}

fn param(parms: Option<&Dict>, key: &[u8], default: i64) -> i64 {
    parms
        .and_then(|d| d.get(key))
        .and_then(Object::as_integer)
        .unwrap_or(default)
}

fn apply_predictor(data: Vec<u8>, parms: Option<&Dict>, offset: usize) -> Result<Vec<u8>> {
    let predictor = param(parms, b"Predictor", 1);
    if predictor <= 1 {
        return Ok(data);
    }
    let bad = || Error::new(ErrorKind::Unsupported, "invalid predictor parameters").at(offset);
    let colors = usize::try_from(param(parms, b"Colors", 1)).map_err(|_| bad())?;
    let bpc = usize::try_from(param(parms, b"BitsPerComponent", 8)).map_err(|_| bad())?;
    let columns = usize::try_from(param(parms, b"Columns", 1)).map_err(|_| bad())?;
    if !(1..=32).contains(&colors) || !matches!(bpc, 1 | 2 | 4 | 8 | 16) || columns == 0 {
        return Err(bad());
    }
    let bits_per_pixel = colors.checked_mul(bpc).ok_or_else(bad)?;
    let bpp = bits_per_pixel.div_ceil(8).max(1);
    let row_len = columns
        .checked_mul(bits_per_pixel)
        .ok_or_else(bad)?
        .div_ceil(8);

    match predictor {
        2 if bpc == 8 => Ok(tiff_undo(data, row_len, bpp)),
        2 => Err(Error::new(
            ErrorKind::Unsupported,
            "TIFF predictor with BitsPerComponent != 8",
        )
        .at(offset)),
        10..=15 => Ok(png_undo(&data, row_len, bpp)),
        _ => Err(bad()),
    }
}

fn tiff_undo(mut data: Vec<u8>, row_len: usize, bpp: usize) -> Vec<u8> {
    for row in data.chunks_mut(row_len) {
        for i in bpp..row.len() {
            let left = row.get(i.wrapping_sub(bpp)).copied().unwrap_or(0);
            if let Some(b) = row.get_mut(i) {
                *b = b.wrapping_add(left);
            }
        }
    }
    data
}

/// Undo PNG row filters. Each row is a tag byte followed by `row_len` bytes;
/// a short final row is decoded as far as it goes.
fn png_undo(data: &[u8], row_len: usize, bpp: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut prev = vec![0u8; row_len];
    for encoded in data.chunks(row_len.saturating_add(1)) {
        let Some((&tag, body)) = encoded.split_first() else {
            break;
        };
        let mut row = vec![0u8; body.len()];
        for i in 0..body.len() {
            let x = body.get(i).copied().unwrap_or(0);
            let a = i
                .checked_sub(bpp)
                .and_then(|j| row.get(j))
                .copied()
                .unwrap_or(0);
            let b = prev.get(i).copied().unwrap_or(0);
            let c = i
                .checked_sub(bpp)
                .and_then(|j| prev.get(j))
                .copied()
                .unwrap_or(0);
            let value = match tag {
                1 => x.wrapping_add(a),
                2 => x.wrapping_add(b),
                3 => x.wrapping_add((u16::from(a).wrapping_add(u16::from(b)) >> 1) as u8),
                4 => x.wrapping_add(paeth(a, b, c)),
                _ => x, // 0 = None; unknown tags treated as None
            };
            if let Some(slot) = row.get_mut(i) {
                *slot = value;
            }
        }
        out.extend_from_slice(&row);
        prev.fill(0);
        for (p, r) in prev.iter_mut().zip(&row) {
            *p = *r;
        }
    }
    out
}

#[expect(
    clippy::arithmetic_side_effects,
    reason = "u8 inputs widened to i16 stay within -255..=510"
)]
fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let (ia, ib, ic) = (i16::from(a), i16::from(b), i16::from(c));
    let p = ia + ib - ic;
    let (pa, pb, pc) = ((p - ia).abs(), (p - ib).abs(), (p - ic).abs());
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object::Name;

    #[test]
    fn png_up_predictor() {
        // Two rows of 3 bytes with the Up filter (tag 2).
        let encoded = [2, 1, 2, 3, 2, 1, 1, 1];
        assert_eq!(png_undo(&encoded, 3, 1), vec![1, 2, 3, 2, 3, 4]);
    }

    #[test]
    fn png_sub_average_paeth() {
        assert_eq!(png_undo(&[1, 5, 1, 1], 3, 1), vec![5, 6, 7]);
        assert_eq!(png_undo(&[0, 10, 20, 3, 4, 6], 2, 1), vec![10, 20, 9, 20]);
        assert_eq!(png_undo(&[4, 1, 2], 2, 1), vec![1, 3]);
    }

    #[test]
    fn unsupported_filter_is_typed() {
        let mut dict = Dict::new();
        dict.insert(Name::from("Filter"), Object::Name(Name::from("LZWDecode")));
        let err = decode(b"", &dict, 100, 0, &mut Diagnostics::default()).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Unsupported);
    }

    #[test]
    fn decode_cap_is_enforced() {
        let z = miniz_oxide::deflate::compress_to_vec_zlib(&[0u8; 10_000], 6);
        let mut dict = Dict::new();
        dict.insert(
            Name::from("Filter"),
            Object::Name(Name::from("FlateDecode")),
        );
        let err = decode(&z, &dict, 100, 0, &mut Diagnostics::default()).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Limit(LimitKind::StreamDecoded));
    }
}
