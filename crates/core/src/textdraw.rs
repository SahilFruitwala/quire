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

use crate::content::{Op, Rect, closers, parse, write};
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

/// Whether content `ops` leaves the graphics state as it found it: all
/// that changes it is inside `q … Q`, and nothing is left open. False for
/// no content.
fn leaves_initial_state(ops: &[Op]) -> bool {
    let mut depth = 0_usize;
    for op in ops {
        match op.operator() {
            b"q" => depth = depth.saturating_add(1),
            b"Q" => match depth.checked_sub(1) {
                Some(d) => depth = d,
                None => return false,
            },
            b"BMC" | b"BDC" | b"EMC" | b"MP" | b"DP" => {}
            _ if depth == 0 => return false,
            _ => {}
        }
    }
    !ops.is_empty() && closers(ops).is_empty()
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
    pub(crate) fn append_page_ops(
        &mut self,
        page: &crate::pagetree::Page,
        ops: Vec<Op>,
        res: Dict,
    ) -> Result<()> {
        // A `Q` added after the content reads back as itself only when the
        // content ends cleanly.
        let mut content = self.page_content(page)?;
        let len = content.len();
        content.extend_from_slice(b"\nQ");
        let mut old = parse(&content);
        let clean = old
            .pop_if(|op| op.operator() == b"Q" && op.operands().is_empty())
            .is_some();
        let kept = if clean {
            self.content_streams(&page.dict)?
        } else {
            content.truncate(len);
            old = parse(&content);
            Vec::new()
        };
        // A direct stream (only `set` can make one) can't go in the array.
        let keep = !kept.is_empty() && kept.iter().all(|c| c.as_ref_id().is_some());
        let wrap = !(keep && leaves_initial_state(&old));
        let mut tail = Vec::new();
        if wrap {
            tail = closers(&old);
            tail.push(Op::new(b"Q", vec![]));
        }
        tail.extend(ops);
        if keep {
            self.add_page_content(page.id, kept, wrap, &tail)?;
        } else {
            let mut all = vec![Op::new(b"q", vec![])];
            all.extend(old);
            all.extend(tail);
            self.set_page_ops(page.id, &all)?;
        }
        crate::redact::set_resources(self, page.id, res)
    }

    /// Give page `page` a `/Contents` array of its own: the streams `kept`
    /// and then `ops`, with a new `q` stream before them when `wrap`.
    fn add_page_content(
        &mut self,
        page: ObjId,
        mut kept: Vec<Object>,
        wrap: bool,
        ops: &[Op],
    ) -> Result<()> {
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
        dict.insert(Name::from("Contents"), Object::Array(kept));
        self.set(page, Object::Dict(dict));
        Ok(())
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
        let pages = self.pages()?;
        let page = pages
            .get(index)
            .ok_or_else(|| bad("page index out of range"))?;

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
        self.append_page_ops(page, ops, res)?;
        Ok(layout)
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::unwrap_used)]
mod tests {
    use super::*;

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
}
