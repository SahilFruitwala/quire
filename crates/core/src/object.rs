//! The PDF object model (D13).

use std::borrow::Borrow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::hash::{BuildHasherDefault, Hash, Hasher};

/// Identity of an indirect object: object number and generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ObjId {
    pub num: u32,
    pub generation: u16,
}

impl ObjId {
    pub const fn new(num: u32, generation: u16) -> Self {
        ObjId { num, generation }
    }
}

/// Fast multiplicative hasher for [`ObjId`] keys.
#[derive(Default)]
pub(crate) struct IdHasher(u64);

impl Hasher for IdHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.0 = (self.0 ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3);
        }
    }

    fn write_u32(&mut self, n: u32) {
        self.0 = (self.0 ^ u64::from(n)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }

    fn write_u16(&mut self, n: u16) {
        self.0 = (self.0 ^ u64::from(n)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }
}

pub(crate) type IdMap<V> = HashMap<ObjId, V, BuildHasherDefault<IdHasher>>;
pub(crate) type IdSet = HashSet<ObjId, BuildHasherDefault<IdHasher>>;

#[cfg(target_pointer_width = "64")]
const NAME_INLINE_CAP: usize = 22;
#[cfg(not(target_pointer_width = "64"))]
const NAME_INLINE_CAP: usize = 14;

#[derive(Clone)]
enum NameInner {
    Inline {
        len: u8,
        bytes: [u8; NAME_INLINE_CAP],
    },
    Heap(Box<[u8]>),
}

/// A PDF name, stored as its decoded bytes (no leading `/`, `#xx` resolved).
/// Short names (up to 22 bytes on 64-bit, 14 on 32-bit) live inline with no
/// heap allocation.
#[derive(Clone)]
pub struct Name(NameInner);

impl Name {
    pub fn new(bytes: impl AsRef<[u8]>) -> Self {
        let b = bytes.as_ref();
        if let Ok(len) = u8::try_from(b.len())
            && b.len() <= NAME_INLINE_CAP
        {
            let mut buf = [0u8; NAME_INLINE_CAP];
            if let Some(dst) = buf.get_mut(..b.len()) {
                dst.copy_from_slice(b);
            }
            Name(NameInner::Inline { len, bytes: buf })
        } else {
            Name(NameInner::Heap(b.into()))
        }
    }

    #[inline]
    pub fn as_bytes(&self) -> &[u8] {
        match &self.0 {
            NameInner::Inline { len, bytes } => bytes.get(..usize::from(*len)).unwrap_or_default(),
            NameInner::Heap(b) => b,
        }
    }
}

impl PartialEq for Name {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.as_bytes() == other.as_bytes()
    }
}

impl Eq for Name {}

impl PartialOrd for Name {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Name {
    #[inline]
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.as_bytes().cmp(other.as_bytes())
    }
}

impl Hash for Name {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_bytes().hash(state);
    }
}

impl fmt::Debug for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "/{}", String::from_utf8_lossy(self.as_bytes()))
    }
}

impl From<&str> for Name {
    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn from(s: &str) -> Self {
        Name::new(s.as_bytes())
    }
}

/// A PDF string: raw bytes plus whether it was written in hex form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfString {
    pub bytes: Vec<u8>,
    pub hex: bool,
}

/// A dictionary: insertion-ordered key/value pairs, keys unique.
#[derive(Clone)]
pub struct Dict(Repr);

type Entries = Vec<(Name, Object)>;

/// The longest dictionary that is searched linearly; a longer one is indexed.
const DICT_INDEX_LIMIT: usize = 64;

#[derive(Clone)]
enum Repr {
    Small(Entries),
    Large(Box<Indexed>),
}

/// Scanning a huge dictionary once per key is quadratic, so it gets an index.
#[derive(Clone)]
struct Indexed {
    entries: Entries,
    /// Each key's position in `entries`. A BTreeMap, not a HashMap: keys are
    /// untrusted and std's hasher has fixed keys on wasm32-unknown-unknown,
    /// so chosen collisions would bring the quadratic cost back.
    index: BTreeMap<Key, usize>,
}

/// A [`Name`] that the index can look up by bytes, without building a `Name`.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Key(Name);

impl Borrow<[u8]> for Key {
    fn borrow(&self) -> &[u8] {
        self.0.as_bytes()
    }
}

impl Indexed {
    #[inline(never)]
    fn position(&self, key: &[u8]) -> Option<usize> {
        self.index.get(key).copied()
    }

    #[inline(never)]
    fn push(&mut self, key: Name, value: Object) {
        self.index.insert(Key(key.clone()), self.entries.len());
        self.entries.push((key, value));
    }

