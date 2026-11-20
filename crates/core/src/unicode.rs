//! Character codes to Unicode (#125, ISO 32000-1 §9.10).
//!
//! In the order viewers use: a font's `/ToUnicode` CMap first (`bfchar`,
//! `bfrange` with a string or an array, multi-character values such as
//! ligatures, UTF-16 surrogate pairs), then for simple and Type 3 fonts the
//! glyph name each code has under its encoding (base encoding plus
//! `/Differences`, or the built-in encoding of Symbol and ZapfDingbats),
//! looked up in the Adobe Glyph List, `uniXXXX`/`uXXXX` names, ligature
//! names (`f_f_i`) and the Zapf Dingbats list.
//!
//! Not covered yet: CID → Unicode for the Adobe CJK collections, the
//! built-in encoding of embedded font programs and their `cmap` tables.
//! Codes those would be needed for map to nothing.

use std::sync::Arc;

use crate::content::parse;
use crate::document::Document;
use crate::object::{Dict, Object};

/// A parsed `/ToUnicode` CMap: disjoint code intervals, sorted, each with
/// the value of its first code (`bfrange` values step through the last
/// UTF-16 unit). Values live in one shared buffer, so a CMap of tens of
/// thousands of entries is a few allocations.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct ToUnicode {
    /// `(low, high, base, start, len)`: codes `low..=high` map to the units
    /// `units[start..start + len]` stepped by `code - base`.
    spans: Vec<(u32, u32, u32, u32, u16)>,
    units: Vec<u16>,
    /// `/ToUnicode /Identity-H` (or `-V`): two-byte codes are UTF-16.
    identity: bool,
}

/// One interval while a CMap is built: `(high, base, start, len)` keyed by
/// low.
type Building = std::collections::BTreeMap<u32, (u32, u32, u32, u16)>;

/// Insert `low..=high` (value at `start`, `len` units, stepping from
/// `base`), cutting away whatever older intervals it overlaps: later
/// definitions win.
fn insert_span(map: &mut Building, low: u32, high: u32, base: u32, start: u32, len: u16) {
    // An older interval starting before `low` and reaching into it.
    if let Some((&l, &(h, b, s, n))) = map.range(..low).next_back()
        && h >= low
    {
        map.insert(l, (low.saturating_sub(1), b, s, n));
        if h > high {
            map.insert(high.saturating_add(1), (h, b, s, n));
        }
    }
    // Older intervals starting inside `low..=high`.
    let inside: Vec<u32> = map.range(low..=high).map(|(l, _)| *l).collect();
    for l in inside {
        if let Some((h, b, s, n)) = map.remove(&l)
            && h > high
        {
            map.insert(high.saturating_add(1), (h, b, s, n));
        }
    }
    map.insert(low, (high, base, start, len));
}

