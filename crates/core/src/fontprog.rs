//! Built-in encodings of embedded font programs (#125): code → glyph name
//! for Type 1 (`/FontFile`, the `/Encoding` in its cleartext part) and CFF
//! (`/FontFile3 /Type1C`, the Top DICT's encoding and charset; Adobe
//! TN 5176). Used when a simple font's PDF `/Encoding` defers to the font
//! program, as pdfTeX's fonts do. Never fails: anything unreadable gives
//! `None`.

use crate::document::Document;
use crate::object::{Dict, Object};

/// Code → glyph name, 256 entries.
pub(crate) type Names = Vec<Option<String>>;

/// The built-in encoding of the font program in a font descriptor.
pub(crate) fn builtin(doc: &Document, desc: &Dict) -> Option<Names> {
    if let Some(Ok(Object::Stream(s))) = desc.get(b"FontFile").map(|o| doc.resolve(o)) {
        return type1(&doc.decoded(s).ok()?);
    }
    if let Some(Ok(Object::Stream(s))) = desc.get(b"FontFile3").map(|o| doc.resolve(o))
        && s.dict.get(b"Subtype").and_then(Object::as_name) == Some(b"Type1C")
    {
        return cff(&doc.decoded(s).ok()?);
    }
    None
}

/// `a + b`, saturating (offsets into a byte slice; reads past the end then
/// fail with `None`).
fn add(a: usize, b: usize) -> usize {
    a.saturating_add(b)
}

fn u8_at(b: &[u8], at: usize) -> Option<usize> {
    b.get(at).map(|x| usize::from(*x))
}

fn u16_at(b: &[u8], at: usize) -> Option<usize> {
    Some(usize::from(u16::from_be_bytes([
        *b.get(at)?,
        *b.get(add(at, 1))?,
    ])))
}

/// The `/Encoding` of a Type 1 program: `StandardEncoding`, or the
/// `dup <code> /<name> put` entries of its array.
pub(crate) fn type1(data: &[u8]) -> Option<Names> {
    // PFB segment header, if the program kept one.
    let data = match data {
        [0x80, 0x01, _, _, _, _, rest @ ..] => rest,
        d => d,
    };
    let clear = find(data, b"eexec").map_or(data, |e| data.get(..e).unwrap_or(data));
    let at = find(clear, b"/Encoding")?;
    let rest = clear.get(add(at, 9)..)?;
    let tokens = tokens(rest);
    if tokens.first().map(Vec::as_slice) == Some(b"StandardEncoding") {
        return Some(standard());
    }
    let mut names: Names = vec![None; 256];
    let mut i = 0usize;
    while let Some(t) = tokens.get(i) {
        if t.as_slice() == b"def" {
            break;
        }
        if t.as_slice() == b"dup"
            && let (Some(code), Some(name), Some(put)) = (
                tokens.get(add(i, 1)),
                tokens.get(add(i, 2)),
                tokens.get(add(i, 3)),
            )
            && put.as_slice() == b"put"
            && let Some(name) = name.strip_prefix(b"/")
            && let Some(code) = std::str::from_utf8(code)
                .ok()
                .and_then(|c| c.parse::<usize>().ok())
            && let Some(slot) = names.get_mut(code)
        {
            *slot = String::from_utf8(name.to_vec()).ok();
            i = add(i, 4);
            continue;
        }
        i = add(i, 1);
    }
    Some(names)
}

