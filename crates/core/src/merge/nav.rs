//! Navigation carried through merge (D24): outlines, named destinations and
//! the destinations of internal links.
//!
//! Every internal destination (link `/Dest`, `GoTo` action `/D`, outline
//! item) is resolved in its source to an explicit `[page …]` array, so links
//! and outlines from different inputs can never clash on names. Named
//! destinations are still carried, in one output name tree, for references
//! from outside the document; on a name clash the first input wins.

use std::collections::{BTreeMap, BTreeSet};

use crate::document::Document;
use crate::error::Result;
use crate::object::{Dict, Name, ObjId, Object, PdfString};

use super::Copier;

/// Most named destinations read from one source.
const MAX_NAMES: usize = 1_000_000;
/// Most outline items read from one source.
const MAX_OUTLINE_ITEMS: usize = 1_000_000;
/// Deepest name-tree nesting followed.
const MAX_TREE_DEPTH: u32 = 64;
/// Entries per leaf of the output name tree.
const NAME_LEAF: usize = 64;

/// All named destinations of `src`: the name tree under `/Names /Dests`
/// (PDF 1.2) and the catalog `/Dests` dictionary (PDF 1.1), as explicit
/// destination arrays in source terms. Broken entries are skipped; the tree
/// wins over the dictionary on a duplicate name.
pub(super) fn named_dests(src: &Document) -> BTreeMap<Vec<u8>, Vec<Object>> {
    let mut out = BTreeMap::new();
    let Ok(cat) = src.catalog() else {
        return out;
    };
    let tree = src
        .get_key(cat, b"Names")
        .ok()
        .and_then(Object::as_dict)
        .and_then(|n| n.get(b"Dests"));
    if let Some(root) = tree {
        for (key, value) in name_tree(src, root) {
            if let Some(arr) = dest_array(src, &value) {
                out.entry(key).or_insert(arr);
            }
        }
    }
    if let Some(dests) = src.get_key(cat, b"Dests").ok().and_then(Object::as_dict) {
        for (name, value) in dests.iter() {
            if out.len() >= MAX_NAMES {
                break;
            }
            if !out.contains_key(name.as_bytes())
                && let Some(arr) = dest_array(src, value)
            {
                out.insert(name.as_bytes().to_vec(), arr);
            }
        }
    }
    out
}

/// Every (key, value) pair of a name tree, in tree order (at most
/// `MAX_NAMES`; loops and shared nodes visited once, depth capped).
pub(super) fn name_tree(src: &Document, root: &Object) -> Vec<(Vec<u8>, Object)> {
    let mut out = Vec::new();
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
        if let Ok(Object::Array(pairs)) = src.get_key(d, b"Names") {
            for [key, value] in pairs.as_chunks::<2>().0 {
                let key = match src.resolve(key) {
                    Ok(Object::String(s)) => s.bytes.clone(),
                    Ok(Object::Name(n)) => n.as_bytes().to_vec(),
                    _ => continue,
                };
                if out.len() >= MAX_NAMES {
                    return out;
                }
                out.push((key, value.clone()));
            }
        }
        if depth < MAX_TREE_DEPTH
            && let Ok(Object::Array(kids)) = src.get_key(d, b"Kids")
        {
            for kid in kids.iter().rev() {
                stack.push((kid.clone(), depth.saturating_add(1)));
            }
        }
    }
    out
}

