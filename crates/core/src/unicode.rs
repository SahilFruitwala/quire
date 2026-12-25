//! Character codes to Unicode (#125, ISO 32000-1 §9.10).
//!
//! In the order viewers use: a font's `/ToUnicode` CMap first (`bfchar`,
//! `bfrange` with a string or an array, multi-character values such as
//! ligatures, UTF-16 surrogate pairs), then for simple and Type 3 fonts the
//! glyph name each code has under its encoding (base encoding plus
//! `/Differences`, or the built-in encoding of Symbol and ZapfDingbats),
//! looked up in the Adobe Glyph List, `uniXXXX`/`uXXXX` names, ligature
//! names (`f_f_i`), the Zapf Dingbats list and TeX's math glyph names
//! (D98); then an embedded TrueType program's `cmap` and `post` names.
//!
//! Embedded Type 1 and CFF programs supply their built-in encoding where
//! the PDF defers to it ([`crate::fontprog`]). Composite fonts in an Adobe
//! character collection (Japan1, GB1, CNS1, Korea1, KR) with an Identity
//! encoding fall back to the caller's [`CidMaps`] (D107).

use std::sync::Arc;

use crate::content::parse;
use crate::document::Document;
use crate::error::{Error, ErrorKind, Result};
use crate::object::{Dict, Object};

/// CID → Unicode maps for Adobe character collections (#125, D107): Adobe's
/// `Adobe-Japan1-UCS2`, `Adobe-GB1-UCS2`, `Adobe-CNS1-UCS2`,
/// `Adobe-Korea1-UCS2` and `Adobe-KR-UCS2` CMaps. A composite font in one of
/// those collections, with an Identity encoding (CID = code), uses the map
/// for codes its `/ToUnicode` doesn't cover.
///
/// It also holds code → CID CMaps (`90ms-RKSJ-H`, …; #268), added with
/// [`CidMaps::add_encoding`].
///
/// With the `bundled-cmaps` feature (default in native builds, disabled in
/// WASM), [`CidMaps::default`] includes all five Adobe CMaps and the
/// predefined non-Unicode code → CID CMaps, each inflated and parsed lazily
/// on first use; caller-supplied ones still take precedence. In WASM, callers
/// supply them from `@sahil_fruitwala/quire-pdf-cmaps`.
///
/// Cheap to clone. A map is parsed on first use, once, and shared by
/// every clone: registering all five costs nothing for the collections a
/// document doesn't use (parsing one takes a few milliseconds).
#[derive(Debug, Clone)]
pub struct CidMaps {
    maps: Arc<[Collection]>,
    encodings: Arc<[EncodingCMap]>,
    #[cfg(feature = "bundled-cmaps")]
    bundled: bool,
}

impl Default for CidMaps {
    fn default() -> CidMaps {
        #[cfg(feature = "bundled-cmaps")]
        {
            CidMaps::bundled()
        }
        #[cfg(not(feature = "bundled-cmaps"))]
        {
            CidMaps::new()
        }
    }
}

/// A collection name (`Adobe-Japan1`) and its map.
type Collection = (Box<[u8]>, Arc<LazyMap>);

/// A code → CID CMap name (`90ms-RKSJ-H`, `GBK-EUC-H`, `KSCms-UHC-H`, ...)
/// and its lazily parsed CMap (#268).
type EncodingCMap = (Box<[u8]>, Arc<LazyEncoding>);

/// A CMap program, parsed when first needed.
#[derive(Debug)]
struct LazyMap {
    data: Box<[u8]>,
    parsed: std::sync::OnceLock<Arc<ToUnicode>>,
}

/// A code → CID CMap program, parsed when first needed (#268).
#[derive(Debug)]
struct LazyEncoding {
    data: Box<[u8]>,
    parsed: std::sync::OnceLock<crate::font::CMap>,
}

#[cfg(feature = "bundled-cmaps")]
mod bundled {
    use super::*;
    use crate::font::CMap;
    use std::sync::OnceLock;

    /// Order must match `BUNDLED_CMAP_COLLECTIONS` in `scripts/build-fonts.py`.
    pub(super) const ORDERINGS: [&[u8]; 5] = [b"Japan1", b"GB1", b"CNS1", b"Korea1", b"KR"];
    /// Entries 5 onwards of `cmaps.bin`; order must match
    /// `BUNDLED_CMAP_ENCODINGS` in `scripts/build-fonts.py`.
    #[rustfmt::skip]
    pub(super) const ENCODINGS: [&[u8]; 41] = [
        b"83pv-RKSJ-H", b"90ms-RKSJ-H", b"90ms-RKSJ-V", b"90msp-RKSJ-H", b"90msp-RKSJ-V",
        b"90pv-RKSJ-H", b"Add-RKSJ-H", b"Add-RKSJ-V", b"EUC-H", b"EUC-V", b"Ext-RKSJ-H",
        b"Ext-RKSJ-V", b"H", b"V",
        b"GB-EUC-H", b"GB-EUC-V", b"GBpc-EUC-H", b"GBpc-EUC-V", b"GBK-EUC-H", b"GBK-EUC-V",
        b"GBKp-EUC-H", b"GBKp-EUC-V", b"GBK2K-H", b"GBK2K-V",
        b"B5pc-H", b"B5pc-V", b"HKscs-B5-H", b"HKscs-B5-V", b"ETen-B5-H", b"ETen-B5-V",
        b"ETenms-B5-H", b"ETenms-B5-V", b"CNS-EUC-H", b"CNS-EUC-V",
        b"KSC-EUC-H", b"KSC-EUC-V", b"KSCms-UHC-H", b"KSCms-UHC-V", b"KSCms-UHC-HW-H",
        b"KSCms-UHC-HW-V", b"KSCpc-EUC-H",
    ];
    static DATA: &[u8] = include_bytes!("cmaps.bin");
    static CACHE: [OnceLock<Option<Arc<ToUnicode>>>; 5] = [const { OnceLock::new() }; 5];
    static ENCODING_CACHE: [OnceLock<Option<CMap>>; 41] = [const { OnceLock::new() }; 41];

