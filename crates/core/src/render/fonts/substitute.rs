//! Substitute fonts for fonts that aren't embedded (#116, D66).
//!
//! Quire bundles no fonts (D6's size budget). The caller registers
//! substitutes in a [`FontSet`], one or more per [`FontSlot`]: sans, serif
//! and mono in four styles, symbols, dingbats, and one per CJK
//! collection. A font without an embedded program gets a chain of
//! registered faces: the slot its name and descriptor ask for first, then
//! more general ones. A glyph is found by its Unicode value (from the
//! encoding's glyph name, else `/ToUnicode`) in the first face whose `cmap`
//! has it, and is stretched to the width the PDF gives it, so text keeps its
//! layout whatever face draws it.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
#[cfg(feature = "bundled-fonts")]
use std::sync::OnceLock;

use super::{cff, truetype, type1};
use crate::document::Document;
use crate::error::{Error, ErrorKind, Result};
use crate::object::{Dict, Object};
use crate::render::path::Path;

/// The role a substitute font fills.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum FontSlot {
    /// Helvetica, Arial and other sans-serif faces.
    Sans,
    SansBold,
    SansItalic,
    SansBoldItalic,
    /// Times and other serif faces.
    Serif,
    SerifBold,
    SerifItalic,
    SerifBoldItalic,
    /// Courier and other fixed-pitch faces.
    Mono,
    MonoBold,
    MonoItalic,
    MonoBoldItalic,
    /// Symbol: Greek and mathematical signs, found by Unicode.
    Symbol,
    /// ZapfDingbats, found by Unicode (the Dingbats block).
    Dingbats,
    /// Adobe-Japan1.
    CjkJapanese,
    /// Adobe-Korea1.
    CjkKorean,
    /// Adobe-GB1 (Simplified Chinese).
    CjkSimplified,
    /// Adobe-CNS1 (Traditional Chinese).
    CjkTraditional,
}

const SLOTS: [(FontSlot, &str); 18] = [
    (FontSlot::Sans, "sans"),
    (FontSlot::SansBold, "sans-bold"),
    (FontSlot::SansItalic, "sans-italic"),
    (FontSlot::SansBoldItalic, "sans-bolditalic"),
    (FontSlot::Serif, "serif"),
    (FontSlot::SerifBold, "serif-bold"),
    (FontSlot::SerifItalic, "serif-italic"),
    (FontSlot::SerifBoldItalic, "serif-bolditalic"),
    (FontSlot::Mono, "mono"),
    (FontSlot::MonoBold, "mono-bold"),
    (FontSlot::MonoItalic, "mono-italic"),
    (FontSlot::MonoBoldItalic, "mono-bolditalic"),
    (FontSlot::Symbol, "symbol"),
    (FontSlot::Dingbats, "dingbats"),
    (FontSlot::CjkJapanese, "cjk-japanese"),
    (FontSlot::CjkKorean, "cjk-korean"),
    (FontSlot::CjkSimplified, "cjk-simplified"),
    (FontSlot::CjkTraditional, "cjk-traditional"),
];

const CJK: [FontSlot; 4] = [
    FontSlot::CjkJapanese,
    FontSlot::CjkSimplified,
    FontSlot::CjkTraditional,
    FontSlot::CjkKorean,
];

