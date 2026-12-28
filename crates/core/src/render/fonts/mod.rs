//! Fonts for drawing (#115): embedded TrueType, CFF (bare or OpenType) and
//! Type 1 programs, code → glyph mapping, and an outline cache per font.
//!
//! A font whose program is missing (not embedded) or unreadable draws
//! with a registered substitute ([`substitute`], #116), or not at all when
//! none is registered. Type 3 glyphs are content streams, run by the
//! interpreter.

pub(crate) mod cff;
mod substitute;
mod truetype;
mod type1;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub use substitute::{FontSet, FontSlot};

use crate::codecs::Codecs;
use crate::document::Document;
use crate::error::{Warning, WarningCode};
use crate::font::{Font, FontKind};
use crate::object::{Dict, Object};
use crate::render::path::Path;

/// Outlines kept per font before the cache is cleared.
const MAX_CACHED: usize = 4096;
/// Outline segments the cache may hold before it is emptied: a hostile
/// font's glyphs have tens of thousands each.
const MAX_CACHED_SEGS: usize = 1 << 20;

#[derive(Debug, Clone)]
enum Program {
    TrueType(truetype::TrueType),
    Cff(cff::Cff),
    Type1(type1::Type1),
    None,
}

/// How codes find glyphs.
#[derive(Debug, Clone)]
enum Map {
    /// Simple font: code → glyph name (Type 1, CFF) and, for TrueType,
    /// code → glyph index worked out at load.
    Simple {
        names: Vec<Option<String>>,
        gids: Vec<Option<u16>>,
    },
    /// CIDFontType2: CID → GID (`/CIDToGIDMap`); `None` is Identity.
    Cid { to_gid: Option<Vec<u16>> },
}

/// A Type 3 font's glyph procedures.
#[derive(Debug, Clone)]
pub(crate) struct Type3 {
    pub char_procs: Dict,
    pub resources: Option<Dict>,
    pub names: Vec<Option<String>>,
}

/// Whitespace or a control: nothing to see.
#[inline(never)]
fn blank(c: char) -> bool {
    c.is_whitespace() || c.is_control()
}

/// A font ready to draw.
#[derive(Debug)]
pub(crate) struct RenderFont {
    pub geom: Font,
    pub type3: Option<Type3>,
    program: Program,
    map: Map,
    /// Substitute faces, best first, when the program is missing (#116).
    sub: substitute::Chain,
    /// The substitute is found by code, not by glyph name.
    sub_by_code: bool,
    /// The slot a font without a program asks for; `None` for embedded and
    /// Type 3 fonts.
    want: Option<FontSlot>,
    cache: RefCell<super::FastMap<u32, Option<Rc<Path>>>>,
    /// Segments of the outlines in `cache`.
    cached_segs: Cell<usize>,
    /// The document has been told that this font's text isn't drawn.
    warned: Cell<bool>,
}

fn dict_of<'a>(doc: &'a Document, o: Option<&'a Object>) -> Option<&'a Dict> {
    match doc.resolve(o?).ok()? {
        Object::Dict(d) => Some(d),
        Object::Stream(s) => Some(&s.dict),
        _ => None,
    }
}

/// Strip PFB segment headers (`0x80 type len32le`).
fn unpfb(data: &[u8]) -> Vec<u8> {
    if data.first() != Some(&0x80) {
        return data.to_vec();
    }
    let mut out = Vec::with_capacity(data.len());
    let mut i = 0usize;
    while let (Some(0x80), Some(&kind)) = (data.get(i), data.get(i.saturating_add(1))) {
        if kind == 3 {
            break;
        }
        let len = data
            .get(i.saturating_add(2)..i.saturating_add(6))
            .map_or(0, |b| {
                b.iter()
                    .rev()
                    .fold(0usize, |a, x| (a << 8) | usize::from(*x))
            });
        let start = i.saturating_add(6);
        let end = start.saturating_add(len).min(data.len());
        out.extend_from_slice(data.get(start..end).unwrap_or_default());
        i = end;
    }
    out
}

