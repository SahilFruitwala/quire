//! Write text onto a page (#138): with one of the standard fonts for Latin
//! text, or with an embedded TrueType or OpenType font for any script it
//! covers.
//!
//! Embedded fonts are written as a Type 0 font (`Identity-H`) over a
//! `CIDFontType2` (`CIDToGIDMap /Identity`), or for CFF outlines a
//! `CIDFontType0` whose program is CID-keyed (D285), with `/W` widths and a
//! `/ToUnicode` map so text extracts and searches. The program is subset
//! with its glyphs renumbered in the order they are first drawn, so a CID
//! never changes once used. The full program stays in memory and every draw
//! rewrites the font's objects for the glyphs drawn so far, so text added
//! in several calls shares one font and the file holds one subset.
//!
//! Latin, Greek, Cyrillic, CJK and other text that needs no reordering or
//! contextual forms is one glyph per character through the font's Unicode
//! `cmap`, without kerning or ligatures. A paragraph in an embedded font
//! with a right-to-left or complex script (Arabic, Hebrew, Indic, Thai, …)
//! goes to the document's shaper ([`Codecs`](crate::Codecs), D273), which
//! breaks, orders and shapes its lines and writes their content but for the
//! glyphs' codes ([`Shaper`](crate::Shaper)); without one it is written as
//! the rest is. Shaped glyphs are placed with `TJ` and `Ts`, and each says
//! what text it stands for (`/ToUnicode`, `/ActualText`).
//!
//! Lines wrap at spaces, and between CJK characters, with the usual rules
//! for punctuation that must not start or end a line; a word wider than
//! the box is broken anywhere.

use std::sync::Arc;

use crate::content::{Op, Open, Rect, closers, open_before_q, parse, write};
use crate::document::Document;
use crate::draw::nums;
use crate::error::{Error, ErrorKind, Result};
use crate::flatten::owned_stream;
use crate::object::{Dict, Name, ObjId, Object, PdfString, Stream, StreamData};
use crate::redact::DisplayFrame;
use crate::render::fonts::cff::Cff;
use crate::std14::{FONTS, NONE, Std14, WIN_ANSI};
use crate::ttf::Font;

/// A font added with [`Document::add_font`]; valid for that document only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FontId(pub u32);

/// The font to write with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DrawFont {
    /// A standard font by name (`Helvetica`, `Times-Bold`, `Courier`, …;
    /// not `Symbol` or `ZapfDingbats`). Not embedded; WinAnsi characters
    /// only, others become `?`.
    Standard(String),
    /// A font from [`Document::add_font`].
    Embedded(FontId),
}

impl Default for DrawFont {
    fn default() -> Self {
        DrawFont::Standard("Helvetica".to_owned())
    }
}

/// Horizontal alignment of each line in the box.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TextAlign {
    #[default]
    Left,
    Center,
    Right,
}

/// Options for [`Document::draw_text`].
#[derive(Debug, Clone, PartialEq)]
pub struct DrawTextOptions {
    pub font: DrawFont,
    /// Font size in points.
    pub size: f64,
    /// Fill colour, RGB 0–1.
    pub color: [f64; 3],
    pub align: TextAlign,
    /// Baseline-to-baseline distance as a multiple of `size`.
    pub line_height: f64,
    /// 0–1; below 1 an ExtGState sets `/ca`.
    pub opacity: f64,
}

impl Default for DrawTextOptions {
    fn default() -> Self {
        DrawTextOptions {
            font: DrawFont::default(),
            size: 12.0,
            color: [0.0; 3],
            align: TextAlign::Left,
            line_height: 1.2,
            opacity: 1.0,
        }
    }
}

/// What [`Document::draw_text`] drew.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DrawTextLayout {
    /// Lines drawn.
    pub lines: usize,
    /// False when lines that did not fit the box's height were left out.
    pub fits: bool,
    /// Drawn characters the font has no glyph for (shown as the font's
    /// missing-glyph box, or `?` in a standard font).
    pub missing: usize,
}

/// An embedded font's program and objects, kept for later draws.
#[derive(Debug, Clone)]
pub(crate) struct Embedded {
    data: Arc<Vec<u8>>,
    index: u32,
    name: String,
    type0: ObjId,
    cid: ObjId,
    descriptor: ObjId,
    file: ObjId,
    to_unicode: ObjId,
    /// CID → glyph in the font, in the order glyphs were first drawn; CID 0
    /// is the missing glyph. A CID is its glyph's number in the written
    /// subset, so content drawn earlier stays valid as glyphs are added.
    order: Vec<u16>,
    /// (glyph in the font, whether unshaped text made it, CID), sorted by
    /// glyph, then the CID unshaped text made, then by text. Unshaped text
    /// has one CID per glyph; shaped text one per glyph and text, as a
    /// glyph stands for different text in different places.
    cids: Vec<(u16, bool, u16)>,
    /// The text each CID stands for, by CID.
    text: Vec<String>,
}

impl Embedded {
    /// The CID for glyph `gid` standing for `text`, assigning the next one
    /// if it is new. For unshaped text the glyph's first text stays.
    fn cid(&mut self, gid: u16, text: &str, shaped: bool) -> Result<u16> {
        // The glyph's first entry: the CID unshaped text made, if any.
        let mut at = self.cids.partition_point(|e| e.0 < gid);
        if let Some(&(g, true, c)) = self.cids.get(at)
            && g == gid
        {
            if !shaped || self.text.get(usize::from(c)).is_some_and(|t| t == text) {
                return Ok(c);
            }
            at = at.saturating_add(1);
        }
        // Shaped text then looks among the others, a binary search that
        // leaves `at` where a new one goes.
        let mut end = if shaped { self.cids.len() } else { at };
        while at < end {
            let mid = at.midpoint(end);
            let Some(&(g, _, c)) = self.cids.get(mid) else {
                break;
            };
            let of = self.text.get(usize::from(c)).map_or("", String::as_str);
            match g.cmp(&gid).then_with(|| of.cmp(text)) {
                std::cmp::Ordering::Less => at = mid.saturating_add(1),
                std::cmp::Ordering::Greater => end = mid,
                std::cmp::Ordering::Equal => return Ok(c),
            }
        }
        let c = u16::try_from(self.order.len())
            .map_err(|_| bad("too many different characters for one font"))?;
        self.order.push(gid);
        self.text.push(text.to_owned());
        self.cids.insert(at, (gid, !shaped, c));
        Ok(c)
    }

    /// A shaped line's content into `out`: the shaper's, with each glyph's
    /// code put in.
    fn splice(&mut self, mut items: &[u8], out: &mut Vec<u8>) -> Result<()> {
        loop {
            let (Some(content), Some(glyph)) = (chunk(&mut items), chunk(&mut items)) else {
                return Err(damaged());
            };
            out.extend_from_slice(content);
            let Some((gid, text)) = glyph.split_first_chunk::<2>() else {
                return Ok(());
            };
            let text = std::str::from_utf8(text).map_err(|_| damaged())?;
            push_hex(out, self.cid(u16::from_le_bytes(*gid), text, true)?);
        }
    }
}

fn bad(m: &str) -> Error {
    Error::new(ErrorKind::InvalidArgument, m.to_owned())
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(
        b.get(at..at.checked_add(2)?)?.try_into().ok()?,
    ))
}

fn i16_at(b: &[u8], at: usize) -> Option<i16> {
    u16_at(b, at).map(|v| v as i16)
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        b.get(at..at.checked_add(4)?)?.try_into().ok()?,
    ))
}