impl FontSlot {
    /// The slot's name: `sans`, `serif-bold`, `mono-bolditalic`,
    /// `symbol`, `dingbats`, `cjk-japanese` and so on.
    pub fn name(self) -> &'static str {
        SLOTS
            .iter()
            .find(|(s, _)| *s == self)
            .map_or("", |(_, n)| n)
    }

    /// The slot [`FontSlot::name`] gives `name`.
    pub fn from_name(name: &str) -> Option<FontSlot> {
        SLOTS.iter().find(|(_, n)| *n == name).map(|(s, _)| *s)
    }

    /// Every slot, in order.
    pub fn all() -> impl Iterator<Item = FontSlot> {
        SLOTS.iter().map(|(s, _)| *s)
    }

    fn styled(family: Family, bold: bool, italic: bool) -> FontSlot {
        use FontSlot as S;
        match (family, bold, italic) {
            (Family::Sans, false, false) => S::Sans,
            (Family::Sans, true, false) => S::SansBold,
            (Family::Sans, false, true) => S::SansItalic,
            (Family::Sans, true, true) => S::SansBoldItalic,
            (Family::Serif, false, false) => S::Serif,
            (Family::Serif, true, false) => S::SerifBold,
            (Family::Serif, false, true) => S::SerifItalic,
            (Family::Serif, true, true) => S::SerifBoldItalic,
            (Family::Mono, false, false) => S::Mono,
            (Family::Mono, true, false) => S::MonoBold,
            (Family::Mono, false, true) => S::MonoItalic,
            (Family::Mono, true, true) => S::MonoBoldItalic,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Family {
    Sans,
    Serif,
    Mono,
}

#[derive(Debug)]
enum Outlines {
    TrueType(truetype::TrueType),
    Cff(Box<cff::Cff>),
    /// A Type 1 program, with Unicode → glyph name from its glyph names.
    Type1(Box<type1::Type1>, HashMap<u32, String>),
    /// A bare (name-keyed) CFF program, with Unicode → glyph from its
    /// glyph names.
    NamedCff(Box<cff::Cff>, HashMap<u32, u16>),
}

/// Unicode for a glyph name (AGL, `uniXXXX`, Zapf Dingbats names); `None`
/// for names of several characters.
fn name_unicode(n: &str) -> Option<u32> {
    crate::glyphnames::to_unicode(n.as_bytes()).or_else(|| {
        let s = crate::unicode::name_to_text(n.as_bytes())?;
        let mut c = s.chars();
        match (c.next(), c.next()) {
            (Some(ch), None) => Some(u32::from(ch)),
            _ => None,
        }
    })
}

/// Unicode → glyph for named glyphs. Names are visited in order, so a
/// value two names share always goes to the same one.
fn by_unicode<T: Clone>(mut named: Vec<(&str, T)>) -> HashMap<u32, T> {
    crate::sortkey::sort_by(&mut named, |a, b| a.0 < b.0);
    let mut out = HashMap::new();
    for (n, g) in named {
        if let Some(u) = name_unicode(n) {
            out.entry(u).or_insert(g);
        }
    }
    out
}

/// A registered substitute: its outlines, `cmap` and advance widths (the
/// last three are empty for Type 1, which has neither).
#[derive(Debug)]
pub(crate) struct Face {
    outlines: Outlines,
    cmap: Vec<u8>,
    hmtx: Vec<u8>,
    num_hmetrics: u16,
    /// Font units → 1000-unit glyph space.
    scale: f64,
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(
        b.get(at..at.checked_add(2)?)?.try_into().ok()?,
    ))
}

impl Face {
    /// An OpenType font, with TrueType (`glyf`) or CFF outlines, a bare
    /// CFF program, or a Type 1 font (`.pfb` or `.pfa`).
    fn parse(data: &[u8]) -> Option<Face> {
        let head = data.get(..4)?;
        let outlines = if head == [0, 1, 0, 0] || head == b"true" {
            Outlines::TrueType(truetype::TrueType::new(&crate::ttf::Font::parse_lenient(
                data,
            )?))
        } else if head == b"OTTO" {
            Outlines::Cff(Box::new(cff::Cff::parse(data)?))
        } else if head.first() == Some(&0x80) || head.starts_with(b"%!") {
            return Self::parse_type1(&super::unpfb(data));
        } else if head.first() == Some(&1) {
            let c = cff::Cff::parse(data)?;
            let map = by_unicode(c.glyph_names().collect());
            return (!map.is_empty()).then(|| Face::bare(Outlines::NamedCff(Box::new(c), map)));
        } else {
            return None;
        };
        let table = |t: &[u8; 4]| cff::sfnt_table(data, t);
        let cmap = table(b"cmap")?.to_vec();
        let upem = match table(b"head").and_then(|h| u16_at(h, 18)) {
            Some(u) if (16..=16384).contains(&u) => f64::from(u),
            _ => 1000.0,
        };
        Some(Face {
            outlines,
            cmap,
            hmtx: table(b"hmtx").unwrap_or_default().to_vec(),
            num_hmetrics: table(b"hhea").and_then(|h| u16_at(h, 34)).unwrap_or(0),
            scale: 1000.0 / upem,
        })
    }

    fn parse_type1(data: &[u8]) -> Option<Face> {
        let t = type1::Type1::parse(data)?;
        let map = by_unicode(t.names().map(|n| (n, n.to_owned())).collect());
        (!map.is_empty()).then(|| Face::bare(Outlines::Type1(Box::new(t), map)))
    }

    /// A face found by glyph names, with no `cmap` or `hmtx`.
    fn bare(outlines: Outlines) -> Face {
        Face {
            outlines,
            cmap: Vec::new(),
            hmtx: Vec::new(),
            num_hmetrics: 0,
            scale: 1.0,
        }
    }

    /// The outline for a Unicode scalar value and its advance width, both
    /// in 1000-unit glyph space, if the face has the glyph.
    fn draw(&self, u: u32, cost: &mut u64) -> Option<(Path, Option<f64>)> {
        match &self.outlines {
            Outlines::Type1(t, map) => return t.outline_and_advance(map.get(&u)?, cost),
            Outlines::NamedCff(c, map) => return c.outline_and_advance(*map.get(&u)?, cost),
            _ => {}
        }
        let g = self.glyph(u)?;
        Some((self.outline(g, cost)?, self.advance(g)))
    }

    /// The glyph for a Unicode scalar value, if the face has one.
    fn glyph(&self, u: u32) -> Option<u16> {
        [(3, 10), (0, 4), (3, 1), (0, 3)]
            .iter()
            .find_map(|(p, e)| crate::ttf::cmap_lookup_in(&self.cmap, *p, *e, u))
            .or_else(|| {
                // Symbol-encoded faces put their glyphs at 0xF000 + code.
                (u < 0x100)
                    .then(|| crate::ttf::cmap_lookup_in(&self.cmap, 3, 0, 0xF000 | u))
                    .flatten()
            })
            .filter(|g| *g != 0)
    }

    /// Advance width of a glyph in 1000-unit glyph space.
    fn advance(&self, gid: u16) -> Option<f64> {
        let n = self.num_hmetrics;
        if n == 0 {
            return None;
        }
        let i = usize::from(gid.min(n.saturating_sub(1)));
        u16_at(&self.hmtx, i.checked_mul(4)?).map(|w| f64::from(w) * self.scale)
    }

    fn outline(&self, gid: u16, cost: &mut u64) -> Option<Path> {
        match &self.outlines {
            Outlines::TrueType(t) => t.outline(gid, cost),
            Outlines::Cff(c) => c.outline(gid, cost),
            Outlines::Type1(..) | Outlines::NamedCff(..) => None,
        }
    }
}

/// Fonts to draw text whose font isn't embedded (#116), by [`FontSlot`].
/// Cheap to clone; clones share the parsed fonts.
///
/// [`FontSet::default`] includes the bundled OFL-1.1 standard-14 substitute
/// fonts when the `bundled-fonts` feature is enabled (the default for native
/// builds; off in WASM). [`FontSet::new`] is always empty.
#[derive(Clone)]
pub struct FontSet {
    faces: Arc<HashMap<FontSlot, Vec<Arc<Face>>>>,
    /// Fall back to the bundled standard-14 fonts after any user-added faces.
    bundled: bool,
    /// Changes on every `add` (a `RenderCache` keeps fonts resolved with
    /// these substitutes, D74). 0 until a user face is added.
    stamp: u64,
}

impl Default for FontSet {
    fn default() -> FontSet {
        #[cfg(feature = "bundled-fonts")]
        {
            FontSet::bundled()
        }
        #[cfg(not(feature = "bundled-fonts"))]
        {
            FontSet::new()
        }
    }
}

#[cfg(feature = "bundled-fonts")]
mod bundled {
    use super::*;

    const BUNDLED_COUNT: usize = 14;
    static DATA: &[u8] = include_bytes!("../../std14_fonts.bin");
    static CACHE: [OnceLock<Vec<Arc<Face>>>; BUNDLED_COUNT] =
        [const { OnceLock::new() }; BUNDLED_COUNT];

    pub(super) fn slot_index(slot: FontSlot) -> Option<usize> {
        SLOTS
            .iter()
            .take(BUNDLED_COUNT)
            .position(|(s, _)| *s == slot)
    }

    pub(super) fn slots() -> impl Iterator<Item = FontSlot> {
        SLOTS.iter().take(BUNDLED_COUNT).map(|(s, _)| *s)
    }

    pub(super) fn faces(slot: FontSlot) -> &'static [Arc<Face>] {
        let Some(idx) = slot_index(slot) else {
            return &[];
        };
        let Some(cell) = CACHE.get(idx) else {
            return &[];
        };
        cell.get_or_init(|| load_slot(idx)).as_slice()
    }

    fn load_slot(target: usize) -> Vec<Arc<Face>> {
        let Some(magic) = DATA.get(..4) else {
            return Vec::new();
        };
        if magic != b"QFT1" {
            return Vec::new();
        }
        let Some(count) = u16_at(DATA, 4).map(usize::from) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for i in 0..count {
            let Some(off) = i.checked_mul(9).and_then(|n| n.checked_add(6)) else {
                break;
            };
            let Some(entry) = DATA.get(off..off.saturating_add(9)) else {
                break;
            };
            let Some(&slot_byte) = entry.first() else {
                break;
            };
            if usize::from(slot_byte) != target {
                continue;
            }
            let Ok(pos_bytes) = entry.get(1..5).unwrap_or_default().try_into() else {
                continue;
            };
            let Ok(len_bytes) = entry.get(5..9).unwrap_or_default().try_into() else {
                continue;
            };
            let pos = u32::from_be_bytes(pos_bytes) as usize;
            let len = u32::from_be_bytes(len_bytes) as usize;
            let Some(end) = pos.checked_add(len) else {
                continue;
            };
            let Some(comp) = DATA.get(pos..end) else {
                continue;
            };
            let (raw, status) = crate::flate::inflate_capped(comp, 16 * 1024 * 1024);
            if matches!(status, crate::flate::End::Complete)
                && let Some(face) = Face::parse(&raw)
            {
                out.push(Arc::new(face));
            }
        }
        out
    }
}