/// Read the embedded program from a font descriptor, by its content
/// rather than its key (fonts are often filed under the wrong one). The
/// data returned is the file's, also when the outlines come from `codecs`
/// running its instructions (D303).
fn program(doc: &Document, desc: &Dict, codecs: &Codecs) -> (Program, Option<Vec<u8>>) {
    let stream = [b"FontFile2".as_slice(), b"FontFile3", b"FontFile"]
        .iter()
        .find_map(|k| match desc.get(k).map(|o| doc.resolve(o)) {
            Some(Ok(Object::Stream(s))) => Some(s),
            _ => None,
        });
    let Some(s) = stream else {
        return (Program::None, None);
    };
    let Ok(data) = doc.decoded(s) else {
        return (Program::None, None);
    };
    let _ = doc.spend((data.len() as u64).saturating_mul(4));
    let data = unpfb(&data);
    let head = data.get(..4).unwrap_or_default();
    let prog = if head == [0, 1, 0, 0] || head == b"true" {
        crate::ttf::Font::parse_lenient(&data)
            .map(|f| {
                let placed = f
                    .table(b"fpgm")
                    .and_then(|_| codecs.font_instructions(&data));
                Program::TrueType(truetype::TrueType::new(&f).with_placed(placed))
            })
            .unwrap_or(Program::None)
    } else if head == b"OTTO" || head.first() == Some(&1) {
        cff::Cff::parse(&data).map_or(Program::None, Program::Cff)
    } else {
        type1::Type1::parse(&data).map_or(Program::None, Program::Type1)
    };
    (prog, Some(data))
}

/// Code → glyph name for a simple font (§9.6.6): `/Encoding` (a name, or
/// a dictionary with `/BaseEncoding` and `/Differences`) over the font's
/// built-in encoding. Symbol and ZapfDingbats have none of a named
/// encoding's Latin glyphs, so unembedded they ignore its name (D267).
fn simple_names(
    doc: &Document,
    font: &Dict,
    desc: Option<&Dict>,
    truetype: bool,
    embedded: bool,
) -> Vec<Option<String>> {
    use crate::std14::{MAC_ROMAN, NONE, STANDARD, WIN_ANSI, glyph_names};
    let table = |t: &[u16; 256]| -> Vec<Option<String>> {
        t.iter()
            .map(|g| {
                (*g != NONE)
                    .then(|| glyph_names().get(usize::from(*g)).map(|s| (*s).to_owned()))
                    .flatten()
            })
            .collect()
    };
    let base_font = font
        .get(b"BaseFont")
        .and_then(Object::as_name)
        .unwrap_or_default();
    let std14 = crate::font::std14_builtin(base_font);
    let own = !embedded && std14.is_some();
    let named = |n: &[u8]| match n {
        _ if own => None,
        b"WinAnsiEncoding" => Some(table(&WIN_ANSI)),
        b"MacRomanEncoding" => Some(table(&MAC_ROMAN)),
        b"StandardEncoding" => Some(table(&STANDARD)),
        _ => None,
    };
    let builtin = std14
        .map(|v| {
            v.into_iter()
                .map(|n| n.map(str::to_owned))
                .collect::<Vec<_>>()
        })
        .or_else(|| desc.and_then(|d| crate::fontprog::builtin(doc, d)));
    let default = || {
        builtin.clone().unwrap_or_else(|| {
            if truetype {
                table(&WIN_ANSI)
            } else {
                table(&STANDARD)
            }
        })
    };
    let mut names = match font.get(b"Encoding").and_then(|o| doc.resolve(o).ok()) {
        Some(Object::Name(n)) => named(n.as_bytes()).unwrap_or_else(default),
        Some(Object::Dict(d)) => {
            let mut t = d
                .get(b"BaseEncoding")
                .and_then(Object::as_name)
                .and_then(named)
                .unwrap_or_else(default);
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
                                *slot = Some(String::from_utf8_lossy(n.as_bytes()).into_owned());
                            }
                            code = c.checked_add(1);
                        }
                    }
                    _ => {}
                }
            }
            t
        }
        _ => default(),
    };
    names.resize(256, None);
    names
}

