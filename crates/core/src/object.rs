//! The PDF object model (D13).

use std::collections::{HashMap, HashSet};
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
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Dict(Vec<(Name, Object)>);

impl Dict {
    pub fn new() -> Self {
        Dict(Vec::new())
    }

    pub(crate) fn with_capacity(n: usize) -> Self {
        Dict(Vec::with_capacity(n))
    }

    /// A dictionary from `(key, value)` pairs; a later key replaces an
    /// earlier one.
    #[cfg_attr(target_arch = "wasm32", inline(never))]
    pub(crate) fn of(entries: Vec<(&str, Object)>) -> Self {
        let mut d = Dict(Vec::with_capacity(entries.len()));
        for (k, v) in entries {
            d.insert(Name::from(k), v);
        }
        d
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    pub fn get(&self, key: &[u8]) -> Option<&Object> {
        self.0
            .iter()
            .find(|(k, _)| k.as_bytes() == key)
            .map(|(_, v)| v)
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    pub fn get_mut(&mut self, key: &[u8]) -> Option<&mut Object> {
        self.0
            .iter_mut()
            .find(|(k, _)| k.as_bytes() == key)
            .map(|(_, v)| v)
    }

    /// Insert or replace. Returns the previous value if the key existed.
    #[cfg_attr(target_arch = "wasm32", inline(never))]
    pub fn insert(&mut self, key: Name, value: Object) -> Option<Object> {
        match self.get_mut(key.as_bytes()) {
            Some(slot) => Some(std::mem::replace(slot, value)),
            None => {
                self.0.push((key, value));
                None
            }
        }
    }

    /// Append an entry the caller knows is not present yet.
    pub(crate) fn push_new(&mut self, key: Name, value: Object) {
        self.0.push((key, value));
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    pub fn remove(&mut self, key: &[u8]) -> Option<Object> {
        let idx = self.0.iter().position(|(k, _)| k.as_bytes() == key)?;
        Some(self.0.remove(idx).1)
    }

    /// Keep only the entries whose key `keep` accepts.
    pub(crate) fn retain(&mut self, mut keep: impl FnMut(&Name) -> bool) {
        self.0.retain(|(k, _)| keep(k));
    }

    pub fn iter(&self) -> impl Iterator<Item = (&Name, &Object)> {
        self.0.iter().map(|(k, v)| (k, v))
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = (&Name, &mut Object)> {
        self.0.iter_mut().map(|(k, v)| (&*k, v))
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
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
}