fn name(s: &str) -> Object {
    Object::Name(Name::from(s))
}

fn real(v: f64) -> Object {
    Object::Real(v)
}

/// The next chunk of a shaper's answer (see [`Shaper`](crate::Shaper)).
fn chunk<'a>(b: &mut &'a [u8]) -> Option<&'a [u8]> {
    let (n, rest) = b.split_first_chunk::<4>()?;
    let (out, rest) = rest.split_at_checked(u32::from_le_bytes(*n) as usize)?;
    *b = rest;
    Some(out)
}

/// The lines of a shaper's answer, after `lines`.
#[inline(never)]
fn shaped_lines(mut b: &[u8], lines: &mut Vec<Line>) -> Option<()> {
    while !b.is_empty() {
        let (width, rest) = chunk(&mut b)?.split_first_chunk::<8>()?;
        let (missing, items) = rest.split_first_chunk::<4>()?;
        lines.push(Line {
            glyphs: Vec::new(),
            items: items.to_vec(),
            width: f64::from_le_bytes(*width),
            missing: u32::from_le_bytes(*missing) as usize,
        });
    }
    Some(())
}

#[inline(never)]
fn damaged() -> Error {
    bad("the shaper's answer is damaged")
}

fn hex(bytes: Vec<u8>) -> Object {
    Object::String(PdfString { bytes, hex: true })
}

/// Glyph for `c` through the font's Unicode `cmap` subtables.
fn glyph_for(font: &Font, c: char) -> Option<u16> {
    let code = u32::from(c);
    [
        (3, 10),
        (0, 6),
        (0, 4),
        (3, 1),
        (0, 3),
        (0, 2),
        (0, 1),
        (0, 0),
    ]
    .iter()
    .find_map(|&(p, e)| font.cmap_lookup(p, e, code).filter(|g| *g != 0))
}

/// Advance width of glyph `gid` in font units.
fn advance(font: &Font, gid: u16) -> f64 {
    let (Some(hhea), Some(hmtx)) = (font.table(b"hhea"), font.table(b"hmtx")) else {
        return 0.0;
    };
    let n = u16_at(hhea, 34).unwrap_or(0);
    if n == 0 {
        return 0.0;
    }
    let i = usize::from(gid.min(n.saturating_sub(1)));
    f64::from(u16_at(hmtx, i.saturating_mul(4)).unwrap_or(0))
}

/// The font's PostScript name (`name` ID 6), reduced to characters a PDF
/// name holds without escapes.
fn postscript_name(font: &Font) -> String {
    let mut out = String::new();
    if let Some(t) = font.table(b"name") {
        let count = usize::from(u16_at(t, 2).unwrap_or(0));
        let strings = usize::from(u16_at(t, 4).unwrap_or(0));
        for i in 0..count {
            let r = 6usize.saturating_add(i.saturating_mul(12));
            let (Some(pid), Some(nid), Some(len), Some(off)) = (
                u16_at(t, r),
                u16_at(t, r.saturating_add(6)),
                u16_at(t, r.saturating_add(8)),
                u16_at(t, r.saturating_add(10)),
            ) else {
                break;
            };
            if nid != 6 {
                continue;
            }
            let at = strings.saturating_add(usize::from(off));
            let Some(b) = t.get(at..at.saturating_add(usize::from(len))) else {
                continue;
            };
            // Only printable ASCII is kept, so UTF-16 needs no decoding.
            let unit = match pid {
                0 | 3 => 2,
                1 => 1,
                _ => continue,
            };
            out = b
                .chunks_exact(unit)
                .filter_map(|u| match *u {
                    [c] | [0, c] => Some(c),
                    _ => None,
                })
                .filter(|c| c.is_ascii_graphic() && !b"()<>[]{}/%#".contains(c))
                .take(56)
                .map(char::from)
                .collect();
            if !out.is_empty() {
                break;
            }
        }
    }
    if out.is_empty() {
        "Font".to_owned()
    } else {
        out
    }
}

/// The program to embed for `font`: glyph `i` is its glyph `order[i]`.
fn program(font: &Font, order: &[u16], base: &str) -> Option<Vec<u8>> {
    match font.cff() {
        Some(cff) => Cff::parse(cff)?.subset_renumbered(order, base),
        None => font.subset_renumbered(order),
    }
}

/// A six-letter subset tag from the glyph set.
fn tag(glyphs: &[u16]) -> String {
    let mut h: u32 = 0x811C_9DC5;
    for g in glyphs {
        for b in g.to_be_bytes() {
            h = (h ^ u32::from(b)).wrapping_mul(0x0100_0193);
        }
    }
    (0..6)
        .map(|_| {
            let c = char::from(b'A'.wrapping_add((h % 26) as u8));
            h /= 26;
            c
        })
        .collect()
}

/// `v` as four hexadecimal digits.
#[inline(never)]
pub(crate) fn push_hex(out: &mut Vec<u8>, v: u16) {
    let digit = |shift: u16| {
        let n = (v >> shift) as u8 & 15;
        n.wrapping_add(if n < 10 { b'0' } else { b'A' - 10 })
    };
    out.extend_from_slice(&[digit(12), digit(8), digit(4), digit(0)]);
}

fn to_unicode(text: &[String]) -> Vec<u8> {
    let s = String::from(
        "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n\
         /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
         /CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n\
         1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n",
    );
    let mut s = s.into_bytes();
    // CID 0, the missing glyph, stands for nothing.
    let mut cid = 0u16;
    for chunk in text.get(1..).unwrap_or_default().chunks(100) {
        s.extend_from_slice(format!("{} beginbfchar\n", chunk.len()).as_bytes());
        for c in chunk {
            cid = cid.wrapping_add(1);
            s.push(b'<');
            push_hex(&mut s, cid);
            s.extend_from_slice(b"> <");
            for u in c.encode_utf16() {
                push_hex(&mut s, u);
            }
            s.extend_from_slice(b">\n");
        }
        s.extend_from_slice(b"endbfchar\n");
    }
    s.extend_from_slice(b"endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    s
}

/// `text`'s paragraphs (split at `\n`, `\r\n` or `\r`), or with `one`
/// all of it, each break a space: tabs become spaces, other control
/// characters are dropped.
#[inline(never)]
fn paragraphs(text: &str, one: bool) -> Vec<String> {
    let mut out = Vec::new();
    let mut p = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        let c = match c {
            // A CR before LF, or at the end, is not a break of its own.
            '\r' if matches!(chars.as_str().bytes().next(), None | Some(b'\n')) => continue,
            '\n' | '\r' if !one => {
                out.push(std::mem::take(&mut p));
                continue;
            }
            '\n' | '\r' | '\t' => ' ',
            c if c.is_control() => continue,
            c => c,
        };
        p.push(c);
    }
    out.push(p);
    out
}

/// Characters of right-to-left and complex scripts: text with one is for the
/// shaper.
fn needs_shaping(c: char) -> bool {
    matches!(u32::from(c),
        0x590..=0x109F
        | 0x1780..=0x18AF
        | 0x1900..=0x1CFF
        | 0xA800..=0xABFF
        | 0xFB1D..=0xFDFF
        | 0xFE70..=0xFEFE
        | 0x1_0800..=0x1_1FFF
        | 0x1_E800..=0x1_EFFF)
}

/// One character as laid out.
#[derive(Clone, Copy)]
pub(crate) struct Glyph {
    /// U+FFFD when the font has no glyph for it.
    pub(crate) ch: char,
    /// The bytes shown: a WinAnsi code, or a glyph ID.
    code: u16,
    /// Advance in text space units (1/1000 em).
    pub(crate) adv: f64,
}