/// Code → glyph for a simple TrueType font (§9.6.6.4, with the fallbacks
/// viewers use): the glyph name through the (3,1) cmap and `post`, then
/// the code through the (3,0) cmap (also at 0xF000–0xF2FF) and (1,0).
fn truetype_gids(data: &[u8], names: &[Option<String>], symbolic: bool) -> Vec<Option<u16>> {
    let Some(f) = crate::ttf::Font::parse_lenient(data) else {
        return vec![None; 256];
    };
    (0u32..256)
        .map(|code| {
            let by_name = || {
                let name = names.get(code as usize)?.as_deref()?;
                crate::glyphnames::to_unicode(name.as_bytes())
                    .and_then(|u| f.cmap_lookup(3, 1, u))
                    .or_else(|| f.post_glyph(name.as_bytes()))
            };
            let by_code = || {
                [code, 0xF000 | code, 0xF100 | code, 0xF200 | code]
                    .iter()
                    .find_map(|c| f.cmap_lookup(3, 0, *c))
                    .or_else(|| f.cmap_lookup(1, 0, code))
                    .or_else(|| f.cmap_lookup(3, 1, code))
            };
            let g = if symbolic {
                by_code().or_else(by_name)
            } else {
                by_name().or_else(by_code)
            };
            g.filter(|g| *g != 0)
        })
        .collect()
}

impl RenderFont {
    pub(crate) fn load(
        doc: &Document,
        dict: &Dict,
        fonts: &FontSet,
        codecs: &Codecs,
    ) -> RenderFont {
        // Reading a font's tables; the program's size counts below. A load
        // over the limit goes on: the next `spend` fails.
        let _ = doc.spend(20_000);
        let geom = Font::load(doc, dict);
        let mut f = RenderFont {
            geom,
            type3: None,
            program: Program::None,
            map: Map::Cid { to_gid: None },
            sub: substitute::Chain::default(),
            sub_by_code: false,
            want: None,
            cache: RefCell::new(super::FastMap::default()),
            cached_segs: Cell::new(0),
            warned: Cell::new(false),
        };
        let base = dict
            .get(b"BaseFont")
            .and_then(Object::as_name)
            .unwrap_or_default();
        match f.geom.kind {
            FontKind::Type3 => {
                let names = simple_names(doc, dict, None, false, true);
                f.type3 = Some(Type3 {
                    char_procs: dict_of(doc, dict.get(b"CharProcs"))
                        .cloned()
                        .unwrap_or_default(),
                    resources: dict_of(doc, dict.get(b"Resources")).cloned(),
                    names,
                });
            }
            FontKind::Simple => {
                let desc = dict_of(doc, dict.get(b"FontDescriptor"));
                let (program, data) =
                    desc.map_or((Program::None, None), |d| program(doc, d, codecs));
                // A TrueType font that isn't embedded still defaults to
                // WinAnsi, as viewers do.
                let truetype = match program {
                    Program::None => {
                        dict.get(b"Subtype").and_then(Object::as_name) == Some(b"TrueType")
                    }
                    _ => matches!(program, Program::TrueType(_)),
                };
                let embedded = !matches!(program, Program::None);
                let names = simple_names(doc, dict, desc, truetype, embedded);
                if matches!(program, Program::None) {
                    let w = substitute::wanted(doc, base, desc, None);
                    f.substitutes(fonts, w);
                    // A symbolic font that isn't Symbol or ZapfDingbats and
                    // names no glyphs is drawn by code.
                    f.sub_by_code = !w.symbolic
                        && desc
                            .and_then(|d| d.get(b"Flags"))
                            .and_then(|o| doc.resolve(o).ok())
                            .and_then(Object::as_integer)
                            .is_some_and(|fl| fl & 4 != 0)
                        && dict.get(b"Encoding").is_none();
                }
                let gids = match (&program, &data) {
                    (Program::TrueType(_), Some(data)) => {
                        let flags = desc
                            .and_then(|d| d.get(b"Flags"))
                            .and_then(|o| doc.resolve(o).ok())
                            .and_then(Object::as_integer)
                            .unwrap_or(0);
                        let symbolic = flags & 4 != 0;
                        // A symbolic font with `/Differences` still names
                        // its glyphs.
                        truetype_gids(data, &names, symbolic && !has_differences(doc, dict))
                    }
                    _ => Vec::new(),
                };
                f.program = program;
                f.map = Map::Simple { names, gids };
            }
            FontKind::Composite => {
                let desc_font = match dict.get(b"DescendantFonts").map(|o| doc.resolve(o)) {
                    Some(Ok(Object::Array(a))) => a.first().and_then(|o| dict_of(doc, Some(o))),
                    _ => None,
                };
                let desc = desc_font.and_then(|d| dict_of(doc, d.get(b"FontDescriptor")));
                f.program = desc.map_or(Program::None, |d| program(doc, d, codecs).0);
                if matches!(f.program, Program::None) {
                    let ordering = desc_font
                        .and_then(|d| dict_of(doc, d.get(b"CIDSystemInfo")))
                        .and_then(|i| i.get(b"Ordering"))
                        .and_then(|o| doc.resolve(o).ok())
                        .and_then(|o| match o {
                            Object::String(s) => Some(s.bytes.clone()),
                            Object::Name(n) => Some(n.as_bytes().to_vec()),
                            _ => None,
                        });
                    let w = substitute::wanted(doc, base, desc, ordering.as_deref());
                    f.substitutes(fonts, w);
                }
                let to_gid = match desc_font
                    .and_then(|d| d.get(b"CIDToGIDMap"))
                    .map(|o| doc.resolve(o))
                {
                    Some(Ok(Object::Stream(s))) => doc.decoded(s).ok().map(|b| {
                        b.chunks(2)
                            .map(|p| {
                                u16::from_be_bytes([
                                    p.first().copied().unwrap_or(0),
                                    p.get(1).copied().unwrap_or(0),
                                ])
                            })
                            .collect()
                    }),
                    _ => None,
                };
                f.map = Map::Cid { to_gid };
            }
        }
        f
    }

