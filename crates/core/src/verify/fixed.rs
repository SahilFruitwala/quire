//! What no update may change: whatever pages draw with, and whatever the
//! catalog and trailer reach apart from the parts that updates are for. A
//! crafted signed file can name such an object as validation data, an
//! annotation and so on too.

use std::collections::BTreeSet;

use super::changes::refs;
use super::charge;
use crate::document::Document;
use crate::error::Result;
use crate::object::{Dict, ObjId, Object};
use crate::pagetree::PageTree;

/// Catalog entries an update may add to or replace, `/Pages`, which is walked
/// page by page, and `/StructTreeRoot`, which has a walk of its own.
const SKIPPED: [&[u8]; 7] = [
    b"AcroForm",
    b"DSS",
    b"Extensions",
    b"Metadata",
    b"Pages",
    b"Perms",
    b"StructTreeRoot",
];

struct Walk<'a> {
    old: &'a Document,
    budget: &'a mut u64,
    /// Pages, page tree nodes and the catalog end a path.
    ends: BTreeSet<u32>,
    fixed: BTreeSet<u32>,
}

impl Walk<'_> {
    /// Fix everything reachable from `stack`, not past `stop`. No key ends a
    /// path, `/Parent` and `/P` included, since a resource may be named so.
    /// False when the budget is spent.
    fn reach(&mut self, mut stack: Vec<ObjId>, stop: &dyn Fn(u32) -> bool) -> Result<bool> {
        while let Some(id) = stack.pop() {
            if self.ends.contains(&id.num) || self.fixed.contains(&id.num) || stop(id.num) {
                continue;
            }
            if !charge(self.budget, 1) {
                return Ok(false);
            }
            self.fixed.insert(id.num);
            refs(self.old.get(id)?, &mut |id| stack.push(id));
        }
        Ok(true)
    }
}

/// The object numbers of `old` that are fixed, or `None` when the budget is
/// spent. `widget` says which are fields, widgets or annotations: the
/// structure tree refers to those, and they may still be filled in.
pub(super) fn find(
    old: &Document,
    pages: &PageTree,
    widget: &dyn Fn(u32) -> bool,
    budget: &mut u64,
) -> Result<Option<BTreeSet<u32>>> {
    let catalog = old.catalog()?;
    let trailer = old.trailer();
    let mut ends: BTreeSet<u32> = pages.nodes.iter().map(|id| id.num).collect();
    ends.extend(pages.pages.iter().map(|p| p.id.num));
    ends.extend(
        trailer
            .get(b"Root")
            .and_then(Object::as_ref_id)
            .map(|r| r.num),
    );
    let mut walk = Walk {
        old,
        budget,
        ends,
        fixed: BTreeSet::new(),
    };

    // First, so that what else leads into the structure tree doesn't go on
    // from there to the fields it lists.
    let mut stack = Vec::new();
    match catalog.get(b"StructTreeRoot") {
        Some(Object::Ref(root)) => {
            walk.fixed.insert(root.num);
            refs(old.get(*root)?, &mut |id| stack.push(id));
        }
        Some(root) => refs(root, &mut |id| stack.push(id)),
        None => {}
    }
    if !walk.reach(stack, widget)? {
        return Ok(None);
    }

    let mut stack = Vec::new();
    for (key, value) in catalog.iter() {
        if !SKIPPED.contains(&key.as_bytes()) {
            refs(value, &mut |id| stack.push(id));
        }
    }
    for (key, value) in trailer.iter() {
        if !matches!(key.as_bytes(), b"Root" | b"Info" | b"Encrypt" | b"Prev") {
            refs(value, &mut |id| stack.push(id));
        }
    }
    // XFA is shown in place of the pages.
    if let Some(form) = old.get_key(catalog, b"AcroForm")?.as_dict()
        && let Some(xfa) = form.get(b"XFA")
    {
        refs(xfa, &mut |id| stack.push(id));
    }
    page_drawing(old, pages, &mut stack)?;
    if !walk.reach(stack, &|_| false)? {
        return Ok(None);
    }
    // `/Perms` itself; what it names is a signature.
    if let Some(Object::Ref(perms)) = catalog.get(b"Perms") {
        walk.fixed.insert(perms.num);
    }
    Ok(Some(walk.fixed))
}

/// What pages draw with: contents, resources (inherited ones too), thumbnail
/// and group.
fn page_drawing(old: &Document, pages: &PageTree, stack: &mut Vec<ObjId>) -> Result<()> {
    let entry = |d: &Dict, key: &[u8], stack: &mut Vec<ObjId>| {
        if let Some(value) = d.get(key) {
            refs(value, &mut |id| stack.push(id));
        }
    };
    // Nodes whose /Resources are read, for the pages that inherit them.
    let mut holders = BTreeSet::new();
    for page in &pages.pages {
        let Some(d) = old.get(page.id)?.as_dict() else {
            continue;
        };
        for key in [&b"Contents"[..], b"Thumb", b"Group"] {
            entry(d, key, stack);
        }
        let (mut at, mut node) = (page.id, d);
        for _ in 0..64 {
            if node.get(b"Resources").is_some_and(|r| *r != Object::Null) {
                if holders.insert(at.num) {
                    entry(node, b"Resources", stack);
                }
                break;
            }
            let Some(parent) = node.get(b"Parent").and_then(Object::as_ref_id) else {
                break;
            };
            let Some(d) = old.get(parent)?.as_dict() else {
                break;
            };
            (at, node) = (parent, d);
        }
    }
    Ok(())
}
