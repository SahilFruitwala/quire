//! The logical structure tree (tagging) carried through merge (D34).
//!
//! Per tagged input, the structure elements are pruned to the content on
//! kept pages: marked-content references (MCIDs, `/MCR`) and object
//! references (`/OBJR`) are kept when their page is in the output, and an
//! element is kept when anything below it is. The kept top-level elements
//! of every input become kids of one output `/StructTreeRoot` (each
//! source root maps to it, so `/P` links follow). `/StructParents` of the
//! first copy of each kept page and `/StructParent` of its annotations get
//! new keys in one rebuilt `/ParentTree`. `/RoleMap` and `/ClassMap` merge
//! with the first input winning on a clash. `/IDTree` is not rebuilt (the
//! elements keep their `/ID`). `/MarkInfo /Marked true` is set only when
//! every input is tagged.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::document::Document;
use crate::error::Result;
use crate::object::{Dict, IdMap, IdSet, Name, ObjId, Object};
use crate::pagetree::Page;
use crate::writer::write_object;

use super::{Copier, out_dict};

/// Deepest element nesting followed.
const MAX_DEPTH: u32 = 256;
/// Most structure elements read from one source.
const MAX_ELEMS: usize = 2_000_000;
/// Most number-tree entries read.
const MAX_NUMS: usize = 4_000_000;
/// Largest attribute object compared with others, and most kept to compare.
const MAX_ATTR_SIZE: usize = 512;
const MAX_ATTRS: usize = 1 << 14;

/// The attribute objects copied for the trees of the inputs so far, by
/// their written form (D250).
#[derive(Default)]
pub(super) struct Attrs(BTreeMap<Vec<u8>, Object>);

impl Attrs {
    /// What `o` is looked up by; `None` unless it is a small attribute
    /// object (a dictionary with an `/O` name, ISO 32000-1 §14.7.5) that
    /// refers to nothing, so that any equal one can stand for it. Elements
    /// and what has a parent-tree key stay their own.
    pub(super) fn key(o: &Object) -> Option<Vec<u8>> {
        let Object::Dict(d) = o else {
            return None;
        };
        let mut room = MAX_ATTR_SIZE;
        if !matches!(d.get(b"O"), Some(Object::Name(_)))
            || is_elem(d)
            || d.get(b"StructParent").is_some()
            || !direct_and_small(o, &mut room)
        {
            return None;
        }
        let mut key = Vec::new();
        write_object(&mut key, o);
        // A short real can be hundreds of digits long.
        (key.len() <= 2 * MAX_ATTR_SIZE).then_some(key)
    }

    pub(super) fn get(&self, key: &[u8]) -> Option<ObjId> {
        self.0.get(key).and_then(Object::as_ref_id)
    }

    pub(super) fn add(&mut self, key: Vec<u8>, id: ObjId) {
        if self.0.len() < MAX_ATTRS {
            self.0.insert(key, Object::Ref(id));
        }
    }
}

/// Whether `o` holds no reference or stream, and its values and bytes of
/// names and strings fit in `room`.
fn direct_and_small(o: &Object, room: &mut usize) -> bool {
    let bytes = match o {
        Object::Ref(_) | Object::Stream(_) => return false,
        Object::Name(n) => n.as_bytes().len(),
        Object::String(s) => s.bytes.len(),
        _ => 0,
    };
    let Some(left) = room.checked_sub(bytes.saturating_add(1)) else {
        return false;
    };
    *room = left;
    match o {
        Object::Array(a) => a.iter().all(|x| direct_and_small(x, room)),
        Object::Dict(d) => d.iter().all(|(k, v)| {
            let left = room.checked_sub(k.as_bytes().len());
            *room = left.unwrap_or(0);
            left.is_some() && direct_and_small(v, room)
        }),
        _ => true,
    }
}

/// The output structure tree, built up over the inputs (output terms).
#[derive(Default)]
pub(super) struct Acc {
    /// The output root, allocated when the first tagged input arrives.
    root: Option<ObjId>,
    kids: Vec<Object>,
    parent_tree: Vec<(i64, Object)>,
    next_key: i64,
    role_map: Option<Dict>,
    class_map: Option<Dict>,
    /// Inputs seen, and how many had `/MarkInfo /Marked true`.
    inputs: usize,
    marked: usize,
    /// Role/class map names dropped because an earlier input used them.
    pub clashes: usize,
    attrs: Attrs,
}