    /// The substitutes for a font without a program that asks for `w`.
    fn substitutes(&mut self, fonts: &FontSet, w: substitute::Wanted) {
        self.sub = substitute::chain(fonts, w);
        self.want = Some(w.slot);
    }

    /// The outline for a code, in 1000-unit glyph space; `None` draws
    /// nothing. `width` is the code's advance from the PDF, which a
    /// substitute glyph is stretched to. `doc` is told, the first time, of a
    /// font the code lacked ([`Document::take_missing_glyphs`]).
    pub(crate) fn outline(
        &self,
        doc: &Document,
        code: u32,
        len: usize,
        width: f64,
    ) -> Option<Rc<Path>> {
        if let Some(hit) = self.cache.borrow().get(&code) {
            return hit.clone();
        }
        // A failed glyph costs what it took too.
        let mut cost = 500;
        let out = match self.want {
            Some(slot) => self.substitute(doc, slot, code, width, &mut cost),
            None => self.lookup(code, len, &mut cost),
        }
        .map(Rc::new);
        let segs = out.as_ref().map_or(0, |p| p.segs.len());
        // The caller's next `spend` fails when this one does.
        let _ = doc.spend(cost.saturating_add((segs as u64).saturating_mul(20)));
        let mut cache = self.cache.borrow_mut();
        let held = self.cached_segs.get().saturating_add(segs);
        if cache.len() >= MAX_CACHED || held > MAX_CACHED_SEGS {
            cache.clear();
            self.cached_segs.set(segs);
        } else {
            self.cached_segs.set(held);
        }
        cache.insert(code, out.clone());
        out
    }

    /// Visible text has no [`outline`](Self::outline) for `code` (not a
    /// Type 3 font): warn, once, if that is for want of a font (D66, D268).
    /// Blanks don't count, and neither does a glyph an embedded program
    /// lacks.
    #[cold]
    #[inline(never)]
    pub(crate) fn missing_glyph(&self, doc: &Document, code: u32, len: usize) {
        if self.warned.get() || !matches!(self.program, Program::None) {
            return;
        }
        let blank = match self.geom.unicode_len(code, len) {
            Some(text) => text.chars().all(blank),
            None => code <= 0x20,
        };
        if blank {
            return;
        }
        self.warned.set(true);
        let name = match &*self.geom.name {
            "" => "(unnamed)",
            name => name,
        };
        let msg = format!(
            "text in font {name} isn't drawn: the PDF has no usable copy of the font, \
             and no registered font has the characters"
        );
        doc.notice_once(Warning::about(WarningCode::MissingFont, None, msg));
    }

