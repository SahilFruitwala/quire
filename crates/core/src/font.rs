//! Font metrics for text geometry (#94): how shown strings split into
//! character codes, each code's advance, and the glyph's vertical extent
//! (ISO 32000-1 §9.2–§9.10).
//!
//! Covers simple fonts (`/Widths`, `/FirstChar`, `/MissingWidth`, the
//! standard 14 with `/Encoding` and `/Differences`), Type0/CID fonts
//! (`/W`, `/DW`, `/W2`, `/DW2`, embedded CMaps, Identity-H/V) and Type 3
//! (`/FontMatrix`). Fonts are never a reason to fail: anything unreadable
//! falls back to a guess and sets [`Font::approximate`], so callers such as
//! redaction can widen their margins.
//!
//! Other predefined CJK CMaps come from [`crate::CidMaps`] (bundled in
//! native builds; #268). Without one, the font is marked approximate and
//! its codes are split by the encoding's usual lengths, mostly CID = code.

use crate::content::{Matrix, Op, number, parse, transform};
use crate::document::Document;
use crate::object::{Dict, Name, Object};
use crate::std14::{FONTS, MAC_ROMAN, NONE, STANDARD, Std14, WIN_ANSI, glyph_names};

/// Glyph space → text space for every font but Type 3.
const THOUSANDTH: Matrix = [0.001, 0.0, 0.0, 0.001, 0.0, 0.0];

/// Kind of font program, as far as geometry cares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontKind {
    /// Type1, MMType1, TrueType: one byte per code.
    Simple,
    /// Type0 with a CIDFont descendant.
    Composite,
    /// Type3: glyphs are content streams.
    Type3,
}

/// One character code in a shown string, with its metrics in glyph space
/// (1/1000 em except for Type 3, which uses its `/FontMatrix`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Glyph {
    /// The character code.
    pub code: u32,
    /// Offset of the code's first byte in the string.
    pub start: usize,
    /// Bytes in the code (1–4).
    pub len: usize,
    /// Horizontal advance `w0`.
    pub width: f64,
    /// Vertical advance `w1y` (vertical writing only; negative downwards).
    pub vertical_advance: f64,
    /// Position vector `v` from the horizontal to the vertical origin
    /// (vertical writing only).
    pub origin: (f64, f64),
    /// A single-byte code 32: word spacing applies (§9.3.3).
    pub word_space: bool,
}

/// A font loaded for geometry.
#[derive(Debug, Clone, PartialEq)]
pub struct Font {
    pub kind: FontKind,
    /// Glyph space → text space.
    pub matrix: Matrix,
    /// Glyph extent above and below the baseline, in glyph space.
    pub ascent: f64,
    pub descent: f64,
    /// Vertical writing mode (`WMode 1`, e.g. Identity-V).
    pub vertical: bool,
    /// Some metrics were guessed (missing widths, an unbundled CMap, a
    /// broken font dictionary). Boxes may be off.
    pub approximate: bool,
    simple_widths: Box<[f64; 256]>,
    cid: Option<CidMetrics>,
    /// Code → Unicode (#125).
    text: crate::unicode::TextMap,
    /// `/BaseFont` without a subset tag (`/Name` for Type 3), for text
    /// extraction (#126).
    pub name: std::sync::Arc<str>,
    /// Style from the descriptor flags, `/FontWeight` and the name.
    pub style: FontStyle,
}

/// A font's style as text extraction reports it (#126).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct FontStyle {
    pub bold: bool,
    pub italic: bool,
    /// Fixed pitch.
    pub mono: bool,
    pub serif: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct CidMetrics {
    cmap: CMap,
    /// `(first, last, width)` from `/W`, in order.
    widths: Vec<(u32, u32, f64)>,
    default_width: f64,
    /// `(first, last, w1y, vx, vy)` from `/W2`.
    vmetrics: Vec<(u32, u32, f64, f64, f64)>,
    /// `/DW2`: `(vy, w1y)`.
    default_v: (f64, f64),
}

/// The parts of a CMap that geometry needs: code lengths and code → CID.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CMap {
    /// `(low, high)` byte strings of equal length.
    codespace: Vec<(Vec<u8>, Vec<u8>)>,
    /// `(low, high, len, first CID)`, later entries win.
    ranges: Vec<(u32, u32, usize, u32)>,
    /// Identity: CID = code, two bytes.
    identity: bool,
    /// `WMode` 1.
    pub vertical: bool,
}

impl CMap {
    /// Identity-H or Identity-V.
    pub fn identity(vertical: bool) -> CMap {
        CMap {
            codespace: vec![(vec![0, 0], vec![0xff, 0xff])],
            identity: true,
            vertical,
            ..CMap::default()
        }
    }

    /// A predefined CMap that isn't bundled (#125): two-byte codes with
    /// CID = code, except printable ASCII in the Unicode CMaps of the four
    /// Adobe CJK collections, which maps exactly. Latin text set in a CJK
    /// font that isn't embedded is common, and its `/W` widths are keyed by
    /// those CIDs. The ranges are Adobe's (`cmap-resources`; the `-V` CMaps
    /// use their `-H` CMap for ASCII). Half-width and other variants keep
    /// CID = code.
    pub fn predefined(name: &[u8]) -> CMap {
        let vertical = name.ends_with(b"-V");
        let base = name
            .strip_suffix(b"-H")
            .or_else(|| name.strip_suffix(b"-V"));
        // Predefined variable-length CJK and UTF-8 CMaps (#268): give them
        // their real codespace ranges so mixed 1- and 2-byte (or 1..4-byte)
        // strings segment into the right character codes.
        if let Some(b) = base {
            if b.starts_with(b"Uni") && b.ends_with(b"-UTF8") {
                return CMap {
                    codespace: vec![
                        (vec![0x00], vec![0x7f]),
                        (vec![0xc2, 0x80], vec![0xdf, 0xbf]),
                        (vec![0xe0, 0x80, 0x80], vec![0xef, 0xbf, 0xbf]),
                        (vec![0xf0, 0x80, 0x80, 0x80], vec![0xf4, 0xbf, 0xbf, 0xbf]),
                    ],
                    ranges: Vec::new(),
                    identity: false,
                    vertical,
                };
            }
            if b.ends_with(b"-RKSJ") || b == b"RKSJ" {
                return CMap {
                    codespace: vec![
                        (vec![0x00], vec![0x80]),
                        (vec![0xa0], vec![0xdf]),
                        (vec![0xfd], vec![0xff]),
                        (vec![0x81, 0x40], vec![0x9f, 0xfc]),
                        (vec![0xe0, 0x40], vec![0xfc, 0xfc]),
                    ],
                    ranges: Vec::new(),
                    identity: false,
                    vertical,
                };
            }
            if matches!(
                b,
                b"GBK-EUC"
                    | b"GB-EUC"
                    | b"GBpc-EUC"
                    | b"GBK2K"
                    | b"B5pc"
                    | b"ETen-B5"
                    | b"ETenms-B5"
                    | b"HKscs-B5"
            ) {
                return CMap {
                    codespace: vec![
                        (vec![0x00], vec![0x80]),
                        (vec![0x81, 0x40], vec![0xfe, 0xfe]),
                    ],
                    ranges: Vec::new(),
                    identity: false,
                    vertical,
                };
            }
            if matches!(
                b,
                b"KSCms-UHC" | b"KSCms-UHC-HW" | b"KSC-EUC" | b"KSCpc-EUC"
            ) {
                return CMap {
                    codespace: vec![
                        (vec![0x00], vec![0x80]),
                        (vec![0x81, 0x41], vec![0xfe, 0xfe]),
                    ],
                    ranges: Vec::new(),
                    identity: false,
                    vertical,
                };
            }
            if b == b"EUC" {
                return CMap {
                    codespace: vec![
                        (vec![0x00], vec![0x80]),
                        (vec![0x8e, 0xa1], vec![0x8e, 0xdf]),
                        (vec![0xa1, 0xa1], vec![0xfe, 0xfe]),
                    ],
                    ranges: Vec::new(),
                    identity: false,
                    vertical,
                };
            }
        }
        let mut m = CMap::identity(vertical);
        let ascii: &[(u32, u32, u32)] = match base {
            Some(b"UniJIS-UCS2") => &[(0x20, 0x5b, 1), (0x5c, 0x5c, 97), (0x5d, 0x7e, 62)],
            Some(b"UniJIS-UTF16") => &[
                (0x20, 0x5b, 1),
                (0x5c, 0x5c, 97),
                (0x5d, 0x7b, 62),
                (0x7c, 0x7c, 99),
                (0x7d, 0x7d, 94),
                (0x7e, 0x7e, 100),
            ],
            Some(
                b"UniCNS-UCS2" | b"UniCNS-UTF16" | b"UniGB-UCS2" | b"UniGB-UTF16" | b"UniKS-UCS2"
                | b"UniKS-UTF16",
            ) => &[(0x20, 0x7e, 1)],
            _ => &[],
        };
        m.ranges = ascii
            .iter()
            .map(|&(lo, hi, cid)| (lo, hi, 2, cid))
            .collect();
        m
    }