impl FontSet {
    /// An empty font set, with no bundled fallbacks.
    pub fn new() -> FontSet {
        FontSet {
            faces: Arc::default(),
            bundled: false,
            stamp: 0,
        }
    }

    /// The bundled OFL-1.1 standard-14 substitute fonts (Liberation
    /// Sans/Serif/Mono, Courier Prime, and Noto Math/Symbols/Symbols 2),
    /// inflated lazily per slot on first use.
    #[cfg(feature = "bundled-fonts")]
    pub fn bundled() -> FontSet {
        FontSet {
            faces: Arc::default(),
            bundled: true,
            stamp: 0,
        }
    }

    /// Add a font to a slot: OpenType (`.ttf` or `.otf`; not a
    /// collection), or Type 1 (`.pfb` or `.pfa`) or bare CFF, whose glyphs
    /// are found by their names. A slot can hold several faces, tried in the order added, so
    /// a face missing a glyph can be backed by another.
    pub fn add(&mut self, slot: FontSlot, data: &[u8]) -> Result<()> {
        let face = Face::parse(data).ok_or_else(|| {
            Error::new(
                ErrorKind::InvalidArgument,
                "not a readable font (OpenType, Type 1 or CFF)".to_owned(),
            )
        })?;
        Arc::make_mut(&mut self.faces)
            .entry(slot)
            .or_default()
            .push(Arc::new(face));
        self.stamp = crate::document::next_stamp();
        Ok(())
    }