/// One line as laid out.
pub(crate) struct Line {
    /// A glyph per character, in logical order; none for a shaped line.
    glyphs: Vec<Glyph>,
    /// A shaped line's glyphs, as the shaper's items (see
    /// [`Shaper`](crate::Shaper)).
    items: Vec<u8>,
    /// Its advance in 1/1000 em, and the glyphs the font doesn't have.
    pub(crate) width: f64,
    pub(crate) missing: usize,
}

impl Line {
    #[inline(never)]
    fn new(glyphs: &[Glyph]) -> Line {
        let (mut width, mut missing) = (0.0, 0usize);
        for g in glyphs {
            width += g.adv;
            missing = missing.saturating_add(usize::from(g.ch == '\u{FFFD}'));
        }
        Line {
            glyphs: glyphs.to_vec(),
            items: Vec::new(),
            width,
            missing,
        }
    }

    /// Whether it shows nothing.
    pub(crate) fn is_empty(&self) -> bool {
        self.glyphs.is_empty() && self.items.is_empty()
    }
}

/// Text laid out in a font, ready to encode.
pub(crate) struct Shaped {
    pub(crate) lines: Vec<Line>,
    /// The font resource: a direct dictionary or the Type 0 font's ref.
    pub(crate) font: Object,
    /// Vertical metrics in 1/1000 em.
    pub(crate) ascent: f64,
    pub(crate) descent: f64,
    /// The embedded font, whose objects need rewriting after encoding.
    pub(crate) embedded: Option<u32>,
}

pub(crate) fn is_space(c: char) -> bool {
    c == ' ' || c == '\u{3000}'
}

/// Characters lines break around freely (CJK ideographs, kana, Hangul,
/// fullwidth forms and CJK punctuation).
fn is_cjk(c: char) -> bool {
    matches!(u32::from(c),
        0x1100..=0x11FF
        | 0x2E80..=0x9FFF
        | 0xA960..=0xA97F
        | 0xAC00..=0xD7FF
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE4F
        | 0xFF00..=0xFFEF
        | 0x2_0000..=0x3_FFFF)
}

/// Characters that must not start a line.
fn no_start(c: char) -> bool {
    "、。，．・：；？！）」』】〕〉》｝］〙〗ー々ゝゞヽヾぁぃぅぇぉっゃゅょゎゕゖァィゥェォッャュョヮヵヶ,.!?;:)]}%"
        .contains(c)
}

/// Characters that must not end a line.
fn no_end(c: char) -> bool {
    "（「『【〔〈《｛［〘〖([{".contains(c)
}

/// May a line break between `a` and `b`?
pub(crate) fn may_break(a: char, b: char) -> bool {
    if is_space(b) {
        return false;
    }
    if is_space(a) {
        return true;
    }
    (is_cjk(a) || is_cjk(b)) && !no_start(b) && !no_end(a)
}

/// May a line break before `g[j]`?
fn can_break(g: &[Glyph], j: usize) -> bool {
    let (Some(a), Some(b)) = (j.checked_sub(1).and_then(|i| g.get(i)), g.get(j)) else {
        return false;
    };
    may_break(a.ch, b.ch)
}

/// Lines of one paragraph as `[start, end)` glyph ranges, trailing spaces
/// trimmed, each no wider than `max` (text space units) unless a single
/// glyph is.
fn break_lines(g: &[Glyph], max: f64) -> Vec<(usize, usize)> {
    let mut pre = Vec::with_capacity(g.len().saturating_add(1));
    pre.push(0.0);
    let mut sum = 0.0;
    for x in g {
        sum += x.adv;
        pre.push(sum);
    }
    let at = |i: usize| pre.get(i).copied().unwrap_or(sum);
    let trim = |a: usize, mut b: usize| {
        while b > a && g.get(b.saturating_sub(1)).is_some_and(|x| is_space(x.ch)) {
            b = b.saturating_sub(1);
        }
        (a, b)
    };
    let mut lines = Vec::new();
    let (mut start, mut brk, mut j) = (0usize, None::<usize>, 0usize);
    while let Some(x) = g.get(j) {
        if j > start && can_break(g, j) {
            brk = Some(j);
        }
        if j > start && !is_space(x.ch) && at(j.saturating_add(1)) - at(start) > max {
            let end = brk.filter(|b| *b > start).unwrap_or(j);
            lines.push(trim(start, end));
            start = end;
            while g.get(start).is_some_and(|x| is_space(x.ch)) {
                start = start.saturating_add(1);
            }
            brk = None;
            j = start;
            continue;
        }
        j = j.saturating_add(1);
    }
    lines.push(trim(start, g.len()));
    lines
}

/// A standard font usable with WinAnsi text.
pub(crate) fn standard(n: &str) -> Result<&'static Std14> {
    FONTS
        .iter()
        .find(|f| f.name == n && f.name != "Symbol" && f.name != "ZapfDingbats")
        .ok_or_else(|| {
            bad("font must be a standard Latin font (Helvetica, Times-Roman, Courier and their bold and italic styles)")
        })
}

/// Width (1/1000 em) of a WinAnsi code in a standard font.
pub(crate) fn std_width(f: &Std14, code: u8) -> f64 {
    let g = WIN_ANSI.get(usize::from(code)).copied().unwrap_or(NONE);
    let w = f.widths();
    w.binary_search_by_key(&g, |(n, _)| *n)
        .ok()
        .and_then(|i| w.get(i))
        .map_or(0.0, |(_, w)| f64::from(*w))
}

/// A key in `d` whose value is `obj`, else a new `prefix<n>` key.
pub(crate) fn key_for(d: &mut Dict, prefix: &str, obj: Object) -> Name {
    if let Some((k, _)) = d.iter().find(|(_, v)| **v == obj) {
        return k.clone();
    }
    let mut n = 0usize;
    loop {
        n = n.saturating_add(1);
        let k = format!("{prefix}{n}");
        if d.get(k.as_bytes()).is_none() {
            let k = Name::from(k.as_str());
            d.insert(k.clone(), obj);
            return k;
        }
    }
}

impl Document {
    /// Embed a TrueType or OpenType font (`.ttf` or `.otf`; in a
    /// collection, member `index`) for [`Document::draw_text`]. Only the
    /// glyphs drawn are kept in the saved file.
    ///
    /// Fonts whose licence (`OS/2` `fsType`) forbids embedding are not
    /// supported, nor variable fonts with PostScript outlines (`CFF2`).
    pub fn add_font(&mut self, data: &[u8], index: u32) -> Result<FontId> {
        // Nothing uses the font yet, and undoing it would break the handle,
        // so undo doesn't record it (D297).
        let history = self.history.take();
        let id = self.embed_font(data, index);
        self.history = history;
        id
    }