/// What one input contributes, decided before its pages are copied.
pub(super) struct Plan {
    /// Kept top-level kids of the source root (source terms).
    kids: Vec<Object>,
    /// (new key, source parent-tree value) to copy.
    entries: Vec<(i64, Object)>,
    /// New `/StructParents` per output page id.
    pub page_keys: BTreeMap<ObjId, i64>,
    role_map: Option<Object>,
    class_map: Option<Object>,
}

/// A source's parent tree: its index's, or read for one merge.
enum Tree {
    Shared(Arc<Index>),
    Own(BTreeMap<i64, Object>),
}

impl Tree {
    fn get(&self, k: i64) -> Option<&Object> {
        match self {
            Tree::Shared(ix) => ix.parent_tree.get(&k),
            Tree::Own(m) => m.get(&k),
        }
    }
}

/// New parent-tree keys for the XObjects an input's pages use (their own
/// `/StructParent` or `/StructParents`), given as the copier meets them.
pub(crate) struct XKeys {
    tree: Tree,
    next: i64,
    /// (new key, source parent-tree value) to copy.
    entries: Vec<(i64, Object)>,
}

impl XKeys {
    /// The new key for source key `k`; `None` when the tree has no entry.
    pub(crate) fn add(&mut self, k: i64) -> Option<i64> {
        let v = self.tree.get(k)?.clone();
        let nk = self.next;
        self.next = self.next.saturating_add(1);
        self.entries.push((nk, v));
        Some(nk)
    }
}

fn is_elem(d: &Dict) -> bool {
    d.get(b"S").is_some()
        && !matches!(
            d.get(b"Type").and_then(Object::as_name),
            Some(b"MCR" | b"OBJR")
        )
}

/// Every (key, value) pair of a number tree.
pub(crate) fn num_tree(src: &Document, root: &Object) -> BTreeMap<i64, Object> {
    let mut out = BTreeMap::new();
    let mut stack = vec![(root.clone(), 0u32)];
    let mut seen = BTreeSet::new();
    while let Some((node, depth)) = stack.pop() {
        if let Object::Ref(id) = node
            && !seen.insert(id)
        {
            continue;
        }
        let Some(d) = src.resolve(&node).ok().and_then(Object::as_dict) else {
            continue;
        };
        if let Ok(Object::Array(pairs)) = src.get_key(d, b"Nums") {
            for [key, value] in pairs.as_chunks::<2>().0 {
                if let Ok(Object::Integer(k)) = src.resolve(key) {
                    if out.len() >= MAX_NUMS {
                        return out;
                    }
                    out.entry(*k).or_insert_with(|| value.clone());
                }
            }
        }
        if depth < 64
            && let Ok(Object::Array(kids)) = src.get_key(d, b"Kids")
        {
            for kid in kids.iter().rev() {
                stack.push((kid.clone(), depth.saturating_add(1)));
            }
        }
    }
    out
}

/// What [`plan`] needs from a source's structure tree regardless of which
/// pages are kept, built on a document's second merge and cached on it
/// (D139), so that splitting a tagged file page by page doesn't walk its
/// whole tree once per page. A single merge doesn't build it: that would
/// cost more than the one walk it saves. Nor does a merge that keeps every
/// page, however often it is repeated: it skips no subtree (D181).
#[derive(Default)]
pub(crate) struct Index {
    /// Per structure element (by object id): every `/Pg` in its subtree.
    /// Built here, then moved to `elems`.
    pages: BTreeMap<ObjId, Vec<ObjId>>,
    /// Elements that the pruner may keep as weak (content-free) when none
    /// of their pages is kept: those with an empty `/K`, or whose `/K` is
    /// one such element or an array of them. Others are dropped then.
    weak: BTreeSet<ObjId>,
    /// `pages` and `weak` as one list sorted by id, for one binary search
    /// per lookup (the pruner checks every kid of every kept element).
    elems: Vec<(ObjId, bool, Box<[ObjId]>)>,
    /// The `/ParentTree`, read in full.
    parent_tree: BTreeMap<i64, Object>,
    /// A cycle or a limit was met: page sets may be incomplete, so no
    /// subtree is skipped.
    partial: bool,
}