    pub(super) fn get(registry: &[u8], ordering: &[u8]) -> Option<Arc<ToUnicode>> {
        if registry != b"Adobe" {
            return None;
        }
        let idx = ORDERINGS.iter().position(|o| *o == ordering)?;
        let cell = CACHE.get(idx)?;
        cell.get_or_init(|| Some(Arc::new(ToUnicode::parse(&entry(idx)?))))
            .clone()
    }

    /// The code → CID CMap `name`; its `usecmap` parent is a bundled one too.
    pub(super) fn encoding(name: &[u8]) -> Option<CMap> {
        let i = ENCODINGS.iter().position(|n| *n == name)?;
        ENCODING_CACHE
            .get(i)?
            .get_or_init(|| {
                let raw = entry(ORDERINGS.len().checked_add(i)?)?;
                Some(CMap::parse_with(&raw, &|base| {
                    encoding(base).unwrap_or_else(|| CMap::predefined(base))
                }))
            })
            .clone()
    }

    /// Entry `target` of `cmaps.bin`, inflated.
    fn entry(target: usize) -> Option<Vec<u8>> {
        if DATA.get(..4)? != b"QCM1" {
            return None;
        }
        let count = usize::from(u16::from_be_bytes(DATA.get(4..6)?.try_into().ok()?));
        for i in 0..count {
            let off = i.checked_mul(9)?.checked_add(6)?;
            let entry = DATA.get(off..off.checked_add(9)?)?;
            let idx = usize::from(*entry.first()?);
            if idx != target {
                continue;
            }
            let pos =
                usize::try_from(u32::from_be_bytes(entry.get(1..5)?.try_into().ok()?)).ok()?;
            let len =
                usize::try_from(u32::from_be_bytes(entry.get(5..9)?.try_into().ok()?)).ok()?;
            let comp = DATA.get(pos..pos.checked_add(len)?)?;
            let (raw, end) = crate::flate::inflate_capped(comp, 2 * 1024 * 1024);
            return (end == crate::flate::End::Complete).then_some(raw);
        }
        None
    }
}

impl CidMaps {
    /// An empty set of CID → Unicode maps (no bundled CMaps).
    pub fn new() -> CidMaps {
        CidMaps {
            maps: Arc::from([]),
            encodings: Arc::from([]),
            #[cfg(feature = "bundled-cmaps")]
            bundled: false,
        }
    }

    /// The bundled Adobe CID → Unicode CMaps (`Japan1`, `GB1`, `CNS1`,
    /// `Korea1`, `KR`) and predefined code → CID CMaps, each inflated and
    /// parsed lazily on first use.
    #[cfg(feature = "bundled-cmaps")]
    pub fn bundled() -> CidMaps {
        CidMaps {
            maps: Arc::from([]),
            encodings: Arc::from([]),
            bundled: true,
        }
    }

    /// Add a CID → Unicode CMap. Its collection comes from `/CMapName`
    /// (`Adobe-Japan1-UCS2` → `Adobe-Japan1`), which is returned; a map
    /// for the same collection replaces the earlier one. The map is read
    /// when a font first needs it; one without `bfchar`/`bfrange` entries
    /// is refused now.
    pub fn add(&mut self, data: &[u8]) -> Result<String> {
        let has = |k: &[u8]| data.windows(k.len()).any(|w| w == k);
        let name = cmap_name(data)
            .and_then(|n| n.strip_suffix(b"-UCS2"))
            .filter(|n| !n.is_empty() && (has(b"endbfrange") || has(b"endbfchar")))
            .ok_or_else(|| {
                Error::new(
                    ErrorKind::InvalidArgument,
                    "not a CID to Unicode CMap (/CMapName ...-UCS2) with mappings",
                )
            })?;
        let mut maps: Vec<_> = self
            .maps
            .iter()
            .filter(|(k, _)| **k != *name)
            .cloned()
            .collect();
        let map = LazyMap {
            data: data.into(),
            parsed: std::sync::OnceLock::new(),
        };
        maps.push((Box::from(name), Arc::new(map)));
        self.maps = maps.into();
        Ok(String::from_utf8_lossy(name).into_owned())
    }

