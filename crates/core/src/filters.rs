//! Stream filter decoding (ISO 32000-1 §7.4): FlateDecode and LZWDecode with
//! PNG / TIFF predictors, ASCIIHexDecode, ASCII85Decode and RunLengthDecode.
//! Image codecs (DCT, JPX, JBIG2, CCITT) are a typed `Unsupported` error
//! here; their data is handled by the image code.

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
            b"ASCIIHexDecode" | b"AHx" => capped(ascii_hex(&data), cap, offset)?,
            b"ASCII85Decode" | b"A85" => capped(ascii85(&data, offset, diag)?, cap, offset)?,
            b"RunLengthDecode" | b"RL" => run_length(&data, cap, offset)?,
            b"LZWDecode" | b"LZW" => {
                let early = param(parms, b"EarlyChange", 1) != 0;
                let out = lzw(&data, early, cap, offset)?;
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

/// Whether [`decode`] knows every filter `dict` lists (without decoding).
pub(crate) fn known(dict: &Dict) -> bool {
    as_list(dict.get(b"Filter").or_else(|| dict.get(b"F")))
        .iter()
        .all(|f| {
            matches!(
                f.as_name().unwrap_or_default(),
                b"FlateDecode"
                    | b"Fl"
                    | b"ASCIIHexDecode"
                    | b"AHx"
                    | b"ASCII85Decode"
                    | b"A85"
                    | b"RunLengthDecode"
                    | b"RL"
                    | b"LZWDecode"
                    | b"LZW"
            )
        })
}

fn limit_error(cap: usize, offset: usize) -> Error {
    Error::limit(
        LimitKind::StreamDecoded,
        format!("stream decodes to more than {cap} bytes"),
    )
    .at(offset)
}

fn capped(data: Vec<u8>, cap: usize, offset: usize) -> Result<Vec<u8>> {
    if data.len() > cap {
        return Err(limit_error(cap, offset));
    }
    Ok(data)
}

/// ASCIIHexDecode (§7.4.2): whitespace ignored, `>` ends the data, an odd
/// final digit is followed by an implied 0. Other bytes are skipped.
fn ascii_hex(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() / 2);
    let mut high: Option<u8> = None;
    for &b in data {
        if b == b'>' {
            break;
        }
        let v = match b {
            b'0'..=b'9' => b.wrapping_sub(b'0'),
            b'a'..=b'f' => b.wrapping_sub(b'a').wrapping_add(10),
            b'A'..=b'F' => b.wrapping_sub(b'A').wrapping_add(10),
            _ => continue,
        };
        match high.take() {
            Some(h) => out.push((h << 4) | v),
            None => high = Some(v),
        }
    }
    if let Some(h) = high {
        out.push(h << 4);
    }
    out
}

/// ASCII85Decode (§7.4.3): `z` is four zero bytes, `~>` ends the data, a
/// final partial group of n characters gives n-1 bytes.
fn ascii85(data: &[u8], offset: usize, diag: &mut Diagnostics) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len().saturating_mul(4) / 5);
    let mut group = [0u8; 5];
    let mut n = 0usize;
    let mut bad = false;
    let body = data.strip_prefix(b"<~").unwrap_or(data);
    for &b in body {
        match b {
            b'~' => break,
            b'z' if n == 0 => out.extend_from_slice(&[0; 4]),
            b'!'..=b'u' => {
                if let Some(slot) = group.get_mut(n) {
                    *slot = b.wrapping_sub(b'!');
                }
                n = n.saturating_add(1);
                if n == 5 {
                    out.extend_from_slice(&a85_word(&group).to_be_bytes());
                    n = 0;
                }
            }
            b if crate::lexer::is_whitespace(b) => {}
            _ => bad = true,
        }
    }
    if n > 1 {
        for slot in group.iter_mut().skip(n) {
            *slot = 84; // 'u'
        }
        let bytes = a85_word(&group).to_be_bytes();
        out.extend_from_slice(bytes.get(..n.saturating_sub(1)).unwrap_or_default());
    } else if n == 1 {
        bad = true;
    }
    if bad {
        diag.warn(Warning::new(
            WarningCode::CorruptFlate,
            offset,
            "invalid ASCII85 data; invalid bytes skipped",
        ))?;
    }
    Ok(out)
}

fn a85_word(g: &[u8; 5]) -> u32 {
    g.iter().fold(0u32, |acc, &d| {
        acc.wrapping_mul(85).wrapping_add(u32::from(d))
    })
}

/// RunLengthDecode (§7.4.5).
fn run_length(data: &[u8], cap: usize, offset: usize) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while let Some(&len) = data.get(i) {
        i = i.saturating_add(1);
        match len {
            128 => break,
            0..=127 => {
                let n = usize::from(len).saturating_add(1);
                let end = i.saturating_add(n).min(data.len());
                out.extend_from_slice(data.get(i..end).unwrap_or_default());
                i = end;
            }
            _ => {
                let n = 257usize.saturating_sub(usize::from(len));
                let Some(&b) = data.get(i) else { break };
                i = i.saturating_add(1);
                out.extend(std::iter::repeat_n(b, n));
            }
        }
        if out.len() > cap {
            return Err(limit_error(cap, offset));
        }
    }
    Ok(out)
}