    /// Parse an embedded CMap program (§9.7.5).
    pub fn parse(data: &[u8]) -> CMap {
        Self::parse_with(data, &CMap::predefined)
    }

    /// Parse a CMap program (§9.7.5), resolving `usecmap` parents with
    /// `resolve_parent`.
    pub(crate) fn parse_with(data: &[u8], resolve_parent: &dyn Fn(&[u8]) -> CMap) -> CMap {
        let mut m = CMap::default();
        // Notdef mappings, kept apart so that every cid mapping wins.
        let mut notdef = Vec::new();
        let bytes = |o: &Object| match o {
            Object::String(s) => Some(s.bytes.clone()),
            _ => None,
        };
        for op in parse(data) {
            let args = op.operands();
            match op.operator() {
                b"endcodespacerange" => {
                    for pair in args.chunks(2) {
                        if let [lo, hi] = pair
                            && let (Some(lo), Some(hi)) = (bytes(lo), bytes(hi))
                            && lo.len() == hi.len()
                            && (1..=4).contains(&lo.len())
                        {
                            m.codespace.push((lo, hi));
                        }
                    }
                }
                b"endcidrange" | b"endnotdefrange" => {
                    for t in args.chunks(3) {
                        if let [lo, hi, Object::Integer(cid)] = t
                            && let (Some(lo), Some(hi)) = (bytes(lo), bytes(hi))
                            && let Ok(cid) = u32::try_from(*cid)
                        {
                            let (first, last) = (be(&lo), be(&hi));
                            if op.operator() == b"endcidrange" {
                                m.ranges.push((first, last, lo.len(), cid));
                            } else if last.saturating_sub(first) < 256 && notdef.len() < 4096 {
                                // A notdef range's codes all take the one
                                // CID (§9.7.6.3): an entry each, bounded.
                                notdef.extend((first..=last).map(|c| (c, c, lo.len(), cid)));
                            }
                        }
                    }
                }
                b"endcidchar" | b"endnotdefchar" => {
                    for t in args.chunks(2) {
                        if let [c, Object::Integer(cid)] = t
                            && let Some(c) = bytes(c)
                            && let Ok(cid) = u32::try_from(*cid)
                        {
                            let v = be(&c);
                            let list = if op.operator() == b"endcidchar" {
                                &mut m.ranges
                            } else {
                                &mut notdef
                            };
                            list.push((v, v, c.len(), cid));
                        }
                    }
                }
                b"def" => {
                    if let [Object::Name(n), Object::Integer(v)] = args
                        && n.as_bytes() == b"WMode"
                    {
                        m.vertical = *v == 1;
                    }
                }
                b"usecmap" => {
                    if let [Object::Name(n)] = args {
                        let parent = if n.as_bytes() == b"Identity-H" {
                            CMap::identity(false)
                        } else if n.as_bytes() == b"Identity-V" {
                            CMap::identity(true)
                        } else {
                            resolve_parent(n.as_bytes())
                        };
                        if m.codespace.is_empty() {
                            m.codespace = parent.codespace;
                        }
                        if parent.identity {
                            m.identity = true;
                        }
                        // Prepend parent ranges so child entries override them.
                        if !parent.ranges.is_empty() {
                            let mut combined = parent.ranges;
                            combined.append(&mut m.ranges);
                            m.ranges = combined;
                        }
                    }
                }
                _ => {}
            }
        }
        // Later entries win, so notdef ones go first.
        notdef.append(&mut m.ranges);
        m.ranges = notdef;
        if m.codespace.is_empty() {
            // No codespace: take code lengths from the mappings, else 2.
            let len = m.ranges.first().map_or(2, |r| r.2);
            m.codespace.push((vec![0; len], vec![0xff; len]));
        }
        m
    }

    /// Whether this CMap has explicit code → CID mappings (or is Identity).
    pub(crate) fn has_cid_mappings(&self) -> bool {
        self.identity || !self.ranges.is_empty()
    }

    /// Length of the code at the start of `s` (§9.7.6.2): the shortest
    /// codespace range that matches, else the shortest range length.
    fn code_len(&self, s: &[u8]) -> usize {
        let mut fallback = usize::MAX;
        for len in 1..=4usize {
            let Some(code) = s.get(..len) else { break };
            for (lo, hi) in &self.codespace {
                if lo.len() != len {
                    continue;
                }
                let inside = code
                    .iter()
                    .zip(lo.iter().zip(hi))
                    .all(|(b, (l, h))| l <= b && b <= h);
                if inside {
                    return len;
                }
            }
        }
        for (lo, _) in &self.codespace {
            fallback = fallback.min(lo.len());
        }
        if fallback == usize::MAX {
            1
        } else {
            fallback.min(s.len()).max(1)
        }
    }

    /// The CID for a code of `len` bytes.
    pub fn cid(&self, code: u32, len: usize) -> u32 {
        let mapped = self
            .ranges
            .iter()
            .rev()
            .find(|(lo, hi, l, _)| *l == len && *lo <= code && code <= *hi);
        match mapped {
            Some((lo, _, _, cid)) => cid.saturating_add(code.saturating_sub(*lo)),
            None if self.identity => code,
            None => 0,
        }
    }

    /// Split a string into `(start, len, code)`.
    pub fn codes(&self, s: &[u8]) -> Vec<(usize, usize, u32)> {
        let mut out = Vec::new();
        let mut i = 0usize;
        while let Some(rest) = s.get(i..).filter(|r| !r.is_empty()) {
            let len = self.code_len(rest).min(rest.len());
            out.push((i, len, be(rest.get(..len).unwrap_or_default())));
            i = i.saturating_add(len);
        }
        out
    }
}

/// Big-endian value of up to 4 bytes.
fn be(b: &[u8]) -> u32 {
    b.iter().fold(0u32, |a, &x| (a << 8) | u32::from(x))
}

fn num_of(doc: &Document, o: Option<&Object>) -> Option<f64> {
    number(doc.resolve(o?).ok()?)
}

fn dict_of<'a>(doc: &'a Document, o: Option<&'a Object>) -> Option<&'a Dict> {
    match doc.resolve(o?).ok()? {
        Object::Dict(d) => Some(d),
        Object::Stream(s) => Some(&s.dict),
        _ => None,
    }
}

fn array_of<'a>(doc: &'a Document, o: Option<&'a Object>) -> Option<&'a [Object]> {
    match doc.resolve(o?).ok()? {
        Object::Array(a) => Some(a),
        _ => None,
    }
}

/// A standard font by `/BaseFont`, including common aliases (Arial,
/// TimesNewRoman, CourierNew with their style suffixes).
fn std14_for(base: &[u8]) -> Option<&'static Std14> {
    std14_match(base).map(|(f, _)| f)
}