impl std::fmt::Debug for Index {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Index({} elements)", self.elems.len())
    }
}

impl Index {
    /// Is `id` a structure element of the tree?
    pub(crate) fn has(&self, id: ObjId) -> bool {
        self.find(id).is_some()
    }

    /// Whether `id` is an element that may be kept as weak, and its pages.
    fn find(&self, id: ObjId) -> Option<(bool, &[ObjId])> {
        let i = self.elems.binary_search_by(|e| e.0.cmp(&id)).ok()?;
        self.elems.get(i).map(|(_, w, p)| (*w, &**p))
    }

    /// The cached index, built on the second call for `src`. With `build`
    /// false (every page of the source is kept) none is built and the call
    /// doesn't count: nothing could be skipped, so the walk would cost more
    /// than it saves (D181).
    fn get(src: &Document, build: bool) -> Option<Arc<Index>> {
        if let Some(ix) = src.struct_index.get() {
            return Some(Arc::clone(ix));
        }
        if !build || !src.struct_merged.replace(true) {
            return None;
        }
        let ix = Arc::new(Index::build(src));
        Some(Arc::clone(src.struct_index.get_or_init(|| ix)))
    }

    fn build(src: &Document) -> Index {
        let mut ix = Index::default();
        let Some(root) = src
            .catalog()
            .ok()
            .and_then(|c| c.get(b"StructTreeRoot"))
            .and_then(|r| src.resolve(r).ok())
            .and_then(Object::as_dict)
        else {
            return ix;
        };
        if let Some(t) = root.get(b"ParentTree") {
            ix.parent_tree = num_tree(src, t);
        }
        if let Some(k) = root.get(b"K") {
            let k = match k {
                Object::Ref(r) if !matches!(src.get(*r), Ok(Object::Dict(_))) => {
                    src.resolve(k).ok().cloned().unwrap_or(Object::Null)
                }
                _ => k.clone(),
            };
            let mut busy = BTreeSet::new();
            let mut acc = BTreeSet::new();
            ix.walk(src, &k, 0, &mut busy, &mut acc);
        }
        let pages = std::mem::take(&mut ix.pages);
        ix.elems = pages
            .into_iter()
            .map(|(id, p)| (id, ix.weak.contains(&id), p.into_boxed_slice()))
            .collect();
        ix.weak = BTreeSet::new();
        ix
    }

    /// Add every `/Pg` under `v` to `acc`, recording each element reached
    /// by reference. Follows the same values as [`Pruner::value`].
    fn walk(
        &mut self,
        src: &Document,
        v: &Object,
        depth: u32,
        busy: &mut BTreeSet<ObjId>,
        acc: &mut BTreeSet<ObjId>,
    ) {
        if depth > MAX_DEPTH {
            self.partial = true;
            return;
        }
        match v {
            Object::Array(a) => {
                for x in a {
                    self.walk(src, x, depth.saturating_add(1), busy, acc);
                }
            }
            Object::Ref(id) => {
                let Some(d) = src.get(*id).ok().and_then(Object::as_dict) else {
                    return;
                };
                if !is_elem(d) {
                    acc.extend(d.get(b"Pg").and_then(Object::as_ref_id));
                    return;
                }
                if let Some(p) = self.pages.get(id) {
                    acc.extend(p.iter().copied());
                    return;
                }
                if self.pages.len() >= MAX_ELEMS || !busy.insert(*id) {
                    self.partial = true;
                    return;
                }
                let mut own = BTreeSet::new();
                let weak = self.elem(src, d, depth, busy, &mut own);
                if weak {
                    self.weak.insert(*id);
                }
                acc.extend(own.iter().copied());
                self.pages.insert(*id, own.into_iter().collect());
                busy.remove(id);
            }
            Object::Dict(d) if is_elem(d) => {
                self.elem(src, d, depth, busy, acc);
            }
            Object::Dict(d) => acc.extend(d.get(b"Pg").and_then(Object::as_ref_id)),
            _ => {}
        }
    }