    /// Add a code → CID encoding CMap (such as `90ms-RKSJ-H`, `GBK-EUC-H`,
    /// `KSCms-UHC-H`; #268). Its name comes from `/CMapName`, which is
    /// returned; a later map with the same name replaces the earlier one.
    pub fn add_encoding(&mut self, data: &[u8]) -> Result<String> {
        let has = |k: &[u8]| data.windows(k.len()).any(|w| w == k);
        let raw_name = cmap_name(data)
            .filter(|n| {
                !n.is_empty() && (has(b"endcidrange") || has(b"endcidchar") || has(b"usecmap"))
            })
            .ok_or_else(|| {
                Error::new(
                    ErrorKind::InvalidArgument,
                    "not a code to CID CMap (/CMapName with cidchar/cidrange/usecmap)",
                )
            })?;
        let mut encs: Vec<_> = self
            .encodings
            .iter()
            .filter(|(k, _)| **k != *raw_name)
            .cloned()
            .collect();
        let enc = LazyEncoding {
            data: data.into(),
            parsed: std::sync::OnceLock::new(),
        };
        encs.push((Box::from(raw_name), Arc::new(enc)));
        self.encodings = encs.into();
        Ok(String::from_utf8_lossy(raw_name).into_owned())
    }

    /// The collections held, such as `Adobe-Japan1`, in the order added
    /// (followed by any bundled collections not overridden).
    pub fn collections(&self) -> Vec<String> {
        #[cfg_attr(not(feature = "bundled-cmaps"), allow(unused_mut))]
        let mut out: Vec<String> = self
            .maps
            .iter()
            .map(|(k, _)| String::from_utf8_lossy(k).into_owned())
            .collect();
        #[cfg(feature = "bundled-cmaps")]
        if self.bundled {
            for ordering in bundled::ORDERINGS {
                let name = format!("Adobe-{}", String::from_utf8_lossy(ordering));
                if !out.iter().any(|existing| existing == &name) {
                    out.push(name);
                }
            }
        }
        out
    }

    pub fn is_empty(&self) -> bool {
        #[cfg(feature = "bundled-cmaps")]
        if self.bundled {
            return false;
        }
        self.maps.is_empty() && self.encodings.is_empty()
    }

    /// A registered or bundled code → CID CMap by `/CMapName` (such as
    /// `90ms-RKSJ-H`, `GBK-EUC-H`, `KSCms-UHC-H`; #268), parsed lazily on
    /// first use.
    pub(crate) fn get_encoding(&self, name: &[u8]) -> Option<crate::font::CMap> {
        self.encoding_at(name, 0)
    }

    /// `depth` counts `usecmap` steps, so CMaps that name each other end.
    fn encoding_at(&self, name: &[u8], depth: u8) -> Option<crate::font::CMap> {
        let found = self
            .encodings
            .iter()
            .find_map(|(k, m)| (k.as_ref() == name).then_some(m));
        #[cfg(feature = "bundled-cmaps")]
        if found.is_none() && self.bundled {
            return bundled::encoding(name);
        }
        let enc = found.filter(|_| depth < 8)?;
        if let Some(m) = enc.parsed.get() {
            return Some(m.clone());
        }
        // Parsed outside the cell: a CMap that leads back to itself would
        // wait on its own lock.
        let m = crate::font::CMap::parse_with(&enc.data, &|base| {
            self.encoding_at(base, depth.saturating_add(1))
                .unwrap_or_else(|| crate::font::CMap::predefined(base))
        });
        Some(enc.parsed.get_or_init(|| m).clone())
    }

    /// The map for `registry`-`ordering`, parsed now if it wasn't yet.
    fn get(&self, registry: &[u8], ordering: &[u8]) -> Option<Arc<ToUnicode>> {
        if let Some(m) = self.maps.iter().find_map(|(k, m)| {
            let rest = k.strip_prefix(registry)?.strip_prefix(b"-")?;
            (rest == ordering).then_some(m)
        }) {
            return Some(Arc::clone(
                m.parsed.get_or_init(|| Arc::new(ToUnicode::parse(&m.data))),
            ));
        }
        #[cfg(feature = "bundled-cmaps")]
        if self.bundled {
            return bundled::get(registry, ordering);
        }
        None
    }
}