/// [`std14_for`], plus whether the name is a standard name or a known
/// metric-compatible alias (Arial, Times New Roman, Courier New) rather
/// than a looser guess such as `Times-Italics`.
fn std14_match(base: &[u8]) -> Option<(&'static Std14, bool)> {
    let f = std14_guess(base)?;
    let stripped = strip_subset(base);
    let lower = String::from_utf8_lossy(stripped)
        .replace([' ', '-', ','], "")
        .to_ascii_lowercase();
    let exact = stripped == f.name.as_bytes()
        || ["arial", "timesnewroman", "couriernew"]
            .iter()
            .any(|a| lower.starts_with(a))
        || matches!(lower.as_str(), "symbol" | "zapfdingbats");
    Some((f, exact))
}

/// The built-in encoding of Symbol or ZapfDingbats (code → glyph name), when
/// `base` names one of them; other fonts use a standard encoding by default.
pub(crate) fn std14_builtin(base: &[u8]) -> Option<Vec<Option<&'static str>>> {
    let (f, exact) = std14_match(base)?;
    if !exact || !matches!(f.name, "Symbol" | "ZapfDingbats") {
        return None;
    }
    Some(
        f.builtin()
            .iter()
            .map(|&g| {
                (g != NONE)
                    .then(|| glyph_names().get(usize::from(g)).copied())
                    .flatten()
            })
            .collect(),
    )
}

/// Drop a subset tag "ABCDEF+".
pub(crate) fn strip_subset(base: &[u8]) -> &[u8] {
    match base.get(6) {
        Some(b'+')
            if base
                .get(..6)
                .is_some_and(|t| t.iter().all(u8::is_ascii_uppercase)) =>
        {
            base.get(7..).unwrap_or_default()
        }
        _ => base,
    }
}

fn std14_guess(base: &[u8]) -> Option<&'static Std14> {
    let s = String::from_utf8_lossy(strip_subset(base)).replace([' ', '-', ','], "");
    let lower = s.to_ascii_lowercase();
    let family = if lower.starts_with("symbol") {
        return FONTS.iter().find(|f| f.name == "Symbol");
    } else if lower.starts_with("zapfdingbats") || lower.starts_with("dingbats") {
        return FONTS.iter().find(|f| f.name == "ZapfDingbats");
    } else if lower.starts_with("courier") {
        "Courier"
    } else if lower.starts_with("times") {
        "Times"
    } else if lower.starts_with("helvetica") || lower.starts_with("arial") {
        "Helvetica"
    } else {
        return None;
    };
    let bold = lower.contains("bold") || lower.contains("black") || lower.contains("heavy");
    let italic = lower.contains("italic") || lower.contains("oblique");
    let name = match (family, bold, italic) {
        ("Times", false, false) => "Times-Roman".to_owned(),
        ("Times", true, false) => "Times-Bold".to_owned(),
        ("Times", false, true) => "Times-Italic".to_owned(),
        ("Times", true, true) => "Times-BoldItalic".to_owned(),
        (f, false, false) => f.to_owned(),
        (f, true, false) => format!("{f}-Bold"),
        (f, false, true) => format!("{f}-Oblique"),
        (f, true, true) => format!("{f}-BoldOblique"),
    };
    FONTS.iter().find(|f| f.name == name)
}

fn glyph_index(name: &[u8]) -> Option<u16> {
    let s = std::str::from_utf8(name).ok()?;
    glyph_names()
        .binary_search(&s)
        .ok()
        .and_then(|i| u16::try_from(i).ok())
}

fn std_width(f: &Std14, glyph: u16) -> Option<f64> {
    let widths = f.widths();
    widths
        .binary_search_by_key(&glyph, |(g, _)| *g)
        .ok()
        .and_then(|i| widths.get(i))
        .map(|(_, w)| f64::from(*w))
}

/// Code → glyph name index for a simple font using standard metrics.
/// Unembedded Symbol and ZapfDingbats have none of a named encoding's
/// Latin glyphs, so they start from their own (§9.6.6, D267).
fn encoding_names(doc: &Document, font: &Dict, std: &Std14, unembedded: bool) -> [u16; 256] {
    let symbolic = matches!(std.name, "Symbol" | "ZapfDingbats");
    let base_of = |n: &[u8]| -> Option<[u16; 256]> {
        match n {
            _ if symbolic && unembedded => None,
            b"WinAnsiEncoding" => Some(WIN_ANSI),
            b"MacRomanEncoding" => Some(MAC_ROMAN),
            b"StandardEncoding" => Some(STANDARD),
            _ => None,
        }
    };
    let default = if symbolic { *std.builtin() } else { STANDARD };
    let enc = font.get(b"Encoding").and_then(|o| doc.resolve(o).ok());
    match enc {
        Some(Object::Name(n)) => base_of(n.as_bytes()).unwrap_or(default),
        Some(Object::Dict(d)) => {
            let mut table = d
                .get(b"BaseEncoding")
                .and_then(Object::as_name)
                .and_then(base_of)
                .unwrap_or(default);
            let mut code: Option<usize> = None;
            for item in array_of(doc, d.get(b"Differences")).unwrap_or_default() {
                match item {
                    Object::Integer(c) => code = usize::try_from(*c).ok(),
                    Object::Name(n) => {
                        if let Some(c) = code {
                            if let Some(slot) = table.get_mut(c) {
                                *slot = glyph_index(n.as_bytes()).unwrap_or(NONE);
                            }
                            code = c.checked_add(1);
                        }
                    }
                    _ => {}
                }
            }
            table
        }
        _ => default,
    }
}

/// True if `hay` contains any of `words`.
#[inline(never)]
fn contains_any(hay: &str, words: &[&str]) -> bool {
    words.iter().any(|w| hay.contains(w))
}

/// A font's name and style (#126): `/BaseFont` (Type 3: `/Name`) without
/// its subset tag, and bold, italic, fixed-pitch and serif from the
/// descriptor (the descendant's for Type 0) and the name.
#[inline(never)]
fn name_and_style(
    doc: &Document,
    dict: &Dict,
    subtype: Option<&[u8]>,
) -> (std::sync::Arc<str>, FontStyle) {
    let key: &[u8] = if subtype == Some(b"Type3") {
        b"Name"
    } else {
        b"BaseFont"
    };
    let raw = dict
        .get(key)
        .or_else(|| dict.get(b"BaseFont"))
        .and_then(|o| doc.resolve(o).ok())
        .and_then(Object::as_name)
        .unwrap_or_default();
    let name = String::from_utf8_lossy(strip_subset(raw)).into_owned();
    let font = if subtype == Some(b"Type0") {
        match dict
            .get(b"DescendantFonts")
            .and_then(|o| doc.resolve(o).ok())
        {
            Some(Object::Array(a)) => a
                .first()
                .and_then(|o| doc.resolve(o).ok())
                .and_then(Object::as_dict),
            _ => None,
        }
    } else {
        Some(dict)
    };
    let desc = font.and_then(|f| dict_of(doc, f.get(b"FontDescriptor")));
    let flags = desc
        .and_then(|d| num_of(doc, d.get(b"Flags")))
        .filter(|f| f.is_finite() && *f >= 0.0 && *f < 4_294_967_296.0)
        .map_or(0, |f| f as u32);
    let weight = desc
        .and_then(|d| num_of(doc, d.get(b"FontWeight")))
        .unwrap_or(0.0);
    let angle = desc
        .and_then(|d| num_of(doc, d.get(b"ItalicAngle")))
        .unwrap_or(0.0);
    let lower = name.to_ascii_lowercase();
    let has = |words: &[&str]| contains_any(&lower, words);
    let style = FontStyle {
        bold: flags & (1 << 18) != 0
            || weight >= 600.0
            || has(&["bold", "black", "heavy", "semibold", "demi"]),
        italic: flags & (1 << 6) != 0 || angle != 0.0 || has(&["italic", "oblique"]),
        mono: flags & 1 != 0 || has(&["courier", "mono", "consola"]),
        serif: flags & 2 != 0
            || (has(&["times", "serif", "georgia", "garamond"]) && !has(&["sans"])),
    };
    (std::sync::Arc::from(name), style)
}