impl ToUnicode {
    /// Parse a CMap program. Never fails: unreadable entries are skipped.
    pub(crate) fn parse(data: &[u8]) -> ToUnicode {
        let mut units: Vec<u16> = Vec::new();
        let mut map = Building::new();
        // Store a value's units; `None` if it can't be stored.
        let mut push = |v: &[u16]| -> Option<(u32, u16)> {
            let start = u32::try_from(units.len()).ok()?;
            let len = u16::try_from(v.len()).ok()?;
            units.extend_from_slice(v);
            Some((start, len))
        };
        let value = |o: &Object| -> Option<Vec<u16>> {
            match o {
                Object::String(s) => Some(units_of(&s.bytes)),
                Object::Name(n) => name_to_text(n.as_bytes()).map(|t| t.encode_utf16().collect()),
                _ => None,
            }
        };
        let code = |o: &Object| match o {
            Object::String(s) if !s.bytes.is_empty() && s.bytes.len() <= 4 => Some(be(&s.bytes)),
            _ => None,
        };
        for op in parse(data) {
            let args = op.operands();
            match op.operator() {
                b"endbfchar" => {
                    for pair in args.chunks(2) {
                        let [src, dst] = pair else { continue };
                        if let (Some(c), Some(v)) = (code(src), value(dst))
                            && let Some((start, len)) = push(&v)
                        {
                            insert_span(&mut map, c, c, c, start, len);
                        }
                    }
                }
                b"endbfrange" => {
                    for t in args.chunks(3) {
                        let [lo, hi, dst] = t else { continue };
                        let (Some(lo), Some(hi)) = (code(lo), code(hi)) else {
                            continue;
                        };
                        if hi < lo {
                            continue;
                        }
                        match dst {
                            Object::String(s) => {
                                if let Some((start, len)) = push(&units_of(&s.bytes)) {
                                    insert_span(&mut map, lo, hi, lo, start, len);
                                }
                            }
                            Object::Array(items) => {
                                for (i, item) in items.iter().enumerate() {
                                    let Some(c) =
                                        u32::try_from(i).ok().and_then(|i| lo.checked_add(i))
                                    else {
                                        break;
                                    };
                                    if c > hi {
                                        break;
                                    }
                                    if let Some(v) = value(item)
                                        && let Some((start, len)) = push(&v)
                                    {
                                        insert_span(&mut map, c, c, c, start, len);
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        ToUnicode {
            spans: map
                .into_iter()
                .map(|(l, (h, b, s, n))| (l, h, b, s, n))
                .collect(),
            units,
            identity: false,
        }
    }

    /// The identity map named by `/ToUnicode /Identity-H`.
    fn identity() -> ToUnicode {
        ToUnicode {
            identity: true,
            ..ToUnicode::default()
        }
    }

    /// The text for `code`, if the CMap maps it.
    pub(crate) fn get(&self, code: u32) -> Option<String> {
        let i = self.spans.partition_point(|s| s.0 <= code);
        if let Some(&(_, high, base, start, len)) = i.checked_sub(1).and_then(|i| self.spans.get(i))
            && code <= high
        {
            let start = usize::try_from(start).ok()?;
            let first = self
                .units
                .get(start..start.checked_add(usize::from(len))?)?;
            return Some(utf16_text(&step(first, code.saturating_sub(base))));
        }
        if self.identity {
            return u16::try_from(code).ok().map(|u| utf16_text(&[u]));
        }
        None
    }
}

/// Code → text for one font: its `/ToUnicode`, then (simple and Type 3
/// fonts) the glyph names of its encoding.
///
/// Shared behind an `Arc`: fonts are cloned as content is walked, and the
/// map is read-only once built.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct TextMap(Option<Arc<Maps>>);

#[derive(Debug, PartialEq, Eq)]
struct Maps {
    to_unicode: Option<Arc<ToUnicode>>,
    /// Per one-byte code, from the encoding's glyph names.
    by_name: Option<Box<[Option<Box<str>>]>>,
}

impl TextMap {
    /// The map for a font dictionary. `simple` is false for Type 0.
    pub(crate) fn load(doc: &Document, font: &Dict, simple: bool) -> TextMap {
        let to_unicode = match font.get(b"ToUnicode") {
            Some(Object::Ref(id)) => match doc.get(*id) {
                Ok(Object::Name(n)) if n.as_bytes().starts_with(b"Identity-") => {
                    Some(Arc::new(ToUnicode::identity()))
                }
                _ => doc.to_unicode(*id),
            },
            Some(Object::Stream(s)) => doc.decoded(s).ok().map(|d| Arc::new(ToUnicode::parse(&d))),
            Some(Object::Name(n)) if n.as_bytes().starts_with(b"Identity-") => {
                Some(Arc::new(ToUnicode::identity()))
            }
            _ => None,
        };
        let by_name = simple.then(|| encoding_text(doc, font)).flatten();
        if to_unicode.is_none() && by_name.is_none() {
            return TextMap(None);
        }
        TextMap(Some(Arc::new(Maps {
            to_unicode,
            by_name,
        })))
    }

    /// The text `code` shows, if known. An empty `/ToUnicode` value counts
    /// as unknown, so the encoding gets a chance.
    pub(crate) fn get(&self, code: u32) -> Option<String> {
        let maps = self.0.as_deref()?;
        if let Some(t) = maps.to_unicode.as_ref().and_then(|m| m.get(code))
            && !t.is_empty()
        {
            return Some(t);
        }
        let i = usize::try_from(code).ok()?;
        maps.by_name
            .as_ref()
            .and_then(|t| t.get(i))
            .and_then(|t| t.as_deref())
            .map(str::to_owned)
    }
}

/// Per-code text from a simple font's encoding, or `None` when the
/// encoding can't be known without the font program (a symbolic font
/// without `/Encoding` that isn't Symbol or ZapfDingbats).
fn encoding_text(doc: &Document, font: &Dict) -> Option<Box<[Option<Box<str>>]>> {
    use crate::glyphnames::{MAC_ROMAN, STANDARD, WIN_ANSI};
    let from_table = |t: &[u16; 256]| -> Vec<Option<Box<str>>> {
        t.iter()
            .map(|u| {
                (*u != 0)
                    .then(|| char::from_u32(u32::from(*u)))
                    .flatten()
                    .map(|c| c.to_string().into())
            })
            .collect()
    };
    let named = |n: &[u8]| -> Option<Vec<Option<Box<str>>>> {
        match n {
            b"WinAnsiEncoding" => Some(from_table(&WIN_ANSI)),
            b"MacRomanEncoding" => Some(from_table(&MAC_ROMAN)),
            b"StandardEncoding" => Some(from_table(&STANDARD)),
            _ => None,
        }
    };
    let subtype = font.get(b"Subtype").and_then(Object::as_name);
    let base_font = font
        .get(b"BaseFont")
        .and_then(Object::as_name)
        .unwrap_or_default();
    let flags = font
        .get(b"FontDescriptor")
        .and_then(|d| doc.resolve(d).ok())
        .and_then(Object::as_dict)
        .and_then(|d| d.get(b"Flags"))
        .and_then(|f| doc.resolve(f).ok())
        .and_then(Object::as_integer)
        .unwrap_or(0);
    let symbolic = flags & 4 != 0 && flags & 32 == 0;
    // Symbol and ZapfDingbats use their own built-in encodings.
    let builtin = crate::font::std14_builtin(base_font).map(|names| {
        names
            .iter()
            .map(|n| n.and_then(|n| name_to_text(n.as_bytes())).map(Into::into))
            .collect::<Vec<Option<Box<str>>>>()
    });
    let default = || -> Option<Vec<Option<Box<str>>>> {
        if let Some(b) = builtin.clone() {
            return Some(b);
        }
        match subtype {
            Some(b"Type3") => Some(vec![None; 256]),
            _ if symbolic => None,
            Some(b"TrueType") => Some(from_table(&WIN_ANSI)),
            _ => Some(from_table(&STANDARD)),
        }
    };
    let enc = font.get(b"Encoding").and_then(|o| doc.resolve(o).ok());
    let mut table = match enc {
        Some(Object::Name(n)) => named(n.as_bytes()).or_else(default)?,
        Some(Object::Dict(d)) => {
            let mut t = d
                .get(b"BaseEncoding")
                .and_then(Object::as_name)
                .and_then(named)
                .or_else(default)
                .unwrap_or_else(|| vec![None; 256]);
            let diffs = match d.get(b"Differences").map(|o| doc.resolve(o)) {
                Some(Ok(Object::Array(a))) => a.clone(),
                _ => Vec::new(),
            };
            let mut code: Option<usize> = None;
            for item in &diffs {
                match doc.resolve(item).unwrap_or(item) {
                    Object::Integer(c) => code = usize::try_from(*c).ok(),
                    Object::Name(n) => {
                        if let Some(c) = code {
                            if let Some(slot) = t.get_mut(c) {
                                *slot = name_to_text(n.as_bytes()).map(Into::into);
                            }
                            code = c.checked_add(1);
                        }
                    }
                    _ => {}
                }
            }
            t
        }
        _ => default()?,
    };
    table.resize(256, None);
    Some(table.into_boxed_slice())
}

/// Text for a glyph name: Adobe Glyph List names, `uniXXXX[YYYY…]`,
/// `uXXXX`–`uXXXXXX`, Zapf Dingbats names, and ligatures of those joined
/// by `_`. A `.suffix` is ignored.
pub(crate) fn name_to_text(name: &[u8]) -> Option<String> {
    let s = std::str::from_utf8(name).ok()?;
    let base = s.split('.').next().unwrap_or(s);
    if base.is_empty() {
        return None;
    }
    if base.contains('_') {
        let mut out = String::new();
        for part in base.split('_') {
            out.push_str(&component(part)?);
        }
        return Some(out);
    }
    component(base)
}

fn component(s: &str) -> Option<String> {
    if let Some(hex) = s.strip_prefix("uni")
        && !hex.is_empty()
        && hex.len() % 4 == 0
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
    {
        let mut out = String::new();
        for chunk in hex.as_bytes().chunks(4) {
            let v = u32::from_str_radix(std::str::from_utf8(chunk).ok()?, 16).ok()?;
            out.push(char::from_u32(v)?);
        }
        return Some(out);
    }
    let find = |table: &[(&str, &str)]| {
        table
            .binary_search_by(|(n, _)| n.cmp(&s))
            .ok()
            .and_then(|i| table.get(i))
            .map(|(_, t)| (*t).to_owned())
    };
    if let Some(t) = find(&crate::agl::AGL) {
        return Some(t);
    }
    if let Some(hex) = s.strip_prefix('u')
        && (4..=6).contains(&hex.len())
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return u32::from_str_radix(hex, 16)
            .ok()
            .and_then(char::from_u32)
            .map(String::from);
    }
    find(&crate::agl::DINGBATS)
}

/// UTF-16BE code units of a CMap value. A one-byte value is one unit; an
/// odd length is padded at the front.
fn units_of(b: &[u8]) -> Vec<u16> {
    if b.len() == 1 {
        return b.iter().map(|x| u16::from(*x)).collect();
    }
    let padded: Vec<u8> = if b.len() % 2 == 1 {
        std::iter::once(0).chain(b.iter().copied()).collect()
    } else {
        b.to_vec()
    };
    padded
        .chunks(2)
        .map(|c| match c {
            [a, b] => u16::from_be_bytes([*a, *b]),
            _ => 0,
        })
        .collect()
}

/// `first` with its last code unit advanced by `n` (a `bfrange` step).
fn step(first: &[u16], n: u32) -> Vec<u16> {
    let mut v = first.to_vec();
    if let Some(last) = v.last_mut() {
        *last = last.wrapping_add(u16::try_from(n & 0xFFFF).unwrap_or(0));
    }
    v
}

/// Decode UTF-16, replacing unpaired surrogates with U+FFFD.
fn utf16_text(units: &[u16]) -> String {
    char::decode_utf16(units.iter().copied())
        .map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

fn be(b: &[u8]) -> u32 {
    b.iter().fold(0u32, |a, &x| (a << 8) | u32::from(x))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bfchar_and_bfrange() {
        let m = ToUnicode::parse(
            b"/CIDInit /ProcSet findresource begin 12 dict begin begincmap
            1 begincodespacerange <0000> <FFFF> endcodespacerange
            3 beginbfchar
            <0001> <0041>
            <0002> <00660069>
            <0003> <D835DC00>
            endbfchar
            2 beginbfrange
            <0010> <0012> <0061>
            <0020> <0021> [<0058> <005900590059>]
            endbfrange
            1 beginbfrange <1000> <2FFF> <4E00> endbfrange
            endcmap",
        );
        assert_eq!(m.get(1).as_deref(), Some("A"));
        assert_eq!(m.get(2).as_deref(), Some("fi"), "ligature");
        assert_eq!(m.get(3).as_deref(), Some("\u{1D400}"), "surrogate pair");
        assert_eq!(m.get(0x12).as_deref(), Some("c"), "range step");
        assert_eq!(m.get(0x21).as_deref(), Some("YYY"), "range array");
        assert_eq!(
            m.get(0x1001).as_deref(),
            Some("\u{4E01}"),
            "long range kept"
        );
        assert_eq!(
            m.get(0x2FFF),
            Some(char::from_u32(0x4E00 + 0x1FFF).unwrap().to_string())
        );
        assert_eq!(m.get(0x13), None);
    }

    #[test]
    fn later_definitions_win() {
        let m = ToUnicode::parse(
            b"1 beginbfchar <05> <0041> endbfchar
              1 beginbfrange <00> <0F> <0061> endbfrange
              1 beginbfchar <06> <005A> endbfchar",
        );
        assert_eq!(m.get(5).as_deref(), Some("f"));
        assert_eq!(m.get(6).as_deref(), Some("Z"));
    }

    #[test]
    fn overlapping_ranges_split() {
        // A later range cuts the middle out of an earlier one, which keeps
        // stepping from its own start on both sides.
        let m = ToUnicode::parse(
            b"2 beginbfrange <0000> <00FF> <0100> <0010> <001F> <0041> endbfrange",
        );
        assert_eq!(m.get(0x05).as_deref(), Some("\u{105}"));
        assert_eq!(m.get(0x15).as_deref(), Some("F"));
        assert_eq!(m.get(0x25).as_deref(), Some("\u{125}"));
        assert_eq!(m.get(0xFF).as_deref(), Some("\u{1FF}"));
        assert_eq!(m.get(0x100), None);
    }

    #[test]
    fn odd_values() {
        // One-byte destinations, a name, and a lone surrogate.
        let m = ToUnicode::parse(b"3 beginbfchar <01> <41> <02> /eacute <03> <D800> endbfchar");
        assert_eq!(m.get(1).as_deref(), Some("A"));
        assert_eq!(m.get(2).as_deref(), Some("\u{e9}"));
        assert_eq!(m.get(3).as_deref(), Some("\u{FFFD}"));
    }

    #[test]
    fn glyph_names() {
        for (name, want) in [
            ("A", "A"),
            ("eacute", "\u{e9}"),
            ("uni00410042", "AB"),
            ("u1F600", "\u{1F600}"),
            ("f_f_i", "ffi"),
            ("a.sc", "a"),
            ("a12", "\u{261E}"),
            ("ffi", "\u{FB03}"),
        ] {
            assert_eq!(
                name_to_text(name.as_bytes()).as_deref(),
                Some(want),
                "{name}"
            );
        }
        for name in ["g123", "", ".notdef", "uniZZZZ", "f_bogus"] {
            assert_eq!(name_to_text(name.as_bytes()), None, "{name}");
        }
    }
}
