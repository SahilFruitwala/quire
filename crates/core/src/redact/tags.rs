//! What redacted content leaves behind outside the content streams (D218):
//! the property lists and structure elements that spell it out (§14.7,
//! §14.9), and the page's thumbnail (§12.3.4).
//!
//! Each pass tells [`Removed`] which operations it takes out or changes.
//! The marked-content sequences around them lose the keys that repeat their
//! text, and their MCIDs are remembered. [`finish`] then finds the structure
//! elements those MCIDs belong to, and the elements above them, and takes
//! `/ActualText`, `/Alt`, `/E` and `/T` from exactly those.

use std::collections::{HashMap, HashSet};

use super::Target;
use crate::content::Op;
use crate::document::Document;
use crate::error::Result;
use crate::object::{Dict, Name, ObjId, Object};

/// Keys of a marked-content property list that repeat its text.
const LIST_KEYS: [&[u8]; 3] = [b"ActualText", b"Alt", b"E"];
/// Keys of a structure element that spell out its content (Table 323).
const ELEMENT_KEYS: [&[u8]; 4] = [b"ActualText", b"Alt", b"E", b"T"];
/// Deepest descent into, and longest climb up, the structure tree.
const MAX_DEPTH: usize = 512;

/// What one page's redaction removed, as the structure tree refers to it.
#[derive(Debug, Default)]
pub(crate) struct Removed {
    /// The streams the current stream's MCIDs count for: `None` is the
    /// page's content, `Some` a form XObject (§14.7.4.2).
    pub(crate) streams: Vec<Option<ObjId>>,
    /// `(stream, MCID)` of marked content that lost something.
    mcids: HashSet<(Option<ObjId>, i64)>,
    /// Objects the page no longer draws or lists, and what stands in for
    /// each: the redacted copy of an image or form, or nothing for one that
    /// was removed, as annotations are.
    pub(crate) replaced: HashMap<ObjId, Option<ObjId>>,
    /// Property lists that lost a key.
    pub(crate) spans: usize,
    /// What couldn't be read while pruning resources (D234).
    pub(crate) unread: super::shared::Unread,
}

impl Removed {
    /// Nothing removed yet, at the page's own content.
    pub(crate) fn new() -> Removed {
        Removed {
            streams: vec![None],
            ..Removed::default()
        }
    }

    /// The operations of `t` that `hit` names are about to be removed or
    /// changed: take the text keys from the marked-content sequences around
    /// them and remember their MCIDs. Positions in `t.ops` don't move.
    pub(crate) fn hit(&mut self, doc: &Document, t: &mut Target, hit: &dyn Fn(usize) -> bool) {
        // Open sequences, and whether each holds a hit.
        let mut open: Vec<(usize, bool)> = Vec::new();
        let mut touched: Vec<usize> = Vec::new();
        for (index, op) in t.ops.iter().enumerate() {
            match op.operator() {
                b"BMC" | b"BDC" => open.push((index, false)),
                b"EMC" => {
                    if let Some((at, true)) = open.pop() {
                        touched.push(at);
                    }
                }
                _ => {}
            }
            if hit(index) {
                open.iter_mut().for_each(|o| o.1 = true);
            }
        }
        touched.extend(open.iter().filter(|o| o.1).map(|o| o.0));
        if touched.is_empty() {
            return;
        }
        let properties = t.sub(doc, b"Properties");
        for at in touched {
            let Some(op) = t.ops.get_mut(at) else {
                continue;
            };
            let [tag, props] = op.operands() else {
                continue;
            };
            let list = match props {
                Object::Name(n) => properties
                    .as_ref()
                    .and_then(|p| p.get(n.as_bytes()))
                    .and_then(|o| doc.resolve(o).ok()),
                o => Some(o),
            };
            let Some(Object::Dict(list)) = list else {
                continue;
            };
            if let Some(Object::Integer(mcid)) = list.get(b"MCID").and_then(|o| doc.resolve(o).ok())
            {
                for s in &self.streams {
                    self.mcids.insert((*s, *mcid));
                }
            }
            // A named list is written inline, without the keys, so other
            // users of the name keep theirs.
            let mut list = list.clone();
            let mut changed = false;
            for k in LIST_KEYS {
                changed |= list.remove(k).is_some();
            }
            if changed {
                *op = Op::new(b"BDC", vec![tag.clone(), Object::Dict(list)]);
                self.spans = self.spans.saturating_add(1);
            }
        }
    }
}

