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

use std::collections::{BTreeMap, BTreeSet};

use crate::document::Document;
use crate::error::Result;
use crate::object::{Dict, Name, ObjId, Object};
use crate::pagetree::Page;

use super::{Copier, out_dict};

/// Deepest element nesting followed.
const MAX_DEPTH: u32 = 256;
/// Most structure elements read from one source.
const MAX_ELEMS: usize = 2_000_000;
/// Most number-tree entries read.
const MAX_NUMS: usize = 4_000_000;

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

struct Pruner<'a> {
    src: &'a Document,
    kept_pages: &'a BTreeSet<ObjId>,
    /// Element id → kept (and strong)?
    memo: BTreeMap<ObjId, Option<bool>>,
    overrides: BTreeMap<ObjId, Object>,
}

impl Pruner<'_> {
    fn page_kept(&self, pg: Option<ObjId>) -> bool {
        pg.is_some_and(|p| self.kept_pages.contains(&p))
    }

    fn own_pg(d: &Dict, pg: Option<ObjId>) -> Option<ObjId> {
        d.get(b"Pg").and_then(Object::as_ref_id).or(pg)
    }

    /// Pruned value of a `/K` entry (source terms) and whether it holds
    /// content on a kept page ("strong"); `None` when nothing is kept.
    /// Elements with no content at all are kept but weak: they stay when a
    /// sibling keeps their parent, and never keep it alone.
    fn value(&mut self, v: &Object, pg: Option<ObjId>, depth: u32) -> Option<(Object, bool)> {
        if depth > MAX_DEPTH {
            return None;
        }
        match v {
            Object::Integer(_) => self.page_kept(pg).then(|| (v.clone(), true)),
            Object::Array(a) => {
                let kept: Vec<(Object, bool)> = a
                    .iter()
                    .filter_map(|x| self.value(x, pg, depth.saturating_add(1)))
                    .collect();
                let strong = kept.iter().any(|(_, s)| *s);
                strong.then(|| {
                    (
                        Object::Array(kept.into_iter().map(|(o, _)| o).collect()),
                        true,
                    )
                })
            }
            Object::Ref(id) => {
                let d = self.src.get(*id).ok()?.as_dict()?.clone();
                if is_elem(&d) {
                    if let Some(k) = self.memo.get(id) {
                        return k.map(|strong| (v.clone(), strong));
                    }
                    if self.memo.len() >= MAX_ELEMS {
                        return None;
                    }
                    // Mark first so a cycle back to this element ends.
                    self.memo.insert(*id, None);
                    let (pruned, strong) = self.elem(&d, pg, depth)?;
                    self.memo.insert(*id, Some(strong));
                    self.overrides.insert(*id, Object::Dict(pruned));
                    Some((v.clone(), strong))
                } else {
                    self.page_kept(Self::own_pg(&d, pg))
                        .then(|| (v.clone(), true))
                }
            }
            Object::Dict(d) if is_elem(d) => {
                self.elem(d, pg, depth).map(|(d, s)| (Object::Dict(d), s))
            }
            Object::Dict(d) => self
                .page_kept(Self::own_pg(d, pg))
                .then(|| (v.clone(), true)),
            _ => None,
        }
    }

    fn elem(&mut self, d: &Dict, pg: Option<ObjId>, depth: u32) -> Option<(Dict, bool)> {
        let pg = Self::own_pg(d, pg);
        let k = match d.get(b"K") {
            Some(k @ Object::Ref(r)) if !matches!(self.src.get(*r), Ok(Object::Dict(_))) => {
                self.src.resolve(k).ok()?.clone()
            }
            Some(k) => k.clone(),
            None => Object::Null,
        };
        let empty = match &k {
            Object::Null => true,
            Object::Array(a) => a.is_empty(),
            _ => false,
        };
        let mut d = d.clone();
        let strong = if empty {
            if pg.is_some() && !self.page_kept(pg) {
                return None;
            }
            false
        } else {
            let (kept, strong) = self.value(&k, pg, depth.saturating_add(1))?;
            d.insert(Name::from("K"), kept);
            strong
        };
        if d.get(b"Pg")
            .and_then(Object::as_ref_id)
            .is_some_and(|p| !self.kept_pages.contains(&p))
        {
            d.remove(b"Pg");
        }
        Some((d, strong))
    }
}

/// Plan the structure tree of one input. `None` when it is untagged.
/// Call after its pages have output ids and before they are copied.
pub(super) fn plan(
    copier: &mut Copier<'_>,
    out: &mut Document,
    selected: &[&Page],
    page_ids: &[ObjId],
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
    let mut kept_pages: BTreeSet<ObjId> = BTreeSet::new();
    kept_pages.extend(first.keys().copied());
    let mut p = Pruner {
        src,
        kept_pages: &kept_pages,
        memo: BTreeMap::new(),
        overrides: BTreeMap::new(),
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
                Some((Object::Array(a), true)) => a,
                Some((one, true)) => vec![one],
                _ => Vec::new(),
            }
        }
        None => Vec::new(),
    };
    let (memo, overrides) = (p.memo, p.overrides);
    for (id, kept) in &memo {
        if kept.is_none() {
            copier.blocked.insert(*id);
        }
        copier.struct_elems.insert(*id);
    }
    copier.overrides.extend(overrides);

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
    let tree = root
        .get(b"ParentTree")
        .map(|t| num_tree(src, t))
        .unwrap_or_default();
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
            && let Some(v) = tree.get(k)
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
                && let Some(v) = tree.get(k)
                && !copier.struct_parent.contains_key(aid)
            {
                let nk = next(acc);
                copier.struct_parent.insert(*aid, nk);
                entries.push((nk, v.clone()));
            }
        }
    }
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
    // shared with a later input of the same document.
    let mut before: BTreeSet<ObjId> = BTreeSet::new();
    before.extend(copier.map.keys().copied());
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
    let new: Vec<ObjId> = copier
        .map
        .keys()
        .filter(|k| !before.contains(k))
        .copied()
        .collect();
    copier.struct_elems.extend(new);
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