    /// The address of the shared fonts: sets that share them are one set.
    /// Every empty set is 0 and every unmodified bundled set is 1, so a
    /// caller making fresh `RenderOptions` for each render keeps its
    /// `RenderCache` (D179).
    pub(crate) fn identity(&self) -> usize {
        if self.faces.is_empty() {
            usize::from(self.bundled)
        } else {
            Arc::as_ptr(&self.faces) as usize
        }
    }

    /// See the `stamp` field.
    pub(crate) fn stamp(&self) -> u64 {
        self.stamp
    }

    /// Whether no font has been added and bundled fallbacks are off.
    pub fn is_empty(&self) -> bool {
        !self.bundled && self.faces.is_empty()
    }

    /// The slots holding at least one font, in order.
    pub fn slots(&self) -> Vec<FontSlot> {
        let mut v: Vec<FontSlot> = self.faces.keys().copied().collect();
        #[cfg(feature = "bundled-fonts")]
        if self.bundled {
            for s in bundled::slots() {
                if !v.contains(&s) {
                    v.push(s);
                }
            }
        }
        crate::sortkey::sort_by(&mut v, |a, b| a < b);
        v
    }

    fn get(&self, slot: FontSlot) -> &[Arc<Face>] {
        self.faces.get(&slot).map_or(&[], Vec::as_slice)
    }