/// Clean up after the redaction of `page`: its thumbnail shows the page as
/// it was, and structure elements spell out what `removed` took.
pub(crate) fn finish(doc: &mut Document, page: ObjId, removed: &Removed) -> Result<()> {
    if let Object::Dict(pd) = doc.get(page)?
        && pd.get(b"Thumb").is_some()
    {
        let mut pd = pd.clone();
        pd.remove(b"Thumb");
        doc.set(page, Object::Dict(pd));
    }
    if removed.mcids.is_empty() && removed.replaced.is_empty() {
        return Ok(());
    }
    let mut cat = doc.catalog()?.clone();
    let Some(root) = cat.get(b"StructTreeRoot").cloned() else {
        return Ok(());
    };
    let forced = by_parent_tree(doc, &root, page, removed);
    let mut tree = Tree {
        doc,
        page,
        removed,
        forced,
        seen: HashMap::new(),
    };
    // The root is walked like an element: it has `/K` and none of the keys.
    let changed = tree.value(&root, None, None, 0)?.1;
    // Elements `/K` doesn't reach stay in the file through `/ParentTree`.
    let unreached: Vec<ObjId> = tree
        .forced
        .iter()
        .filter(|id| !tree.seen.contains_key(id))
        .copied()
        .collect();
    for id in unreached {
        tree.value(&Object::Ref(id), None, None, 0)?;
    }
    if let Change::Replace(new) = changed {
        cat.insert(Name::from("StructTreeRoot"), new);
        if let Some(id) = doc.trailer().get(b"Root").and_then(Object::as_ref_id) {
            doc.set(id, Object::Dict(cat));
        }
    }
    Ok(())
}

/// The elements `/ParentTree` names for the removed MCIDs, and those above
/// them (§14.7.4.4). This finds elements that `/K` doesn't reach.
fn by_parent_tree(doc: &Document, root: &Object, page: ObjId, removed: &Removed) -> HashSet<ObjId> {
    let mut found = HashSet::new();
    let Some(parents) = doc
        .resolve(root)
        .ok()
        .and_then(Object::as_dict)
        .and_then(|r| r.get(b"ParentTree"))
    else {
        return found;
    };
    for (stream, mcid) in &removed.mcids {
        let holder = match doc.get(stream.unwrap_or(page)) {
            Ok(Object::Dict(d)) => d,
            Ok(Object::Stream(s)) => &s.dict,
            _ => continue,
        };
        let Some(entry) = holder
            .get(b"StructParents")
            .and_then(|o| doc.resolve(o).ok())
            .and_then(Object::as_integer)
            .and_then(|key| crate::text::actual::lookup(doc, parents, key, 0))
        else {
            continue;
        };
        let mut element = match (doc.resolve(&entry), usize::try_from(*mcid)) {
            (Ok(Object::Array(a)), Ok(m)) => a.get(m).and_then(Object::as_ref_id),
            _ => None,
        };
        while let Some(id) = element {
            if !found.insert(id) {
                break;
            }
            element = match doc.get(id) {
                Ok(Object::Dict(d)) => d.get(b"P").and_then(Object::as_ref_id),
                _ => None,
            };
        }
    }
    found
}

/// What becomes of a value in the tree.
enum Change {
    Keep,
    Replace(Object),
    /// A reference to content that is gone.
    Drop,
}

struct Tree<'a> {
    doc: &'a mut Document,
    page: ObjId,
    removed: &'a Removed,
    /// Elements `/ParentTree` says held removed content.
    forced: HashSet<ObjId>,
    /// Objects walked: whether each held removed content, and whether it is
    /// a reference to be dropped.
    seen: HashMap<ObjId, (bool, bool)>,
}