    /// Walk an element's `/K`; returns whether it may be kept as weak.
    fn elem(
        &mut self,
        src: &Document,
        d: &Dict,
        depth: u32,
        busy: &mut BTreeSet<ObjId>,
        acc: &mut BTreeSet<ObjId>,
    ) -> bool {
        acc.extend(d.get(b"Pg").and_then(Object::as_ref_id));
        let k = match d.get(b"K") {
            Some(k @ Object::Ref(r)) if !matches!(src.get(*r), Ok(Object::Dict(_))) => {
                src.resolve(k).ok().cloned().unwrap_or(Object::Null)
            }
            Some(k) => k.clone(),
            None => Object::Null,
        };
        match &k {
            Object::Null => return true,
            Object::Array(a) if a.is_empty() => return true,
            _ => {}
        }
        self.walk(src, &k, depth.saturating_add(1), busy, acc);
        let weak = |x: &Object| match x {
            Object::Ref(id) => self.weak.contains(id),
            Object::Dict(c) => is_elem(c),
            _ => false,
        };
        match &k {
            Object::Array(a) => a.iter().all(weak),
            k => weak(k),
        }
    }
}

struct Pruner<'a> {
    src: &'a Document,
    kept_pages: &'a IdSet,
    /// Element id → kept (and strong)?
    memo: IdMap<Option<bool>>,
    /// Elements whose pruned dictionary differs from the source's.
    overrides: IdMap<Object>,
    index: Option<&'a Index>,
    /// Annotations on kept pages that merge drops (links to pages not in
    /// the output, widgets without their form): their `/OBJR`s go too.
    dropped_annots: &'a IdSet,
}

impl<'a> Pruner<'a> {
    fn page_kept(&self, pg: Option<ObjId>) -> bool {
        pg.is_some_and(|p| self.kept_pages.contains(&p))
    }

    fn own_pg(d: &Dict, pg: Option<ObjId>) -> Option<ObjId> {
        d.get(b"Pg").and_then(Object::as_ref_id).or(pg)
    }

    /// Whether a marked-content or object reference is kept: its page is,
    /// and for an `/OBJR`, its object isn't an annotation merge drops.
    fn keeps_ref(&self, d: &Dict, pg: Option<ObjId>) -> bool {
        self.page_kept(Self::own_pg(d, pg))
            && !d
                .get(b"Obj")
                .and_then(Object::as_ref_id)
                .is_some_and(|o| self.dropped_annots.contains(&o))
    }

    /// Pruned value of a `/K` entry (source terms) and whether it holds
    /// content on a kept page ("strong"); `None` when nothing is kept.
    /// Inside `Some((changed, strong))`, `changed` is `None` when `v` is
    /// kept as is, avoiding allocations and clones on unchanged subtrees.
    /// Elements with no content at all are kept but weak: they stay when a
    /// sibling keeps their parent, and never keep it alone.
    fn value(
        &mut self,
        v: &Object,
        pg: Option<ObjId>,
        depth: u32,
    ) -> Option<(Option<Object>, bool)> {
        if depth > MAX_DEPTH {
            return None;
        }
        match v {
            Object::Integer(_) => self.page_kept(pg).then_some((None, true)),
            Object::Array(a) => {
                let mut kept: Option<Vec<Object>> = None;
                let mut kept_count = 0usize;
                let mut strong = false;
                for (i, x) in a.iter().enumerate() {
                    match self.value(x, pg, depth.saturating_add(1)) {
                        Some((changed, s)) => {
                            strong |= s;
                            kept_count = kept_count.saturating_add(1);
                            if let Some(out) = &mut kept {
                                out.push(changed.unwrap_or_else(|| x.clone()));
                            } else if let Some(cx) = changed {
                                let mut out = Vec::with_capacity(a.len());
                                out.extend_from_slice(a.get(..i).unwrap_or_default());
                                out.push(cx);
                                kept = Some(out);
                            }
                        }
                        None => {
                            if kept.is_none() {
                                let mut out = Vec::with_capacity(a.len());
                                out.extend_from_slice(a.get(..i).unwrap_or_default());
                                kept = Some(out);
                            }
                        }
                    }
                }
                // Kids all without content (a row of empty cells) keep
                // the array as weak; a kid dropped with its page drops it.
                let weak = kept_count > 0 && kept_count == a.len();
                (strong || weak).then(|| (kept.map(Object::Array), strong))
            }
            Object::Ref(id) => {
                // An element none of whose pages is kept (nor the page it
                // inherits) is dropped, unless it can be kept as weak:
                // skip its subtree (D139).
                if let Some(ix) = self.index
                    && !ix.partial
                    && let Some((false, pages)) = ix.find(*id)
                    && !pages.iter().any(|p| self.kept_pages.contains(p))
                    && !self.page_kept(pg)
                {
                    // Not memoised: the copier drops elements it never
                    // saw (`Copier::struct_index`), and the check is cheap.
                    return None;
                }
                if let Some(k) = self.memo.get(id) {
                    return k.map(|strong| (None, strong));
                }
                let src: &'a Document = self.src;
                let d = src.get(*id).ok()?.as_dict()?;
                if is_elem(d) {
                    if self.memo.len() >= MAX_ELEMS {
                        return None;
                    }
                    // Mark first so a cycle back to this element ends.
                    self.memo.insert(*id, None);
                    let (pruned, strong) = self.elem(d, pg, depth)?;
                    self.memo.insert(*id, Some(strong));
                    // An element that loses nothing is copied as it is.
                    if let Some(pruned) = pruned {
                        self.overrides.insert(*id, Object::Dict(pruned));
                    }
                    Some((None, strong))
                } else {
                    self.keeps_ref(d, pg).then_some((None, true))
                }
            }
            Object::Dict(d) if is_elem(d) => {
                let (pruned, strong) = self.elem(d, pg, depth)?;
                Some((pruned.map(Object::Dict), strong))
            }
            Object::Dict(d) => self.keeps_ref(d, pg).then_some((None, true)),
            _ => None,
        }
    }