    fn embed_font(&mut self, data: &[u8], index: u32) -> Result<FontId> {
        let unsupported = |m: &str| Error::new(ErrorKind::Unsupported, m.to_owned());
        let Some(font) = Font::parse_member(data, index) else {
            return Err(match data.get(..4) {
                Some(b"ttcf") if u32_at(data, 8).is_some_and(|n| index >= n) => {
                    bad("font index is past the end of the collection")
                }
                _ if data.get(..4) != Some(b"ttcf") && index != 0 => {
                    bad("font index must be 0 for a single font")
                }
                _ => unsupported(
                    "not a TrueType or OpenType font, a variable one with CFF2 outlines, or its tables are damaged",
                ),
            });
        };
        if let Some(fs) = font.table(b"OS/2").and_then(|t| u16_at(t, 8))
            && (fs & 0x000F == 0x0002 || fs & 0x0200 != 0)
        {
            return Err(unsupported("the font's licence does not allow embedding"));
        }
        if glyph_for(&font, ' ').is_none() && glyph_for(&font, 'A').is_none() {
            let has_unicode = (0..=6u16).any(|e| font.cmap_lookup(0, e, 0x4E00).is_some())
                || font.cmap_lookup(3, 1, 0x4E00).is_some()
                || font.cmap_lookup(3, 10, 0x4E00).is_some();
            if !has_unicode {
                return Err(unsupported("the font has no Unicode character map"));
            }
        }
        if program(&font, &[0], "").is_none() {
            return Err(unsupported("the font's glyphs can't be read"));
        }
        let name = postscript_name(&font);
        let (type0, cid, descriptor, file, to_unicode) = (
            self.add(Object::Null)?,
            self.add(Object::Null)?,
            self.add(Object::Null)?,
            self.add(Object::Null)?,
            self.add(Object::Null)?,
        );
        let id = u32::try_from(self.fonts.len()).map_err(|_| bad("too many fonts"))?;
        self.fonts.push(Embedded {
            data: Arc::new(data.to_vec()),
            index,
            name,
            type0,
            cid,
            descriptor,
            file,
            to_unicode,
            order: vec![0],
            cids: vec![(0, true, 0)],
            text: vec![String::new()],
        });
        self.write_font(id)?;
        Ok(FontId(id))
    }

    /// (Re)write embedded font `id`'s objects for the glyphs used so far.
    pub(crate) fn write_font(&mut self, id: u32) -> Result<()> {
        let e = self
            .fonts
            .get(usize::try_from(id).unwrap_or(usize::MAX))
            .ok_or_else(|| bad("unknown font"))?;
        let font = Font::parse_member(&e.data, e.index)
            .ok_or_else(|| Error::new(ErrorKind::Internal, "embedded font no longer parses"))?;
        let upm = font.units_per_em();
        let em = |v: f64| (v * 1000.0 / upm).round();
        let base = format!("{}+{}", tag(&e.order), e.name);
        let program = program(&font, &e.order, &base)
            .ok_or_else(|| Error::new(ErrorKind::Internal, "font subsetting failed"))?;
        // The program's own entry in its stream, its key in the descriptor,
        // and the CIDFont's type.
        let (entry, file_key, subtype) = if font.cff().is_some() {
            let entry = ("Subtype", name("CIDFontType0C"));
            (entry, "FontFile3", "CIDFontType0")
        } else {
            let entry = ("Length1", Object::Integer(program.len() as i64));
            (entry, "FontFile2", "CIDFontType2")
        };
        // Over a CIDFontType0 it names the CMap too (ISO 32000-2, 9.7.6.2).
        let mut t0_name = base.clone();
        if font.cff().is_some() {
            t0_name.push_str("-Identity-H");
        }

        let file = Object::Stream(Box::new(Stream {
            dict: Dict::of(vec![entry, ("Filter", name("FlateDecode"))]),
            data: StreamData::Owned {
                bytes: crate::flate::deflate_zlib(&program),
                encoded: true,
            },
        }));

        let head = font.table(b"head").unwrap_or(&[]);
        let hhea = font.table(b"hhea").unwrap_or(&[]);
        let post = font.table(b"post").unwrap_or(&[]);
        let ascent = em(f64::from(i16_at(hhea, 4).unwrap_or(800)));
        let descent = em(f64::from(i16_at(hhea, 6).unwrap_or(-200)));
        let cap = font
            .table(b"OS/2")
            .filter(|t| u16_at(t, 0).is_some_and(|v| v >= 2))
            .and_then(|t| i16_at(t, 88))
            .filter(|v| *v > 0)
            .map_or(ascent, |v| em(f64::from(v)));
        let italic = u32_at(post, 4).map_or(0.0, |v| f64::from(v as i32) / 65536.0);
        let fixed = u32_at(post, 12).is_some_and(|v| v != 0);
        let flags = 4 | if fixed { 1 } else { 0 } | if italic != 0.0 { 64 } else { 0 };
        let bbox = [36, 38, 40, 42].map(|at| em(f64::from(i16_at(head, at).unwrap_or(0))));
        let desc = Dict::of(vec![
            ("Type", name("FontDescriptor")),
            ("FontName", name(&base)),
            ("Flags", Object::Integer(flags)),
            ("FontBBox", Object::Array(nums(&bbox))),
            ("ItalicAngle", real(italic)),
            ("Ascent", real(ascent)),
            ("Descent", real(descent)),
            ("CapHeight", real(cap)),
            ("StemV", Object::Integer(80)),
            (file_key, Object::Ref(e.file)),
        ]);

        // /W: every CID, in one run.
        let w = vec![
            Object::Integer(0),
            Object::Array(
                e.order
                    .iter()
                    .map(|&g| real(em(advance(&font, g))))
                    .collect(),
            ),
        ];
        let string = |b: &[u8]| {
            Object::String(PdfString {
                bytes: b.to_vec(),
                hex: false,
            })
        };
        let sys = Dict::of(vec![
            ("Registry", string(b"Adobe")),
            ("Ordering", string(b"Identity")),
            ("Supplement", Object::Integer(0)),
        ]);
        let mut cid = Dict::of(vec![
            ("Type", name("Font")),
            ("Subtype", name(subtype)),
            ("BaseFont", name(&base)),
            ("CIDSystemInfo", Object::Dict(sys)),
            ("FontDescriptor", Object::Ref(e.descriptor)),
            ("DW", Object::Integer(1000)),
            ("W", Object::Array(w)),
        ]);
        if font.cff().is_none() {
            cid.insert(Name::from("CIDToGIDMap"), name("Identity"));
        }
        let t0 = Dict::of(vec![
            ("Type", name("Font")),
            ("Subtype", name("Type0")),
            ("BaseFont", name(&t0_name)),
            ("Encoding", name("Identity-H")),
            ("DescendantFonts", Object::Array(vec![Object::Ref(e.cid)])),
            ("ToUnicode", Object::Ref(e.to_unicode)),
        ]);

        let cmap = to_unicode(&e.text);
        let tu = Object::Stream(Box::new(Stream {
            dict: Dict::of(vec![("Filter", name("FlateDecode"))]),
            data: StreamData::Owned {
                bytes: crate::flate::deflate_zlib(&cmap),
                encoded: true,
            },
        }));

        // The ids, to end the borrow of the font without a copy of it.
        let (i0, i1, i2, i3, i4) = (e.file, e.descriptor, e.cid, e.to_unicode, e.type0);
        self.set(i0, file);
        self.set(i1, Object::Dict(desc));
        self.set(i2, Object::Dict(cid));
        self.set(i3, tu);
        self.set(i4, Object::Dict(t0));
        Ok(())
    }