impl Tree<'_> {
    /// Walk a `/K` value of an element whose `/Pg` is `pg`. Returns whether
    /// it holds removed content, and what to write in its place. `id` is the
    /// object the value is, when it is one.
    fn value(
        &mut self,
        v: &Object,
        pg: Option<ObjId>,
        id: Option<ObjId>,
        depth: usize,
    ) -> Result<(bool, Change)> {
        if depth > MAX_DEPTH {
            return Ok((false, Change::Keep));
        }
        let below = depth.saturating_add(1);
        match v {
            // A marked-content id of the element's own page.
            Object::Integer(m) => {
                let hit = pg == Some(self.page) && self.removed.mcids.contains(&(None, *m));
                Ok((hit, Change::Keep))
            }
            Object::Ref(r) => {
                if let Some(&(hit, drop)) = self.seen.get(r) {
                    let change = if drop { Change::Drop } else { Change::Keep };
                    return Ok((hit, change));
                }
                // Not marked as walked past the limit: [`finish`] still
                // visits it if `/ParentTree` names it.
                if below > MAX_DEPTH {
                    return Ok((false, Change::Keep));
                }
                self.seen.insert(*r, (false, false));
                let object = self.doc.get(*r)?.clone();
                let (hit, change) = self.value(&object, pg, Some(*r), below)?;
                self.seen.insert(*r, (hit, matches!(change, Change::Drop)));
                Ok(match change {
                    Change::Replace(new) => {
                        self.doc.set(*r, new);
                        (hit, Change::Keep)
                    }
                    other => (hit, other),
                })
            }
            Object::Array(a) => {
                let mut hit = false;
                let mut changed = false;
                let mut out = Vec::with_capacity(a.len());
                for item in a {
                    let (h, change) = self.value(item, pg, None, below)?;
                    hit |= h;
                    match change {
                        Change::Keep => out.push(item.clone()),
                        Change::Replace(new) => {
                            out.push(new);
                            changed = true;
                        }
                        Change::Drop => changed = true,
                    }
                }
                let change = if changed {
                    Change::Replace(Object::Array(out))
                } else {
                    Change::Keep
                };
                Ok((hit, change))
            }
            Object::Dict(d) => match d.get(b"Type").and_then(Object::as_name) {
                Some(b"MCR") => Ok(self.marked_content(d, pg)),
                Some(b"OBJR") => Ok(self.object_reference(d, pg)),
                _ => self.element(d, id, below),
            },
            _ => Ok((false, Change::Keep)),
        }
    }

    /// A marked-content reference (Table 324). One to a form or appearance
    /// stream that was replaced is moved to the copy or dropped, so the
    /// original doesn't stay in the file through it.
    fn marked_content(&self, d: &Dict, pg: Option<ObjId>) -> (bool, Change) {
        let target = |key: &[u8]| d.get(key).and_then(Object::as_ref_id);
        if target(b"Pg").or(pg) != Some(self.page) {
            return (false, Change::Keep);
        }
        let stream = target(b"Stm");
        let owner = target(b"StmOwn");
        if owner.is_some_and(|o| self.removed.replaced.contains_key(&o)) {
            return (true, Change::Drop);
        }
        let mcid = d
            .get(b"MCID")
            .and_then(|o| self.doc.resolve(o).ok())
            .and_then(Object::as_integer);
        let hit = mcid.is_some_and(|m| self.removed.mcids.contains(&(stream, m)));
        match stream.and_then(|s| self.removed.replaced.get(&s)) {
            Some(Some(copy)) => {
                let mut d = d.clone();
                d.insert(Name::from("Stm"), Object::Ref(*copy));
                (hit, Change::Replace(Object::Dict(d)))
            }
            Some(None) => (true, Change::Drop),
            None => (hit, Change::Keep),
        }
    }

    /// An object reference (Table 325) to an annotation or XObject.
    fn object_reference(&self, d: &Dict, pg: Option<ObjId>) -> (bool, Change) {
        let target = |key: &[u8]| d.get(key).and_then(Object::as_ref_id);
        if target(b"Pg").or(pg).is_some_and(|p| p != self.page) {
            return (false, Change::Keep);
        }
        match target(b"Obj").and_then(|o| self.removed.replaced.get(&o)) {
            Some(Some(copy)) => {
                let mut d = d.clone();
                d.insert(Name::from("Obj"), Object::Ref(*copy));
                (true, Change::Replace(Object::Dict(d)))
            }
            Some(None) => (true, Change::Drop),
            None => (false, Change::Keep),
        }
    }

    /// A structure element: it holds removed content when any of its kids
    /// does, at any depth, since its text stands for all of them (§14.9.4).
    fn element(&mut self, d: &Dict, id: Option<ObjId>, depth: usize) -> Result<(bool, Change)> {
        let own = d.get(b"Pg").and_then(Object::as_ref_id);
        let (mut hit, kids) = match d.get(b"K") {
            Some(k) => self.value(k, own, None, depth)?,
            None => (false, Change::Keep),
        };
        hit |= id.is_some_and(|i| self.forced.contains(&i));
        let strip = hit && ELEMENT_KEYS.iter().any(|k| d.get(k).is_some());
        if !strip && matches!(kids, Change::Keep) {
            return Ok((hit, Change::Keep));
        }
        let mut d = d.clone();
        if strip {
            for k in ELEMENT_KEYS {
                d.remove(k);
            }
        }
        match kids {
            Change::Keep => {}
            Change::Replace(k) => {
                d.insert(Name::from("K"), k);
            }
            Change::Drop => {
                d.remove(b"K");
            }
        }
        Ok((hit, Change::Replace(Object::Dict(d))))
    }
}