    fn slot_count(&self, slot: FontSlot) -> usize {
        let user = self.get(slot).len();
        #[cfg(feature = "bundled-fonts")]
        if self.bundled && bundled::slot_index(slot).is_some() {
            return user.saturating_add(1);
        }
        user
    }
}

impl PartialEq for FontSet {
    /// Two sets are equal when they share the same fonts and bundled flag.
    fn eq(&self, other: &FontSet) -> bool {
        self.bundled == other.bundled
            && ((self.faces.is_empty() && other.faces.is_empty())
                || Arc::ptr_eq(&self.faces, &other.faces))
    }
}

impl fmt::Debug for FontSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map()
            .entries(
                self.slots()
                    .into_iter()
                    .map(|s| (s.name(), self.slot_count(s))),
            )
            .finish()
    }
}

/// What a font that isn't embedded asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Wanted {
    pub slot: FontSlot,
    /// A symbol font that draws by code rather than by name.
    pub symbolic: bool,
}

fn int_of(doc: &Document, d: Option<&Dict>, key: &[u8]) -> Option<f64> {
    match doc.resolve(d?.get(key)?).ok()? {
        Object::Integer(i) => Some(*i as f64),
        Object::Real(r) => Some(*r),
        _ => None,
    }
}

/// Pick the slot for a font from its `/BaseFont`, its descriptor and,
/// for a composite font, its descendant's `/CIDSystemInfo`.
pub(crate) fn wanted(
    doc: &Document,
    base: &[u8],
    desc: Option<&Dict>,
    ordering: Option<&[u8]>,
) -> Wanted {
    let flags = int_of(doc, desc, b"Flags").unwrap_or(0.0) as i64;
    let name = String::from_utf8_lossy(crate::font::strip_subset(base))
        .replace([' ', '-', ',', '_'], "")
        .to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| name.contains(w));
    let cjk = match ordering {
        Some(b"Japan1" | b"Japan2") => Some(FontSlot::CjkJapanese),
        Some(b"GB1") => Some(FontSlot::CjkSimplified),
        Some(b"CNS1" | b"CNS2") => Some(FontSlot::CjkTraditional),
        Some(b"Korea1" | b"KR") => Some(FontSlot::CjkKorean),
        _ => None,
    };
    if let Some(slot) = cjk {
        return Wanted {
            slot,
            symbolic: false,
        };
    }
    if name.starts_with("symbol") {
        return Wanted {
            slot: FontSlot::Symbol,
            symbolic: true,
        };
    }
    if has(&["dingbats"]) {
        return Wanted {
            slot: FontSlot::Dingbats,
            symbolic: true,
        };
    }
    let mono = flags & 1 != 0 || has(&["courier", "mono", "consol", "fixed", "typewriter"]);
    let sans_named = has(&["sans", "arial", "helvetica", "verdana", "tahoma", "gothic"]);
    let serif = !sans_named
        && (flags & 2 != 0
            || has(&[
                "times",
                "serif",
                "roman",
                "georgia",
                "garamond",
                "palatino",
                "book",
                "cambria",
                "minion",
                "century",
                "bodoni",
                "baskerville",
                "caslon",
                "cmr",
            ]));
    let family = if mono {
        Family::Mono
    } else if serif {
        Family::Serif
    } else {
        Family::Sans
    };
    let bold = has(&["bold", "black", "heavy", "demi"])
        || int_of(doc, desc, b"FontWeight").is_some_and(|w| w >= 600.0)
        || flags & (1 << 18) != 0;
    let italic = has(&["oblique", "ital", "slant"])
        || flags & 64 != 0
        || int_of(doc, desc, b"ItalicAngle").is_some_and(|a| a.abs() > 0.5);
    Wanted {
        slot: FontSlot::styled(family, bold, italic),
        symbolic: false,
    }
}