    #[inline(never)]
    fn remove(&mut self, key: &[u8]) -> Option<Object> {
        let at = self.index.remove(key)?;
        for p in self.index.values_mut() {
            if *p > at {
                *p = p.saturating_sub(1);
            }
        }
        (at < self.entries.len()).then(|| self.entries.remove(at).1)
    }
}

impl Dict {
    pub fn new() -> Self {
        Dict(Repr::Small(Vec::new()))
    }

    pub(crate) fn with_capacity(n: usize) -> Self {
        Dict(Repr::Small(Vec::with_capacity(n)))
    }

    /// A dictionary from `(key, value)` pairs; a later key replaces an
    /// earlier one.
    #[cfg_attr(target_arch = "wasm32", inline(never))]
    pub(crate) fn of(entries: Vec<(&str, Object)>) -> Self {
        let mut d = Dict::with_capacity(entries.len());
        for (k, v) in entries {
            d.insert(Name::from(k), v);
        }
        d
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    pub fn get(&self, key: &[u8]) -> Option<&Object> {
        match &self.0 {
            Repr::Small(e) => e.iter().find(|(k, _)| k.as_bytes() == key),
            Repr::Large(l) => l.position(key).and_then(|i| l.entries.get(i)),
        }
        .map(|(_, v)| v)
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    pub fn get_mut(&mut self, key: &[u8]) -> Option<&mut Object> {
        match &mut self.0 {
            Repr::Small(e) => e.iter_mut().find(|(k, _)| k.as_bytes() == key),
            Repr::Large(l) => l.position(key).and_then(|i| l.entries.get_mut(i)),
        }
        .map(|(_, v)| v)
    }

    /// Insert or replace. Returns the previous value if the key existed.
    #[cfg_attr(target_arch = "wasm32", inline(never))]
    pub fn insert(&mut self, key: Name, value: Object) -> Option<Object> {
        match self.get_mut(key.as_bytes()) {
            Some(slot) => Some(std::mem::replace(slot, value)),
            None => {
                self.push_new(key, value);
                None
            }
        }
    }

    /// Append an entry the caller knows is not present yet.
    pub(crate) fn push_new(&mut self, key: Name, value: Object) {
        match &mut self.0 {
            Repr::Small(e) => {
                e.push((key, value));
                if e.len() > DICT_INDEX_LIMIT {
                    self.reindex();
                }
            }
            Repr::Large(l) => l.push(key, value),
        }
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    pub fn remove(&mut self, key: &[u8]) -> Option<Object> {
        match &mut self.0 {
            Repr::Small(e) => {
                let idx = e.iter().position(|(k, _)| k.as_bytes() == key)?;
                Some(e.remove(idx).1)
            }
            Repr::Large(l) => l.remove(key),
        }
    }

    /// Keep only the entries whose key `keep` accepts.
    pub(crate) fn retain(&mut self, mut keep: impl FnMut(&Name) -> bool) {
        match &mut self.0 {
            Repr::Small(e) => e.retain(|(k, _)| keep(k)),
            Repr::Large(l) => {
                l.entries.retain(|(k, _)| keep(k));
                self.reindex();
            }
        }
    }

    /// Put the entries in the form their number calls for, indexed afresh.
    #[cold]
    #[inline(never)]
    fn reindex(&mut self) {
        let entries = match std::mem::take(self).0 {
            Repr::Small(e) => e,
            Repr::Large(l) => l.entries,
        };
        self.0 = if entries.len() > DICT_INDEX_LIMIT {
            let mut index = BTreeMap::new();
            for (i, (k, _)) in entries.iter().enumerate() {
                index.insert(Key(k.clone()), i);
            }
            Repr::Large(Box::new(Indexed { entries, index }))
        } else {
            Repr::Small(entries)
        };
    }

    fn entries(&self) -> &[(Name, Object)] {
        match &self.0 {
            Repr::Small(e) => e,
            Repr::Large(l) => &l.entries,
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (&Name, &Object)> {
        self.entries().iter().map(|(k, v)| (k, v))
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = (&Name, &mut Object)> {
        let entries = match &mut self.0 {
            Repr::Small(e) => e,
            Repr::Large(l) => &mut l.entries,
        };
        entries.iter_mut().map(|(k, v)| (&*k, v))
    }

    pub fn len(&self) -> usize {
        self.entries().len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries().is_empty()
    }
}

impl Default for Dict {
    fn default() -> Self {
        Dict::new()
    }
}

// Equality and Debug are about the entries; whether there is an index is not
// part of the value.
impl PartialEq for Dict {
    fn eq(&self, other: &Self) -> bool {
        self.entries() == other.entries()
    }
}

impl fmt::Debug for Dict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Dict").field(&self.entries()).finish()
    }
}

/// Where a stream's bytes live.
#[derive(Debug, Clone, PartialEq)]
pub enum StreamData {
    /// Still-encoded bytes inside the document's source buffer.
    Raw { offset: usize, len: usize },
    /// Bytes held in memory (new or replaced streams).
    Owned { bytes: Vec<u8>, encoded: bool },
    /// Still-encoded bytes inside another document's source buffer: a
    /// merge shares its inputs' bytes instead of copying them (#53).
    Shared {
        buf: SharedBuf,
        offset: usize,
        len: usize,
    },
}

impl StreamData {
    /// Whether the bytes are still filter-encoded.
    pub fn is_encoded(&self) -> bool {
        !matches!(self, StreamData::Owned { encoded: false, .. })
    }
}

/// A document's source bytes, shared. Equal only to the same buffer, so
/// comparing streams never compares whole files.
#[derive(Clone)]
pub struct SharedBuf(pub std::sync::Arc<Vec<u8>>);

impl PartialEq for SharedBuf {
    fn eq(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }
}

impl std::fmt::Debug for SharedBuf {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SharedBuf({} bytes)", self.0.len())
    }
}

/// A stream object: its dictionary plus a handle to its data.
#[derive(Debug, Clone, PartialEq)]
pub struct Stream {
    pub dict: Dict,
    pub data: StreamData,
}

/// Any PDF object.
#[derive(Debug, Clone, PartialEq)]
pub enum Object {
    Null,
    Bool(bool),
    Integer(i64),
    Real(f64),
    Name(Name),
    String(PdfString),
    Array(Vec<Object>),
    Dict(Dict),
    Stream(Box<Stream>),
    Ref(ObjId),
}

impl Object {
    pub fn as_dict(&self) -> Option<&Dict> {
        match self {
            Object::Dict(d) => Some(d),
            Object::Stream(s) => Some(&s.dict),
            _ => None,
        }
    }

    pub fn as_integer(&self) -> Option<i64> {
        match self {
            Object::Integer(i) => Some(*i),
            _ => None,
        }
    }

    pub fn as_name(&self) -> Option<&[u8]> {
        match self {
            Object::Name(n) => Some(n.as_bytes()),
            _ => None,
        }
    }

    pub fn as_ref_id(&self) -> Option<ObjId> {
        match self {
            Object::Ref(id) => Some(*id),
            _ => None,
        }
    }
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(std::mem::size_of::<Object>() == 32);
#[cfg(target_pointer_width = "32")]
const _: () = assert!(std::mem::size_of::<Object>() == 24);
// The index must not cost ordinary dictionaries any space.
const _: () = assert!(std::mem::size_of::<Dict>() == std::mem::size_of::<Entries>());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn object_size_stays_compact() {
        #[cfg(target_pointer_width = "64")]
        assert_eq!(std::mem::size_of::<Object>(), 32);
        #[cfg(target_pointer_width = "32")]
        assert_eq!(std::mem::size_of::<Object>(), 24);
    }

    fn is_large(d: &Dict) -> bool {
        matches!(d.0, Repr::Large(_))
    }

    // Short names are inline, long ones on the heap; both must be found.
    fn key(n: u64) -> Name {
        if n.is_multiple_of(5) {
            Name::new(format!("AKeyTooLongToBeStoredInline{n}"))
        } else {
            Name::new(format!("K{n}"))
        }
    }

    fn filled(keys: std::ops::Range<u64>) -> Dict {
        let mut d = Dict::new();
        for k in keys {
            d.push_new(key(k), Object::Integer(k as i64));
        }
        d
    }

    fn assert_matches_model(d: &Dict, model: &[(Name, Object)]) {
        assert_eq!(d.len(), model.len());
        assert_eq!(d.is_empty(), model.is_empty());
        assert!(d.iter().eq(model.iter().map(|(k, v)| (k, v))));
        for (k, v) in model {
            assert_eq!(d.get(k.as_bytes()), Some(v), "{k:?}");
        }
        if let Repr::Large(l) = &d.0 {
            assert_eq!(l.index.len(), l.entries.len());
        }
    }

    #[test]
    fn index_starts_past_the_limit() {
        let limit = DICT_INDEX_LIMIT as u64;
        let mut d = filled(0..limit);
        assert!(!is_large(&d));
        d.insert(key(0), Object::Null);
        assert!(!is_large(&d));
        d.insert(key(limit), Object::Null);
        assert!(is_large(&d));
    }

    #[test]
    #[allow(clippy::arithmetic_side_effects)]
    fn large_dict_behaves_like_a_list() {
        let mut d = Dict::new();
        let mut model: Vec<(Name, Object)> = Vec::new();
        let mut seed = 1u64;
        let mut random = move |n: u64| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) % n
        };
        let (mut indexed, mut dropped) = (0, 0);
        for step in 0..20_000u64 {
            let was_large = is_large(&d);
            let k = key(random(300));
            let value = Object::Integer(step as i64);
            let at = model.iter().position(|(m, _)| *m == k);
            // Alternately grow and shrink, to cross the limit both ways.
            let growing = (step / 1000).is_multiple_of(2);
            match random(10) {
                0..=4 if growing => {
                    let old = at.map(|i| std::mem::replace(&mut model[i].1, value.clone()));
                    if at.is_none() {
                        model.push((k.clone(), value.clone()));
                    }
                    assert_eq!(d.insert(k, value), old);
                }
                0..=4 | 6 => {
                    let old = at.map(|i| model.remove(i).1);
                    assert_eq!(d.remove(k.as_bytes()), old);
                }
                5 => {
                    if at.is_none() {
                        model.push((k.clone(), value.clone()));
                        d.push_new(k, value);
                    }
                }
                7 => {
                    assert_eq!(d.get(k.as_bytes()), at.map(|i| &model[i].1));
                }
                8 => {
                    assert_eq!(d.get_mut(k.as_bytes()).is_some(), at.is_some());
                    if let (Some(slot), Some(i)) = (d.get_mut(k.as_bytes()), at) {
                        *slot = value.clone();
                        model[i].1 = value;
                    }
                }
                9 if random(20) == 0 => {
                    // Now and then drop most entries, else only a few.
                    let sparse = random(3) == 0;
                    let gone: Vec<Name> = model
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| {
                            if sparse {
                                !i.is_multiple_of(8)
                            } else {
                                i.is_multiple_of(17)
                            }
                        })
                        .map(|(_, (m, _))| m.clone())
                        .collect();
                    model.retain(|(m, _)| !gone.contains(m));
                    d.retain(|m| !gone.contains(m));
                    for m in &gone {
                        assert_eq!(d.get(m.as_bytes()), None);
                    }
                }
                _ => {
                    for (_, v) in d.iter_mut() {
                        *v = value.clone();
                    }
                    for (_, v) in &mut model {
                        *v = value.clone();
                    }
                }
            }
            indexed += u32::from(!was_large && is_large(&d));
            dropped += u32::from(was_large && !is_large(&d));
            assert_matches_model(&d, &model);
        }
        assert!(indexed > 1 && dropped > 1, "{indexed} {dropped}");
    }