    /// A glyph from the substitute chain, found by the Unicode value of
    /// the code's glyph name, else its `/ToUnicode` text, else (a symbolic
    /// font drawn by code) the code itself. When nothing has it, or a
    /// fallback stands in for `slot`, `doc` is told.
    fn substitute(
        &self,
        doc: &Document,
        slot: FontSlot,
        code: u32,
        width: f64,
        cost: &mut u64,
    ) -> Option<Path> {
        let name = match &self.map {
            Map::Simple { names, .. } => names
                .get(usize::try_from(code).ok()?)
                .and_then(Option::as_deref),
            Map::Cid { .. } => None,
        };
        let single = |s: String| {
            let mut c = s.chars();
            match (c.next(), c.next()) {
                (Some(ch), None) => Some(u32::from(ch)),
                _ => None,
            }
        };
        let by_name = || {
            let n = name?;
            crate::glyphnames::to_unicode(n.as_bytes())
                .or_else(|| crate::unicode::name_to_text(n.as_bytes()).and_then(single))
        };
        let u = if self.sub_by_code {
            Some(code)
        } else {
            by_name()
                .or_else(|| self.geom.unicode(code).and_then(single))
                .or_else(|| matches!(self.map, Map::Simple { .. }).then_some(code))
        }?;
        let found = substitute::find(&self.sub, u, cost);
        // A stand-in asks for `slot`'s own face, but what a CJK face drew, a
        // Latin or symbol one can't better. Characters that show nothing
        // don't count, nor U+FFFD and noncharacters, which name none.
        if (found.is_none() || !self.sub.held && (u < 0x2E80 || slot >= FontSlot::CjkJapanese))
            && !char::from_u32(u).is_some_and(|c| {
                blank(c)
                    || matches!(
                        c,
                        '\u{200B}'..='\u{200F}' | '\u{2060}' | '\u{FEFF}' | '\u{FFFD}'
                    )
            })
            && u & 0xFFFE != 0xFFFE
        {
            doc.want_glyph((slot as u32) << 16 | (u >> 6));
        }
        let (path, advance) = found?;
        // Stretch to the PDF's width (horizontal text with known widths).
        match advance {
            Some(a) if a > 0.0 && width > 0.0 && !self.geom.vertical => {
                let sx = width / a;
                if (sx - 1.0).abs() > 1e-3 && sx.is_finite() {
                    return Some(path.transform(&[sx, 0.0, 0.0, 1.0, 0.0, 0.0]));
                }
                Some(path)
            }
            _ => Some(path),
        }
    }

    fn lookup(&self, code: u32, len: usize, cost: &mut u64) -> Option<Path> {
        match (&self.map, &self.program) {
            (Map::Simple { names, gids }, prog) => {
                let name = names
                    .get(usize::try_from(code).ok()?)
                    .and_then(Option::as_deref);
                match prog {
                    Program::TrueType(t) => {
                        t.outline(gids.get(code as usize).copied().flatten()?, cost)
                    }
                    Program::Type1(t) => t.outline(name?, cost),
                    Program::Cff(c) => {
                        let gid = name.and_then(|n| c.gid_for_name(n)).or_else(|| {
                            // A CID-keyed or unnamed program used as a
                            // simple font: the code is the glyph.
                            (!c.has_charset() || c.cid_keyed)
                                .then(|| c.gid_for_cid(code))
                                .flatten()
                        })?;
                        c.outline(gid, cost)
                    }
                    Program::None => None,
                }
            }
            (Map::Cid { to_gid }, prog) => {
                let cid = self.geom.cid(code, len);
                match prog {
                    Program::TrueType(t) => {
                        let gid = match to_gid {
                            Some(m) => *m.get(usize::try_from(cid).ok()?)?,
                            None => u16::try_from(cid).ok()?,
                        };
                        t.outline(gid, cost)
                    }
                    Program::Cff(c) => {
                        // A CIDFontType2 can hold CFF outlines (OpenType in
                        // `/FontFile2`, as TCPDF writes); its `/CIDToGIDMap`
                        // gives the glyph index, as for TrueType outlines.
                        let gid = match to_gid {
                            Some(m) => *m.get(usize::try_from(cid).ok()?)?,
                            None => c.gid_for_cid(cid)?,
                        };
                        c.outline(gid, cost)
                    }
                    Program::Type1(_) | Program::None => None,
                }
            }
        }
    }
}