/// LZWDecode (§7.4.4): 9–12 bit codes, 256 clear, 257 end of data; code
/// width grows one code early unless `/EarlyChange 0`. A truncated or
/// corrupt stream keeps what was decoded.
pub(crate) fn lzw(data: &[u8], early: bool, cap: usize, offset: usize) -> Result<Vec<u8>> {
    // Each entry is (prefix code, last byte); strings are rebuilt backwards.
    let mut table: Vec<(u16, u8)> = (0..=255u8).map(|b| (u16::MAX, b)).collect();
    table.push((u16::MAX, 0)); // 256 clear
    table.push((u16::MAX, 0)); // 257 EOD
    let mut out: Vec<u8> = Vec::new();
    let mut width = 9u32;
    let mut prev: Option<u16> = None;
    let mut bits = 0u32;
    let mut acc = 0u32;
    let mut iter = data.iter();
    let mut buf = Vec::new();
    loop {
        while bits < width {
            let Some(&b) = iter.next() else {
                return Ok(out);
            };
            acc = (acc << 8) | u32::from(b);
            bits = bits.saturating_add(8);
        }
        bits = bits.saturating_sub(width);
        let code = ((acc >> bits) & ((1u32 << width).wrapping_sub(1))) as u16;
        acc &= (1u32 << bits).wrapping_sub(1);
        match code {
            256 => {
                table.truncate(258);
                width = 9;
                prev = None;
                continue;
            }
            257 => return Ok(out),
            _ => {}
        }
        let next = table.len();
        let first_of = |t: &Vec<(u16, u8)>, mut c: u16| -> u8 {
            let mut first = 0;
            while let Some(&(p, b)) = t.get(usize::from(c)) {
                first = b;
                if p == u16::MAX {
                    break;
                }
                c = p;
            }
            first
        };
        let emit_code = if usize::from(code) < next {
            if let Some(p) = prev
                && next < 4096
            {
                let f = first_of(&table, code);
                table.push((p, f));
            }
            code
        } else if usize::from(code) == next
            && let Some(p) = prev
        {
            let f = first_of(&table, p);
            table.push((p, f));
            code
        } else {
            // Corrupt code: keep what we have.
            return Ok(out);
        };
        // Write the string for emit_code.
        buf.clear();
        let mut c = emit_code;
        while let Some(&(p, b)) = table.get(usize::from(c)) {
            buf.push(b);
            if p == u16::MAX || buf.len() > 4096 {
                break;
            }
            c = p;
        }
        out.extend(buf.iter().rev());
        if out.len() > cap {
            return Err(limit_error(cap, offset));
        }
        prev = Some(emit_code);
        // The decoder's table is one entry behind the encoder's, which
        // widens once its next code needs the extra bit (one code sooner
        // with early change). `>` here widened one code late, so any
        // stream past 511 entries went wrong (#143, D145).
        let threshold = table.len().saturating_add(usize::from(early));
        if threshold >= (1usize << width) && width < 12 {
            width = width.saturating_add(1);
        }
    }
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
    // A row never reads past the data it has, so a huge `/Columns` needs no
    // buffer larger than the data.
    let mut prev = vec![0u8; row_len.min(data.len())];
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
    fn png_huge_columns_allocates_by_data() {
        // `/Columns 4000000000` on a short stream (found by fuzzing): the
        // short row decodes as it would with any row length past it.
        assert_eq!(png_undo(&[1, 5, 1, 1], 4_000_000_000, 1), vec![5, 6, 7]);
    }

    #[test]
    fn unsupported_filter_is_typed() {
        let mut dict = Dict::new();
        dict.insert(
            Name::from("Filter"),
            Object::Name(Name::from("JBIG2Decode")),
        );
        let err = decode(b"", &dict, 100, 0, &mut Diagnostics::default()).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Unsupported);
    }

    fn decode_with(filter: &str, data: &[u8]) -> Vec<u8> {
        let mut dict = Dict::new();
        dict.insert(Name::from("Filter"), Object::Name(Name::from(filter)));
        decode(data, &dict, 1 << 20, 0, &mut Diagnostics::default()).unwrap()
    }

    #[test]
    fn ascii_filters() {
        assert_eq!(decode_with("AHx", b"48 65 6c6C 6>"), b"Hel\x6c\x60");
        // "Man is" in ASCII85, plus z and a partial group.
        assert_eq!(decode_with("A85", b"9jqo^BlbD-z~>"), b"Man is d\0\0\0\0");
        assert_eq!(decode_with("A85", b"<~87cURD]i,\"Ebo80~>"), b"Hello World!");
    }

    #[test]
    fn run_length() {
        assert_eq!(
            decode_with("RL", &[2, b'a', b'b', b'c', 254, b'x', 128, 9]),
            b"abcxxx"
        );
    }

    #[test]
    fn lzw_spec_example() {
        // §7.4.4.2 example: 45 45 45 45 45 65 45 45 45 66.
        let enc = [0x80, 0x0B, 0x60, 0x50, 0x22, 0x0C, 0x0C, 0x85, 0x01];
        assert_eq!(
            decode_with("LZWDecode", &enc),
            [45, 45, 45, 45, 45, 65, 45, 45, 45, 66]
        );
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