    /// `text` laid out in `font` at `size` points, in lines no wider than
    /// `max` (1/1000 em), paragraphs split at line breaks; with an infinite
    /// `max`, one line in which line breaks are spaces. `hidden` text is never
    /// shaped, and keeps the characters its embedded font has no glyph for.
    pub(crate) fn shape(
        &self,
        font: &DrawFont,
        text: &str,
        max: f64,
        size: f64,
        hidden: bool,
    ) -> Result<Shaped> {
        let paras = paragraphs(text, max.is_infinite());
        let (std_glyph, ttf_glyph, ttf, f);
        // The font for the shaper, the glyph for a character without it,
        // and the font's part of the result.
        let mut shaping = None;
        let (glyph, font, ascent, descent, embedded): (&dyn Fn(char) -> Glyph, _, _, _, _) =
            match font {
                DrawFont::Standard(n) => {
                    f = standard(n)?;
                    std_glyph = |ch: char| {
                        let (b, _) = crate::fill::win_ansi(ch.encode_utf8(&mut [0; 4]));
                        let code = b.first().copied().unwrap_or(b'?');
                        Glyph {
                            ch: if code == b'?' && ch != '?' {
                                '\u{FFFD}'
                            } else {
                                ch
                            },
                            code: u16::from(code),
                            adv: std_width(f, code),
                        }
                    };
                    let d = Dict::of(vec![
                        ("Type", name("Font")),
                        ("Subtype", name("Type1")),
                        ("BaseFont", name(f.name)),
                        ("Encoding", name("WinAnsiEncoding")),
                    ]);
                    let (asc, desc) = (f64::from(f.ascent), f64::from(f.descent));
                    (&std_glyph, Object::Dict(d), asc, desc, None)
                }
                DrawFont::Embedded(id) => {
                    let e = self
                        .fonts
                        .get(usize::try_from(id.0).unwrap_or(usize::MAX))
                        .ok_or_else(|| bad("unknown font"))?;
                    if !matches!(self.get(e.type0), Ok(Object::Dict(_))) {
                        return Err(bad("the font's objects are gone from this document"));
                    }
                    ttf = Font::parse_member(&e.data, e.index).ok_or_else(|| {
                        Error::new(ErrorKind::Internal, "embedded font no longer parses")
                    })?;
                    let upm = ttf.units_per_em();
                    let hhea = ttf.table(b"hhea").unwrap_or(&[]);
                    let asc = f64::from(i16_at(hhea, 4).unwrap_or(800)) * 1000.0 / upm;
                    let desc = f64::from(i16_at(hhea, 6).unwrap_or(-200)) * 1000.0 / upm;
                    let ttf = &ttf;
                    shaping = Some((e, upm));
                    ttf_glyph = move |ch: char| {
                        let g = glyph_for(ttf, ch);
                        let gid = g.unwrap_or(0);
                        Glyph {
                            ch: if hidden || g.is_some() {
                                ch
                            } else {
                                '\u{FFFD}'
                            },
                            code: gid,
                            adv: advance(ttf, gid) * 1000.0 / upm,
                        }
                    };
                    (&ttf_glyph, Object::Ref(e.type0), asc, desc, Some(id.0))
                }
            };
        let mut lines: Vec<Line> = Vec::new();
        for p in &paras {
            if !hidden
                && let Some((e, upm)) = shaping
                && p.chars().any(needs_shaping)
                && let max = max * upm / 1000.0
                && let Some(s) = self.codecs().shape(&e.data, e.index, p, max, size)
            {
                shaped_lines(&s, &mut lines).ok_or_else(damaged)?;
                continue;
            }
            let g: Vec<Glyph> = p.chars().map(glyph).collect();
            if max.is_infinite() {
                lines.push(Line::new(&g));
                continue;
            }
            for (a, b) in break_lines(&g, max) {
                lines.push(Line::new(g.get(a..b).unwrap_or(&[])));
            }
        }
        Ok(Shaped {
            lines,
            font,
            ascent,
            descent,
            embedded,
        })
    }

    /// Append the operators that show `line`, laid out in `embedded` (else a
    /// standard font), at the text position. New glyphs of an embedded font
    /// get the next CIDs; in `hidden` text, each character of a glyph its own.
    pub(crate) fn show(
        &mut self,
        embedded: Option<u32>,
        line: &Line,
        hidden: bool,
        ops: &mut Vec<Op>,
    ) -> Result<()> {
        let mut font = embedded.and_then(|id| self.fonts.get_mut(usize::try_from(id).ok()?));
        let mut bytes = Vec::with_capacity(line.glyphs.len().saturating_mul(2));
        if !line.items.is_empty() {
            font.ok_or_else(damaged)?.splice(&line.items, &mut bytes)?;
            // Operators as they are: written as one with no operands.
            ops.push(Op::new(&bytes, vec![]));
            return Ok(());
        }
        for x in &line.glyphs {
            match font.as_deref_mut() {
                Some(e) => {
                    let cid = e.cid(x.code, x.ch.encode_utf8(&mut [0; 4]), hidden)?;
                    bytes.extend_from_slice(&cid.to_be_bytes());
                }
                None => bytes.push(x.code as u8),
            }
        }
        ops.push(Op::new(b"Tj", vec![hex(bytes)]));
        Ok(())
    }

    /// Append `ops`, which must be balanced, to page `page`'s content with
    /// resources `res`. Unless the old content leaves the initial graphics
    /// state, it goes in `q … Q` first: a `cm` or clip it sets outside any
    /// `q` (Google Docs, pdfkit) must not move or hide what is added.
    ///
    /// The page's content streams are kept as they are (D239), so a save
    /// copies them. Content that ends inside a token, or with operands left
    /// over, would take in what follows, so it is rewritten as one stream.
    ///
    /// `balanced` is [`Document::balanced`] as the draw found it, before its
    /// own changes cleared it; it is put back on success.
    pub(crate) fn append_page_ops(
        &mut self,
        page: &crate::pagetree::Page,
        ops: Vec<Op>,
        res: Dict,
        mut balanced: Vec<Vec<ObjId>>,
    ) -> Result<()> {
        let kept = self.content_streams(&page.dict)?;
        // A direct stream (only `set` can make one) can't go in the array.
        let ids: Option<Vec<ObjId>> = kept.iter().map(Object::as_ref_id).collect();
        let ids = ids.filter(|ids| !ids.is_empty());
        // An entry that isn't a stream has to be looked at again.
        let entries = match page.dict.get(b"Contents").map(|c| self.resolve(c)) {
            Some(Ok(Object::Array(a))) => a.len(),
            _ => 1,
        };
        // The closers, when the old content needs a wrapper.
        let mut wrap = None;
        // The old content, when it has to be rewritten.
        let mut old = None;
        let mut stray_q = false;
        if !ids
            .as_ref()
            .is_some_and(|ids| ids.len() == entries && balanced.binary_search(ids).is_ok())
        {
            // A `Q` added after the content reads back as itself only when
            // the content ends cleanly.
            let mut content = self.page_content(page)?;
            let len = content.len();
            content.extend_from_slice(b"\nQ");
            #[cfg(test)]
            tests::SCANS.with(|n| n.set(n.get().saturating_add(1)));
            match ids.as_ref().and_then(|_| open_before_q(&content)) {
                Some(open) => {
                    if !open.leaves_initial_state() {
                        wrap = Some(open.finish());
                        stray_q = open.stray_q;
                    }
                }
                None => {
                    let mut ops = parse(&content);
                    if ops
                        .pop_if(|op| op.operator() == b"Q" && op.operands().is_empty())
                        .is_none()
                    {
                        content.truncate(len);
                        ops = parse(&content);
                    }
                    wrap = Some(closers(&ops));
                    old = Some(ops);
                }
            }
        }
        // The result leaves the initial state when `ops` does too, except
        // after a stray `Q`, which ends the wrapper's `q` (D239).
        let stays = !stray_q && Open::of(&ops).leaves_initial_state();
        let wrapped = wrap.is_some();
        let mut tail = Vec::new();
        if let Some(close) = wrap {
            tail = close;
            tail.push(Op::new(b"Q", vec![]));
        }
        tail.extend(ops);
        let new = match old {
            None => Some(self.add_page_content(page.id, kept, wrapped, &tail)?),
            Some(old) => {
                let mut all = vec![Op::new(b"q", vec![])];
                all.extend(old);
                all.extend(tail);
                self.set_page_ops(page.id, &all)?;
                None
            }
        };
        crate::redact::set_resources(self, page.id, res)?;
        // The page's old list, for the new one: an entry a page at most.
        if let Some(ids) = &ids
            && let Ok(i) = balanced.binary_search(ids)
        {
            balanced.remove(i);
        }
        // `write_font` changes a font's objects during a draw, so content
        // that is one of them (only a crafted file's) isn't remembered.
        if let Some(new) = new
            && stays
            && !new.iter().any(|id| self.is_font_object(*id))
            && let Err(i) = balanced.binary_search(&new)
        {
            balanced.insert(i, new);
        }
        self.balanced = balanced;
        Ok(())
    }