    #[test]
    fn equality_ignores_the_index() {
        let mut large = filled(0..100);
        for k in 10..100 {
            large.remove(key(k).as_bytes());
        }
        let small = filled(0..10);
        assert!(is_large(&large) && !is_large(&small));
        assert_eq!(large, small);
        assert_eq!(small, large);
        assert_eq!(format!("{large:?}"), format!("{small:?}"));
        // Order still counts.
        large.remove(key(0).as_bytes());
        large.insert(key(0), Object::Integer(0));
        assert_ne!(large, small);
    }

    #[test]
    fn duplicates_in_a_large_dict_replace_in_place() {
        let mut d = filled(0..100);
        assert!(is_large(&d));
        for k in [0, 5, 99] {
            let old = d.insert(key(k), Object::Null);
            assert_eq!(old, Some(Object::Integer(k as i64)));
        }
        assert_eq!(d.len(), 100);
        assert!(d.iter().map(|(k, _)| k.clone()).eq((0..100).map(key)));
        assert_eq!(d.get(key(5).as_bytes()), Some(&Object::Null));
        assert_eq!(d.get(b"K100"), None);
    }

    #[test]
    fn large_dict_clone_is_independent() {
        let a = filled(0..100);
        let mut b = a.clone();
        b.remove(key(1).as_bytes());
        b.insert(key(2), Object::Null);
        b.insert(key(100), Object::Null);
        assert_eq!(a, filled(0..100));
        assert_eq!(a.get(key(1).as_bytes()), Some(&Object::Integer(1)));
        assert_eq!(a.get(key(100).as_bytes()), None);
        assert_eq!(b.get(key(99).as_bytes()), Some(&Object::Integer(99)));
    }
}