fn has_differences(doc: &Document, font: &Dict) -> bool {
    matches!(
        font.get(b"Encoding").and_then(|o| doc.resolve(o).ok()),
        Some(Object::Dict(d)) if d.get(b"Differences").is_some()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::OpenOptions;
    use crate::object::{Name, Stream, StreamData};

    /// `.notdef` and `H` (a box), from the substitute tests.
    const BOX_CFF: &[u8] = include_bytes!("testdata/box.cff");

    fn stream(d: &mut Document, bytes: Vec<u8>) -> Object {
        let id = d
            .add(Object::Stream(Box::new(Stream {
                dict: Dict::new(),
                data: StreamData::Owned {
                    bytes,
                    encoded: false,
                },
            })))
            .unwrap();
        Object::Ref(id)
    }

    fn dict(pairs: Vec<(&str, Object)>) -> Dict {
        let mut d = Dict::new();
        for (k, v) in pairs {
            d.insert(Name::from(k), v);
        }
        d
    }

    /// A stand-in asks for the wanted slot, except for a CJK character a
    /// Latin font was asked for: that slot wouldn't have it.
    #[test]
    fn a_fallback_asks_for_the_wanted_slot_unless_it_drew_cjk() {
        let d = Document::empty(OpenOptions::default());
        let mut fonts = FontSet::new();
        for (slot, glyph) in [(FontSlot::CjkJapanese, "uni3042"), (FontSlot::Serif, "H")] {
            fonts.add(slot, &type1::box_font(glyph)).unwrap();
        }
        let differences = Object::Array(vec![
            Object::Integer(65),
            Object::Name(Name::from("uni3042")),
            Object::Name(Name::from("H")),
        ]);
        let font = dict(vec![
            ("Type", Object::Name(Name::from("Font"))),
            ("Subtype", Object::Name(Name::from("Type1"))),
            ("BaseFont", Object::Name(Name::from("Helvetica"))),
            (
                "Encoding",
                Object::Dict(dict(vec![("Differences", differences)])),
            ),
        ]);
        let f = RenderFont::load(&d, &font, &fonts, &Codecs::default());
        assert!(f.outline(&d, 65, 1, 0.0).is_some());
        assert!(d.take_missing_glyphs().is_empty());
        assert!(f.outline(&d, 66, 1, 0.0).is_some());
        assert_eq!(d.take_missing_glyphs(), [1]); // sans, U+0040–007F
    }

    #[test]
    fn cff_outlines_in_cidfonttype2_follow_cid_to_gid_map() {
        let mut d = Document::empty(OpenOptions::default());
        let program = stream(&mut d, BOX_CFF.to_vec());
        // CID 0x41 → glyph 1 (`H`); every other CID → 0.
        let mut map = vec![0u8; 2 * 0x42];
        map[2 * 0x41 + 1] = 1;
        let map = stream(&mut d, map);
        let desc = dict(vec![
            ("Type", Object::Name(Name::from("FontDescriptor"))),
            ("FontFile2", program),
        ]);
        let cidfont = dict(vec![
            ("Type", Object::Name(Name::from("Font"))),
            ("Subtype", Object::Name(Name::from("CIDFontType2"))),
            ("FontDescriptor", Object::Dict(desc)),
            ("CIDToGIDMap", map),
        ]);
        let font = dict(vec![
            ("Type", Object::Name(Name::from("Font"))),
            ("Subtype", Object::Name(Name::from("Type0"))),
            ("Encoding", Object::Name(Name::from("Identity-H"))),
            (
                "DescendantFonts",
                Object::Array(vec![Object::Dict(cidfont)]),
            ),
        ]);
        let f = RenderFont::load(&d, &font, &FontSet::new(), &Codecs::default());
        assert!(matches!(f.program, Program::Cff(_)));
        let h = f
            .outline(&d, 0x41, 2, 600.0)
            .expect("CID 0x41 draws glyph 1");
        assert_eq!(h.flatten(0.1)[0].points[0], (100.0, 0.0));
    }
}