    pub(crate) fn is_font_object(&self, id: ObjId) -> bool {
        self.fonts
            .iter()
            .any(|f| [f.type0, f.cid, f.descriptor, f.file, f.to_unicode].contains(&id))
    }

    /// Give page `page` a `/Contents` array of its own: the streams `kept`
    /// and then `ops`, with a new `q` stream before them when `wrap`.
    /// Returns the array's streams.
    fn add_page_content(
        &mut self,
        page: ObjId,
        mut kept: Vec<Object>,
        wrap: bool,
        ops: &[Op],
    ) -> Result<Vec<ObjId>> {
        // Checked before anything is added, as `set_page_ops` does.
        let Object::Dict(dict) = self.get(page)? else {
            return Err(bad("page object is not a dictionary"));
        };
        let mut dict = dict.clone();
        let mut bytes = Vec::new();
        if wrap {
            kept.insert(0, Object::Ref(self.add(owned_stream(b"q\n".to_vec()))?));
        } else if let Some(last) = kept.last()
            && let Object::Stream(s) = self.resolve(last)?
            && s.dict.is_empty()
            && let StreamData::Owned {
                bytes: unsaved,
                encoded: false,
            } = &s.data
        {
            // A stream not saved yet, as an earlier draw's, takes `ops` too,
            // in a new object: another page may share the old one.
            bytes.clone_from(unsaved);
            kept.pop();
        }
        // The newline keeps the first operator apart for a reader that
        // joins streams without white space.
        bytes.push(b'\n');
        bytes.extend(write(ops));
        kept.push(Object::Ref(self.add(owned_stream(bytes))?));
        let ids = kept.iter().filter_map(Object::as_ref_id).collect();
        dict.insert(Name::from("Contents"), Object::Array(kept));
        self.set(page, Object::Dict(dict));
        Ok(ids)
    }