impl Font {
    /// Load a font dictionary. Never fails; see [`Font::approximate`].
    pub fn load(doc: &Document, dict: &Dict) -> Font {
        let subtype = dict.get(b"Subtype").and_then(Object::as_name);
        let mut f = match subtype {
            Some(b"Type0") => Self::load_type0(doc, dict),
            Some(b"Type3") => Self::load_type3(doc, dict),
            _ => Self::load_simple(doc, dict),
        };
        let has_cid_cmap = f.cid.as_ref().is_some_and(|c| c.cmap.has_cid_mappings());
        f.text = crate::unicode::TextMap::load(doc, dict, subtype != Some(b"Type0"), has_cid_cmap);
        (f.name, f.style) = name_and_style(doc, dict, subtype);
        f
    }

    /// The text a character code shows (#125): from the font's
    /// `/ToUnicode`, else (simple and Type 3 fonts) the glyph name its
    /// encoding gives it, else (composite fonts) the document's
    /// [`crate::CidMaps`] or the embedded TrueType `cmap`. `None` when none
    /// says; several characters for ligatures.
    pub fn unicode(&self, code: u32) -> Option<String> {
        let len = if self.cid.is_some() { 2 } else { 1 };
        self.unicode_len(code, len)
    }

    /// [`Font::unicode`] with the character code's byte length `len` (1–4),
    /// used when an embedded or variable-length CMap distinguishes 1- and
    /// 2-byte codes (#268).
    pub fn unicode_len(&self, code: u32, len: usize) -> Option<String> {
        let cid = self.cid.as_ref().map(|c| c.cmap.cid(code, len));
        self.text.get_with_cid(code, len, cid)
    }

    /// The dictionary a `Tf` gets when its name isn't in the resources'
    /// `/Font`, or names something that isn't a font dictionary (D231): a
    /// non-embedded Helvetica, as other viewers draw it. Rendering and text
    /// extraction both use it, so the text drawn is the text extracted.
    pub(crate) fn missing_font_dict() -> Dict {
        Dict::of(vec![
            ("Type", Object::Name(Name::from("Font"))),
            ("Subtype", Object::Name(Name::from("Type1"))),
            ("BaseFont", Object::Name(Name::from("Helvetica"))),
        ])
    }

    /// Whether `d` can be a font dictionary: it names a font type (D231).
    pub(crate) fn is_font_dict(d: &Dict) -> bool {
        d.get(b"Subtype").and_then(Object::as_name).is_some()
    }

    /// Stand-in for a font that can't be read or isn't set: Helvetica
    /// metrics, marked approximate, so shown text still gets boxes.
    pub fn fallback() -> Font {
        let mut f = Self::base(FontKind::Simple);
        f.approximate = true;
        if let Some(s) = std14_for(b"Helvetica") {
            for (slot, g) in f.simple_widths.iter_mut().zip(STANDARD) {
                *slot = if g == NONE {
                    0.0
                } else {
                    std_width(s, g).unwrap_or(0.0)
                };
            }
            f.ascent = f64::from(s.ascent);
            f.descent = f64::from(s.descent);
        }
        f
    }

    fn base(kind: FontKind) -> Font {
        Font {
            kind,
            matrix: THOUSANDTH,
            ascent: 800.0,
            descent: -200.0,
            vertical: false,
            approximate: false,
            simple_widths: Box::new([0.0; 256]),
            cid: None,
            text: crate::unicode::TextMap::default(),
            name: std::sync::Arc::from(""),
            style: FontStyle::default(),
        }
    }

    /// Ascent and descent from a font descriptor, then FontBBox, then
    /// `std`; true if found.
    fn set_extent(&mut self, doc: &Document, desc: Option<&Dict>, std: Option<&Std14>) -> bool {
        if let Some(d) = desc {
            let a = num_of(doc, d.get(b"Ascent")).unwrap_or(0.0);
            let de = num_of(doc, d.get(b"Descent")).unwrap_or(0.0);
            if a > 0.0 && a > de {
                self.ascent = a;
                self.descent = de.min(0.0);
                return true;
            }
            if let Some(b) = crate::content::Rect::from_array(
                doc.resolve(d.get(b"FontBBox").unwrap_or(&Object::Null))
                    .ok(),
            ) && b.y1 > b.y0
            {
                self.ascent = b.y1;
                self.descent = b.y0.min(0.0);
                return true;
            }
        }
        if let Some(s) = std {
            self.ascent = f64::from(s.ascent);
            self.descent = f64::from(s.descent);
            return true;
        }
        false
    }

    fn load_simple(doc: &Document, dict: &Dict) -> Font {
        let mut f = Self::base(FontKind::Simple);
        let desc = dict_of(doc, dict.get(b"FontDescriptor"));
        let base = dict
            .get(b"BaseFont")
            .and_then(Object::as_name)
            .unwrap_or_default();
        let missing = desc
            .and_then(|d| num_of(doc, d.get(b"MissingWidth")))
            .unwrap_or(0.0);
        let matched = std14_match(base);
        let mut std = matched.map(|(f, _)| f);
        let widths = array_of(doc, dict.get(b"Widths"));
        if widths.is_none() && matched.is_some_and(|(_, exact)| !exact) {
            f.approximate = true;
        }
        if let Some(widths) = widths {
            let first = num_of(doc, dict.get(b"FirstChar")).unwrap_or(0.0).max(0.0) as usize;
            f.simple_widths.fill(missing);
            for (i, w) in widths.iter().enumerate() {
                if let Some(slot) = first
                    .checked_add(i)
                    .and_then(|c| f.simple_widths.get_mut(c))
                {
                    *slot = doc.resolve(w).ok().and_then(number).unwrap_or(missing);
                }
            }
        } else {
            if std.is_none() {
                // No widths and not a standard font: guess from the
                // descriptor flags (fixed pitch, serif).
                f.approximate = true;
                let flags = desc
                    .and_then(|d| num_of(doc, d.get(b"Flags")))
                    .unwrap_or(0.0) as i64;
                let fallback: &[u8] = if flags & 1 != 0 {
                    b"Courier"
                } else if flags & 2 != 0 {
                    b"Times-Roman"
                } else {
                    b"Helvetica"
                };
                std = std14_for(fallback);
            }
            if let Some(s) = std {
                // Exactly named, with no program of its own (D267).
                let unembedded = matched.is_some_and(|(_, exact)| exact)
                    && !desc.is_some_and(|d| {
                        [b"FontFile".as_slice(), b"FontFile2", b"FontFile3"]
                            .iter()
                            .any(|k| d.get(k).is_some())
                    });
                let names = encoding_names(doc, dict, s, unembedded);
                for (slot, g) in f.simple_widths.iter_mut().zip(names) {
                    *slot = if g == NONE {
                        missing
                    } else {
                        std_width(s, g).unwrap_or(missing)
                    };
                }
            }
        }
        if !f.set_extent(doc, desc, std) {
            f.approximate = true;
        }
        f
    }