    /// Prune one element. The dictionary is `None` when pruning left it as
    /// it is (the usual case when most pages are kept), so it isn't cloned.
    fn elem(&mut self, d: &Dict, pg: Option<ObjId>, depth: u32) -> Option<(Option<Dict>, bool)> {
        let pg = Self::own_pg(d, pg);
        let (k, resolved): (Cow<'_, Object>, bool) = match d.get(b"K") {
            Some(k @ Object::Ref(r)) if !matches!(self.src.get(*r), Ok(Object::Dict(_))) => {
                (Cow::Owned(self.src.resolve(k).ok()?.clone()), true)
            }
            Some(k) => (Cow::Borrowed(k), false),
            None => (Cow::Owned(Object::Null), false),
        };
        let empty = match &*k {
            Object::Null => true,
            Object::Array(a) => a.is_empty(),
            _ => false,
        };
        let mut new_k = None;
        let strong = if empty {
            if pg.is_some() && !self.page_kept(pg) {
                return None;
            }
            false
        } else {
            let (changed, strong) = self.value(&k, pg, depth.saturating_add(1))?;
            if let Some(kept) = changed {
                new_k = Some(kept);
            } else if resolved {
                new_k = Some(k.into_owned());
            }
            strong
        };
        let drop_pg = d
            .get(b"Pg")
            .and_then(Object::as_ref_id)
            .is_some_and(|p| !self.kept_pages.contains(&p));
        if new_k.is_none() && !drop_pg {
            return Some((None, strong));
        }
        let mut d = d.clone();
        if let Some(kept) = new_k {
            d.insert(Name::from("K"), kept);
        }
        if drop_pg {
            d.remove(b"Pg");
        }
        Some((Some(d), strong))
    }
}

