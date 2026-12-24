//! Write text onto a page (#138): with one of the standard fonts for Latin
//! text, or with an embedded TrueType font for any script it covers.
//!
//! Embedded fonts are written as a Type 0 font (`Identity-H`) over a
//! `CIDFontType2` (`CIDToGIDMap /Identity`), with `/W` widths and a
//! `/ToUnicode` map so text extracts and searches. The program is subset
//! with its glyphs renumbered in the order they are first drawn, so a CID
//! never changes once used. The full program stays in memory and every draw
//! rewrites the font's objects for the glyphs drawn so far, so text added
//! in several calls shares one font and the file holds one subset.
//!
//! Shaping is one glyph per character through the font's Unicode `cmap`,
//! in logical order: Latin, Greek, Cyrillic, CJK and other scripts that
//! need no reordering or contextual forms. Kerning, ligatures, right-to-left
//! and complex scripts (Arabic, Indic, …) are not handled.
//!
//! Lines wrap at spaces, and between CJK characters, with the usual rules
//! for punctuation that must not start or end a line; a word wider than
//! the box is broken anywhere.

use std::sync::Arc;

use crate::content::{Op, Open, Rect, closers, open_before_q, parse, write};
use crate::document::Document;
use crate::error::{Error, ErrorKind, Result};
use crate::flatten::owned_stream;
use crate::object::{Dict, Name, ObjId, Object, PdfString, Stream, StreamData};
use crate::redact::DisplayFrame;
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
    /// (glyph in the font, CID), sorted by glyph.
    cids: Vec<(u16, u16)>,
    /// The text each CID stands for, by CID; `'\0'` for none.
    text: Vec<char>,
}