/// PostScript tokens: runs of non-whitespace, with `/name` kept whole and
/// brackets split off. Enough for an `/Encoding` array.
fn tokens(s: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut cur = Vec::new();
    for &b in s.iter().take(1 << 20) {
        let delim = matches!(b, b'[' | b']' | b'{' | b'}');
        if b.is_ascii_whitespace() || delim || (b == b'/' && !cur.is_empty()) {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            if delim {
                out.push(vec![b]);
            }
            if b == b'/' {
                cur.push(b);
            }
            if out.len() > 8192 {
                break;
            }
            continue;
        }
        cur.push(b);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// StandardEncoding as glyph names.
fn standard() -> Names {
    use crate::std14::{GLYPH_NAMES, NONE, STANDARD};
    STANDARD
        .iter()
        .map(|&g| {
            (g != NONE)
                .then(|| GLYPH_NAMES.get(usize::from(g)).map(|n| (*n).to_owned()))
                .flatten()
        })
        .collect()
}

// ---- CFF -------------------------------------------------------------

/// A CFF INDEX: its items and the offset just past it.
fn index(b: &[u8], at: usize) -> Option<(Vec<&[u8]>, usize)> {
    let count = u16_at(b, at)?;
    if count == 0 {
        return Some((Vec::new(), add(at, 2)));
    }
    let off_size = u8_at(b, add(at, 2))?;
    if !(1..=4).contains(&off_size) {
        return None;
    }
    let offsets_at = add(at, 3);
    let off = |i: usize| -> Option<usize> {
        let start = add(offsets_at, i.checked_mul(off_size)?);
        let bytes = b.get(start..add(start, off_size))?;
        Some(bytes.iter().fold(0usize, |a, &x| (a << 8) | usize::from(x)))
    };
    // Offsets are 1-based from the byte before the data.
    let data_at = add(offsets_at, add(count, 1).checked_mul(off_size)?).checked_sub(1)?;
    let mut items = Vec::with_capacity(count);
    for i in 0..count {
        let (s, e) = (off(i)?, off(add(i, 1))?);
        items.push(b.get(add(data_at, s)..add(data_at, e))?);
    }
    let end = add(data_at, off(count)?);
    Some((items, end))
}

/// The integer operands of a DICT, by operator (`12 x` as `1200 + x`).
/// Reals are read as 0: none of the operators used here take one.
fn dict(b: &[u8]) -> Vec<(u16, Vec<i64>)> {
    let mut out = Vec::new();
    let mut ops: Vec<i64> = Vec::new();
    let mut i = 0usize;
    let at = |i: usize| i64::from(*b.get(i).unwrap_or(&0));
    while let Some(&b0) = b.get(i) {
        let v0 = i64::from(b0);
        match b0 {
            0..=21 => {
                let op = if b0 == 12 {
                    i = add(i, 1);
                    1200u16.saturating_add(u16::from(*b.get(i).unwrap_or(&0)))
                } else {
                    u16::from(b0)
                };
                out.push((op, std::mem::take(&mut ops)));
                i = add(i, 1);
            }
            28 => {
                let v = i16::from_be_bytes([
                    *b.get(add(i, 1)).unwrap_or(&0),
                    *b.get(add(i, 2)).unwrap_or(&0),
                ]);
                ops.push(i64::from(v));
                i = add(i, 3);
            }
            29 => {
                let v = b
                    .get(add(i, 1)..add(i, 5))
                    .and_then(|s| <[u8; 4]>::try_from(s).ok())
                    .map_or(0, i32::from_be_bytes);
                ops.push(i64::from(v));
                i = add(i, 5);
            }
            30 => {
                i = add(i, 1);
                while let Some(&n) = b.get(i) {
                    i = add(i, 1);
                    if n & 0x0f == 0x0f || n >> 4 == 0x0f {
                        break;
                    }
                }
                ops.push(0);
            }
            32..=246 => {
                ops.push(v0.saturating_sub(139));
                i = add(i, 1);
            }
            247..=250 => {
                let v = v0
                    .saturating_sub(247)
                    .saturating_mul(256)
                    .saturating_add(at(add(i, 1)))
                    .saturating_add(108);
                ops.push(v);
                i = add(i, 2);
            }
            251..=254 => {
                let v = v0
                    .saturating_sub(251)
                    .saturating_mul(-256)
                    .saturating_sub(at(add(i, 1)))
                    .saturating_sub(108);
                ops.push(v);
                i = add(i, 2);
            }
            _ => i = add(i, 1),
        }
    }
    out
}

/// The built-in encoding of a CFF font program (its first font).
pub(crate) fn cff(b: &[u8]) -> Option<Names> {
    let hdr = u8_at(b, 2)?;
    let (_, after_names) = index(b, hdr)?;
    let (tops, after_tops) = index(b, after_names)?;
    let (strings, _) = index(b, after_tops)?;
    let top = dict(tops.first()?);
    let get = |op: u16| {
        top.iter()
            .find(|(o, _)| *o == op)
            .and_then(|(_, v)| v.first().copied())
    };
    if top.iter().any(|(o, _)| *o == 1230) {
        return None; // CID-keyed (ROS): no encoding
    }
    let name_of = |sid: usize| -> Option<String> {
        match sid.checked_sub(391) {
            None => crate::unicode::blob_name(
                crate::agl::CFF_STANDARD_NAMES,
                &crate::agl::CFF_STANDARD_OFFSETS,
                sid,
            )
            .map(str::to_owned),
            Some(i) => strings
                .get(i)
                .and_then(|s| String::from_utf8(s.to_vec()).ok()),
        }
    };
    let encoding = get(16).unwrap_or(0);
    if encoding == 0 {
        return Some(standard());
    }
    if encoding == 1 {
        return None; // Expert encoding: rare, not bundled
    }
    let n_glyphs = index(b, usize::try_from(get(17)?).ok()?)?.0.len();
    let sids = charset(b, get(15).unwrap_or(0), n_glyphs)?;
    let at = usize::try_from(encoding).ok()?;
    let format = u8_at(b, at)?;
    let mut names: Names = vec![None; 256];
    let set = |code: usize, gid: usize, names: &mut Names| {
        if let (Some(slot), Some(sid)) = (names.get_mut(code), sids.get(gid)) {
            *slot = name_of(*sid);
        }
    };
    let n = u8_at(b, add(at, 1))?;
    let mut p = add(at, 2);
    match format & 0x7f {
        0 => {
            for i in 0..n {
                set(u8_at(b, add(p, i))?, add(i, 1), &mut names);
            }
            p = add(p, n);
        }
        1 => {
            let mut gid = 1usize;
            for _ in 0..n {
                let (first, left) = (u8_at(b, p)?, u8_at(b, add(p, 1))?);
                for k in 0..=left {
                    set(add(first, k), gid, &mut names);
                    gid = add(gid, 1);
                }
                p = add(p, 2);
            }
        }
        _ => return None,
    }
    if format & 0x80 != 0 {
        let sups = u8_at(b, p)?;
        p = add(p, 1);
        for _ in 0..sups {
            let (code, sid) = (u8_at(b, p)?, u16_at(b, add(p, 1))?);
            if let Some(slot) = names.get_mut(code) {
                *slot = name_of(sid);
            }
            p = add(p, 3);
        }
    }
    Some(names)
}

/// Glyph ID → SID from a charset (offset 0 is ISOAdobe: SID = GID).
fn charset(b: &[u8], offset: i64, n_glyphs: usize) -> Option<Vec<usize>> {
    let mut sids = vec![0usize];
    match offset {
        0 => sids.extend(1..n_glyphs.min(229)),
        1 | 2 => return None, // Expert charsets
        o => {
            let at = usize::try_from(o).ok()?;
            let format = u8_at(b, at)?;
            let mut p = add(at, 1);
            while sids.len() < n_glyphs {
                match format {
                    0 => {
                        sids.push(u16_at(b, p)?);
                        p = add(p, 2);
                    }
                    1 | 2 => {
                        let first = u16_at(b, p)?;
                        let left = if format == 1 {
                            u8_at(b, add(p, 2))?
                        } else {
                            u16_at(b, add(p, 2))?
                        };
                        p = add(p, if format == 1 { 3 } else { 4 });
                        for k in 0..=left {
                            if sids.len() >= n_glyphs {
                                break;
                            }
                            sids.push(add(first, k));
                        }
                    }
                    _ => return None,
                }
            }
        }
    }
    Some(sids)
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]
mod tests {
    use super::*;

    #[test]
    fn type1_array_and_standard() {
        let p = b"%!PS-AdobeFont-1.0: CMR10\n/Encoding 256 array\n0 1 255 {1 index exch /.notdef put} for\n\
dup 65 /A put\ndup 102 /f put dup 12 /fi put\nreadonly def\ncurrentfile eexec\x00\x01\x02";
        let n = type1(p).unwrap();
        assert_eq!(n[65].as_deref(), Some("A"));
        assert_eq!(n[12].as_deref(), Some("fi"));
        assert_eq!(n[66], None);
        let s = type1(b"/Encoding StandardEncoding def currentfile eexec").unwrap();
        assert_eq!(s[65].as_deref(), Some("A"));
        assert!(type1(b"no encoding here").is_none());
    }

    #[test]
    fn cff_custom_encoding_and_charset() {
        // Header, Name INDEX ["F"], Top DICT INDEX, String INDEX ["myglyph"],
        // empty Global Subr INDEX, then charset, encoding and CharStrings.
        let mut top = Vec::new();
        let mut b: Vec<u8> = vec![1, 0, 4, 1];
        b.extend([0, 1, 1, 1, 2, b'F']); // Name INDEX
        let top_at = b.len();
        // Placeholder Top DICT, patched below once offsets are known.
        let enc_op = |v: u16| [28u8, (v >> 8) as u8, v as u8];
        let build_top = |cs: u16, enc: u16, chars: u16| {
            let mut t = Vec::new();
            t.extend(enc_op(cs));
            t.push(15);
            t.extend(enc_op(enc));
            t.push(16);
            t.extend(enc_op(chars));
            t.push(17);
            t
        };
        top.extend(build_top(0, 0, 0));
        let top_len = top.len() as u8;
        b.extend([0, 1, 1, 1, 1 + top_len]);
        b.extend(&top);
        b.extend([0, 1, 1, 1, 8]);
        b.extend(b"myglyph"); // String INDEX: SID 391
        b.extend([0, 0]); // Global Subr INDEX
        let charset_at = b.len() as u16;
        b.extend([0, 0, 34, 0x01, 0x87]); // format 0: gid1 = SID 34 ("A"), gid2 = SID 391
        let enc_at = b.len() as u16;
        b.extend([0, 2, 65, 200]); // format 0: code 65 → gid 1, code 200 → gid 2
        let chars_at = b.len() as u16;
        b.extend([0, 3, 1, 1, 2, 3, 4, 0, 0, 0]); // CharStrings INDEX, 3 glyphs
        let patched = build_top(charset_at, enc_at, chars_at);
        b.splice(top_at + 5..top_at + 5 + patched.len(), patched);
        let n = cff(&b).unwrap();
        assert_eq!(n[65].as_deref(), Some("A"));
        assert_eq!(n[200].as_deref(), Some("myglyph"));
        assert_eq!(n[66], None);
    }
}