/// The name after `/CMapName` in a CMap program.
fn cmap_name(data: &[u8]) -> Option<&[u8]> {
    const KEY: &[u8] = b"/CMapName";
    let at = data.windows(KEY.len()).position(|w| w == KEY)?;
    let rest = data.get(at.checked_add(KEY.len())?..)?.trim_ascii_start();
    let rest = rest.strip_prefix(b"/")?;
    let end = rest
        .iter()
        .position(|b| !b.is_ascii_alphanumeric() && *b != b'-' && *b != b'_')
        .unwrap_or(rest.len());
    rest.get(..end)
}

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

    /// True when the CMap maps nothing (some writers emit only a
    /// codespace).
    fn is_empty(&self) -> bool {
        self.spans.is_empty() && !self.identity
    }

    /// The identity map named by `/ToUnicode /Identity-H`.
    fn identity() -> ToUnicode {
        ToUnicode {
            identity: true,
            ..ToUnicode::default()
        }
    }

    /// The text for `code`, if the CMap maps it.
    #[inline(never)]
    pub(crate) fn get(&self, code: u32) -> Option<String> {
        let i = self.spans.partition_point(|s| s.0 <= code);
        if let Some(&(_, high, base, start, len)) = i.checked_sub(1).and_then(|i| self.spans.get(i))
            && code <= high
        {
            let start = usize::try_from(start).ok()?;
            let first = self
                .units
                .get(start..start.checked_add(usize::from(len))?)?;
            let n = code.saturating_sub(base);
            // A short value (nearly every one) is stepped on the stack.
            let mut units = [0u16; 4];
            if let Some(dst) = units.get_mut(..first.len()) {
                dst.copy_from_slice(first);
                step_last(dst, n);
                return Some(utf16_text(dst));
            }
            return Some(utf16_text(&step(first, n)));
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
    /// Type 0 with a `Uni…-UCS2-`/`-UTF16-` CMap: codes are UTF-16.
    ucs2: bool,
    /// Type 0 with a `Uni…-UTF8-` CMap: codes are UTF-8 (#268).
    utf8: bool,
    /// Type 0 with a predefined variable-length CJK encoding where 1-byte
    /// ASCII codes (and Shift-JIS half-width katakana when `sjis_halfwidth`
    /// is set) map directly (#268).
    ascii_single_byte: bool,
    sjis_halfwidth: bool,
    /// Type 0 in an Adobe collection with an Identity, embedded CMap stream,
    /// or registered code → CID encoding: the CID → Unicode map for it
    /// (D107, #268).
    collection: Option<Arc<ToUnicode>>,
    /// Last resort: code → glyph in the embedded TrueType program, and the
    /// glyph's text from its `cmap`/`post` tables.
    glyphs: Option<(ToGlyph, Arc<GlyphText>)>,
}

/// How a code reaches a glyph of the embedded TrueType program.
#[derive(Debug, PartialEq, Eq)]
enum ToGlyph {
    /// Type 0, Identity encoding and `/CIDToGIDMap /Identity`: glyph = code.
    Identity,
    /// Type 0, Identity encoding, `/CIDToGIDMap` stream: glyph = map[code].
    Cids(Vec<u16>),
    /// Simple TrueType: glyph per one-byte code from the (3,0)/(1,0) cmap.
    Codes(Box<[u16]>),
}

/// Glyph → text of a TrueType program: its Unicode `cmap` inverted, then
/// `post` glyph names.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct GlyphText {
    text: std::collections::BTreeMap<u16, Box<str>>,
    /// Glyphs reached by a (3,0)/(1,0) code, for simple fonts:
    /// `[code] = glyph` (0 for none).
    symbolic_codes: Box<[u16]>,
}

impl GlyphText {
    /// From a TrueType program; `None` if it doesn't parse.
    pub(crate) fn build(data: &[u8]) -> Option<GlyphText> {
        let f = crate::ttf::Font::parse(data)?;
        let mut text: std::collections::BTreeMap<u16, Box<str>> = std::collections::BTreeMap::new();
        text.extend(
            f.unicode_by_glyph()
                .into_iter()
                .filter_map(|(g, u)| char::from_u32(u).map(|c| (g, c.to_string().into()))),
        );
        for (g, name) in f.post_names() {
            if !text.contains_key(&g)
                && let Some(t) = name_to_text(name.as_bytes())
            {
                text.insert(g, t.into());
            }
        }
        let symbolic_codes = (0u32..256)
            .map(|c| {
                [0xF000 | c, 0xF100 | c, 0xF200 | c, c]
                    .into_iter()
                    .find_map(|k| f.cmap_lookup(3, 0, k))
                    .or_else(|| f.cmap_lookup(1, 0, c))
                    .unwrap_or(0)
            })
            .collect();
        Some(GlyphText {
            text,
            symbolic_codes,
        })
    }

    fn get(&self, gid: u16) -> Option<&str> {
        self.text.get(&gid).map(|t| &**t)
    }
}