    fn load_type3(doc: &Document, dict: &Dict) -> Font {
        let mut f = Self::base(FontKind::Type3);
        f.matrix = match doc.resolve(dict.get(b"FontMatrix").unwrap_or(&Object::Null)) {
            Ok(o @ Object::Array(_)) => crate::content::matrix_of(Some(o)),
            _ => {
                f.approximate = true;
                THOUSANDTH
            }
        };
        let first = num_of(doc, dict.get(b"FirstChar")).unwrap_or(0.0).max(0.0) as usize;
        for (i, w) in array_of(doc, dict.get(b"Widths"))
            .unwrap_or_default()
            .iter()
            .enumerate()
        {
            if let Some(slot) = first
                .checked_add(i)
                .and_then(|c| f.simple_widths.get_mut(c))
            {
                *slot = doc.resolve(w).ok().and_then(number).unwrap_or(0.0);
            }
        }
        let bbox = crate::content::Rect::from_array(
            doc.resolve(dict.get(b"FontBBox").unwrap_or(&Object::Null))
                .ok(),
        );
        match bbox {
            Some(b) if b.y1 > b.y0 => {
                f.ascent = b.y1;
                f.descent = b.y0;
            }
            _ => {
                // `[0 0 0 0]` is allowed: assume one em, 80/20, in glyph
                // space.
                f.approximate = true;
                let d = f.matrix.get(3).copied().unwrap_or(0.001);
                let em = if d.abs() > 1e-9 {
                    1.0 / d.abs()
                } else {
                    1000.0
                };
                f.ascent = 0.8 * em;
                f.descent = -0.2 * em;
            }
        }
        f
    }

    fn load_type0(doc: &Document, dict: &Dict) -> Font {
        let mut f = Self::base(FontKind::Composite);
        let cmap = match dict.get(b"Encoding").map(|o| doc.resolve(o)) {
            Some(Ok(Object::Name(n))) => match n.as_bytes() {
                b"Identity-H" => CMap::identity(false),
                b"Identity-V" => CMap::identity(true),
                other => {
                    if let Some(m) = doc.cid_maps().get_encoding(other) {
                        m
                    } else {
                        // A predefined CMap nobody supplied (#125, #268).
                        f.approximate = true;
                        CMap::predefined(other)
                    }
                }
            },
            Some(Ok(Object::Stream(s))) => match doc.decoded(s) {
                Ok(data) => {
                    let mut m = CMap::parse_with(&data, &|base| {
                        doc.cid_maps()
                            .get_encoding(base)
                            .unwrap_or_else(|| CMap::predefined(base))
                    });
                    if let Some(Object::Integer(1)) = s.dict.get(b"WMode") {
                        m.vertical = true;
                    }
                    m
                }
                Err(_) => {
                    f.approximate = true;
                    CMap::identity(false)
                }
            },
            _ => {
                f.approximate = true;
                CMap::identity(false)
            }
        };
        f.vertical = cmap.vertical;
        let desc_font = array_of(doc, dict.get(b"DescendantFonts"))
            .and_then(|a| a.first())
            .and_then(|o| dict_of(doc, Some(o)));
        let Some(cidfont) = desc_font else {
            f.approximate = true;
            f.cid = Some(CidMetrics {
                cmap,
                widths: Vec::new(),
                default_width: 1000.0,
                vmetrics: Vec::new(),
                default_v: (880.0, -1000.0),
            });
            return f;
        };
        let default_width = num_of(doc, cidfont.get(b"DW")).unwrap_or(1000.0);
        let mut widths = Vec::new();
        let w = array_of(doc, cidfont.get(b"W")).unwrap_or_default();
        let mut i = 0usize;
        while let Some(first) = w.get(i).and_then(|o| num_of(doc, Some(o))) {
            let first = first.max(0.0) as u32;
            match w.get(i.saturating_add(1)).map(|o| doc.resolve(o)) {
                Some(Ok(Object::Array(list))) => {
                    for (k, v) in list.iter().enumerate() {
                        let c = first.saturating_add(u32::try_from(k).unwrap_or(u32::MAX));
                        if let Some(v) = num_of(doc, Some(v)) {
                            widths.push((c, c, v));
                        }
                    }
                    i = i.saturating_add(2);
                }
                Some(Ok(last)) => {
                    let last = number(last).unwrap_or(0.0).max(0.0) as u32;
                    if let Some(v) = num_of(doc, w.get(i.saturating_add(2))) {
                        widths.push((first, last, v));
                    }
                    i = i.saturating_add(3);
                }
                _ => break,
            }
        }
        let dw2 = array_of(doc, cidfont.get(b"DW2")).unwrap_or_default();
        let default_v = match (
            dw2.first().and_then(|o| num_of(doc, Some(o))),
            dw2.get(1).and_then(|o| num_of(doc, Some(o))),
        ) {
            (Some(vy), Some(w1)) => (vy, w1),
            _ => (880.0, -1000.0),
        };
        let mut vmetrics = Vec::new();
        let w2 = array_of(doc, cidfont.get(b"W2")).unwrap_or_default();
        let mut i = 0usize;
        while let Some(first) = w2.get(i).and_then(|o| num_of(doc, Some(o))) {
            let first = first.max(0.0) as u32;
            match w2.get(i.saturating_add(1)).map(|o| doc.resolve(o)) {
                Some(Ok(Object::Array(list))) => {
                    let vals: Vec<f64> = list.iter().filter_map(|o| num_of(doc, Some(o))).collect();
                    for (k, t) in vals.chunks(3).enumerate() {
                        if let [w1, vx, vy] = t {
                            let c = first.saturating_add(u32::try_from(k).unwrap_or(u32::MAX));
                            vmetrics.push((c, c, *w1, *vx, *vy));
                        }
                    }
                    i = i.saturating_add(2);
                }
                Some(Ok(last)) => {
                    let last = number(last).unwrap_or(0.0).max(0.0) as u32;
                    let vals: Vec<f64> = (2..5)
                        .filter_map(|k| num_of(doc, w2.get(i.saturating_add(k))))
                        .collect();
                    if let [w1, vx, vy] = vals.as_slice() {
                        vmetrics.push((first, last, *w1, *vx, *vy));
                    }
                    i = i.saturating_add(5);
                }
                _ => break,
            }
        }
        let desc = dict_of(doc, cidfont.get(b"FontDescriptor"));
        if !f.set_extent(doc, desc, None) {
            f.approximate = true;
            if f.vertical {
                // Full em box for CJK.
                f.ascent = 880.0;
                f.descent = -120.0;
            }
        }
        f.cid = Some(CidMetrics {
            cmap,
            widths,
            default_width,
            vmetrics,
            default_v,
        });
        f
    }

    /// Split a shown string into glyphs with their metrics.
    pub fn glyphs(&self, s: &[u8]) -> Vec<Glyph> {
        match &self.cid {
            None => s
                .iter()
                .enumerate()
                .map(|(i, &b)| Glyph {
                    code: u32::from(b),
                    start: i,
                    len: 1,
                    width: self
                        .simple_widths
                        .get(usize::from(b))
                        .copied()
                        .unwrap_or(0.0),
                    vertical_advance: 0.0,
                    origin: (0.0, 0.0),
                    word_space: b == 32,
                })
                .collect(),
            Some(c) => c
                .cmap
                .codes(s)
                .into_iter()
                .map(|(start, len, code)| {
                    let cid = c.cmap.cid(code, len);
                    let width = c
                        .widths
                        .iter()
                        .rev()
                        .find(|(lo, hi, _)| *lo <= cid && cid <= *hi)
                        .map_or(c.default_width, |w| w.2);
                    let (w1, origin) = match c
                        .vmetrics
                        .iter()
                        .rev()
                        .find(|(lo, hi, ..)| *lo <= cid && cid <= *hi)
                    {
                        Some((_, _, w1, vx, vy)) => (*w1, (*vx, *vy)),
                        None => (c.default_v.1, (width / 2.0, c.default_v.0)),
                    };
                    Glyph {
                        code,
                        start,
                        len,
                        width,
                        vertical_advance: w1,
                        origin,
                        word_space: len == 1 && code == 32,
                    }
                })
                .collect(),
        }
    }

    /// The CID of a code (composite fonts); the code itself otherwise.
    pub(crate) fn cid(&self, code: u32, len: usize) -> u32 {
        match &self.cid {
            Some(c) => c.cmap.cid(code, len),
            None => code,
        }
    }