/// Plan the structure tree of one input. `None` when it is untagged.
/// Call after its pages have output ids and before they are copied.
pub(super) fn plan(
    copier: &mut Copier<'_>,
    out: &mut Document,
    selected: &[&Page],
    page_ids: &[ObjId],
    total_pages: usize,
    acc: &mut Acc,
) -> Result<Option<Plan>> {
    let src = copier.src;
    let cat = src.catalog()?;
    acc.inputs = acc.inputs.saturating_add(1);
    let Some(root_ref) = cat.get(b"StructTreeRoot").and_then(Object::as_ref_id) else {
        return Ok(None);
    };
    let Ok(Object::Dict(root)) = src.get(root_ref) else {
        return Ok(None);
    };
    let root = root.clone();
    if let Ok(Object::Dict(mi)) = src.get_key(cat, b"MarkInfo")
        && src.get_key(mi, b"Marked").ok() == Some(&Object::Bool(true))
    {
        acc.marked = acc.marked.saturating_add(1);
    }

    // First copies only: a page selected twice shares its content (and so
    // its MCIDs), and only one copy can own them.
    let mut first: BTreeMap<ObjId, ObjId> = BTreeMap::new();
    for (page, id) in selected.iter().zip(page_ids) {
        if copier.page_map.get(&page.id) == Some(id) {
            first.insert(page.id, *id);
        }
    }
    let mut kept_pages: IdSet = IdSet::default();
    kept_pages.extend(first.keys().copied());
    let mut dropped_annots: IdSet = IdSet::default();
    for page in selected {
        if let Ok(Object::Array(annots)) = src.get_key(&page.dict, b"Annots") {
            for a in annots {
                if let Object::Ref(aid) = a
                    && let Ok(Object::Dict(ad)) = src.get(*aid)
                    && copier.drops_annot(ad).is_some()
                {
                    dropped_annots.insert(*aid);
                }
            }
        }
    }
    // Kept pages: when every page is kept the index could skip nothing.
    let index = Index::get(src, kept_pages.len() < total_pages);
    let mut p = Pruner {
        src,
        kept_pages: &kept_pages,
        memo: IdMap::default(),
        overrides: IdMap::default(),
        index: index.as_deref(),
        dropped_annots: &dropped_annots,
    };
    let kids = match root.get(b"K") {
        Some(k) => {
            let k = match k {
                Object::Ref(r) if !matches!(src.get(*r), Ok(Object::Dict(_))) => {
                    src.resolve(k)?.clone()
                }
                _ => k.clone(),
            };
            match p.value(&k, None, 0) {
                Some((changed, true)) => match changed.unwrap_or(k) {
                    Object::Array(a) => a,
                    one => vec![one],
                },
                _ => Vec::new(),
            }
        }
        None => Vec::new(),
    };
    let (memo, overrides) = (p.memo, p.overrides);
    copier.struct_elems.reserve(memo.len());
    for (id, kept) in &memo {
        if kept.is_none() {
            copier.blocked.insert(*id);
        }
        copier.struct_elems.insert(*id);
    }
    copier.overrides.extend(overrides);
    // Elements in skipped subtrees were never visited; they are dropped.
    if let Some(ix) = index.as_ref().filter(|ix| !ix.partial) {
        copier.struct_index = Some(Arc::clone(ix));
    }

    let out_root = match acc.root {
        Some(r) => r,
        None => {
            let r = out.add(Object::Null)?;
            acc.root = Some(r);
            r
        }
    };
    copier.map.insert(root_ref, out_root);

    // New parent-tree keys for kept pages and their annotations.
    let tree = match index {
        Some(ix) => Tree::Shared(ix),
        None => Tree::Own(
            root.get(b"ParentTree")
                .map(|t| num_tree(src, t))
                .unwrap_or_default(),
        ),
    };
    let mut entries = Vec::new();
    let mut page_keys = BTreeMap::new();
    let next = |acc: &mut Acc| {
        let k = acc.next_key;
        acc.next_key = acc.next_key.saturating_add(1);
        k
    };
    let mut done = BTreeSet::new();
    for page in selected {
        let Some(new_id) = first.get(&page.id) else {
            continue;
        };
        if !done.insert(page.id) {
            continue;
        }
        if let Some(Object::Integer(k)) = page.dict.get(b"StructParents")
            && let Some(v) = tree.get(*k)
        {
            let nk = next(acc);
            page_keys.insert(*new_id, nk);
            entries.push((nk, v.clone()));
        }
        let Ok(Object::Array(annots)) = src.get_key(&page.dict, b"Annots") else {
            continue;
        };
        for a in annots {
            if let Object::Ref(aid) = a
                && let Ok(Object::Dict(ad)) = src.get(*aid)
                && let Some(Object::Integer(k)) = ad.get(b"StructParent")
                && let Some(v) = tree.get(*k)
                && !copier.struct_parent.contains_key(aid)
                && !dropped_annots.contains(aid)
            {
                let nk = next(acc);
                copier.struct_parent.insert(*aid, nk);
                entries.push((nk, v.clone()));
            }
        }
    }
    // XObjects get theirs as they are copied.
    copier.xkeys = Some(XKeys {
        tree,
        next: acc.next_key,
        entries: Vec::new(),
    });
    Ok(Some(Plan {
        kids,
        entries,
        page_keys,
        role_map: root.get(b"RoleMap").cloned(),
        class_map: root.get(b"ClassMap").cloned(),
    }))
}