impl TextMap {
    /// The map for a font dictionary. `simple` is false for Type 0;
    /// `has_cid_cmap` is true when a Type 0 font has an Identity, embedded
    /// CMap stream, or registered code → CID CMap (#268).
    pub(crate) fn load(doc: &Document, font: &Dict, simple: bool, has_cid_cmap: bool) -> TextMap {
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
        let encoding = font.get(b"Encoding").and_then(Object::as_name);
        let ucs2 = !simple
            && encoding.is_some_and(|e| {
                e.starts_with(b"Uni")
                    && [&b"-UCS2-H"[..], b"-UCS2-V", b"-UTF16-H", b"-UTF16-V"]
                        .iter()
                        .any(|s| e.ends_with(s))
            });
        let utf8 = !simple
            && encoding.is_some_and(|e| {
                e.starts_with(b"Uni") && (e.ends_with(b"-UTF8-H") || e.ends_with(b"-UTF8-V"))
            });
        let base = encoding.and_then(|e| e.strip_suffix(b"-H").or_else(|| e.strip_suffix(b"-V")));
        let sjis_halfwidth = !simple && base.is_some_and(|b| b.ends_with(b"-RKSJ") || b == b"RKSJ");
        let ascii_single_byte = !simple
            && (sjis_halfwidth
                || base.is_some_and(|b| {
                    matches!(
                        b,
                        b"GBK-EUC"
                            | b"GB-EUC"
                            | b"GBpc-EUC"
                            | b"GBKp-EUC"
                            | b"GBK2K"
                            | b"B5pc"
                            | b"ETen-B5"
                            | b"ETenms-B5"
                            | b"HKscs-B5"
                            | b"CNS-EUC"
                            | b"KSCms-UHC"
                            | b"KSCms-UHC-HW"
                            | b"KSC-EUC"
                            | b"KSCpc-EUC"
                            | b"EUC"
                    )
                }));
        let collection = if simple || doc.cid_maps().is_empty() {
            None
        } else {
            collection_map(doc, font, encoding, has_cid_cmap)
        };
        let useful_to_unicode = to_unicode.as_ref().is_some_and(|t| !t.is_empty());
        let glyphs = if useful_to_unicode || collection.is_some() {
            None
        } else {
            glyph_source(doc, font, simple, encoding, has_cid_cmap, by_name.is_some())
        };
        if to_unicode.is_none()
            && by_name.is_none()
            && !ucs2
            && !utf8
            && !ascii_single_byte
            && collection.is_none()
            && glyphs.is_none()
        {
            return TextMap(None);
        }
        TextMap(Some(Arc::new(Maps {
            to_unicode,
            by_name,
            ucs2,
            utf8,
            ascii_single_byte,
            sjis_halfwidth,
            collection,
            glyphs,
        })))
    }

    /// The text `code` (of `len` bytes, mapped to `cid` by the font's CMap
    /// when composite) shows, if known. An empty `/ToUnicode` value counts
    /// as unknown, so the encoding gets a chance.
    pub(crate) fn get_with_cid(&self, code: u32, len: usize, cid: Option<u32>) -> Option<String> {
        let maps = self.0.as_deref()?;
        if let Some(t) = maps.to_unicode.as_ref().and_then(|m| m.get(code))
            && !t.is_empty()
        {
            return Some(t);
        }
        let i = usize::try_from(code).ok()?;
        if let Some(t) = maps
            .by_name
            .as_ref()
            .and_then(|t| t.get(i))
            .and_then(|t| t.as_deref())
        {
            return Some(t.to_owned());
        }
        if maps.ucs2 {
            return u16::try_from(code).ok().map(|u| utf16_text(&[u]));
        }
        if maps.utf8 && (1..=4).contains(&len) {
            let bytes = code.to_be_bytes();
            let slice = bytes.get(4usize.saturating_sub(len)..)?;
            if let Ok(s) = std::str::from_utf8(slice) {
                return Some(s.to_owned());
            }
        }
        // A space, or a control code (notdef: drawn as a space). Adobe's
        // maps give the half-width space's CID as U+2002.
        if maps.ascii_single_byte && len == 1 && code <= 0x20 {
            return Some(" ".to_owned());
        }
        let cid_key = cid.unwrap_or(code);
        if (cid.is_none() || cid_key != 0 || code == 0)
            && let Some(t) = maps.collection.as_ref().and_then(|m| m.get(cid_key))
            && !t.is_empty()
        {
            return Some(t);
        }
        if let Some((to, text)) = maps.glyphs.as_ref() {
            let ci = usize::try_from(cid_key).ok()?;
            let gid = match to {
                ToGlyph::Identity => u16::try_from(cid_key).ok()?,
                ToGlyph::Cids(m) => *m.get(ci)?,
                ToGlyph::Codes(m) => *m.get(i)?,
            };
            if gid != 0
                && let Some(t) = text.get(gid)
            {
                return Some(t.to_owned());
            }
        }
        if maps.ascii_single_byte && len == 1 {
            if let Ok(b @ 0x20..=0x7E) = u8::try_from(code) {
                return Some(char::from(b).to_string());
            }
            if maps.sjis_halfwidth
                && let Ok(b @ 0xA1..=0xDF) = u8::try_from(code)
                && let Some(ch) =
                    char::from_u32(0xFF61u32.saturating_add(u32::from(b.saturating_sub(0xA1))))
            {
                return Some(ch.to_string());
            }
        }
        None
    }
}

/// A Type 0 font's descendant CIDFont.
fn descendant<'a>(doc: &'a Document, font: &'a Dict) -> Option<&'a Dict> {
    match doc.resolve(font.get(b"DescendantFonts")?).ok()? {
        Object::Array(a) => doc.resolve(a.first()?).ok()?.as_dict(),
        _ => None,
    }
}