    /// Glyph space → text space for a displacement vector (no translation).
    pub fn to_text(&self, x: f64, y: f64) -> (f64, f64) {
        let [a, b, c, d, ..] = self.matrix;
        (a * x + c * y, b * x + d * y)
    }

    /// Glyph space → text space for a point.
    pub fn point_to_text(&self, x: f64, y: f64) -> (f64, f64) {
        transform(&self.matrix, x, y)
    }
}

/// Where a glyph's bytes are in its operation: which operand (for `TJ`,
/// the index in the array; `'`: 0; `"`: 2) and which bytes of that string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GlyphSource {
    /// Operand index, or array index for `TJ`.
    pub item: usize,
    pub start: usize,
    pub len: usize,
}

/// A shown glyph in the walk's starting space (page default user space
/// for `walk_page`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlyphBox {
    pub code: u32,
    pub source: GlyphSource,
    /// Corners: origin side bottom, far side bottom, far side top, origin
    /// side top (before any flip by the matrices).
    pub quad: [(f64, f64); 4],
    /// Bounding box of `quad`.
    pub bbox: crate::content::Rect,
    /// The glyph origin on the baseline (vertical origin in vertical mode).
    pub origin: (f64, f64),
    /// The pen position after this glyph's advance, spacing included.
    pub next: (f64, f64),
}

/// The strings an operation shows: `(item, bytes)` per string, with `TJ`
/// numbers as adjustments.
enum Piece<'a> {
    Text(usize, &'a [u8]),
    Adjust(f64),
}