/// Ordered fallback steps for one non-embedded font: user-registered faces
/// first, then (when enabled) bundled slots inflated lazily on first glyph
/// lookup.
#[derive(Debug, Default)]
pub(crate) struct Chain {
    steps: Vec<ChainStep>,
    /// Whether the wanted slot itself holds a face.
    pub(super) held: bool,
}

#[derive(Debug)]
enum ChainStep {
    User(Arc<Face>),
    #[cfg(feature = "bundled-fonts")]
    Bundled(FontSlot),
}

/// The faces to try for a font, best first: the wanted slot, the
/// family's regular face, sans, symbols, then CJK.
pub(crate) fn chain(set: &FontSet, w: Wanted) -> Chain {
    use FontSlot as S;
    let regular = match w.slot {
        S::Serif | S::SerifBold | S::SerifItalic | S::SerifBoldItalic => S::Serif,
        S::Mono | S::MonoBold | S::MonoItalic | S::MonoBoldItalic => S::Mono,
        _ => S::Sans,
    };
    // Each face is tried once, so the list may repeat one. Symbol's Greek is
    // Times-like, so the serif face goes first.
    let [a, b, c] = match w.slot {
        S::Symbol => [S::Serif, S::Symbol, S::Dingbats],
        S::Dingbats => [S::Dingbats, S::Symbol, regular],
        s => [s; 3],
    };
    let [d, e, f, g] = if w.slot >= S::CjkJapanese {
        CJK
    } else {
        [w.slot; 4]
    };
    let [h, i, j, k] = CJK;
    let order = [
        a,
        b,
        c,
        d,
        e,
        f,
        g,
        regular,
        S::Sans,
        S::Serif,
        S::Symbol,
        S::Dingbats,
        h,
        i,
        j,
        k,
    ];
    let mut seen = 0u32;
    let mut steps = Vec::new();
    let mut held = false;
    for s in order {
        let bit = 1 << s as u32;
        if seen & bit != 0 {
            continue;
        }
        seen |= bit;
        for f in set.get(s) {
            held |= s == w.slot;
            steps.push(ChainStep::User(f.clone()));
        }
        #[cfg(feature = "bundled-fonts")]
        if set.bundled && bundled::slot_index(s).is_some() {
            held |= s == w.slot;
            steps.push(ChainStep::Bundled(s));
        }
    }
    Chain { steps, held }
}

/// Standard Unicode for the private-use values the Adobe Glyph List gives
/// Symbol's extension pieces and sans/serif variants (U+F6D9–F6DB,
/// U+F8E5–F8FE), which substitutes don't have.
fn standard_for(u: u32) -> Option<u32> {
    Some(match u {
        0xF6D9 | 0xF8E9 => 0x00A9, // copyright
        0xF6DA | 0xF8E8 => 0x00AE, // registered
        0xF6DB | 0xF8EA => 0x2122, // trademark
        0xF8E5 => 0x203E,          // radical extender → overline
        0xF8E6 => 0x23D0,          // vertical arrow extender
        0xF8E7 => 0x23AF,          // horizontal line extension
        0xF8EB..=0xF8ED => 0x239B_u32.wrapping_add(u.wrapping_sub(0xF8EB)), // left paren pieces
        0xF8EE..=0xF8F0 => 0x23A1_u32.wrapping_add(u.wrapping_sub(0xF8EE)), // left bracket pieces
        0xF8F1..=0xF8F3 => 0x23A7_u32.wrapping_add(u.wrapping_sub(0xF8F1)), // left brace pieces
        0xF8F4 => 0x23AA,          // brace extension
        0xF8F5 => 0x23AE,          // integral extension
        0xF8F6..=0xF8F8 => 0x239E_u32.wrapping_add(u.wrapping_sub(0xF8F6)), // right paren pieces
        0xF8F9..=0xF8FB => 0x23A4_u32.wrapping_add(u.wrapping_sub(0xF8F9)), // right bracket pieces
        0xF8FC..=0xF8FE => 0x23AB_u32.wrapping_add(u.wrapping_sub(0xF8FC)), // right brace pieces
        _ => return None,
    })
}