/// The caller's CID → Unicode map for a Type 0 font with an Identity
/// encoding, an embedded CMap stream, or a registered code → CID CMap whose
/// descendant names an Adobe collection in `/CIDSystemInfo`.
fn collection_map(
    doc: &Document,
    font: &Dict,
    encoding: Option<&[u8]>,
    has_cid_cmap: bool,
) -> Option<Arc<ToUnicode>> {
    if !has_cid_cmap && !matches!(encoding, Some(b"Identity-H" | b"Identity-V")) {
        return None;
    }
    let desc_font = descendant(doc, font)?;
    let info = doc
        .resolve(desc_font.get(b"CIDSystemInfo")?)
        .ok()?
        .as_dict()?;
    let text = |key: &[u8]| match doc.resolve(info.get(key)?).ok()? {
        Object::String(s) => Some(&*s.bytes),
        _ => None,
    };
    doc.cid_maps().get(text(b"Registry")?, text(b"Ordering")?)
}

/// Where codes of a font without a useful `/ToUnicode` can be looked up in
/// its embedded TrueType program: Type 0 fonts with an Identity or CID CMap
/// encoding and a CIDFontType2 descendant, and simple TrueType fonts whose
/// encoding gave no glyph names.
fn glyph_source(
    doc: &Document,
    font: &Dict,
    simple: bool,
    encoding: Option<&[u8]>,
    has_cid_cmap: bool,
    has_names: bool,
) -> Option<(ToGlyph, Arc<GlyphText>)> {
    let desc_of = |d: &Dict| -> Option<Dict> {
        doc.resolve(d.get(b"FontDescriptor")?)
            .ok()?
            .as_dict()
            .cloned()
    };
    let file_of = |desc: &Dict| match desc.get(b"FontFile2") {
        Some(Object::Ref(id)) => doc.glyph_text(*id),
        _ => None,
    };
    if simple {
        if has_names || font.get(b"Subtype").and_then(Object::as_name) != Some(b"TrueType") {
            return None;
        }
        let text = file_of(&desc_of(font)?)?;
        let codes = text.symbolic_codes.clone();
        return Some((ToGlyph::Codes(codes), text));
    }
    if !has_cid_cmap && !matches!(encoding, Some(b"Identity-H" | b"Identity-V")) {
        return None;
    }
    let desc_font = descendant(doc, font)?;
    if desc_font.get(b"Subtype").and_then(Object::as_name) != Some(b"CIDFontType2") {
        return None;
    }
    let text = file_of(&desc_of(desc_font)?)?;
    let to = match desc_font.get(b"CIDToGIDMap").map(|o| doc.resolve(o)) {
        Some(Ok(Object::Stream(s))) => ToGlyph::Cids(
            doc.decoded(s)
                .ok()?
                .chunks(2)
                .map(|c| match c {
                    [a, b] => u16::from_be_bytes([*a, *b]),
                    _ => 0,
                })
                .collect(),
        ),
        _ => ToGlyph::Identity,
    };
    Some((to, text))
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
    let desc = font
        .get(b"FontDescriptor")
        .and_then(|d| doc.resolve(d).ok())
        .and_then(Object::as_dict);
    let flags = desc
        .and_then(|d| d.get(b"Flags"))
        .and_then(|f| doc.resolve(f).ok())
        .and_then(Object::as_integer)
        .unwrap_or(0);
    let symbolic = flags & 4 != 0 && flags & 32 == 0;
    // The embedded program's own encoding (Type 1, CFF), as text.
    let program = desc
        .and_then(|d| crate::fontprog::builtin(doc, d))
        .map(|names| {
            names
                .iter()
                .map(|n| {
                    n.as_deref()
                        .and_then(|n| name_to_text(n.as_bytes()))
                        .map(Into::into)
                })
                .collect::<Vec<Option<Box<str>>>>()
        });
    // Symbol and ZapfDingbats use their own built-in encodings.
    let builtin = crate::font::std14_builtin(base_font).map(|names| {
        names
            .iter()
            .map(|n| n.and_then(|n| name_to_text(n.as_bytes())).map(Into::into))
            .collect::<Vec<Option<Box<str>>>>()
    });
    // No `/Encoding`: the font's built-in encoding (§9.6.6.2) if we have
    // it, else a standard one.
    let default = || -> Option<Vec<Option<Box<str>>>> {
        if let Some(b) = builtin.clone().or_else(|| program.clone()) {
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
            // `/Differences` without `/BaseEncoding` apply to the built-in
            // encoding of a symbolic font, else to StandardEncoding.
            let base = || -> Option<Vec<Option<Box<str>>>> {
                if symbolic || builtin.is_some() {
                    default()
                } else {
                    named(if subtype == Some(b"TrueType") {
                        b"WinAnsiEncoding"
                    } else {
                        b"StandardEncoding"
                    })
                }
            };
            let mut t = d
                .get(b"BaseEncoding")
                .and_then(Object::as_name)
                .and_then(named)
                .or_else(base)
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
    let find = |list: &crate::agl::GlyphList| {
        let i = list.names.binary_search(&s).ok()?;
        let v = *list.values.get(i)?;
        if v & 0x8000_0000 != 0 {
            let m = usize::try_from(v & 0x7FFF_FFFF).ok()?;
            list.multi.get(m).map(|t| (*t).to_owned())
        } else {
            char::from_u32(v).map(String::from)
        }
    };
    if let Some(t) = find(crate::agl::agl()) {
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
    if let Some(t) = find(crate::agl::dingbats()) {
        return Some(t);
    }
    if let Ok(i) = TEX_NAMES.binary_search_by_key(&s, |(n, _)| n) {
        return TEX_NAMES.get(i).map(|(_, t)| (*t).to_owned());
    }
    // TeX extension fonts name sized variants `parenleftBig`,
    // `summationdisplay`, …
    ["display", "text", "Bigg", "bigg", "Big", "big"]
        .iter()
        .find_map(|suffix| s.strip_suffix(suffix).filter(|b| !b.is_empty()))
        .and_then(component)
}

/// Glyph names of TeX's math fonts (Computer Modern symbol, math italic
/// and extension, AMS symbols) that the Adobe Glyph List doesn't have,
/// written down from the glyphs' Unicode code points. Sorted by name.
const TEX_NAMES: &[(&str, &str)] = &[
    ("Ifractur", "\u{2111}"),
    ("Rfractur", "\u{211C}"),
    ("angbracketleft", "\u{27E8}"),
    ("angbracketright", "\u{27E9}"),
    ("arrowbothv", "\u{2195}"),
    ("arrowdblbothv", "\u{21D5}"),
    ("arrownortheast", "\u{2197}"),
    ("arrownorthwest", "\u{2196}"),
    ("arrowsoutheast", "\u{2198}"),
    ("arrowsouthwest", "\u{2199}"),
    ("asteriskmath", "\u{2217}"),
    ("backslash", "\\"),
    ("bardbl", "\u{2016}"),
    ("braceleft", "{"),
    ("braceright", "}"),
    ("bracketleft", "["),
    ("bracketright", "]"),
    ("ceilingleft", "\u{2308}"),
    ("ceilingright", "\u{2309}"),
    ("checkmark", "\u{2713}"),
    ("circlecopyrt", "\u{25EF}"),
    ("circledivide", "\u{2298}"),
    ("circledot", "\u{2299}"),
    ("circleminus", "\u{2296}"),
    ("circlemultiply", "\u{2297}"),
    ("circleplus", "\u{2295}"),
    ("contintegral", "\u{222E}"),
    ("coproduct", "\u{2210}"),
    ("diamond", "\u{2662}"),
    ("diamondmath", "\u{22C4}"),
    ("dotlessj", "\u{0237}"),
    ("emptyset", "\u{2205}"),
    ("emptysetmath", "\u{2205}"),
    ("epsilon1", "\u{03B5}"),
    ("equalsdots", "\u{2251}"),
    ("equivasymptotic", "\u{224D}"),
    ("flat", "\u{266D}"),
    ("floorleft", "\u{230A}"),
    ("floorright", "\u{230B}"),
    ("follows", "\u{227B}"),
    ("followsequal", "\u{2AB0}"),
    ("greaterequalslant", "\u{2A7E}"),
    ("greatermuch", "\u{226B}"),
    ("harpoonleftdown", "\u{21BD}"),
    ("harpoonleftup", "\u{21BC}"),
    ("harpoonrightdown", "\u{21C1}"),
    ("harpoonrightup", "\u{21C0}"),
    ("heart", "\u{2661}"),
    ("integral", "\u{222B}"),
    ("intersection", "\u{2229}"),
    ("intersectionsq", "\u{2293}"),
    ("latticetop", "\u{22A4}"),
    ("lessequalslant", "\u{2A7D}"),
    ("lessmuch", "\u{226A}"),
    ("logicaland", "\u{2227}"),
    ("logicalor", "\u{2228}"),
    ("lozenge", "\u{25CA}"),
    ("lozengesolid", "\u{29EB}"),
    ("mapsto", "\u{21A6}"),
    ("minusplus", "\u{2213}"),
    ("natural", "\u{266E}"),
    ("negationslash", "\u{0338}"),
    ("negationslashdisplay", "\u{0338}"),
    ("notsubseteql", "\u{2288}"),
    ("notsupersetequal", "\u{2289}"),
    ("openbullet", "\u{25E6}"),
    ("owner", "\u{220B}"),
    ("parenleft", "("),
    ("parenright", ")"),
    ("phi1", "\u{03C6}"),
    ("pi1", "\u{03D6}"),
    ("precedes", "\u{227A}"),
    ("precedesequal", "\u{2AAF}"),
    ("prime", "\u{2032}"),
    ("product", "\u{220F}"),
    ("radical", "\u{221A}"),
    ("reflexsubset", "\u{2286}"),
    ("reflexsuperset", "\u{2287}"),
    ("rho1", "\u{03F1}"),
    ("sharp", "\u{266F}"),
    ("sigma1", "\u{03C2}"),
    ("similarequal", "\u{2243}"),
    ("slash", "/"),
    ("slurabove", "\u{2322}"),
    ("slurbelow", "\u{2323}"),
    ("square", "\u{25A1}"),
    ("squaresolid", "\u{25A0}"),
    ("star", "\u{22C6}"),
    ("subsetsqequal", "\u{2291}"),
    ("summation", "\u{2211}"),
    ("supersetsqequal", "\u{2292}"),
    ("theta1", "\u{03D1}"),
    ("tie", "\u{2040}"),
    ("triangle", "\u{25B3}"),
    ("triangledown", "\u{25BD}"),
    ("triangleinv", "\u{25BD}"),
    ("triangleinvsolid", "\u{25BC}"),
    ("triangleleft", "\u{25C1}"),
    ("triangleright", "\u{25B7}"),
    ("trianglesolid", "\u{25B2}"),
    ("triangleup", "\u{25B3}"),
    ("turnstileleft", "\u{22A2}"),
    ("turnstileright", "\u{22A3}"),
    ("union", "\u{222A}"),
    ("unionmulti", "\u{228E}"),
    ("unionsq", "\u{2294}"),
    ("vector", "\u{20D7}"),
    ("visiblespace", "\u{2423}"),
    ("weierstrass", "\u{2118}"),
    ("wreathproduct", "\u{2240}"),
];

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
    step_last(&mut v, n);
    v
}

fn step_last(units: &mut [u16], n: u32) {
    if let Some(last) = units.last_mut() {
        *last = last.wrapping_add(u16::try_from(n & 0xFFFF).unwrap_or(0));
    }
}

/// Decode UTF-16, replacing unpaired surrogates with U+FFFD.
fn utf16_text(units: &[u16]) -> String {
    let mut s = String::with_capacity(units.len().saturating_mul(3));
    s.extend(
        char::decode_utf16(units.iter().copied()).map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER)),
    );
    s
}