/// A destination value as an explicit array: the array itself, or the `/D`
/// of a destination dictionary.
fn dest_array(src: &Document, v: &Object) -> Option<Vec<Object>> {
    match src.resolve(v).ok()? {
        Object::Array(a) => Some(a.clone()),
        Object::Dict(d) => match src.get_key(d, b"D").ok()? {
            Object::Array(a) => Some(a.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// Where an internal destination leads in the output.
pub(super) enum Target {
    /// Not an internal destination (URI, launch, remote GoTo, …): kept as is.
    Other,
    /// An internal destination whose page is not in the output.
    Lost,
    /// An internal destination, as an explicit array in source terms whose
    /// page is in the output.
    Page(Vec<Object>),
}

impl Copier<'_> {
    /// Resolve a destination (array, name, string or destination dictionary)
    /// to an explicit array whose page is in the output.
    pub(super) fn explicit_dest(&self, dest: &Object) -> Option<Vec<Object>> {
        let arr = match self.src.resolve(dest).ok()? {
            Object::String(s) => self.names.get(&s.bytes)?.clone(),
            Object::Name(n) => self.names.get(n.as_bytes())?.clone(),
            other => dest_array(self.src, other)?,
        };
        match arr.first() {
            Some(Object::Ref(p)) if self.page_map.contains_key(p) => Some(arr),
            _ => None,
        }
    }

    /// The target of a link annotation or outline item (`/Dest`, or `/A` of
    /// type GoTo), and the GoTo action dictionary when that is where it came
    /// from.
    pub(super) fn target(&self, item: &Dict) -> (Target, Option<Dict>) {
        if let Some(dest) = item.get(b"Dest") {
            return (
                self.explicit_dest(dest).map_or(Target::Lost, Target::Page),
                None,
            );
        }
        let Some(action) = item
            .get(b"A")
            .and_then(|a| self.src.resolve(a).ok())
            .and_then(Object::as_dict)
        else {
            return (Target::Other, None);
        };
        if action.get(b"S").and_then(Object::as_name) != Some(b"GoTo") {
            return (Target::Other, None);
        }
        let t = action
            .get(b"D")
            .and_then(|d| self.explicit_dest(d))
            .map_or(Target::Lost, Target::Page);
        (t, Some(action.clone()))
    }

    /// `item` with its internal destination replaced by the explicit array
    /// (direct, so nothing is shared with another input's copy).
    pub(super) fn with_explicit(item: &Dict, arr: Vec<Object>, action: Option<Dict>) -> Dict {
        let mut d = item.clone();
        match action {
            Some(mut a) => {
                a.insert(Name::from("D"), Object::Array(arr));
                // A chained /Next action is not followed (it may lead anywhere).
                a.remove(b"Next");
                d.insert(Name::from("A"), Object::Dict(a));
            }
            None => {
                d.insert(Name::from("Dest"), Object::Array(arr));
            }
        }
        d
    }
}

/// A top-level outline item of one input, written except for its links to
/// the output outline root and its siblings.
pub(super) struct TopItem {
    pub id: ObjId,
    pub dict: Dict,
    /// Items it shows at the top level when the outline opens: itself plus
    /// its visible descendants if it is open.
    pub visible: i64,
}

struct Node {
    dict: Dict,
    kids: Vec<usize>,
}

/// Copy the outline of the current input onto the output. Items whose
/// destination page is not in the output are dropped unless they have kept
/// children (then they stay, without a destination). Returns the top-level
/// items and how many items were dropped.
pub(super) fn copy_outlines(
    c: &mut Copier<'_>,
    out: &mut Document,
    cat: &Dict,
) -> Result<(Vec<TopItem>, usize)> {
    let src = c.src;
    let Some(first) = src
        .get_key(cat, b"Outlines")
        .ok()
        .and_then(Object::as_dict)
        .and_then(|o| o.get(b"First"))
        .cloned()
    else {
        return Ok((Vec::new(), 0));
    };

    // Collect: each sibling chain in order; children are appended after
    // their parent, so a node's index is always above its parent's.
    let mut nodes: Vec<Node> = Vec::new();
    let mut roots: Vec<usize> = Vec::new();
    let mut seen = BTreeSet::new();
    let mut stack: Vec<(Object, Option<usize>)> = vec![(first, None)];
    'chains: while let Some((mut cur, parent)) = stack.pop() {
        // Items must be indirect.
        while let Object::Ref(id) = cur {
            if !seen.insert(id) || nodes.len() >= MAX_OUTLINE_ITEMS {
                continue 'chains;
            }
            let Some(dict) = src.get(id).ok().and_then(Object::as_dict).cloned() else {
                break;
            };
            let idx = nodes.len();
            let next = dict.get(b"Next").cloned();
            if let Some(f) = dict.get(b"First") {
                stack.push((f.clone(), Some(idx)));
            }
            nodes.push(Node {
                dict,
                kids: Vec::new(),
            });
            match parent.and_then(|p| nodes.get_mut(p)) {
                Some(p) => p.kids.push(idx),
                None => roots.push(idx),
            }
            match next {
                Some(n) => cur = n,
                None => break,
            }
        }
    }

    // Decide, children first (reverse index order).
    let n = nodes.len();
    let mut keep = vec![false; n];
    let mut built: Vec<Option<Dict>> = vec![None; n];
    let mut dropped = 0usize;
    for idx in (0..n).rev() {
        let Some(node) = nodes.get(idx) else { continue };
        let has_kept_kids = node.kids.iter().any(|k| keep.get(*k) == Some(&true));
        let mut d = Dict::new();
        for key in [&b"Title"[..], b"C", b"F"] {
            if let Some(v) = node.dict.get(key) {
                d.insert(Name::new(key), v.clone());
            }
        }
        if !d.get(b"Title").is_some() {
            d.insert(
                Name::from("Title"),
                Object::String(PdfString {
                    bytes: Vec::new(),
                    hex: false,
                }),
            );
        }
        let (target, action) = c.target(&node.dict);
        let reached = match target {
            Target::Page(arr) => {
                d = Copier::with_explicit(&d, arr, action);
                true
            }
            Target::Other => match node.dict.get(b"A") {
                Some(a) => {
                    let a = src.resolve(a).ok().cloned().unwrap_or(Object::Null);
                    if a.as_dict().is_some() {
                        d.insert(Name::from("A"), a);
                    }
                    true
                }
                None => false,
            },
            Target::Lost => false,
        };
        let k = reached || has_kept_kids;
        if let Some(slot) = keep.get_mut(idx) {
            *slot = k;
        }
        if k {
            if let Some(slot) = built.get_mut(idx) {
                *slot = Some(d);
            }
        } else {
            dropped = dropped.saturating_add(1);
        }
    }

    // Allocate ids for kept items.
    let mut ids: Vec<Option<ObjId>> = vec![None; n];
    for idx in 0..n {
        if keep.get(idx) == Some(&true) {
            let id = out.add(Object::Null)?;
            if let Some(slot) = ids.get_mut(idx) {
                *slot = Some(id);
            }
        }
    }
    let kept_kids = |idx: usize| -> Vec<usize> {
        nodes.get(idx).map_or_else(Vec::new, |node| {
            node.kids
                .iter()
                .copied()
                .filter(|k| keep.get(*k) == Some(&true))
                .collect()
        })
    };
    let is_open = |idx: usize| {
        nodes
            .get(idx)
            .and_then(|node| node.dict.get(b"Count"))
            .and_then(Object::as_integer)
            .is_some_and(|c| c > 0)
    };
    // Visible descendants if opened, children first.
    let mut visible = vec![0i64; n];
    for idx in (0..n).rev() {
        let total: i64 = kept_kids(idx)
            .iter()
            .map(|k| {
                let below = if is_open(*k) {
                    visible.get(*k).copied().unwrap_or(0)
                } else {
                    0
                };
                below.saturating_add(1)
            })
            .fold(0i64, i64::saturating_add);
        if let Some(slot) = visible.get_mut(idx) {
            *slot = total;
        }
    }

    // Parents of kept items.
    let mut parent_of: BTreeMap<usize, usize> = BTreeMap::new();
    for idx in 0..n {
        for k in kept_kids(idx) {
            parent_of.insert(k, idx);
        }
    }

    let mut tops = Vec::new();
    for idx in 0..n {
        let (Some(Some(id)), Some(Some(dict))) = (ids.get(idx), built.get(idx)) else {
            continue;
        };
        let id = *id;
        let mut d = c.copy_dict(dict, out)?;
        let kids = kept_kids(idx);
        if let (Some(f), Some(l)) = (kids.first(), kids.last())
            && let (Some(Some(fid)), Some(Some(lid))) = (ids.get(*f), ids.get(*l))
        {
            d.insert(Name::from("First"), Object::Ref(*fid));
            d.insert(Name::from("Last"), Object::Ref(*lid));
            let v = visible.get(idx).copied().unwrap_or(0);
            d.insert(
                Name::from("Count"),
                Object::Integer(if is_open(idx) { v } else { v.saturating_neg() }),
            );
        }
        let siblings: Vec<usize> = match parent_of.get(&idx) {
            Some(p) => kept_kids(*p),
            None => Vec::new(),
        };
        if let Some(p) = parent_of.get(&idx) {
            if let Some(Some(pid)) = ids.get(*p) {
                d.insert(Name::from("Parent"), Object::Ref(*pid));
            }
            let pos = siblings.iter().position(|s| *s == idx);
            if let Some(pos) = pos {
                if let Some(prev) = pos.checked_sub(1).and_then(|i| siblings.get(i))
                    && let Some(Some(pid)) = ids.get(*prev)
                {
                    d.insert(Name::from("Prev"), Object::Ref(*pid));
                }
                if let Some(next) = siblings.get(pos.saturating_add(1))
                    && let Some(Some(nid)) = ids.get(*next)
                {
                    d.insert(Name::from("Next"), Object::Ref(*nid));
                }
            }
            out.set(id, Object::Dict(d));
        } else if roots.contains(&idx) {
            let below = if is_open(idx) {
                visible.get(idx).copied().unwrap_or(0)
            } else {
                0
            };
            tops.push(TopItem {
                id,
                dict: d,
                visible: below.saturating_add(1),
            });
        }
    }
    Ok((tops, dropped))
}

/// One outline item titled `title`, pointing at `page` (`/Fit`), with
/// `kids` (an input's top-level items) nested under it, closed (D58).
pub(super) fn wrap_input(
    out: &mut Document,
    title: &str,
    page: ObjId,
    kids: Vec<TopItem>,
) -> Result<TopItem> {
    let id = out.add(Object::Null)?;
    let mut d = Dict::new();
    d.insert(Name::from("Title"), crate::fill::text_string(title));
    d.insert(
        Name::from("Dest"),
        Object::Array(vec![Object::Ref(page), Object::Name(Name::from("Fit"))]),
    );
    let ids: Vec<ObjId> = kids.iter().map(|k| k.id).collect();
    let mut below = 0i64;
    for (i, mut k) in kids.into_iter().enumerate() {
        below = below.saturating_add(k.visible);
        k.dict.insert(Name::from("Parent"), Object::Ref(id));
        if let Some(prev) = i.checked_sub(1).and_then(|p| ids.get(p)) {
            k.dict.insert(Name::from("Prev"), Object::Ref(*prev));
        }
        if let Some(next) = ids.get(i.saturating_add(1)) {
            k.dict.insert(Name::from("Next"), Object::Ref(*next));
        }
        out.set(k.id, Object::Dict(k.dict));
    }
    if let (Some(f), Some(l)) = (ids.first(), ids.last()) {
        d.insert(Name::from("First"), Object::Ref(*f));
        d.insert(Name::from("Last"), Object::Ref(*l));
        // Closed: the input's items stay hidden until the reader opens it.
        d.insert(Name::from("Count"), Object::Integer(below.saturating_neg()));
    }
    Ok(TopItem {
        id,
        dict: d,
        visible: 1,
    })
}

/// Write the output outline root over the top-level items of all inputs, in
/// order. Returns its id, or `None` when there are no items.
pub(super) fn write_outline_root(out: &mut Document, tops: Vec<TopItem>) -> Result<Option<ObjId>> {
    if tops.is_empty() {
        return Ok(None);
    }
    let root = out.add(Object::Null)?;
    let ids: Vec<ObjId> = tops.iter().map(|t| t.id).collect();
    let mut count = 0i64;
    for (i, mut t) in tops.into_iter().enumerate() {
        count = count.saturating_add(t.visible);
        t.dict.insert(Name::from("Parent"), Object::Ref(root));
        if let Some(prev) = i.checked_sub(1).and_then(|p| ids.get(p)) {
            t.dict.insert(Name::from("Prev"), Object::Ref(*prev));
        }
        if let Some(next) = ids.get(i.saturating_add(1)) {
            t.dict.insert(Name::from("Next"), Object::Ref(*next));
        }
        out.set(t.id, Object::Dict(t.dict));
    }
    let mut d = Dict::new();
    d.insert(Name::from("Type"), Object::Name(Name::from("Outlines")));
    if let (Some(f), Some(l)) = (ids.first(), ids.last()) {
        d.insert(Name::from("First"), Object::Ref(*f));
        d.insert(Name::from("Last"), Object::Ref(*l));
    }
    d.insert(Name::from("Count"), Object::Integer(count));
    out.set(root, Object::Dict(d));
    Ok(Some(root))
}

/// Build a name tree (sorted keys) for `/Names /Dests`: one node for up to
/// [`NAME_LEAF`] entries, otherwise a root over leaves with `/Limits`.
pub(super) fn write_name_tree(
    out: &mut Document,
    entries: BTreeMap<Vec<u8>, Object>,
) -> Result<Option<ObjId>> {
    if entries.is_empty() {
        return Ok(None);
    }
    let string = |b: &[u8]| {
        Object::String(PdfString {
            bytes: b.to_vec(),
            hex: false,
        })
    };
    let pairs: Vec<(Vec<u8>, Object)> = entries.into_iter().collect();
    let leaf = |chunk: &[(Vec<u8>, Object)], limits: bool| {
        let mut d = Dict::new();
        let mut names = Vec::with_capacity(chunk.len().saturating_mul(2));
        for (k, v) in chunk {
            names.push(string(k));
            names.push(v.clone());
        }
        if limits && let (Some(f), Some(l)) = (chunk.first(), chunk.last()) {
            d.insert(
                Name::from("Limits"),
                Object::Array(vec![string(&f.0), string(&l.0)]),
            );
        }
        d.insert(Name::from("Names"), Object::Array(names));
        d
    };
    let root = out.add(Object::Null)?;
    if pairs.len() <= NAME_LEAF {
        out.set(root, Object::Dict(leaf(&pairs, false)));
        return Ok(Some(root));
    }
    let mut kids = Vec::new();
    for chunk in pairs.chunks(NAME_LEAF) {
        let id = out.add(Object::Dict(leaf(chunk, true)))?;
        kids.push(Object::Ref(id));
    }
    let mut d = Dict::new();
    d.insert(Name::from("Kids"), Object::Array(kids));
    out.set(root, Object::Dict(d));
    Ok(Some(root))
}