/// A glyph found in a chain: its outline in 1000-unit glyph space and its
/// advance width there.
pub(crate) fn find(chain: &Chain, u: u32, cost: &mut u64) -> Option<(Path, Option<f64>)> {
    let mut in_chain = |u: u32| {
        chain.steps.iter().find_map(|step| match step {
            ChainStep::User(f) => f.draw(u, cost),
            #[cfg(feature = "bundled-fonts")]
            ChainStep::Bundled(s) => bundled::faces(*s).iter().find_map(|f| f.draw(u, cost)),
        })
    };
    in_chain(u).or_else(|| in_chain(standard_for(u)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fresh `RenderOptions` for each render keep the `RenderCache` (D179):
    /// two empty sets or two default sets are one set.
    #[test]
    fn empty_and_default_sets_are_one_set() {
        let (a, b) = (FontSet::new(), FontSet::new());
        assert_eq!(a.identity(), b.identity());
        assert_eq!(a.stamp(), b.stamp());
        let (c, d) = (FontSet::default(), FontSet::default());
        assert_eq!(c.identity(), d.identity());
        assert_eq!(c.stamp(), d.stamp());
        #[cfg(feature = "bundled-fonts")]
        assert_ne!(a.identity(), c.identity());
    }

    #[cfg(feature = "bundled-fonts")]
    #[test]
    fn bundled_standard_14_slots_load() {
        let set = FontSet::bundled();
        assert!(!set.is_empty());
        assert_eq!(set.slots().len(), 14);
        for slot in [
            FontSlot::Sans,
            FontSlot::SansBold,
            FontSlot::SansItalic,
            FontSlot::SansBoldItalic,
            FontSlot::Serif,
            FontSlot::SerifBold,
            FontSlot::SerifItalic,
            FontSlot::SerifBoldItalic,
            FontSlot::Mono,
            FontSlot::MonoBold,
            FontSlot::MonoItalic,
            FontSlot::MonoBoldItalic,
        ] {
            let ch = chain(
                &set,
                Wanted {
                    slot,
                    symbolic: false,
                },
            );
            assert!(
                find(&ch, u32::from('A'), &mut 0).is_some(),
                "slot {:?}",
                slot
            );
        }
        // Symbol (Greek Omega) and ZapfDingbats (heavy check mark U+2714).
        let sym = chain(
            &set,
            Wanted {
                slot: FontSlot::Symbol,
                symbolic: true,
            },
        );
        assert!(find(&sym, 0x03A9, &mut 0).is_some());
        let ding = chain(
            &set,
            Wanted {
                slot: FontSlot::Dingbats,
                symbolic: true,
            },
        );
        assert!(find(&ding, 0x2714, &mut 0).is_some());
    }

    #[test]
    fn slot_names_round_trip() {
        for s in FontSlot::all() {
            assert_eq!(FontSlot::from_name(s.name()), Some(s));
        }
        assert_eq!(FontSlot::from_name("cursive"), None);
    }

    #[test]
    fn type1_faces_by_glyph_name() {
        // A .pfb segment header in front works too.
        let pfa = super::super::type1::box_font("H");
        let mut pfb = vec![0x80, 1];
        pfb.extend_from_slice(&u32::try_from(pfa.len()).unwrap().to_le_bytes());
        pfb.extend_from_slice(&pfa);
        pfb.extend_from_slice(&[0x80, 3]);
        for data in [&pfa, &pfb] {
            let mut set = FontSet::new();
            set.add(FontSlot::Sans, data).unwrap();
            let ch = chain(
                &set,
                Wanted {
                    slot: FontSlot::Sans,
                    symbolic: false,
                },
            );
            let (path, advance) = find(&ch, u32::from('H'), &mut 0).unwrap();
            assert_eq!(advance, Some(244.0));
            assert_eq!(path.flatten(0.1)[0].points[0], (100.0, 0.0));
            assert!(find(&ch, u32::from('I'), &mut 0).is_none());
        }
        // Zapf Dingbats names reach the Dingbats block.
        let mut set = FontSet::new();
        set.add(FontSlot::Dingbats, &super::super::type1::box_font("a20"))
            .unwrap();
        let ch = chain(
            &set,
            Wanted {
                slot: FontSlot::Dingbats,
                symbolic: true,
            },
        );
        assert!(find(&ch, 0x2714, &mut 0).is_some()); // a20 = heavy check mark
    }

    /// A bare CFF with one glyph, `H`: a 300×700 box at x = 100, advance
    /// 600 (defaultWidthX 500). Made with fontTools' FontBuilder and
    /// T2CharStringPen (setupCFF, then the compiled `CFF ` table).
    const BOX_CFF: &[u8] = include_bytes!("testdata/box.cff");

    #[test]
    fn bare_cff_faces_by_glyph_name() {
        let mut set = FontSet::new();
        set.add(FontSlot::Serif, BOX_CFF).unwrap();
        let ch = chain(
            &set,
            Wanted {
                slot: FontSlot::Serif,
                symbolic: false,
            },
        );
        let (path, advance) = find(&ch, u32::from('H'), &mut 0).unwrap();
        assert_eq!(advance, Some(600.0));
        assert_eq!(path.flatten(0.1)[0].points[0], (100.0, 0.0));
        assert!(find(&ch, u32::from('I'), &mut 0).is_none());
    }

    #[test]
    fn rejects_non_fonts() {
        let mut set = FontSet::new();
        assert!(set.add(FontSlot::Sans, b"not a font").is_err());
        assert!(set.is_empty());
    }

    fn want(base: &str, flags: i64, ordering: Option<&[u8]>) -> Wanted {
        let doc = Document::empty(crate::document::OpenOptions::default());
        let mut d = Dict::new();
        d.insert(crate::object::Name::from("Flags"), Object::Integer(flags));
        wanted(&doc, base.as_bytes(), Some(&d), ordering)
    }

    #[test]
    fn picks_slots_by_name_and_flags() {
        use FontSlot as S;
        assert_eq!(want("Helvetica", 32, None).slot, S::Sans);
        assert_eq!(want("Arial,BoldItalic", 32, None).slot, S::SansBoldItalic);
        assert_eq!(
            want("ABCDEF+TimesNewRomanPS-BoldMT", 34, None).slot,
            S::SerifBold
        );
        assert_eq!(want("Times-Italic", 0, None).slot, S::SerifItalic);
        assert_eq!(want("CourierNewPSMT", 0, None).slot, S::Mono);
        assert_eq!(want("Unknown", 1, None).slot, S::Mono);
        assert_eq!(want("Unknown", 2, None).slot, S::Serif);
        assert_eq!(want("Unknown", 2 | 64, None).slot, S::SerifItalic);
        assert_eq!(want("Unknown", 32 | (1 << 18), None).slot, S::SansBold);
        assert_eq!(
            want("Symbol", 4, None),
            Wanted {
                slot: S::Symbol,
                symbolic: true
            }
        );
        assert_eq!(want("ZapfDingbats", 4, None).slot, S::Dingbats);
        assert_eq!(want("MS-Mincho", 4, Some(b"Japan1")).slot, S::CjkJapanese);
        assert_eq!(want("STSong-Light", 4, Some(b"GB1")).slot, S::CjkSimplified);
        assert_eq!(
            want("MSung-Light", 4, Some(b"CNS1")).slot,
            S::CjkTraditional
        );
        assert_eq!(
            want("HYSMyeongJo-Medium", 4, Some(b"Korea1")).slot,
            S::CjkKorean
        );
    }
}