/// Copy the planned kids, parent-tree values and maps into `acc`.
pub(super) fn collect(
    copier: &mut Copier<'_>,
    out: &mut Document,
    plan: Plan,
    acc: &mut Acc,
) -> Result<()> {
    // Everything copied from here on belongs to this input's tree: never
    // shared with a later input of the same document, except attribute
    // objects, which are shared by content.
    copier.attrs = Some(std::mem::take(&mut acc.attrs));
    for k in &plan.kids {
        let c = copier.copy(k, out)?;
        if !matches!(c, Object::Null) {
            acc.kids.push(c);
        }
    }
    for (k, v) in &plan.entries {
        let c = copier.copy(v, out)?;
        acc.parent_tree.push((*k, c));
    }
    let rm = match &plan.role_map {
        Some(v) => Some(copier.copy(v, out)?),
        None => None,
    };
    let cm = match &plan.class_map {
        Some(v) => Some(copier.copy(v, out)?),
        None => None,
    };
    copier.drain(out)?;
    // Entries of the XObjects copied so far (with the pages, or reached
    // only from the tree).
    while let Some(xk) = copier.xkeys.as_mut() {
        let pending = std::mem::take(&mut xk.entries);
        if pending.is_empty() {
            acc.next_key = xk.next;
            copier.xkeys = None;
            break;
        }
        for (k, v) in &pending {
            let c = copier.copy(v, out)?;
            acc.parent_tree.push((*k, c));
        }
        copier.drain(out)?;
    }
    acc.attrs = copier.attrs.take().unwrap_or_default();
    for (slot, m) in [(&mut acc.role_map, rm), (&mut acc.class_map, cm)] {
        let Some(m) = m.and_then(|m| out_dict(out, &m)) else {
            continue;
        };
        match slot {
            None => *slot = Some(m),
            Some(mine) => {
                for (k, v) in m.iter() {
                    match mine.get(k.as_bytes()) {
                        None => {
                            mine.insert(k.clone(), v.clone());
                        }
                        Some(old) if old != v => acc.clashes = acc.clashes.saturating_add(1),
                        Some(_) => {}
                    }
                }
            }
        }
    }
    Ok(())
}

/// Write the output root; returns catalog entries to set.
pub(super) fn finish(acc: Acc, out: &mut Document) -> Result<Vec<(Name, Object)>> {
    let Some(root) = acc.root else {
        return Ok(Vec::new());
    };
    let mut d = Dict::new();
    d.insert(
        Name::from("Type"),
        Object::Name(Name::from("StructTreeRoot")),
    );
    d.insert(Name::from("K"), Object::Array(acc.kids));
    // No parent tree when it would be empty: inputs without one (against
    // the spec, but common) are then read by walking the tree, which an
    // empty one would stop (pdf.js does).
    if !acc.parent_tree.is_empty() {
        let mut nums = Vec::with_capacity(acc.parent_tree.len().saturating_mul(2));
        for (k, v) in acc.parent_tree {
            nums.push(Object::Integer(k));
            nums.push(v);
        }
        let mut pt = Dict::new();
        pt.insert(Name::from("Nums"), Object::Array(nums));
        let pt = out.add(Object::Dict(pt))?;
        d.insert(Name::from("ParentTree"), Object::Ref(pt));
        d.insert(
            Name::from("ParentTreeNextKey"),
            Object::Integer(acc.next_key),
        );
    }
    if let Some(m) = acc.role_map {
        d.insert(Name::from("RoleMap"), Object::Dict(m));
    }
    if let Some(m) = acc.class_map {
        d.insert(Name::from("ClassMap"), Object::Dict(m));
    }
    out.set(root, Object::Dict(d));
    let mut cat = vec![(Name::from("StructTreeRoot"), Object::Ref(root))];
    if acc.inputs > 0 && acc.marked == acc.inputs {
        let mut mi = Dict::new();
        mi.insert(Name::from("Marked"), Object::Bool(true));
        cat.push((Name::from("MarkInfo"), Object::Dict(mi)));
    }
    Ok(cat)
}