impl Embedded {
    /// The CID for glyph `gid`, assigning the next one if it is new.
    fn cid(&mut self, gid: u16) -> Result<u16> {
        match self.cids.binary_search_by_key(&gid, |&(g, _)| g) {
            Ok(i) => Ok(self.cids.get(i).map_or(0, |&(_, c)| c)),
            Err(i) => {
                let c = u16::try_from(self.order.len())
                    .map_err(|_| bad("too many different characters for one font"))?;
                self.order.push(gid);
                self.text.push('\0');
                self.cids.insert(i, (gid, c));
                Ok(c)
            }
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
            let units: Vec<u16> = match pid {
                0 | 3 => b
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|p| u16::from_be_bytes(*p))
                    .collect(),
                1 => b.iter().map(|&c| u16::from(c)).collect(),
                _ => continue,
            };
            out = units
                .iter()
                .filter_map(|&u| u8::try_from(u).ok())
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

fn to_unicode(text: &[char]) -> Vec<u8> {
    let mut s = String::from(
        "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n\
         /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
         /CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n\
         1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n",
    );
    let entries: Vec<(usize, char)> = text
        .iter()
        .copied()
        .enumerate()
        .filter(|&(_, c)| c != '\0')
        .collect();
    for chunk in entries.chunks(100) {
        s.push_str(&format!("{} beginbfchar\n", chunk.len()));
        for (g, c) in chunk {
            s.push_str(&format!("<{g:04X}> <"));
            let mut buf = [0u16; 2];
            for u in c.encode_utf16(&mut buf) {
                s.push_str(&format!("{u:04X}"));
            }
            s.push_str(">\n");
        }
        s.push_str("endbfchar\n");
    }
    s.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    s.into_bytes()
}

/// `text`'s paragraphs (split at `\n`, `\r\n` or `\r`) as glyphs: tabs
/// become spaces, other control characters are dropped.
fn paragraphs(text: &str, glyph: &dyn Fn(char) -> Glyph) -> Vec<Vec<Glyph>> {
    text.split('\n')
        .flat_map(|p| p.strip_suffix('\r').unwrap_or(p).split('\r'))
        .map(|p| {
            p.chars()
                .map(|c| if c == '\t' { ' ' } else { c })
                .filter(|c| !c.is_control())
                .map(glyph)
                .collect()
        })
        .collect()
}

/// One character as laid out.
#[derive(Clone, Copy)]
pub(crate) struct Glyph {
    pub(crate) ch: char,
    /// The bytes shown: a WinAnsi code, or a glyph ID.
    code: u16,
    /// Advance in text space units (1/1000 em).
    pub(crate) adv: f64,
}

/// Text shaped in a font, ready to lay out and encode.
pub(crate) struct Shaped {
    pub(crate) paras: Vec<Vec<Glyph>>,
    /// The font resource: a direct dictionary or the Type 0 font's ref.
    pub(crate) font: Object,
    /// Vertical metrics in 1/1000 em.
    pub(crate) ascent: f64,
    pub(crate) descent: f64,
    /// The embedded font, whose objects need rewriting after encoding.
    pub(crate) embedded: Option<u32>,
}

fn is_space(c: char) -> bool {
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

/// May a line break before `g[j]`?
fn can_break(g: &[Glyph], j: usize) -> bool {
    let (Some(a), Some(b)) = (j.checked_sub(1).and_then(|i| g.get(i)), g.get(j)) else {
        return false;
    };
    if is_space(b.ch) {
        return false;
    }
    if is_space(a.ch) {
        return true;
    }
    (is_cjk(a.ch) || is_cjk(b.ch)) && !no_start(b.ch) && !no_end(a.ch)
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
fn std_width(f: &Std14, code: u8) -> f64 {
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
    /// Embed a TrueType font (`.ttf`, or a TrueType-flavoured `.otf`; in a
    /// collection, member `index`) for [`Document::draw_text`]. Only the
    /// glyphs drawn are kept in the saved file.
    ///
    /// Fonts with PostScript (CFF) outlines are not supported yet, nor
    /// fonts whose licence (`OS/2` `fsType`) forbids embedding.
    pub fn add_font(&mut self, data: &[u8], index: u32) -> Result<FontId> {
        let unsupported = |m: &str| Error::new(ErrorKind::Unsupported, m.to_owned());
        let Some(font) = Font::parse_member(data, index) else {
            return Err(match data.get(..4) {
                Some(b"OTTO") => unsupported(
                    "fonts with PostScript (CFF) outlines are not supported; use a TrueType font",
                ),
                Some(b"ttcf") if u32_at(data, 8).is_some_and(|n| index >= n) => {
                    bad("font index is past the end of the collection")
                }
                _ if data.get(..4) != Some(b"ttcf") && index != 0 => {
                    bad("font index must be 0 for a single font")
                }
                _ => unsupported("not a TrueType font, or its tables are damaged"),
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
            cids: vec![(0, 0)],
            text: vec!['\0'],
        });
        self.write_font(id)?;
        Ok(FontId(id))
    }

    /// (Re)write embedded font `id`'s objects for the glyphs used so far.
    pub(crate) fn write_font(&mut self, id: u32) -> Result<()> {
        let e = self
            .fonts
            .get(usize::try_from(id).unwrap_or(usize::MAX))
            .ok_or_else(|| bad("unknown font"))?
            .clone();
        let font = Font::parse_member(&e.data, e.index)
            .ok_or_else(|| Error::new(ErrorKind::Internal, "embedded font no longer parses"))?;
        let upm = font.units_per_em();
        let em = |v: f64| (v * 1000.0 / upm).round();
        let program = font
            .subset_renumbered(&e.order)
            .ok_or_else(|| Error::new(ErrorKind::Internal, "font subsetting failed"))?;
        let base = format!("{}+{}", tag(&e.order), e.name);

        let file = Object::Stream(Box::new(Stream {
            dict: Dict::of(vec![
                ("Length1", Object::Integer(program.len() as i64)),
                ("Filter", name("FlateDecode")),
            ]),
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
        let bbox: Vec<Object> = [36, 38, 40, 42]
            .iter()
            .map(|&at| real(em(f64::from(i16_at(head, at).unwrap_or(0)))))
            .collect();
        let desc = Dict::of(vec![
            ("Type", name("FontDescriptor")),
            ("FontName", name(&base)),
            ("Flags", Object::Integer(flags)),
            ("FontBBox", Object::Array(bbox)),
            ("ItalicAngle", real(italic)),
            ("Ascent", real(ascent)),
            ("Descent", real(descent)),
            ("CapHeight", real(cap)),
            ("StemV", Object::Integer(80)),
            ("FontFile2", Object::Ref(e.file)),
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
        let cid = Dict::of(vec![
            ("Type", name("Font")),
            ("Subtype", name("CIDFontType2")),
            ("BaseFont", name(&base)),
            ("CIDSystemInfo", Object::Dict(sys)),
            ("FontDescriptor", Object::Ref(e.descriptor)),
            ("DW", Object::Integer(1000)),
            ("W", Object::Array(w)),
            ("CIDToGIDMap", name("Identity")),
        ]);
        let t0 = Dict::of(vec![
            ("Type", name("Font")),
            ("Subtype", name("Type0")),
            ("BaseFont", name(&base)),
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

        self.set(e.file, file);
        self.set(e.descriptor, Object::Dict(desc));
        self.set(e.cid, Object::Dict(cid));
        self.set(e.to_unicode, tu);
        self.set(e.type0, Object::Dict(t0));
        Ok(())
    }

    /// `text` shaped in `font`: one glyph per character, paragraphs split
    /// at line breaks.
    pub(crate) fn shape(&self, font: &DrawFont, text: &str) -> Result<Shaped> {
        let (paras, font, ascent, descent, embedded) = match font {
            DrawFont::Standard(n) => {
                let f = standard(n)?;
                let paras = paragraphs(text, &|ch| {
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
                });
                let d = Dict::of(vec![
                    ("Type", name("Font")),
                    ("Subtype", name("Type1")),
                    ("BaseFont", name(f.name)),
                    ("Encoding", name("WinAnsiEncoding")),
                ]);
                (
                    paras,
                    Object::Dict(d),
                    f64::from(f.ascent),
                    f64::from(f.descent),
                    None,
                )
            }
            DrawFont::Embedded(id) => {
                let e = self
                    .fonts
                    .get(usize::try_from(id.0).unwrap_or(usize::MAX))
                    .ok_or_else(|| bad("unknown font"))?;
                if !matches!(self.get(e.type0), Ok(Object::Dict(_))) {
                    return Err(bad("the font's objects are gone from this document"));
                }
                let font = Font::parse_member(&e.data, e.index).ok_or_else(|| {
                    Error::new(ErrorKind::Internal, "embedded font no longer parses")
                })?;
                let upm = font.units_per_em();
                let paras = paragraphs(text, &|ch| {
                    let g = glyph_for(&font, ch);
                    let gid = g.unwrap_or(0);
                    Glyph {
                        ch: if g.is_some() { ch } else { '\u{FFFD}' },
                        code: gid,
                        adv: advance(&font, gid) * 1000.0 / upm,
                    }
                });
                let hhea = font.table(b"hhea").unwrap_or(&[]);
                let asc = f64::from(i16_at(hhea, 4).unwrap_or(800)) * 1000.0 / upm;
                let desc = f64::from(i16_at(hhea, 6).unwrap_or(-200)) * 1000.0 / upm;
                (paras, Object::Ref(e.type0), asc, desc, Some(id.0))
            }
        };
        Ok(Shaped {
            paras,
            font,
            ascent,
            descent,
            embedded,
        })
    }

    /// The bytes that show `glyphs` in the shaped font: WinAnsi codes, or
    /// CIDs of embedded font `embedded` (new glyphs get the next CIDs).
    pub(crate) fn encode(&mut self, embedded: Option<u32>, glyphs: &[Glyph]) -> Result<Vec<u8>> {
        let mut font = embedded.and_then(|id| self.fonts.get_mut(usize::try_from(id).ok()?));
        let mut bytes = Vec::with_capacity(glyphs.len().saturating_mul(2));
        for x in glyphs {
            match font.as_deref_mut() {
                Some(e) => {
                    let cid = e.cid(x.code)?;
                    if let Some(t) = e.text.get_mut(usize::from(cid))
                        && cid != 0
                        && *t == '\0'
                    {
                        *t = x.ch;
                    }
                    bytes.extend_from_slice(&cid.to_be_bytes());
                }
                None => bytes.push(x.code as u8),
            }
        }
        Ok(bytes)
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

        let Shaped {
            paras,
            font: font_obj,
            ascent,
            descent,
            embedded,
        } = self.shape(&opts.font, text)?;

        // Lay out and keep the lines that fit.
        let s = opts.size / 1000.0;
        let (w, h) = (rect.x1 - rect.x0, rect.y1 - rect.y0);
        let lead = opts.size * opts.line_height;
        let first = h - ascent * s;
        let mut lines: Vec<(f64, f64, &[Glyph])> = Vec::new();
        let mut fits = true;
        'outer: for p in &paras {
            for (a, b) in break_lines(p, w / s) {
                let y = first - lead * lines.len() as f64;
                if y + descent * s < -1e-6 {
                    fits = false;
                    break 'outer;
                }
                let g = p.get(a..b).unwrap_or(&[]);
                let lw: f64 = g.iter().map(|x| x.adv).sum::<f64>() * s;
                let x = match opts.align {
                    TextAlign::Left => 0.0,
                    TextAlign::Center => (w - lw) / 2.0,
                    TextAlign::Right => w - lw,
                };
                lines.push((x, y, g));
            }
        }
        let missing = lines
            .iter()
            .flat_map(|(_, _, g)| g.iter())
            .filter(|x| x.ch == '\u{FFFD}')
            .count();
        let layout = DrawTextLayout {
            lines: lines.len(),
            fits,
            missing,
        };
        if lines.iter().all(|(_, _, g)| g.is_empty()) {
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
        ops.push(Op::new(b"cm", ctm.iter().map(|v| real(*v)).collect()));
        ops.push(Op::new(b"BT", vec![]));
        ops.push(Op::new(b"Tf", vec![Object::Name(fname), real(opts.size)]));
        ops.push(Op::new(
            b"rg",
            opts.color.iter().map(|v| real(*v)).collect(),
        ));
        // Embedded fonts: CIDs for the glyphs drawn, new ones appended.
        for (x, y, g) in &lines {
            if g.is_empty() {
                continue;
            }
            let bytes = self.encode(embedded, g)?;
            ops.push(Op::new(
                b"Tm",
                vec![
                    real(1.0),
                    real(0.0),
                    real(0.0),
                    real(1.0),
                    real(*x),
                    real(*y),
                ],
            ));
            ops.push(Op::new(
                b"Tj",
                vec![Object::String(PdfString { bytes, hex: true })],
            ));
        }
        ops.push(Op::new(b"ET", vec![]));
        ops.push(Op::new(b"Q", vec![]));

        if let Some(id) = embedded {
            self.write_font(id)?;
        }
        self.append_page_ops(page, ops, res, balanced)?;
        self.keep_page_tree(tree, index);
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
        let mut m = vec!['\0'; 10];
        m[3] = 'A';
        m[9] = '😀';
        let s = String::from_utf8(to_unicode(&m)).unwrap();
        assert!(s.contains("2 beginbfchar\n<0003> <0041>\n<0009> <D83DDE00>\n"));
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