fn be(b: &[u8]) -> u32 {
    b.iter().fold(0u32, |a, &x| (a << 8) | u32::from(x))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tex_glyph_names() {
        assert!(TEX_NAMES.windows(2).all(|w| w[0].0 < w[1].0), "sorted");
        assert_eq!(name_to_text(b"angbracketleft").as_deref(), Some("\u{27E8}"));
        assert_eq!(name_to_text(b"prime").as_deref(), Some("\u{2032}"));
        assert_eq!(name_to_text(b"parenleftBigg").as_deref(), Some("("));
        assert_eq!(
            name_to_text(b"summationdisplay").as_deref(),
            Some("\u{2211}")
        );
        assert_eq!(name_to_text(b"big"), None);
    }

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

    #[cfg(feature = "bundled-cmaps")]
    #[test]
    fn every_bundled_encoding_cmap_loads() {
        let maps = CidMaps::default();
        for name in bundled::ENCODINGS {
            let shown = String::from_utf8_lossy(name);
            let m = maps.get_encoding(name).expect("bundled CMap should load");
            assert!(m.has_cid_mappings(), "{shown}");
            assert_eq!(m.vertical, name.ends_with(b"V"), "{shown}");
            assert!(CidMaps::new().get_encoding(name).is_none(), "{shown}");
        }
    }

    #[test]
    fn encoding_cmaps_that_use_each_other_end() {
        let mut maps = CidMaps::new();
        for (name, base, code) in [("A-H", "B-H", "41"), ("B-H", "A-H", "42")] {
            maps.add_encoding(
                format!(
                    "/CMapName /{name} def /{base} usecmap \
                     1 begincidchar <{code}> 7 endcidchar"
                )
                .as_bytes(),
            )
            .unwrap();
        }
        let m = maps.get_encoding(b"A-H").unwrap();
        assert_eq!([m.cid(0x41, 1), m.cid(0x42, 1)], [7, 7]);
    }

    #[cfg(feature = "bundled-cmaps")]
    #[test]
    fn bundled_cmaps_decode_all_five_collections() {
        let maps = CidMaps::default();
        assert!(!maps.is_empty());
        assert_eq!(
            maps.collections(),
            [
                "Adobe-Japan1",
                "Adobe-GB1",
                "Adobe-CNS1",
                "Adobe-Korea1",
                "Adobe-KR",
            ]
        );
        for ordering in [b"Japan1".as_slice(), b"GB1", b"CNS1", b"Korea1", b"KR"] {
            let m = maps
                .get(b"Adobe", ordering)
                .expect("bundled collection should load");
            assert_eq!(
                m.get(1).as_deref(),
                Some(" "),
                "CID 1 should map to space in Adobe-{}",
                String::from_utf8_lossy(ordering)
            );
        }
        // Empty `CidMaps::new()` does not include bundled CMaps.
        let empty = CidMaps::new();
        assert!(empty.is_empty());
        assert!(empty.get(b"Adobe", b"Japan1").is_none());

        // Caller-supplied CMaps override bundled collections.
        let mut custom = CidMaps::default();
        custom
            .add(
                b"/CMapName /Adobe-Japan1-UCS2 def begincmap \
                  1 beginbfchar <0001> <005A> endbfchar endcmap",
            )
            .unwrap();
        assert_eq!(
            custom.get(b"Adobe", b"Japan1").unwrap().get(1).as_deref(),
            Some("Z")
        );
    }
}