    /// Write `text` on page `index` (0-based) in `rect` (displayed-page
    /// coordinates, see [`Document::redact`]), upright as the page is
    /// shown, wrapped to the rect's width from its top. `\n` starts a new
    /// line. Lines that don't fit the rect's height are left out
    /// ([`DrawTextLayout::fits`]).
    pub fn draw_text(
        &mut self,
        index: usize,
        text: &str,
        rect: Rect,
        opts: &DrawTextOptions,
    ) -> Result<DrawTextLayout> {
        if ![rect.x0, rect.y0, rect.x1, rect.y1]
            .iter()
            .all(|v| v.is_finite())
            || rect.x1 - rect.x0 <= 0.0
            || rect.y1 - rect.y0 <= 0.0
        {
            return Err(bad("rect must be finite with a positive width and height"));
        }
        if !(opts.size.is_finite() && opts.size > 0.0 && opts.size <= 10_000.0) {
            return Err(bad("size must be above 0 and at most 10000"));
        }
        if !(opts.line_height.is_finite() && opts.line_height > 0.0 && opts.line_height <= 100.0) {
            return Err(bad("lineHeight must be above 0 and at most 100"));
        }
        if !opts.color.iter().all(|c| (0.0..=1.0).contains(c)) {
            return Err(bad("color components must be between 0 and 1"));
        }
        if !(opts.opacity.is_finite() && (0.0..=1.0).contains(&opts.opacity)) {
            return Err(bad("opacity must be between 0 and 1"));
        }
        let tree = self.page_tree()?;
        let page = tree
            .pages
            .get(index)
            .ok_or_else(|| bad("page index out of range"))?;
        let balanced = std::mem::take(&mut self.balanced);

        // Lay out and keep the lines that fit.
        let s = opts.size / 1000.0;
        let (w, h) = (rect.x1 - rect.x0, rect.y1 - rect.y0);
        let Shaped {
            lines: all,
            font: font_obj,
            ascent,
            descent,
            embedded,
        } = self.shape(&opts.font, text, w / s, opts.size, false)?;

        let lead = opts.size * opts.line_height;
        let first = h - ascent * s;
        let baseline = |i: usize| first - lead * i as f64;
        let (mut count, mut missing, mut shows) = (0usize, 0usize, false);
        let mut fits = true;
        for line in &all {
            if baseline(count) + descent * s < -1e-6 {
                fits = false;
                break;
            }
            count = count.saturating_add(1);
            missing = missing.saturating_add(line.missing);
            shows |= !line.is_empty();
        }
        let layout = DrawTextLayout {
            lines: count,
            fits,
            missing,
        };
        if !shows {
            return Ok(layout);
        }

        // Content: box space (origin at the rect's displayed bottom left,
        // y up, in points) → user space.
        let frame = DisplayFrame::of(self, page);
        let pt = |u: f64, v: f64| {
            let p = frame.to_user(&Rect::new(u, v, u, v));
            (p.x0, p.y0)
        };
        let (o, x1, y1) = (
            pt(rect.x0, rect.y1),
            pt(rect.x1, rect.y1),
            pt(rect.x0, rect.y0),
        );
        let ctm = [
            (x1.0 - o.0) / w,
            (x1.1 - o.1) / w,
            (y1.0 - o.0) / h,
            (y1.1 - o.1) / h,
            o.0,
            o.1,
        ];
        let mut res = page
            .dict
            .get(b"Resources")
            .and_then(|o| self.resolve(o).ok())
            .and_then(Object::as_dict)
            .cloned()
            .unwrap_or_default();
        let category = |res: &mut Dict, cat: &str, prefix: &str, obj: Object| -> Name {
            let mut d = res
                .get(cat.as_bytes())
                .and_then(|o| self.resolve(o).ok())
                .and_then(Object::as_dict)
                .cloned()
                .unwrap_or_default();
            let k = key_for(&mut d, prefix, obj);
            res.insert(Name::from(cat), Object::Dict(d));
            k
        };
        let fname = category(&mut res, "Font", "QF", font_obj);
        let gs = (opts.opacity < 1.0).then(|| {
            let mut g = Dict::new();
            g.insert(Name::from("Type"), name("ExtGState"));
            g.insert(Name::from("ca"), real(opts.opacity));
            category(&mut res, "ExtGState", "QGs", Object::Dict(g))
        });
        let mut ops = vec![Op::new(b"q", vec![])];
        if let Some(g) = gs {
            ops.push(Op::new(b"gs", vec![Object::Name(g)]));
        }
        ops.push(Op::new(b"cm", nums(&ctm)));
        ops.push(Op::new(b"BT", vec![]));
        ops.push(Op::new(b"Tf", vec![Object::Name(fname), real(opts.size)]));
        ops.push(Op::new(b"rg", nums(&opts.color)));
        // Embedded fonts: CIDs for the glyphs drawn, new ones appended.
        for (i, line) in all.iter().take(count).enumerate() {
            if line.is_empty() {
                continue;
            }
            let lw = line.width * s;
            let x = match opts.align {
                TextAlign::Left => 0.0,
                TextAlign::Center => (w - lw) / 2.0,
                TextAlign::Right => w - lw,
            };
            ops.push(Op::new(b"Tm", nums(&[1.0, 0.0, 0.0, 1.0, x, baseline(i)])));
            self.show(embedded, line, false, &mut ops)?;
        }
        ops.push(Op::new(b"ET", vec![]));
        ops.push(Op::new(b"Q", vec![]));

        if let Some(id) = embedded {
            self.write_font(id)?;
        }
        self.append_page_ops(page, ops, res, balanced)?;
        Ok(layout)
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::content::Rect;
    use crate::document::OpenOptions;
    use crate::writer::SaveOptions;

    thread_local! {
        /// Times `append_page_ops` decoded and scanned a page's content.
        pub(super) static SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    fn glyphs(s: &str) -> Vec<Glyph> {
        s.chars()
            .map(|ch| Glyph {
                ch,
                code: 0,
                adv: if is_cjk(ch) { 1000.0 } else { 500.0 },
            })
            .collect()
    }

    fn lines(s: &str, max: f64) -> Vec<String> {
        let g = glyphs(s);
        break_lines(&g, max)
            .into_iter()
            .map(|(a, b)| g[a..b].iter().map(|x| x.ch).collect())
            .collect()
    }

    /// The CIDs are those a search of everything assigned so far, newest
    /// first for a glyph, would give.
    #[test]
    fn a_cid_stands_for_a_glyph_and_its_text() {
        let font = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/text-cjk.ttf");
        let font = std::fs::read(font).unwrap();
        let mut doc = Document::empty(crate::OpenOptions::default());
        let id = doc.add_font(&font, 0).unwrap();
        let e = &mut doc.fonts[usize::try_from(id.0).unwrap()];
        // (glyph, whether unshaped text made it, text), by CID.
        let mut made = vec![(0u16, true, String::new())];
        let mut seed = 1u64;
        for _ in 0..3000 {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            let gid = (seed >> 60) as u16 % 4;
            let shaped = seed >> 59 & 1 == 1;
            let text = ["", "a", "b", "ab", "ש", "é", "\u{2060}", "zz"][(seed >> 40) as usize % 8];
            let same =
                |m: &(u16, bool, String)| m.0 == gid && if shaped { m.2 == text } else { m.1 };
            let want = made.iter().rposition(same).unwrap_or_else(|| {
                made.push((gid, !shaped, text.to_owned()));
                made.len() - 1
            });
            assert_eq!(usize::from(e.cid(gid, text, shaped).unwrap()), want);
        }
        assert_eq!(e.order, made.iter().map(|m| m.0).collect::<Vec<_>>());
        assert_eq!(e.text, made.iter().map(|m| m.2.clone()).collect::<Vec<_>>());
    }

    #[test]
    fn wraps_at_spaces() {
        assert_eq!(lines("aa bb cc", 2500.0), ["aa bb", "cc"]);
        assert_eq!(lines("aa bb cc", 10000.0), ["aa bb cc"]);
        assert_eq!(lines("aa   bb", 1000.0), ["aa", "bb"]);
        assert_eq!(lines("", 1000.0), [""]);
    }

    #[test]
    fn breaks_long_words_anywhere() {
        assert_eq!(lines("abcdef", 1500.0), ["abc", "def"]);
        // A glyph wider than the line still goes on one.
        assert_eq!(lines("ab", 100.0), ["a", "b"]);
    }

    #[test]
    fn breaks_between_cjk_but_not_before_closing_punctuation() {
        assert_eq!(lines("日本語です", 2000.0), ["日本", "語で", "す"]);
        // 。 may not start a line, so 語 moves down with it.
        assert_eq!(lines("日本語。", 3000.0), ["日本", "語。"]);
        // 「 may not end one.
        assert_eq!(lines("日「本」", 3000.0), ["日", "「本」"]);
        assert_eq!(lines("ab日本", 2000.0), ["ab日", "本"]);
    }

    #[test]
    fn to_unicode_uses_surrogates() {
        let mut m = vec![String::new(); 3];
        m[1] = "A".to_owned();
        m[2] = "\u{915}😀".to_owned();
        let s = String::from_utf8(to_unicode(&m)).unwrap();
        // CID 0 is left out.
        assert!(s.contains("2 beginbfchar\n<0001> <0041>\n<0002> <0915D83DDE00>\n"));
    }

    #[test]
    fn tags_are_six_capitals() {
        let t = tag(&[1u16, 2, 3]);
        assert_eq!(t.len(), 6);
        assert!(t.chars().all(|c| c.is_ascii_uppercase()));
    }

    #[test]
    fn std_widths() {
        let h = standard("Helvetica").unwrap();
        assert_eq!(std_width(h, b'A'), 667.0);
        assert_eq!(std_width(h, b' '), 278.0);
        assert!(standard("Symbol").is_err());
        assert!(standard("Arial").is_err());
    }

    /// Contents a page may have before a draw, as its streams.
    const CONTENTS: &[&[&str]] = &[
        &["q 0 0 1 rg 0 0 40 40 re f Q"],
        &["0.5 0 0 0.5 0 0 cm"],
        &["q 1 0 0 1 4 4 cm"],
        &["BT"],
        &["40 40 m 200 40 l"],
        &["/P BMC"],
        &["/P BMC q BT ET EMC 1 w Q", "q /Q BDC"],
        &["Q"],
        &["Q 0.5 0 0 0.5 0 0 cm"],
        &["q BI /W 1 /H 1 /CS /G /BPC 8 ID x\nEI Q"],
        &["q Q (a string)"],
        &["0 0 1 rg (abc"],
        &["0 0 10 10 re f 5 5"],
        &[""],
        &["q Q", "q Q"],
        &[],
    ];

    /// A document with two pages, each with the streams `parts`.
    fn two_pages(parts: &[&str]) -> Document {
        let mut doc = Document::empty(OpenOptions::default());
        for i in 0..2 {
            doc.insert_blank_page(i, Some((300.0, 200.0))).unwrap();
            let ids: Vec<Object> = parts
                .iter()
                .map(|body| Object::Ref(doc.add(owned_stream(body.as_bytes().to_vec())).unwrap()))
                .collect();
            if !ids.is_empty() {
                set_contents(&mut doc, i, Object::Array(ids));
            }
        }
        doc
    }

    fn set_contents(doc: &mut Document, page: usize, contents: Object) {
        let id = doc.pages().unwrap()[page].id;
        let mut dict = doc.get(id).unwrap().as_dict().unwrap().clone();
        dict.insert(Name::from("Contents"), contents);
        doc.set(id, Object::Dict(dict));
    }

    fn list(doc: &Document, page: usize) -> Vec<ObjId> {
        let dict = doc.pages().unwrap()[page].dict.clone();
        let streams = doc.content_streams(&dict).unwrap();
        streams.iter().filter_map(Object::as_ref_id).collect()
    }

    /// The page is remembered, and what is remembered is true.
    fn remembered(doc: &Document, page: usize) -> bool {
        let known = doc.balanced.contains(&list(doc, page));
        if known {
            let p = doc.pages().unwrap()[page].clone();
            let mut content = doc.page_content(&p).unwrap();
            content.extend_from_slice(b"\nQ");
            assert!(open_before_q(&content).unwrap().leaves_initial_state());
        }
        known
    }

    /// Draw on `page` in one of the three ways.
    fn draw(doc: &mut Document, page: usize, how: usize) {
        let rect = Rect::new(10.0, 10.0, 100.0, 50.0);
        match how % 3 {
            0 => {
                let mut d = crate::draw::Drawing::new();
                d.rect(1.0, 2.0, 3.0, 4.0)
                    .fill(crate::draw::FillRule::NonZero);
                doc.draw(page, &d, crate::draw::DrawMode::Append).unwrap();
            }
            1 => {
                doc.draw_text(page, "x", rect, &DrawTextOptions::default())
                    .unwrap();
            }
            _ => {
                let pixel: &[u8] = b"BM:\0\0\0\0\0\0\x006\0\0\0(\0\0\0\x01\0\0\0\x01\0\0\0\
                    \x01\0\x18\0\0\0\0\0\x04\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\xff\0";
                doc.place_image(page, pixel, rect, &Default::default())
                    .unwrap();
            }
        }
    }

    fn save(doc: &Document) -> Vec<u8> {
        doc.save(&SaveOptions::default()).unwrap()
    }

    fn scans() -> usize {
        SCANS.with(std::cell::Cell::get)
    }

    /// Draws that remember give the file draws that look again give, and
    /// what they remember is what a fresh scan finds.
    #[test]
    fn remembered_draws_write_what_scanned_draws_write() {
        for parts in CONTENTS {
            let (mut doc, mut plain) = (two_pages(parts), two_pages(parts));
            for i in 0..9 {
                let page = i % 2;
                draw(&mut doc, page, i);
                plain.balanced.clear();
                draw(&mut plain, page, i);
                let stray = parts.first().is_some_and(|p| p.starts_with("Q ")) || *parts == ["Q"];
                // The first draw rewrites content that doesn't end cleanly,
                // and a page with none.
                let unclean = ["(abc", "(a string)", "5 5"];
                let rewritten = i < 2
                    && parts
                        .first()
                        .is_none_or(|p| unclean.iter().any(|end| p.ends_with(end)));
                assert_eq!(
                    remembered(&doc, page),
                    !stray && !rewritten,
                    "{parts:?} draw {i}"
                );
                if i > 1 {
                    remembered(&doc, 1 - page);
                }
                // At most one entry for each page.
                assert!(doc.balanced.len() <= 2, "{parts:?} draw {i}");
            }
            assert!(save(&doc) == save(&plain), "{parts:?}");
        }
    }

    #[test]
    fn a_second_draw_does_not_scan() {
        let mut doc = two_pages(&["0 0 1 rg 0 0 40 40 re f"]);
        let start = scans();
        draw(&mut doc, 0, 0);
        draw(&mut doc, 1, 1);
        assert_eq!(scans() - start, 2);
        // Alternating pages, in all three ways.
        for i in 0..12 {
            draw(&mut doc, i % 2, i);
        }
        assert_eq!(scans() - start, 2);
    }

    /// A draw finds its page's list wherever it sorts.
    #[test]
    fn many_pages_are_each_remembered() {
        let mut doc = two_pages(&[]);
        for page in 2..8 {
            doc.insert_blank_page(page, Some((300.0, 200.0))).unwrap();
        }
        for page in 0..8 {
            // Encoded, so it stays first in the page's list.
            let data = StreamData::Owned {
                bytes: crate::flate::deflate_zlib(b"q Q"),
                encoded: true,
            };
            let dict = Dict::of(vec![("Filter", name("FlateDecode"))]);
            let stream = Object::Stream(Box::new(Stream { dict, data }));
            let id = doc.add(stream).unwrap();
            set_contents(&mut doc, page, Object::Ref(id));
        }
        let start = scans();
        for i in 0..24 {
            draw(&mut doc, [5, 2, 7, 0, 6, 1, 4, 3][i % 8], i);
        }
        assert_eq!(scans() - start, 8);
        assert_eq!(doc.balanced.len(), 8);
        assert!(doc.balanced.is_sorted());
    }

    #[test]
    fn a_changed_content_stream_is_noticed() {
        for how in 0..3 {
            let mut doc = two_pages(&["q Q"]);
            draw(&mut doc, 0, how);
            let ids = list(&doc, 0);
            assert!(remembered(&doc, 0));
            // The same list, with other content.
            let bytes = b"0.5 0 0 0.5 0 0 cm".to_vec();
            doc.set(*ids.last().unwrap(), owned_stream(bytes));
            assert_eq!(list(&doc, 0), ids);
            let start = scans();
            draw(&mut doc, 0, how);
            assert_eq!(scans() - start, 1);
            // Wrapped: `q`, the old streams and the drawing.
            assert_eq!(list(&doc, 0).len(), ids.len() + 2);
        }
    }

    #[test]
    fn a_restore_forgets() {
        let mut doc = two_pages(&["q Q"]);
        let snap = doc.snapshot();
        draw(&mut doc, 0, 0);
        assert!(!doc.balanced.is_empty());
        doc.restore(snap);
        assert!(doc.balanced.is_empty());
        let start = scans();
        draw(&mut doc, 0, 0);
        assert_eq!(scans() - start, 1);
    }

    #[test]
    fn pages_sharing_streams() {
        let shared = |doc: &mut Document| {
            // Encoded, so no draw takes its bytes into its own stream.
            let mut dict = Dict::new();
            dict.insert(Name::from("Filter"), name("FlateDecode"));
            let data = StreamData::Owned {
                bytes: crate::flate::deflate_zlib(b"q Q"),
                encoded: true,
            };
            let stream = Object::Stream(Box::new(Stream { dict, data }));
            let id = doc.add(stream).unwrap();
            for page in 0..2 {
                set_contents(doc, page, Object::Array(vec![Object::Ref(id)]));
            }
            id
        };
        let (mut doc, mut plain) = (two_pages(&[]), two_pages(&[]));
        let id = shared(&mut doc);
        shared(&mut plain);
        for i in 0..6 {
            draw(&mut doc, i % 2, i);
            plain.balanced.clear();
            draw(&mut plain, i % 2, i);
            assert!(remembered(&doc, i % 2), "{i}");
        }
        assert!(save(&doc) == save(&plain));
        // The shared stream changes under both.
        assert_eq!((list(&doc, 0)[0], list(&doc, 1)[0]), (id, id));
        doc.set(id, owned_stream(b"0.5 0 0 0.5 0 0 cm".to_vec()));
        for page in 0..2 {
            let before = list(&doc, page).len();
            draw(&mut doc, page, 0);
            assert_eq!(list(&doc, page).len(), before + 2);
        }
    }

    /// Writing an embedded font changes its objects, so content that is one
    /// of them (only a crafted file names them) isn't remembered.
    #[test]
    fn a_fonts_object_as_content_is_not_remembered() {
        let data = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/data/text-latin.ttf"
        ))
        .unwrap();
        let mut doc = two_pages(&["q Q"]);
        let font = doc.add_font(&data, 0).unwrap();
        let opts = DrawTextOptions {
            font: DrawFont::Embedded(font),
            ..DrawTextOptions::default()
        };
        let rect = Rect::new(10.0, 10.0, 100.0, 50.0);
        doc.draw_text(0, "a", rect, &opts).unwrap();
        let to_unicode = doc.fonts[0].to_unicode;
        set_contents(&mut doc, 1, Object::Ref(to_unicode));
        draw(&mut doc, 1, 0);
        assert!(list(&doc, 1).contains(&to_unicode));
        assert!(!remembered(&doc, 1));
    }
}