fn pieces(op: &Op) -> Vec<Piece<'_>> {
    let str_at = |i: usize| match op.operands().get(i) {
        Some(Object::String(s)) => Some(s.bytes.as_slice()),
        _ => None,
    };
    match op.operator() {
        b"Tj" | b"'" => op
            .operands()
            .iter()
            .enumerate()
            .rev()
            .find_map(|(i, o)| match o {
                Object::String(s) => Some(Piece::Text(i, s.bytes.as_slice())),
                _ => None,
            })
            .into_iter()
            .collect(),
        b"\"" => str_at(2).map(|s| Piece::Text(2, s)).into_iter().collect(),
        b"TJ" => match op.operands().last() {
            Some(Object::Array(a)) => a
                .iter()
                .enumerate()
                .filter_map(|(i, o)| match o {
                    Object::String(s) => Some(Piece::Text(i, s.bytes.as_slice())),
                    o => number(o).map(Piece::Adjust),
                })
                .collect(),
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

/// True for the operators that show text.
pub fn shows_text(op: &Op) -> bool {
    matches!(op.operator(), b"Tj" | b"TJ" | b"'" | b"\"")
}

/// The glyph boxes an operation shows, advancing the tracker's text matrix
/// past them (§9.4.4). Call it instead of `tracker.apply(op)` for a
/// text-showing operation; for any other operation it just applies it and
/// returns nothing.
pub fn show(font: &Font, tracker: &mut crate::content::StateTracker, op: &Op) -> Vec<GlyphBox> {
    tracker.apply(op);
    if !shows_text(op) {
        return Vec::new();
    }
    let pieces = pieces(op);
    // Room for a glyph per byte shown, so `out` doesn't grow by doubling.
    let shown = pieces.iter().fold(0usize, |n, p| match p {
        Piece::Text(_, b) => n.saturating_add(b.len()),
        Piece::Adjust(_) => n,
    });
    let mut out = Vec::with_capacity(shown);
    for piece in pieces {
        let st = tracker.state();
        let t = &st.text;
        let (size, th) = (t.size, t.horizontal_scale);
        match piece {
            Piece::Adjust(n) => {
                let d = -n / 1000.0 * size;
                if font.vertical {
                    tracker.advance_text(0.0, d);
                } else {
                    tracker.advance_text(d * th, 0.0);
                }
            }
            Piece::Text(item, bytes) => {
                for g in font.glyphs(bytes) {
                    let st = tracker.state();
                    let t = &st.text;
                    // Text rendering matrix without the text matrix part
                    // that `advance_text` moves: [Tfs*Th 0 0 Tfs 0 Trise].
                    let trm = crate::content::concat(
                        &crate::content::concat(
                            &[size * th, 0.0, 0.0, size, 0.0, t.rise],
                            &t.matrix,
                        ),
                        &st.ctm,
                    );
                    let (x0, x1, y0, y1) = if font.vertical {
                        let (vx, vy) = g.origin;
                        (-vx, g.width - vx, font.descent - vy, font.ascent - vy)
                    } else {
                        (0.0, g.width, font.descent, font.ascent)
                    };
                    let quad = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)].map(|(x, y)| {
                        let (tx, ty) = font.point_to_text(x, y);
                        transform(&trm, tx, ty)
                    });
                    let [(ax, ay), rest @ ..] = quad;
                    let mut bbox = crate::content::Rect::new(ax, ay, ax, ay);
                    for (x, y) in rest {
                        bbox.include(x, y);
                    }
                    let origin = transform(&trm, 0.0, 0.0);
                    let at = out.len();
                    out.push(GlyphBox {
                        origin,
                        next: origin,
                        code: g.code,
                        source: GlyphSource {
                            item,
                            start: g.start,
                            len: g.len,
                        },
                        quad,
                        bbox,
                    });
                    let ws = if g.word_space { t.word_spacing } else { 0.0 };
                    if font.vertical {
                        let (_, w1) = font.to_text(0.0, g.vertical_advance);
                        tracker.advance_text(0.0, w1 * size + t.char_spacing + ws);
                    } else {
                        let (w0, _) = font.to_text(g.width, 0.0);
                        tracker.advance_text((w0 * size + t.char_spacing + ws) * th, 0.0);
                    }
                    let st = tracker.state();
                    let after = crate::content::concat(
                        &crate::content::concat(
                            &[1.0, 0.0, 0.0, 1.0, 0.0, st.text.rise],
                            &st.text.matrix,
                        ),
                        &st.ctm,
                    );
                    if let Some(b) = out.get_mut(at) {
                        b.next = transform(&after, 0.0, 0.0);
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::panic, clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::content::{StateTracker, parse as parse_ops};
    use crate::document::OpenOptions;
    use crate::object::{Name, PdfString, Stream, StreamData};

    fn name(s: &str) -> Object {
        Object::Name(Name::from(s))
    }

    fn nums(v: &[f64]) -> Object {
        Object::Array(v.iter().map(|&x| Object::Real(x)).collect())
    }

    fn dict(pairs: Vec<(&str, Object)>) -> Dict {
        let mut d = Dict::new();
        for (k, v) in pairs {
            d.insert(Name::from(k), v);
        }
        d
    }

    fn doc() -> Document {
        Document::empty(OpenOptions::default())
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn standard14_widths_through_encodings() {
        let d = doc();
        let f = Font::load(
            &d,
            &dict(vec![
                ("Subtype", name("Type1")),
                ("BaseFont", name("Helvetica")),
            ]),
        );
        let g = f.glyphs(b"A ");
        assert_eq!((g[0].width, g[1].width), (667.0, 278.0));
        assert!(g[1].word_space && !f.approximate);
        assert_eq!((f.ascent, f.descent), (718.0, -207.0));

        // WinAnsi 0x95 is bullet; Differences put Euro at code 1.
        let enc = Object::Dict(dict(vec![
            ("BaseEncoding", name("WinAnsiEncoding")),
            (
                "Differences",
                Object::Array(vec![Object::Integer(1), name("Euro")]),
            ),
        ]));
        let f = Font::load(
            &d,
            &dict(vec![
                ("Subtype", name("Type1")),
                ("BaseFont", name("Helvetica")),
                ("Encoding", enc),
            ]),
        );
        let g = f.glyphs(&[0x95, 1]);
        assert_eq!((g[0].width, g[1].width), (350.0, 556.0));
    }

    #[test]
    fn unembedded_symbol_fonts_keep_their_own_widths() {
        let d = doc();
        // The width of code 0x33 with WinAnsiEncoding named.
        let width = |base: &str, desc: Option<&str>| {
            let mut font = dict(vec![
                ("Subtype", name("Type1")),
                ("BaseFont", name(base)),
                ("Encoding", name("WinAnsiEncoding")),
            ]);
            if let Some(key) = desc {
                let program = Object::Dict(Dict::new());
                font.insert(
                    Name::from("FontDescriptor"),
                    Object::Dict(dict(vec![(key, program)])),
                );
            }
            let f = Font::load(&d, &font);
            (f.glyphs(b"3")[0].width, f.approximate)
        };
        // a19 (✔) in ZapfDingbats, `three` in Symbol.
        assert_eq!(width("ZapfDingbats", None), (755.0, false));
        assert_eq!(width("ZapfDingbats", Some("Flags")), (755.0, false));
        assert_eq!(width("Symbol", None), (500.0, false));
        // An embedded program may really have Latin names: `three` is not
        // in ZapfDingbats.
        for key in ["FontFile", "FontFile2", "FontFile3"] {
            assert_eq!(width("ZapfDingbats", Some(key)).0, 0.0, "{key}");
        }
    }

    #[test]
    fn aliases_and_subset_tags() {
        let d = doc();
        let f = Font::load(
            &d,
            &dict(vec![
                ("Subtype", name("TrueType")),
                ("BaseFont", name("ABCDEF+Arial,Bold")),
            ]),
        );
        assert_eq!(f.glyphs(b"A")[0].width, 722.0);
        let f = Font::load(
            &d,
            &dict(vec![
                ("Subtype", name("Type1")),
                ("BaseFont", name("Courier-Oblique")),
            ]),
        );
        assert!(f.glyphs(b"iW").iter().all(|g| g.width == 600.0));
        assert!(!f.approximate);
        // A misspelt name still gets the closest metrics, flagged.
        let f = Font::load(
            &d,
            &dict(vec![
                ("Subtype", name("Type1")),
                ("BaseFont", name("Times-Italics")),
            ]),
        );
        assert!(f.approximate && f.glyphs(b"P")[0].width == 611.0);
    }

    #[test]
    fn widths_array_and_missing_width() {
        let d = doc();
        let f = Font::load(
            &d,
            &dict(vec![
                ("Subtype", name("TrueType")),
                ("BaseFont", name("SomeFont")),
                ("FirstChar", Object::Integer(65)),
                ("Widths", nums(&[500.0, 600.0])),
                (
                    "FontDescriptor",
                    Object::Dict(dict(vec![
                        ("MissingWidth", Object::Integer(250)),
                        ("Ascent", Object::Integer(900)),
                        ("Descent", Object::Integer(-100)),
                    ])),
                ),
            ]),
        );
        let w: Vec<f64> = f.glyphs(b"ABC").iter().map(|g| g.width).collect();
        assert_eq!(w, [500.0, 600.0, 250.0]);
        assert_eq!((f.ascent, f.descent), (900.0, -100.0));
        assert!(!f.approximate);
    }

    #[test]
    fn unknown_font_without_widths_is_approximate() {
        let d = doc();
        let f = Font::load(
            &d,
            &dict(vec![
                ("Subtype", name("Type1")),
                ("BaseFont", name("Mystery")),
            ]),
        );
        assert!(f.approximate);
        assert!(f.glyphs(b"A")[0].width > 0.0);
    }

    fn type0(encoding: Object, cidfont: Dict) -> Dict {
        dict(vec![
            ("Subtype", name("Type0")),
            ("Encoding", encoding),
            (
                "DescendantFonts",
                Object::Array(vec![Object::Dict(cidfont)]),
            ),
        ])
    }

    #[test]
    fn cid_widths_identity_h() {
        let d = doc();
        let w = Object::Array(vec![
            Object::Integer(1),
            nums(&[500.0, 600.0]),
            Object::Integer(10),
            Object::Integer(20),
            Object::Integer(250),
        ]);
        let f = Font::load(
            &d,
            &type0(
                name("Identity-H"),
                dict(vec![
                    ("Subtype", name("CIDFontType2")),
                    ("W", w),
                    ("DW", Object::Integer(800)),
                ]),
            ),
        );
        let g = f.glyphs(&[0, 1, 0, 2, 0, 15, 0, 99, 7]);
        let got: Vec<(u32, f64, usize)> = g.iter().map(|g| (g.code, g.width, g.len)).collect();
        // A trailing odd byte is still one (short) code.
        assert_eq!(
            got,
            [
                (1, 500.0, 2),
                (2, 600.0, 2),
                (15, 250.0, 2),
                (99, 800.0, 2),
                (7, 800.0, 1)
            ]
        );
        assert!(!f.vertical && !g[0].word_space);
    }

    #[test]
    fn embedded_cmap_mixed_lengths() {
        let cmap = b"/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n\
            /CMapName /Test def /WMode 1 def\n\
            2 begincodespacerange <00> <80> <8140> <9FFC> endcodespacerange\n\
            1 begincidrange <8140> <817E> 100 endcidrange\n\
            1 begincidchar <41> 7 endcidchar\n\
            endcmap CMapName currentdict /CMap defineresource pop end end";
        let m = CMap::parse(cmap);
        assert!(m.vertical);
        let codes = m.codes(b"A\x81\x42 ");
        assert_eq!(codes, [(0, 1, 0x41), (1, 2, 0x8142), (3, 1, 0x20)]);
        assert_eq!(m.cid(0x41, 1), 7);
        assert_eq!(m.cid(0x8142, 2), 102);
        assert_eq!(m.cid(0x20, 1), 0);

        let mut d = doc();
        let id = d
            .add(Object::Stream(Box::new(Stream {
                dict: Dict::new(),
                data: StreamData::Owned {
                    bytes: cmap.to_vec(),
                    encoded: false,
                },
            })))
            .unwrap();
        let f = Font::load(
            &d,
            &type0(
                Object::Ref(id),
                dict(vec![("Subtype", name("CIDFontType0"))]),
            ),
        );
        assert!(f.vertical);
        let g = f.glyphs(b"\x81\x42");
        assert_eq!(
            (g[0].width, g[0].vertical_advance, g[0].origin),
            (1000.0, -1000.0, (500.0, 880.0))
        );
    }

    #[test]
    fn notdef_ranges_share_one_cid_and_give_way_to_cid_mappings() {
        let m = CMap::parse(
            b"1 begincodespacerange <00> <FF> endcodespacerange \
              1 begincidrange <20> <7E> 1 endcidrange \
              2 beginnotdefrange <00> <20> 231 <80> <1FF> 9 endnotdefrange \
              1 beginnotdefchar <41> 5 endnotdefchar",
        );
        // Every notdef code takes the same CID; a cid mapping wins even when
        // it comes first; a range of more than 256 codes is ignored.
        assert_eq!(
            [0x00, 0x0d, 0x1f, 0x20, 0x41, 0x80].map(|c| m.cid(c, 1)),
            [231, 231, 231, 1, 34, 0]
        );
    }

    #[test]
    fn predefined_cmap_is_approximate() {
        let d = doc();
        let f = Font::load(
            &d,
            &type0(
                name("UniJIS-UCS2-V"),
                dict(vec![("Subtype", name("CIDFontType0"))]),
            ),
        );
        assert!(f.approximate && f.vertical);
    }

    #[test]
    fn predefined_unicode_cmaps_map_ascii_to_cids() {
        // Adobe-CNS1's proportional Latin: CID 1 is space, 34 `A`, 66 `a`.
        let m = CMap::predefined(b"UniCNS-UCS2-H");
        assert_eq!(m.codes(b"\x00a"), [(0, 2, 0x61)]);
        assert_eq!(
            [
                m.cid(0x20, 2),
                m.cid(0x41, 2),
                m.cid(0x61, 2),
                m.cid(0x7e, 2)
            ],
            [1, 34, 66, 95]
        );
        // Outside ASCII, still CID = code.
        assert_eq!(m.cid(0x4e00, 2), 0x4e00);
        for n in ["UniGB-UTF16-V", "UniKS-UCS2-V", "UniCNS-UTF16-H"] {
            assert_eq!(CMap::predefined(n.as_bytes()).cid(0x61, 2), 66, "{n}");
        }
        // Japan1: CID 61 is ¥, so `\` is 97 and what follows it shifts.
        let j = CMap::predefined(b"UniJIS-UCS2-H");
        assert_eq!(
            [
                j.cid(0x5b, 2),
                j.cid(0x5c, 2),
                j.cid(0x5d, 2),
                j.cid(0x7e, 2)
            ],
            [60, 97, 62, 95]
        );
        let j = CMap::predefined(b"UniJIS-UTF16-V");
        assert!(j.vertical);
        assert_eq!(
            [
                j.cid(0x7b, 2),
                j.cid(0x7c, 2),
                j.cid(0x7d, 2),
                j.cid(0x7e, 2)
            ],
            [92, 99, 94, 100]
        );
        // Half-width and other UCS2/UTF16 variants still fall back to identity.
        for n in ["UniJIS-UCS2-HW-H", "UniJIS2004-UTF16-H"] {
            assert_eq!(CMap::predefined(n.as_bytes()).cid(0x61, 2), 0x61, "{n}");
        }
        // Variable-length CJK and UTF-8 CMaps use their real codespace ranges.
        assert_eq!(CMap::predefined(b"GBK-EUC-H").code_len(b"A"), 1);
        assert_eq!(CMap::predefined(b"GBK-EUC-H").code_len(b"\xD6\xD0"), 2);
        assert_eq!(CMap::predefined(b"UniCNS-UTF8-H").code_len(b"A"), 1);
        assert_eq!(
            CMap::predefined(b"UniCNS-UTF8-H").code_len("\u{3042}".as_bytes()),
            3
        );
        // Widths come from `/W` by CID.
        let d = doc();
        let f = Font::load(
            &d,
            &type0(
                name("UniGB-UCS2-H"),
                dict(vec![
                    ("Subtype", name("CIDFontType0")),
                    (
                        "W",
                        Object::Array(vec![Object::Integer(66), nums(&[469.0])]),
                    ),
                ]),
            ),
        );
        assert!(f.approximate);
        let g = f.glyphs(b"\x00a\x4e\x00");
        assert_eq!((g[0].width, g[1].width), (469.0, 1000.0));
    }

    fn tracker_for(src: &[u8]) -> StateTracker {
        let mut t = StateTracker::new();
        for op in parse_ops(src) {
            t.apply(&op);
        }
        t
    }

    #[test]
    fn show_advances_with_spacing_and_scale() {
        let d = doc();
        let f = Font::load(
            &d,
            &dict(vec![
                ("Subtype", name("Type1")),
                ("BaseFont", name("Helvetica")),
            ]),
        );
        // 10 pt, Tc 1, Tw 2, Tz 50, at (100, 200).
        let mut t = tracker_for(b"BT /F1 10 Tf 1 Tc 2 Tw 50 Tz 100 200 Td");
        let op = parse_ops(b"(A A) Tj").remove(0);
        let boxes = show(&f, &mut t, &op);
        assert_eq!(boxes.len(), 3);
        // A: x from 100, width 6.67 * 0.5; box height from descent to ascent.
        let a = boxes[0].bbox;
        assert!(close(a.x0, 100.0) && close(a.x1, 100.0 + 3.335));
        assert!(close(a.y0, 200.0 - 2.07) && close(a.y1, 200.0 + 7.18));
        // Advance per glyph: (w*size + Tc [+ Tw for space]) * Th.
        let adv_a = (6.67 + 1.0) * 0.5;
        let adv_space = (2.78 + 1.0 + 2.0) * 0.5;
        assert!(close(boxes[1].bbox.x0, 100.0 + adv_a));
        assert!(close(boxes[2].bbox.x0, 100.0 + adv_a + adv_space));
        assert!(close(
            t.state().text.matrix[4],
            100.0 + 2.0 * adv_a + adv_space
        ));
        assert_eq!(
            boxes[2].source,
            GlyphSource {
                item: 0,
                start: 2,
                len: 1
            }
        );
    }

    #[test]
    fn tj_adjustments_and_sources() {
        let d = doc();
        let f = Font::load(
            &d,
            &dict(vec![
                ("Subtype", name("Type1")),
                ("BaseFont", name("Courier")),
            ]),
        );
        let mut t = tracker_for(b"BT /F1 10 Tf");
        let op = parse_ops(b"[(AB) -1000 (C)] TJ").remove(0);
        let boxes = show(&f, &mut t, &op);
        // 6 per glyph; -1000 moves right by one em (10).
        let xs: Vec<f64> = boxes.iter().map(|b| b.bbox.x0).collect();
        assert!(close(xs[0], 0.0) && close(xs[1], 6.0) && close(xs[2], 22.0));
        assert_eq!(
            boxes[2].source,
            GlyphSource {
                item: 2,
                start: 0,
                len: 1
            }
        );
    }

    #[test]
    fn quote_operators_move_line_first() {
        let d = doc();
        let f = Font::load(
            &d,
            &dict(vec![
                ("Subtype", name("Type1")),
                ("BaseFont", name("Courier")),
            ]),
        );
        let mut t = tracker_for(b"BT /F1 10 Tf 12 TL 0 100 Td");
        let op = Op::new(
            b"\"",
            vec![
                Object::Integer(3),
                Object::Integer(1),
                Object::String(PdfString {
                    bytes: b"A B".to_vec(),
                    hex: false,
                }),
            ],
        );
        let boxes = show(&f, &mut t, &op);
        assert!(close(boxes[0].bbox.y0, 88.0 - 1.57));
        // Tc = 1 and Tw = 3 now apply.
        assert!(close(boxes[1].bbox.x0, 7.0));
        assert!(close(boxes[2].bbox.x0, 7.0 + 6.0 + 1.0 + 3.0));
        assert_eq!(boxes[0].source.item, 2);
    }

    #[test]
    fn vertical_writing_moves_down() {
        let d = doc();
        let f = Font::load(
            &d,
            &type0(
                name("Identity-V"),
                dict(vec![("Subtype", name("CIDFontType0"))]),
            ),
        );
        let mut t = tracker_for(b"BT /F1 10 Tf 50 500 Td");
        let op = parse_ops(b"<00010002> Tj").remove(0);
        let boxes = show(&f, &mut t, &op);
        // Origin (vx, vy) = (500, 880): box centred on x = 50, top at y = 500.
        let b0 = boxes[0].bbox;
        assert!(close(b0.x0, 45.0) && close(b0.x1, 55.0));
        assert!(close(boxes[1].bbox.y1 - b0.y1, -10.0));
        assert!(close(t.state().text.matrix[5], 480.0));
    }

    #[test]
    fn type3_uses_font_matrix() {
        let d = doc();
        let f = Font::load(
            &d,
            &dict(vec![
                ("Subtype", name("Type3")),
                ("FontMatrix", nums(&[0.01, 0.0, 0.0, 0.01, 0.0, 0.0])),
                ("FontBBox", nums(&[0.0, -10.0, 50.0, 90.0])),
                ("FirstChar", Object::Integer(97)),
                ("Widths", nums(&[50.0])),
            ]),
        );
        let mut t = tracker_for(b"BT /T3 2 Tf");
        let boxes = show(&f, &mut t, &parse_ops(b"(aa) Tj").remove(0));
        // Width 50 * 0.01 * 2 pt = 1; height -0.2 .. 1.8.
        let b = boxes[0].bbox;
        assert!(close(b.x1, 1.0) && close(b.y0, -0.2) && close(b.y1, 1.8));
        assert!(close(boxes[1].bbox.x0, 1.0));
    }
}
