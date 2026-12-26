//! Page tree reading (ISO 32000-1 §7.7.3).
//!
//! Leaves are found depth-first in `/Kids` order with an explicit stack and a
//! visited set, so loops and shared nodes can't hang the walk. `/Count` is
//! ignored (it is often wrong). The four inheritable attributes are resolved
//! onto each page as the tree is walked.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use crate::content::Rect;
use crate::document::Document;
use crate::error::{Error, ErrorKind, Result, Warning, WarningCode};
use crate::object::{Dict, Name, ObjId, Object};
use crate::redact::{DisplayFrame, LETTER, has_area, page_box};

/// Attributes a page may inherit from its ancestors.
pub const INHERITABLE: [&[u8]; 4] = [b"Resources", b"MediaBox", b"CropBox", b"Rotate"];

/// A page: its object id and its dictionary with inherited attributes
/// filled in (values still in the source document's terms).
#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    pub id: ObjId,
    pub dict: Dict,
}

/// Every object in a page tree, leaves and intermediate nodes.
#[derive(Debug, Clone, Default)]
pub struct PageTree {
    pub pages: Vec<Page>,
    pub nodes: BTreeSet<ObjId>,
    /// How many of `pages` are blank stand-ins for missing page objects.
    pub placeholders: usize,
    /// The pages were found by scanning objects, not by walking the
    /// catalog's `/Pages`; a save must build a new page tree.
    pub recovered: bool,
    /// Each walked node with the kids a written tree keeps, in order: every
    /// walked node and every leaf counted in `pages`. A node precedes its
    /// descendants. Entries that are non-references, missing, or repeated
    /// are left out, so a save can write a valid tree with the same pages.
    pub(crate) branches: Vec<(ObjId, Vec<ObjId>)>,
    /// The walk met nothing doubtful, so another differs only once an object
    /// it read is written (D249, D254).
    pub(crate) sound: bool,
    /// The numbers of `nodes`, ascending.
    numbers: Vec<u32>,
    /// The objects each indirect `/Kids` went through (D251).
    kids_via: Vec<u32>,
}

impl PageTree {
    /// Whether the walk read object `num` as a node, a page or a `/Kids`.
    /// By number, as objects are looked up.
    fn reads(&self, num: u32) -> bool {
        self.numbers.binary_search(&num).is_ok() || self.kids_via.contains(&num)
    }
}

/// Fill in the attributes `page` lacks from `from`.
pub(crate) fn inherit(page: &mut Dict, from: &Dict) {
    for key in INHERITABLE {
        if page.get(key).is_none()
            && let Some(v) = from.get(key)
        {
            page.insert(Name::new(key), v.clone());
        }
    }
}

impl Document {
    /// The pages in order.
    pub fn pages(&self) -> Result<Vec<Page>> {
        Ok(self.page_tree()?.pages.clone())
    }

    /// Pages plus the ids of every page-tree node (uncached; see
    /// [`Document::page_tree`]).
    pub(crate) fn walk_page_tree(&self) -> Result<PageTree> {
        #[cfg(test)]
        kept_tests::WALKS.with(|n| n.set(n.get().saturating_add(1)));
        let cat = self.catalog()?;
        let root = match cat.get(b"Pages") {
            Some(Object::Ref(id)) => *id,
            _ => {
                self.warn(Warning::about(
                    WarningCode::BrokenPageTree,
                    None,
                    "catalog /Pages is not an indirect reference; scanning for pages",
                ))?;
                return self.scan_pages();
            }
        };
        let tree = self.walk_from(root)?;
        if tree.pages.len() == tree.placeholders {
            let scanned = self.scan_pages()?;
            if !scanned.pages.is_empty() {
                self.warn(Warning::about(
                    WarningCode::BrokenPageTree,
                    None,
                    "page tree has no pages; recovered pages by scanning objects",
                ))?;
                return Ok(scanned);
            }
        }
        Ok(tree)
    }

    /// Recovery for a broken page tree: every `/Type /Page` dictionary in
    /// object-number order, with inherited attributes taken from its
    /// `/Parent` chain. `/Type /Pages` objects are recorded as nodes.
    fn scan_pages(&self) -> Result<PageTree> {
        let mut tree = PageTree {
            recovered: true,
            ..PageTree::default()
        };
        for id in self.object_ids() {
            let Some(dict) = self.get(id)?.as_dict() else {
                continue;
            };
            match dict.get(b"Type").and_then(Object::as_name) {
                Some(b"Pages") => {
                    tree.nodes.insert(id);
                }
                Some(b"Page") => {
                    let mut page = dict.clone();
                    let mut seen = BTreeSet::new();
                    seen.insert(id);
                    let mut parent = dict.get(b"Parent").and_then(Object::as_ref_id);
                    while let Some(pid) = parent {
                        if !seen.insert(pid) {
                            break;
                        }
                        let Some(pd) = self.get(pid)?.as_dict() else {
                            break;
                        };
                        for key in INHERITABLE {
                            if page.get(key).is_none()
                                && let Some(v) = pd.get(key)
                            {
                                page.insert(Name::new(key), v.clone());
                            }
                        }
                        parent = pd.get(b"Parent").and_then(Object::as_ref_id);
                    }
                    tree.pages.push(Page { id, dict: page });
                }
                _ => {}
            }
        }
        Ok(tree)
    }

    fn walk_from(&self, root: ObjId) -> Result<PageTree> {
        let mut tree = PageTree {
            sound: true,
            ..PageTree::default()
        };
        // (node, inherited attributes from ancestors, index of its parent
        // in `tree.branches`)
        let mut stack: Vec<(ObjId, Dict, Option<usize>)> = vec![(root, Dict::new(), None)];
        while let Some((id, inherited, parent)) = stack.pop() {
            if !tree.nodes.insert(id) {
                tree.sound = false;
                self.warn(Warning::about(
                    WarningCode::BrokenPageTree,
                    Some(id),
                    "page tree node reached twice; skipped",
                ))?;
                continue;
            }
            let Some(dict) = self.get(id)?.as_dict() else {
                tree.sound = false;
                if id == root {
                    self.warn(Warning::about(
                        WarningCode::BrokenPageTree,
                        Some(id),
                        "page tree root is not a dictionary",
                    ))?;
                    continue;
                }
                // A /Kids entry whose object is missing or destroyed: keep
                // its slot as a blank page so page numbering survives.
                self.warn(Warning::about(
                    WarningCode::BrokenPageTree,
                    Some(id),
                    "page object is missing or unreadable; using a blank page",
                ))?;
                let mut page = inherited;
                page.insert(Name::from("Type"), Object::Name(Name::from("Page")));
                tree.pages.push(Page { id, dict: page });
                tree.placeholders = tree.placeholders.saturating_add(1);
                continue;
            };
            let is_node = is_node(dict);
            let mut here = None;
            if is_node {
                here = Some(tree.branches.len());
                tree.branches.push((id, Vec::new()));
            }
            if let Some(branch) = parent.and_then(|p| tree.branches.get_mut(p)) {
                branch.1.push(id);
            }
            if is_node {
                let mut inh = inherited;
                for key in INHERITABLE {
                    if let Some(v) = dict.get(key) {
                        inh.insert(Name::new(key), v.clone());
                    }
                }
                let mut via = BTreeSet::new();
                let kids = dict.get(b"Kids").map(|k| self.resolve_via(k, &mut via));
                tree.kids_via.extend(via.iter().map(|id| id.num));
                let kids = match kids.transpose()? {
                    Some(Object::Array(a)) => a.as_slice(),
                    _ => {
                        tree.sound = false;
                        self.warn(Warning::about(
                            WarningCode::BrokenPageTree,
                            Some(id),
                            "page tree node has no /Kids array",
                        ))?;
                        &[]
                    }
                };
                for kid in kids.iter().rev() {
                    match kid {
                        Object::Ref(k) => stack.push((*k, inh.clone(), here)),
                        _ => {
                            tree.sound = false;
                            self.warn(Warning::about(
                                WarningCode::BrokenPageTree,
                                Some(id),
                                "/Kids entry is not a reference; skipped",
                            ))?;
                        }
                    }
                }
            } else {
                let mut page = dict.clone();
                inherit(&mut page, &inherited);
                tree.pages.push(Page { id, dict: page });
            }
        }
        // Objects are looked up by number: two generations of one number
        // are one object.
        let mut last = None;
        for id in &tree.nodes {
            if last == Some(id.num) {
                tree.sound = false;
            }
            last = Some(id.num);
            tree.numbers.push(id.num);
        }
        Ok(tree)
    }

    /// Whether setting object `id` to `obj` could bring in a destination that
    /// names a page by number.
    fn may_number_pages(&self, id: ObjId, obj: &Object) -> bool {
        let Ok(old) = self.catalog() else {
            return true;
        };
        // The catalog leads to destinations anyway: only a change counts.
        if let (Some(c), Object::Dict(new)) = (self.xref().root(), obj)
            && c.num == id.num
        {
            return DEST_KEYS.iter().any(|k| old.get(k) != new.get(k));
        }
        // An indirect /Dests has names for keys.
        if let Some(dests @ Object::Ref(_)) = old.get(b"Dests") {
            let mut via = BTreeSet::new();
            let _ = self.resolve_via(dests, &mut via);
            if via.iter().any(|v| v.num == id.num) {
                return true;
            }
        }
        let tree = self.page_tree.borrow();
        let page = tree.tree.as_ref().is_some_and(|t| t.reads(id.num));
        may_number(obj, page)
    }

    /// Before object `id` is set to `obj`: note a page whose entry must be
    /// read again, or drop the kept tree if a walk might now differ in more
    /// than its pages' entries.
    pub(crate) fn tree_before_set(&mut self, id: ObjId, obj: &Object) {
        if self.page_tree.get_mut().tree.is_none() {
            return;
        }
        // Of the catalog a walk reads only `/Pages`.
        let same = self.xref().root().is_none_or(|c| c.num != id.num)
            || matches!((self.catalog(), obj), (Ok(old), Object::Dict(new))
                if old.get(b"Pages") == new.get(b"Pages"));
        let numbered = self.page_tree.get_mut().pinned > 0 && self.may_number_pages(id, obj);
        let kept = self.page_tree.get_mut();
        kept.keep_if_sound();
        let Some(tree) = &kept.tree else {
            return;
        };
        let part = tree.reads(id.num);
        // A node, or part of an indirect /Kids.
        let inner = part
            && (tree.kids_via.contains(&id.num)
                || tree.branches.iter().any(|(n, _)| n.num == id.num));
        if part && obj.as_dict().is_some_and(|d| d.get(b"Annots").is_some()) {
            kept.note_annots(id);
        }
        if numbered {
            kept.pinned = 0;
        }
        if !same || inner {
            *kept = KeptTree::default();
        } else if part && !kept.changed.contains(&id.num) {
            if kept.changed.len() < MAX_CHANGED {
                kept.changed.push(id.num);
            } else {
                *kept = KeptTree::default();
            }
        }
    }

    /// The kept tree, with the entries of changed pages read again; `None`
    /// when it has to be walked.
    pub(crate) fn kept_page_tree(&self) -> Option<Arc<PageTree>> {
        let mut kept = self.page_tree.take();
        let mut tree = kept.tree.take()?;
        let changed = std::mem::take(&mut kept.changed);
        if !changed.is_empty() {
            // Fails while a caller still holds the tree.
            let t = Arc::get_mut(&mut tree)?;
            for num in changed {
                let own = self.overlay().get(&num)?.as_dict()?;
                if is_node(own) {
                    return None;
                }
                let mut dict = own.clone();
                self.inherit_from_nodes(t, num, &mut dict)?;
                t.pages.iter_mut().find(|p| p.id.num == num)?.dict = dict;
            }
        }
        kept.tree = Some(Arc::clone(&tree));
        *self.page_tree.borrow_mut() = kept;
        Some(tree)
    }

    /// Fill in the attributes page `num` lacks from the nodes above it. The
    /// page's old entry won't do: it may hold what the page's own dictionary
    /// had and no longer has.
    fn inherit_from_nodes(&self, tree: &PageTree, num: u32, page: &mut Dict) -> Option<()> {
        let mut found = Dict::new();
        let mut at = num;
        while INHERITABLE
            .iter()
            .any(|k| page.get(k).is_none() && found.get(k).is_none())
        {
            let holds = |kids: &[ObjId]| kids.iter().any(|k| k.num == at);
            let Some((node, _)) = tree.branches.iter().find(|(_, kids)| holds(kids)) else {
                break;
            };
            at = node.num;
            // By the generation it has: another would warn again.
            let id = ObjId::new(at, self.generation(at)?);
            inherit(&mut found, self.get(id).ok()?.as_dict()?);
        }
        inherit(page, &found);
        Some(())
    }
}

/// Most kids a node of a built tree grows to before the tree is built again.
const MAX_KIDS: usize = 256;

impl Document {
    /// The pages whose annotations may name pages by number, or `None` when
    /// any destination of the document may. With them, how many pages there
    /// can be for that to hold.
    pub(crate) fn unpinned_pages(&self) -> Option<(Vec<ObjId>, usize)> {
        let kept = self.page_tree.borrow();
        let pages = kept.tree.as_ref()?.pages.len();
        (pages <= kept.pinned && kept.pinned > 0).then(|| (kept.unpinned.clone(), kept.pinned))
    }

    /// After a new page tree was built and destinations pinned for up to
    /// `pinned` pages, except in the pages `new`: walk and keep it, for [`Document::insert_kept`] and
    /// [`Document::delete_kept`].
    pub(crate) fn keep_built(&self, new: &[ObjId], pinned: usize) -> Result<()> {
        let tree = Arc::new(self.walk_page_tree()?);
        let mut kept = KeptTree::new(&tree);
        kept.built = tree.sound;
        kept.pin_all_but(new, pinned);
        *self.page_tree.borrow_mut() = kept;
        Ok(())
    }

    /// Take the kept tree out to edit it with the document, if it is
    /// `tree`, was built and is otherwise unused. Gives `tree` back if not.
    fn take_built(&mut self, tree: Arc<PageTree>) -> std::result::Result<PageTree, Arc<PageTree>> {
        let kept = self.page_tree.get_mut();
        let same = kept.tree.as_ref().is_some_and(|t| Arc::ptr_eq(t, &tree));
        if !same || !kept.built || !kept.changed.is_empty() {
            return Err(tree);
        }
        *kept = KeptTree::default();
        Arc::try_unwrap(tree)
    }

    fn put_built(&mut self, tree: PageTree, new: &[ObjId], pinned: usize) {
        let mut kept = KeptTree::new(&Arc::new(tree));
        kept.built = true;
        kept.pin_all_but(new, pinned);
        *self.page_tree.get_mut() = kept;
    }

    /// Put the pages `new`, already written, in at `at`, in the node of the
    /// page there. Gives `tree` back if a new tree has to be built.
    pub(crate) fn insert_kept(
        &mut self,
        tree: Arc<PageTree>,
        at: usize,
        new: &[Page],
        pinned: usize,
    ) -> std::result::Result<(), Arc<PageTree>> {
        // The page to go before, or the last one to go after.
        let after = at >= tree.pages.len();
        let next = at.min(tree.pages.len().saturating_sub(1));
        let place = tree.pages.get(next).and_then(|p| {
            let holds = |kids: &[ObjId]| kids.iter().position(|k| *k == p.id);
            let mut all = tree.branches.iter().enumerate();
            all.find_map(|(b, (_, kids))| Some((b, holds(kids)?, kids.len())))
        });
        let Some((branch, slot, kids)) = place else {
            return Err(tree);
        };
        if kids.saturating_add(new.len()) > MAX_KIDS {
            return Err(tree);
        }
        let mut t = self.take_built(tree)?;
        let slot = slot.saturating_add(usize::from(after));
        let ids = || new.iter().map(|p| p.id);
        let mut node = None;
        if let Some((id, kids)) = t.branches.get_mut(branch) {
            kids.splice(slot..slot, ids());
            node = Some(*id);
        }
        let pages: Vec<Page> = new
            .iter()
            .map(|p| {
                let mut dict = crate::organize::own_dict(self, p);
                if let Some(node) = node {
                    dict.insert(Name::from("Parent"), Object::Ref(node));
                }
                self.set(p.id, Object::Dict(dict.clone()));
                Page { id: p.id, dict }
            })
            .collect();
        t.pages.splice(at..at, pages);
        for id in ids() {
            t.nodes.insert(id);
            let i = t.numbers.partition_point(|n| *n < id.num);
            t.numbers.insert(i, id.num);
        }
        let grown = i64::try_from(new.len()).unwrap_or(0);
        self.write_branch(&t, branch, grown);
        let listed: Vec<ObjId> = ids().collect();
        self.put_built(t, &listed, pinned);
        Ok(())
    }

    /// Take the pages `gone` out of the tree; nodes left empty go too. Gives
    /// `tree` back if a new tree has to be built.
    pub(crate) fn delete_kept(
        &mut self,
        tree: Arc<PageTree>,
        gone: &BTreeSet<ObjId>,
        pinned: usize,
    ) -> std::result::Result<(), Arc<PageTree>> {
        if gone.len() > MAX_CHANGED {
            return Err(tree);
        }
        let mut t = self.take_built(tree)?;
        t.pages.retain(|p| !gone.contains(&p.id));
        for id in gone {
            let mut id = *id;
            loop {
                t.nodes.remove(&id);
                if let Ok(i) = t.numbers.binary_search(&id.num) {
                    t.numbers.remove(i);
                }
                let mut all = t.branches.iter_mut().enumerate();
                let held = all.find_map(|(b, (node, kids))| {
                    let i = kids.iter().position(|k| *k == id)?;
                    kids.remove(i);
                    Some((b, *node, kids.is_empty()))
                });
                let Some((b, node, empty)) = held else {
                    break;
                };
                // The page is counted off once, not again for its nodes.
                self.write_branch(&t, b, if gone.contains(&id) { -1 } else { 0 });
                // Never the root: a page stays.
                if !empty {
                    break;
                }
                t.branches.remove(b);
                id = node;
            }
        }
        self.put_built(t, &[], pinned);
        Ok(())
    }

    /// Write the kids of node `branch`, and add `grown` to its `/Count` and
    /// those above it.
    fn write_branch(&mut self, tree: &PageTree, branch: usize, grown: i64) {
        let Some((id, kids)) = tree.branches.get(branch) else {
            return;
        };
        let mut node = Some(*id);
        while let Some(id) = node.take() {
            let Ok(Object::Dict(d)) = self.get(id) else {
                return;
            };
            let mut d = d.clone();
            if let Some(Object::Integer(n)) = d.get(b"Count") {
                let n = n.saturating_add(grown);
                d.insert(Name::from("Count"), Object::Integer(n));
            }
            if id == tree.branches.get(branch).map_or(id, |b| b.0) {
                let kids = kids.iter().map(|k| Object::Ref(*k)).collect();
                d.insert(Name::from("Kids"), Object::Array(kids));
            }
            node = d.get(b"Parent").and_then(Object::as_ref_id);
            self.set(id, Object::Dict(d));
        }
    }
}

/// Most pages changed between two looks at the kept tree; a call that
/// changes more takes long enough that a walk after it doesn't matter.
const MAX_CHANGED: usize = 8;

/// The page tree as last walked, if edits since can't have changed what a
/// walk gives other than the entries of `changed` (D254).
#[derive(Debug, Default)]
pub(crate) struct KeptTree {
    tree: Option<Arc<PageTree>>,
    /// Numbers of the pages set since.
    changed: Vec<u32>,
    /// [`crate::organize::rebuild_tree`] made it: balanced, right `/Count`s
    /// and nothing inherited, so pages can come and go in place (D255).
    built: bool,
    /// Up to this many pages (0: never), no destination names a page by
    /// number, but perhaps in the annotations of `unpinned` pages.
    pinned: usize,
    unpinned: Vec<ObjId>,
}

/// Entries that lead to destinations, a page's first, and from `/Dest` on
/// those that hold one.
const DEST_KEYS: [&[u8]; 11] = [
    b"Annots",
    b"First",
    b"Next",
    b"Kids",
    b"Names",
    b"Outlines",
    b"Dests",
    b"Dest",
    b"A",
    b"D",
    b"OpenAction",
];

/// Whether writing `obj`, of a page if `page`, could bring in a destination
/// that names a page by number: it holds one, or may lead to one. Streams
/// never do, and a page's annotations are looked at apart.
fn may_number(obj: &Object, page: bool) -> bool {
    let (leads, holds) = DEST_KEYS.split_at(7);
    match obj {
        Object::Dict(d) => {
            let mut leads = leads.iter().skip(usize::from(page));
            leads.any(|k| d.get(k).is_some())
                || holds.iter().filter_map(|k| d.get(k)).any(numbered_dest)
        }
        Object::Array(_) | Object::Ref(_) => true,
        _ => false,
    }
}

/// Whether a destination, or an action's, may start with a number.
fn numbered_dest(o: &Object) -> bool {
    match o {
        Object::Array(a) => matches!(a.first(), Some(Object::Integer(_))),
        Object::Dict(d) => match d.get(b"D") {
            Some(Object::Dict(d)) => d.get(b"D").is_some(),
            Some(d) => numbered_dest(d),
            None => false,
        },
        Object::Ref(_) => true,
        _ => false,
    }
}

impl KeptTree {
    pub(crate) fn new(tree: &Arc<PageTree>) -> KeptTree {
        KeptTree {
            tree: Some(Arc::clone(tree)),
            ..KeptTree::default()
        }
    }

    /// Destinations are pinned for up to `pinned` pages, but for the
    /// annotations of the pages `new`.
    fn pin_all_but(&mut self, new: &[ObjId], pinned: usize) {
        if new.len() <= MAX_CHANGED {
            self.pinned = pinned;
            self.unpinned = new.to_vec();
        }
    }

    /// The annotations of page `id` may name pages by number now.
    fn note_annots(&mut self, id: ObjId) {
        if self.pinned > 0 && !self.unpinned.contains(&id) {
            if self.unpinned.len() >= MAX_CHANGED {
                self.pinned = 0;
            }
            self.unpinned.push(id);
        }
    }

    /// Before new object `obj` is added.
    pub(crate) fn before_add(&mut self, obj: &Object) {
        // No object of a sound tree is missing, so a new one is not in it.
        self.keep_if_sound();
        if self.pinned > 0 && may_number(obj, false) {
            self.pinned = 0;
        }
    }

    /// In a tree that isn't sound, any new or changed object could matter.
    fn keep_if_sound(&mut self) {
        if self.tree.as_ref().is_some_and(|t| !t.sound) {
            *self = KeptTree::default();
        }
    }
}

/// Whether a walk takes `dict` for a node of the tree, not a page.
pub(crate) fn is_node(dict: &Dict) -> bool {
    let ty = dict.get(b"Type").and_then(Object::as_name);
    ty == Some(b"Pages") || (ty != Some(b"Page") && dict.get(b"Kids").is_some())
}

/// Changes a save makes so the page tree it writes is valid: only page and
/// page-tree-node kids, `/Count` equal to the pages beneath, a `/Type` on
/// each, and a root that exists. Built by [`Document::page_tree_repair`];
/// empty for a sound tree.
#[derive(Debug, Default)]
pub(crate) struct TreeRepair {
    /// Node id → (kids, pages beneath it).
    nodes: HashMap<ObjId, (Vec<ObjId>, usize)>,
    /// Page leaves to stamp with `/Type /Page`.
    leaves: HashSet<ObjId>,
    /// Page leaves whose effective `/MediaBox` is missing or unusable, to
    /// receive US Letter (`[0 0 612 792]`).
    media_boxes: HashSet<ObjId>,
    /// A new root for a tree without a usable one: the catalog, the new
    /// node's id and its kids.
    root: Option<(ObjId, ObjId, Vec<ObjId>)>,
}

impl TreeRepair {
    /// `dict` (object `id`) as the repair writes it, or `None` if unchanged.
    pub(crate) fn patch(&self, id: ObjId, dict: &Dict) -> Option<Dict> {
        let catalog = self.root.as_ref().is_some_and(|(cat, ..)| *cat == id);
        if !catalog
            && !self.nodes.contains_key(&id)
            && !self.leaves.contains(&id)
            && !self.media_boxes.contains(&id)
        {
            return None;
        }
        let mut out = dict.clone();
        if let Some((kids, count)) = self.nodes.get(&id) {
            out.insert(Name::from("Type"), Object::Name(Name::from("Pages")));
            out.insert(
                Name::from("Kids"),
                Object::Array(kids.iter().map(|k| Object::Ref(*k)).collect()),
            );
            out.insert(Name::from("Count"), count_object(*count));
        } else if self.leaves.contains(&id) {
            out.insert(Name::from("Type"), Object::Name(Name::from("Page")));
        }
        if self.media_boxes.contains(&id) {
            out.insert(
                Name::from("MediaBox"),
                Object::Array([0, 0, 612, 792].map(Object::Integer).to_vec()),
            );
        }
        if let Some((cat, new, _)) = &self.root
            && *cat == id
        {
            out.insert(Name::from("Pages"), Object::Ref(*new));
        }
        (out != *dict).then_some(out)
    }

    /// The new root node and its id, if the tree had no usable one.
    pub(crate) fn new_root(&self) -> Option<(ObjId, Object)> {
        let (_, id, kids) = self.root.as_ref()?;
        let mut d = Dict::new();
        d.insert(Name::from("Type"), Object::Name(Name::from("Pages")));
        d.insert(
            Name::from("Kids"),
            Object::Array(kids.iter().map(|k| Object::Ref(*k)).collect()),
        );
        d.insert(Name::from("Count"), count_object(kids.len()));
        Some((*id, Object::Dict(d)))
    }

    /// Kids of the new root; they are no longer reached through the catalog.
    pub(crate) fn new_root_kids(&self) -> &[ObjId] {
        self.root.as_ref().map_or(&[], |(_, _, k)| k)
    }
}

fn count_object(n: usize) -> Object {
    Object::Integer(i64::try_from(n).unwrap_or(i64::MAX))
}

impl Document {
    /// What a save must change for `tree` to be written as a valid page
    /// tree (see [`TreeRepair`]). Every walked leaf is kept and labelled
    /// `/Type /Page` (non-reference and repeated kids are already skipped
    /// by the walk), `/Count` is the number of pages written, and a tree
    /// with no usable root (a missing, direct or non-node `/Pages`) gets a
    /// new one, empty unless the old root was itself a page.
    pub(crate) fn page_tree_repair(&self, tree: &PageTree) -> Result<TreeRepair> {
        let mut r = TreeRepair::default();
        // Pages beneath each node. A node precedes its descendants, so
        // going backwards counts a node's kids before it.
        let mut count: HashMap<ObjId, usize> = HashMap::new();
        for (id, kids) in tree.branches.iter().rev() {
            let n = kids
                .iter()
                .map(|k| count.get(k).copied().unwrap_or(1))
                .sum();
            count.insert(*id, n);
        }
        for (id, kids) in &tree.branches {
            let Some(dict) = self.get(*id)?.as_dict() else {
                continue;
            };
            let n = count.get(id).copied().unwrap_or(0);
            let sound = dict.get(b"Type").and_then(Object::as_name) == Some(b"Pages")
                && dict.get(b"Count") == Some(&count_object(n))
                && matches!(dict.get(b"Kids"), Some(Object::Array(a))
                    if a.len() == kids.len()
                        && a.iter().zip(kids).all(|(a, k)| a.as_ref_id() == Some(*k)));
            if !sound {
                r.nodes.insert(*id, (kids.clone(), n));
            }
            r.leaves
                .extend(kids.iter().filter(|k| !count.contains_key(k)).copied());
        }
        let cat = self
            .xref()
            .root()
            .ok_or_else(|| Error::new(ErrorKind::Xref, "trailer has no /Root"))?;
        let pages = self.catalog()?.get(b"Pages").and_then(Object::as_ref_id);
        if !pages.is_some_and(|p| count.contains_key(&p)) {
            // The old root, when it is the one page.
            let kids: Vec<ObjId> = pages
                .filter(|p| matches!(&tree.pages[..], [only] if only.id == *p))
                .into_iter()
                .collect();
            r.leaves.extend(kids.iter().copied());
            let next = self.object_ids().iter().map(|i| i.num).max().unwrap_or(0);
            let id = ObjId::new(next.saturating_add(1), 0);
            r.root = Some((cat, id, kids));
        }
        r.leaves.retain(|id| {
            self.get(*id)
                .ok()
                .and_then(Object::as_dict)
                .is_some_and(|d| d.get(b"Type").and_then(Object::as_name) != Some(b"Page"))
        });
        for page in &tree.pages {
            if page_box(self, page, b"MediaBox").is_none() {
                r.media_boxes.insert(page.id);
            }
        }
        Ok(r)
    }
}

/// A page's geometry (ISO 32000-1 §14.11.2, §7.7.3.3): its boxes in
/// default user space, rotation and user unit, and the size a viewer shows
/// it at scale 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageInfo {
    /// `/MediaBox`, or US Letter when missing, malformed or without area.
    /// A box is exactly four numbers (each may be indirect).
    pub media_box: Rect,
    /// `/CropBox` clipped to the media box; the media box by default or
    /// when the clipped box has no area.
    pub crop_box: Rect,
    /// `/BleedBox` clipped to the media box; the crop box by default.
    pub bleed_box: Rect,
    /// `/TrimBox` clipped to the media box; the crop box by default.
    pub trim_box: Rect,
    /// `/ArtBox` clipped to the media box; the crop box by default.
    pub art_box: Rect,
    /// Clockwise rotation, inherited if not on the page: 0, 90, 180 or
    /// 270. A whole-number real counts; values off the 90° grid read as 0,
    /// as in pdf.js and [`DisplayFrame`].
    pub rotate: i64,
    /// `/UserUnit`, points per user-space unit (default 1).
    pub user_unit: f64,
    /// Displayed width in points: the crop box after rotation, times the
    /// user unit.
    pub width: f64,
    /// Displayed height in points.
    pub height: f64,
}

impl PageInfo {
    /// The geometry of `page`.
    pub fn of(doc: &Document, page: &Page) -> PageInfo {
        let frame = DisplayFrame::of(doc, page);
        let media = page_box(doc, page, b"MediaBox").unwrap_or(LETTER);
        let boxed = |k: &[u8]| {
            page_box(doc, page, k)
                .and_then(|r| r.intersect(&media))
                .filter(has_area)
                .unwrap_or(frame.crop)
        };
        let (width, height) = frame.size();
        PageInfo {
            media_box: media,
            crop_box: frame.crop,
            bleed_box: boxed(b"BleedBox"),
            trim_box: boxed(b"TrimBox"),
            art_box: boxed(b"ArtBox"),
            rotate: frame.rotate,
            user_unit: frame.unit,
            width,
            height,
        }
    }
}

impl Document {
    /// The geometry of page `index` (0-based); see [`PageInfo`].
    pub fn page_info(&self, index: usize) -> Result<PageInfo> {
        let tree = self.page_tree()?;
        let page = tree.pages.get(index).ok_or_else(|| {
            Error::new(
                ErrorKind::InvalidArgument,
                format!(
                    "page index {index} out of range (document has {})",
                    tree.pages.len()
                ),
            )
        })?;
        Ok(PageInfo::of(self, page))
    }
}

/// Parse a 1-based page selection such as `"1, 3-5, 9-7"` into 0-based
/// indices (ranges may run backwards). `count` is the document's page count.
pub fn parse_page_ranges(spec: &str, count: usize) -> Result<Vec<usize>> {
    let bad = |msg: String| Error::new(ErrorKind::InvalidArgument, msg);
    let page = |s: &str| -> Result<usize> {
        let n: usize = s
            .trim()
            .parse()
            .map_err(|_| bad(format!("'{}' is not a page number", s.trim())))?;
        if n == 0 || n > count {
            return Err(bad(format!("page {n} is out of range 1-{count}")));
        }
        Ok(n.saturating_sub(1))
    };
    let mut out = Vec::new();
    for part in spec.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        match part.split_once('-') {
            Some((a, b)) => {
                let (a, b) = (page(a)?, page(b)?);
                if a <= b {
                    out.extend(a..=b);
                } else {
                    out.extend((b..=a).rev());
                }
            }
            None => out.push(page(part)?),
        }
    }
    if out.is_empty() {
        return Err(bad("empty page selection".into()));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::parse_page_ranges;
    use crate::content::Rect;
    use crate::document::{Document, OpenOptions};

    /// A one-page file; `parent` and `page` are extra entries for the
    /// /Pages node and the page.
    fn doc(parent: &str, page: &str) -> Document {
        let objs = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            format!("<< /Type /Pages /Kids [3 0 R] /Count 1 {parent} >>"),
            format!("<< /Type /Page /Parent 2 0 R {page} >>"),
        ];
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offs = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offs.push(out.len());
            out.extend(format!("{} 0 obj\n{o}\nendobj\n", i.saturating_add(1)).as_bytes());
        }
        let xref = out.len();
        out.extend(
            format!(
                "xref\n0 {}\n0000000000 65535 f \n",
                objs.len().saturating_add(1)
            )
            .as_bytes(),
        );
        for o in offs {
            out.extend(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objs.len().saturating_add(1)
            )
            .as_bytes(),
        );
        Document::open(out, OpenOptions::default())
            .unwrap_or_else(|_| Document::empty(OpenOptions::default()))
    }

    #[test]
    fn page_info_defaults() {
        let d = doc("", "/MediaBox [0 0 200 100]");
        let i = d.page_info(0).ok();
        let m = Rect::new(0.0, 0.0, 200.0, 100.0);
        assert_eq!(
            i.map(|i| (i.crop_box, i.bleed_box, i.trim_box, i.art_box)),
            Some((m, m, m, m))
        );
        assert_eq!(
            i.map(|i| (i.rotate, i.user_unit, i.width, i.height)),
            Some((0, 1.0, 200.0, 100.0))
        );
        assert!(d.page_info(1).is_err());
    }

    #[test]
    fn page_info_matches_pdfjs_edge_cases() {
        // A zero-area crop box is ignored (pdf.js uses the media box).
        let i = doc("", "/MediaBox [0 0 300 400] /CropBox [10 10 10 100]")
            .page_info(0)
            .ok();
        assert_eq!(i.map(|i| (i.width, i.height)), Some((300.0, 400.0)));
        // A whole-number real rotation counts; 45 and 90.5 don't.
        for (rot, want) in [
            ("90.0", 90),
            ("-90.0", 270),
            ("45", 0),
            ("90.5", 0),
            ("/R90", 0),
        ] {
            let i = doc("", &format!("/MediaBox [0 0 300 400] /Rotate {rot}"))
                .page_info(0)
                .ok();
            assert_eq!(i.map(|i| i.rotate), Some(want), "{rot}");
        }
        // Too few numbers, or a non-number, makes the box unusable.
        let i = doc("", "/MediaBox [0 0 300 400 5]").page_info(0).ok();
        assert_eq!(i.map(|i| i.width), Some(612.0));
        let i = doc("", "/MediaBox [0 0 300 /x]").page_info(0).ok();
        assert_eq!(i.map(|i| i.width), Some(612.0));
    }

    #[test]
    fn page_info_resolves_indirect_box_numbers() {
        // Numbers inside the array may be indirect: object 4 is `250`.
        let objs = [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 4 0 R 150] >>",
            "250",
        ];
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offs = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offs.push(out.len());
            out.extend(format!("{} 0 obj\n{o}\nendobj\n", i.saturating_add(1)).as_bytes());
        }
        let xref = out.len();
        out.extend(b"xref\n0 5\n0000000000 65535 f \n");
        for o in offs {
            out.extend(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend(
            format!("trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
        );
        let d = Document::open(out, OpenOptions::default()).ok();
        let i = d.and_then(|d| d.page_info(0).ok());
        assert_eq!(i.map(|i| (i.width, i.height)), Some((250.0, 150.0)));
    }

    #[test]
    fn page_info_missing_media_box_is_letter() {
        let i = doc("", "").page_info(0).ok();
        assert_eq!(i.map(|i| (i.width, i.height)), Some((612.0, 792.0)));
    }

    #[test]
    fn page_info_inherits_and_clips() {
        // MediaBox and Rotate come from the parent; boxes are clipped to
        // the media box; the trim box defaults to the crop box.
        let d = doc(
            "/MediaBox [0 0 300 200] /Rotate -90",
            "/CropBox [10 10 400 150] /BleedBox [5 5 290 190] /ArtBox [500 500 600 600] /UserUnit 2",
        );
        let i = d.page_info(0).ok();
        let crop = Rect::new(10.0, 10.0, 300.0, 150.0);
        assert_eq!(
            i.map(|i| i.media_box),
            Some(Rect::new(0.0, 0.0, 300.0, 200.0))
        );
        assert_eq!(i.map(|i| i.crop_box), Some(crop));
        assert_eq!(
            i.map(|i| i.bleed_box),
            Some(Rect::new(5.0, 5.0, 290.0, 190.0))
        );
        assert_eq!(i.map(|i| i.trim_box), Some(crop));
        // Outside the media box entirely: falls back to the crop box.
        assert_eq!(i.map(|i| i.art_box), Some(crop));
        assert_eq!(i.map(|i| (i.rotate, i.user_unit)), Some((270, 2.0)));
        // Rotated: width is the crop height, scaled by UserUnit.
        assert_eq!(i.map(|i| (i.width, i.height)), Some((280.0, 580.0)));
    }

    #[test]
    fn ranges() {
        assert_eq!(parse_page_ranges("1, 3-5", 9).ok(), Some(vec![0, 2, 3, 4]));
        assert_eq!(parse_page_ranges("4-2,4", 9).ok(), Some(vec![3, 2, 1, 3]));
        assert!(parse_page_ranges("0", 9).is_err());
        assert!(parse_page_ranges("10", 9).is_err());
        assert!(parse_page_ranges("x", 9).is_err());
        assert!(parse_page_ranges(" , ", 9).is_err());
    }
}

/// The tree draws keep (D249), and annotation, link and field calls (D251).
#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::arithmetic_side_effects
)]
mod kept_tests {
    use super::{INHERITABLE, MAX_CHANGED, MAX_KIDS};
    use crate::layout::{PageBox, Resize};
    use std::cell::Cell;

    use super::PageTree;
    use crate::annots::{AnnotKind, Annotation};
    use crate::content::Rect;
    use crate::document::{Document, OpenOptions};
    use crate::draw::{DrawMode, Drawing, FillRule};
    use crate::fields::{NewField, NewFieldKind};
    use crate::limits::Limits;
    use crate::object::{Dict, Name, ObjId, Object};
    use crate::outline::{OutlineTarget, View};
    use crate::stamp::{ImageStamp, StampMode};
    use crate::textdraw::{DrawFont, DrawTextOptions, FontId};
    use crate::writer::SaveOptions;

    thread_local! {
        /// Page-tree walks on this test's thread.
        pub(super) static WALKS: Cell<usize> = const { Cell::new(0) };
    }

    fn walks() -> usize {
        WALKS.with(Cell::get)
    }

    /// A file of the objects `objs`, numbered from 1; the first is the catalog.
    fn open(objs: &[&str]) -> Document {
        open_limited(objs, Limits::default())
    }

    fn open_limited(objs: &[&str], limits: Limits) -> Document {
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offs = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offs.push(out.len());
            out.extend(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let (xref, n) = (out.len(), objs.len() + 1);
        out.extend(format!("xref\n0 {n}\n0000000000 65535 f \n").as_bytes());
        for o in offs {
            out.extend(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend(
            format!("trailer\n<< /Size {n} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
        );
        let opts = OpenOptions {
            limits,
            ..OpenOptions::default()
        };
        Document::open(out, opts).unwrap()
    }

    /// Three pages in a nested tree that inherit, override and share; `kids`
    /// is the inner node's `/Kids`.
    fn nested(kids: &str) -> Document {
        let inner = format!("<< /Type /Pages /Parent 2 0 R /Kids {kids} /Count 2 /Rotate 90 >>");
        open(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 3 /MediaBox [0 0 300 200] \
             /Resources << /ProcSet [/PDF] >> >>",
            &inner,
            "<< /Type /Page /Parent 2 0 R /Rotate 180 /CropBox [5 5 290 190] /Contents 7 0 R >>",
            "<< /Type /Page /Parent 3 0 R >>",
            "<< /Type /Page /Parent 3 0 R /Resources << >> /MediaBox [0 0 100 100] /Annots [] >>",
            "<< /Length 3 >>\nstream\nq Q\nendstream",
            "[5 0 R 6 0 R]",
        ])
    }

    fn add_font(doc: &mut Document) -> FontId {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/text-latin.ttf");
        doc.add_font(&std::fs::read(path).unwrap(), 0).unwrap()
    }

    /// Ways to draw; [`EMBEDDED`] needs a font.
    const WAYS: usize = 7;
    const EMBEDDED: usize = 4;

    fn draw(
        doc: &mut Document,
        page: usize,
        way: usize,
        font: Option<FontId>,
    ) -> Result<(), String> {
        let rect = Rect::new(10.0, 10.0, 90.0, 50.0);
        let pixel: &[u8] = b"BM:\0\0\0\0\0\0\x006\0\0\0(\0\0\0\x01\0\0\0\x01\0\0\0\
            \x01\0\x18\0\0\0\0\0\x04\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\xff\0";
        let mut d = Drawing::new();
        d.opacity(0.5, 0.5)
            .rect(1.0, 2.0, 3.0, 4.0)
            .fill(FillRule::NonZero);
        let mut text = DrawTextOptions {
            opacity: 0.5,
            ..DrawTextOptions::default()
        };
        let mut stamp = ImageStamp {
            opacity: 0.5,
            ..ImageStamp::default()
        };
        match way % WAYS {
            0 => doc.draw(page, &d, DrawMode::Append).map(drop),
            1 => doc.draw(page, &d, DrawMode::Behind).map(drop),
            2 => doc.draw(page, &d, DrawMode::Replace).map(drop),
            3 => doc.draw_text(page, "x", rect, &text).map(drop),
            EMBEDDED => match font {
                Some(f) => {
                    text.font = DrawFont::Embedded(f);
                    doc.draw_text(page, "ab", rect, &text).map(drop)
                }
                None => Ok(()),
            },
            5 => doc.place_image(page, pixel, rect, &stamp).map(drop),
            _ => {
                stamp.mode = StampMode::Annotation;
                doc.place_image(page, pixel, rect, &stamp).map(drop)
            }
        }
        .map_err(|e| e.to_string())
    }

    fn save(doc: &Document) -> Vec<u8> {
        doc.save(&SaveOptions::default()).unwrap()
    }

    /// The cached tree, or the one walked now, is what a fresh walk gives.
    fn check(doc: &Document) {
        let fields = |t: &PageTree| {
            (
                t.pages.clone(),
                t.nodes.clone(),
                t.placeholders,
                t.recovered,
                t.branches.clone(),
                t.sound,
                t.numbers.clone(),
                t.kids_via.clone(),
            )
        };
        let cached = doc.page_tree().map(|t| fields(&t));
        let walked = doc.walk_page_tree().map(|t| fields(&t));
        assert_eq!(
            cached.map_err(|e| e.to_string()),
            walked.map_err(|e| e.to_string())
        );
    }

    /// Walks the next look at the tree takes: 0 when it was kept.
    fn walks_to_look(doc: &Document) -> usize {
        let start = walks();
        let _ = doc.page_tree();
        walks() - start
    }

    #[test]
    fn draws_walk_the_tree_once() {
        for (kids, fonts) in [("[5 0 R 6 0 R]", true), ("8 0 R", false)] {
            let mut doc = nested(kids);
            let font = fonts.then(|| add_font(&mut doc));
            let start = walks();
            for i in 0..3 * WAYS {
                draw(&mut doc, i % 3, i, font).unwrap();
            }
            assert_eq!(walks() - start, 1, "{kids}");
        }
    }

    #[test]
    fn the_kept_tree_is_what_a_walk_gives() {
        for (kids, fonts) in [("[5 0 R 6 0 R]", true), ("8 0 R", false)] {
            let (mut doc, mut plain) = (nested(kids), nested(kids));
            let font = fonts.then(|| (add_font(&mut doc), add_font(&mut plain)));
            // Every way on every page.
            for i in 0..3 * WAYS {
                let (page, way) = (i % 3, i / 3);
                draw(&mut doc, page, way, font.map(|f| f.0)).unwrap();
                let start = walks();
                assert_eq!(doc.page_tree().unwrap().pages.len(), 3);
                assert_eq!(walks(), start, "not kept: {kids} draw {i}");
                check(&doc);
                // Forgets the tree.
                plain.trailer_mut();
                draw(&mut plain, page, way, font.map(|f| f.1)).unwrap();
            }
            assert!(save(&doc) == save(&plain), "{kids}");
        }
    }

    /// Draws on `objs`, after `setup`, give what they give when each one
    /// walks the tree.
    fn same_as_walking(objs: &[&str], fonts: bool, setup: impl Fn(&mut Document)) {
        let (mut doc, mut plain) = (open(objs), open(objs));
        let font = fonts.then(|| (add_font(&mut doc), add_font(&mut plain)));
        setup(&mut doc);
        setup(&mut plain);
        for i in 0..3 * WAYS {
            let (page, way) = (i % 2, i);
            let got = draw(&mut doc, page, way, font.map(|f| f.0));
            plain.trailer_mut();
            let want = draw(&mut plain, page, way, font.map(|f| f.1));
            assert_eq!(got, want, "{objs:?} draw {i}");
            plain.trailer_mut();
            assert_eq!(
                doc.pages().map_err(|e| e.to_string()),
                plain.pages().map_err(|e| e.to_string()),
                "{objs:?} draw {i}"
            );
        }
        assert!(save(&doc) == save(&plain), "{objs:?}");
    }

    const CATALOG: &str = "<< /Type /Catalog /Pages 2 0 R >>";
    const PAGE: &str = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R >>";
    const CONTENT: &str = "<< /Length 3 >>\nstream\nq Q\nendstream";

    fn node(kids: &str) -> String {
        format!("<< /Type /Pages /Kids {kids} >>")
    }

    #[test]
    fn a_damaged_tree_is_walked_again() {
        // Objects 5 and up don't exist: draws take those numbers.
        for kids in [
            "[3 0 R 5 0 R 6 0 R 7 0 R]",
            "[3 0 R 8 0 R 9 0 R 10 0 R]",
            "[3 0 R 3 0 R]",
            // One object under two generations.
            "[3 0 R 3 1 R]",
        ] {
            same_as_walking(&[CATALOG, &node(kids), PAGE, CONTENT], false, |_| {});
        }
        // An indirect /Kids that doesn't exist yet.
        let inner = "<< /Type /Pages /Kids 5 0 R >>";
        same_as_walking(
            &[CATALOG, &node("[3 0 R 4 0 R]"), PAGE, inner],
            false,
            |_| {},
        );
        // No /Pages: the scan orders inherited keys by ancestor.
        same_as_walking(
            &[
                "<< /Type /Catalog >>",
                "<< /Type /Pages /Kids [3 0 R] /MediaBox [0 0 200 100] >>",
                "<< /Type /Pages /Parent 2 0 R /Kids [4 0 R 5 0 R] /Rotate 90 >>",
                "<< /Type /Page /Parent 3 0 R >>",
                "<< /Type /Page /Parent 3 0 R >>",
            ],
            false,
            |_| {},
        );
    }

    /// A font's objects are 5 to 9 here, and a draw with it rewrites them.
    #[test]
    fn a_font_object_in_the_tree_is_walked_again() {
        for kids in ["[3 0 R 5 0 R]", "[3 0 R 5 1 R]", "[3 0 R 6 0 R]"] {
            same_as_walking(&[CATALOG, &node(kids), PAGE, CONTENT], true, |_| {});
        }
        // An edit makes one an indirect /Kids, which the next draw rewrites.
        // The fonts' objects are 6 to 10, and `7` their CIDFont.
        let inner = "<< /Type /Pages /Kids 7 0 R >>";
        same_as_walking(
            &[CATALOG, &node("[3 0 R 4 0 R]"), PAGE, inner, PAGE],
            true,
            |doc| {
                let kids = Object::Array(vec![Object::Ref(ObjId::new(5, 0))]);
                doc.set(ObjId::new(7, 0), kids);
            },
        );
    }

    #[test]
    fn other_changes_are_seen() {
        let mut doc = nested("[5 0 R 6 0 R]");
        let snap = doc.snapshot();
        let turn = |doc: &mut Document| {
            let id = doc.pages().unwrap()[1].id;
            let mut dict: Dict = doc.get(id).unwrap().as_dict().unwrap().clone();
            dict.insert(Name::from("Rotate"), Object::Integer(270));
            doc.set(id, Object::Dict(dict));
        };
        type Change<'a> = &'a dyn Fn(&mut Document);
        let changes: [(Change<'_>, usize); 4] = [
            (&turn, 0),
            (&|doc| doc.delete_pages(&[0]).unwrap(), 0),
            (&|doc| doc.reorder_pages(&[1, 0]).unwrap(), 0),
            (&|doc| doc.restore(snap.clone()), 1),
        ];
        for (i, (change, walk)) in changes.iter().enumerate() {
            draw(&mut doc, 0, i, None).unwrap();
            change(&mut doc);
            let start = walks();
            check(&doc);
            // A walk for an empty cache, and one to compare.
            assert_eq!(walks() - start, walk + 1, "change {i}");
            draw(&mut doc, 1, 3, None).unwrap();
            check(&doc);
        }
    }

    /// Annotation, link and field calls; see `call`.
    const CALLS: [&str; 15] = [
        "square",
        "highlight",
        "free text",
        "note",
        "pop-up",
        "reply",
        "update",
        "set text",
        "delete annotation",
        "page link",
        "uri link",
        "delete link",
        "text field",
        "check box",
        "radio group",
    ];

    /// Call `which` on `page`; `n` names a new field. With `forget`, the
    /// tree is cleared before the call itself.
    fn call(
        doc: &mut Document,
        page: usize,
        which: usize,
        n: usize,
        forget: bool,
    ) -> Result<String, String> {
        let r = [10.0, 10.0, 60.0, 40.0];
        let quad = [(10.0, 30.0), (60.0, 30.0), (10.0, 20.0), (60.0, 20.0)];
        let listed = doc.annotations(page).unwrap_or_default();
        let first = listed.first().cloned();
        let id = first.as_ref().map_or(ObjId::new(999, 0), |a| a.id);
        let last = listed.last().map_or(ObjId::new(999, 0), |a| a.id);
        let link = listed
            .iter()
            .find(|a| a.subtype == "Link")
            .map_or(last, |a| a.id);
        if forget {
            doc.trailer_mut();
        }
        let add = |doc: &mut Document, kind| {
            let mut a = Annotation::new(kind);
            a.contents = Some(format!("c{n}"));
            doc.add_annotation(page, &a).map(|id| format!("{id:?}"))
        };
        let field = |doc: &mut Document, kind| {
            let f = NewField::new(&format!("f{n}"), kind, Rect::new(10.0, 50.0, 60.0, 70.0));
            doc.add_field(page, &f).map(|id| format!("{id:?}"))
        };
        let done = |()| "done".to_string();
        match CALLS[which] {
            "square" => add(doc, AnnotKind::Square(r)),
            "highlight" => add(doc, AnnotKind::Highlight(vec![quad])),
            "free text" => add(
                doc,
                AnnotKind::FreeText {
                    rect: r,
                    text: "hi".into(),
                    size: 9.0,
                },
            ),
            "note" => add(doc, AnnotKind::Note((5.0, 5.0))),
            "pop-up" => add(
                doc,
                AnnotKind::Popup {
                    parent: id,
                    rect: r,
                    open: true,
                },
            ),
            "reply" => add(
                doc,
                AnnotKind::Reply {
                    to: id,
                    group: false,
                },
            ),
            "update" => {
                let mut a = first
                    .and_then(|a| a.annotation)
                    .unwrap_or_else(|| Annotation::new(AnnotKind::Square(r)));
                a.contents = Some(format!("u{n}"));
                doc.update_annotation(page, id, &a).map(done)
            }
            "set text" => doc
                .set_annotation_text(page, id, Some("t"), Some("me"), None)
                .map(done),
            "delete annotation" => doc.delete_annotation(page, last).map(done),
            "page link" => {
                let to = OutlineTarget::Page {
                    page: 1,
                    view: View::Fit,
                };
                doc.add_link(page, r, &to).map(|id| format!("{id:?}"))
            }
            "uri link" => doc
                .add_link(page, r, &OutlineTarget::Uri("https://example.com".into()))
                .map(|id| format!("{id:?}")),
            "delete link" => doc.delete_link(page, link).map(done),
            "text field" => field(
                doc,
                NewFieldKind::Text {
                    value: "v".into(),
                    multiline: false,
                    password: false,
                    max_len: None,
                    comb: false,
                },
            ),
            "check box" => field(doc, NewFieldKind::Checkbox { checked: true }),
            _ => field(
                doc,
                NewFieldKind::Radio {
                    options: vec![
                        ("a".into(), Rect::new(10.0, 80.0, 20.0, 90.0)),
                        ("b".into(), Rect::new(30.0, 80.0, 40.0, 90.0)),
                    ],
                    selected: Some("b".into()),
                },
            ),
        }
        .map_err(|e| e.to_string())
    }

    /// `pages` pages under two nodes, `extra` in the first.
    fn many(pages: usize, extra: &str) -> Vec<String> {
        let refs = |r: std::ops::Range<usize>| -> String {
            r.map(|i| format!("{} 0 R ", i + 5)).collect()
        };
        let mut objs = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /MediaBox [0 0 200 100] >>".to_string(),
            format!(
                "<< /Type /Pages /Parent 2 0 R /Kids [{}] /Rotate 90 >>",
                refs(0..pages / 2)
            ),
            format!(
                "<< /Type /Pages /Parent 2 0 R /Kids [{}] >>",
                refs(pages / 2..pages)
            ),
        ];
        for i in 0..pages {
            let node = if i < pages / 2 { 3 } else { 4 };
            let extra = if i == 0 { extra } else { "" };
            objs.push(format!("<< /Type /Page /Parent {node} 0 R {extra} >>"));
        }
        objs
    }

    fn strs(v: &[String]) -> Vec<&str> {
        v.iter().map(String::as_str).collect()
    }

    #[test]
    fn annotation_calls_walk_the_tree_once() {
        let objs = many(20, "");
        let mut doc = open(&strs(&objs));
        let start = walks();
        for (which, name) in CALLS.iter().enumerate() {
            for page in 0..20 {
                call(&mut doc, page, which, which * 20 + page, false)
                    .unwrap_or_else(|e| panic!("{name} on {page}: {e}"));
            }
        }
        assert_eq!(walks() - start, 1);
    }

    #[test]
    fn the_tree_kept_by_annotation_calls_is_what_a_walk_gives() {
        // The nested tree, its inner /Kids direct or not, with an indirect
        // /Annots that two pages share.
        for kids in ["[5 0 R 6 0 R]", "8 0 R"] {
            let inner = format!("<< /Type /Pages /Parent 2 0 R /Kids {kids} /Rotate 90 >>");
            let objs = [
                "<< /Type /Catalog /Pages 2 0 R >>",
                "<< /Type /Pages /Kids [3 0 R 4 0 R] /MediaBox [0 0 300 200] >>",
                &inner,
                "<< /Type /Page /Parent 2 0 R /Rotate 180 /Annots 7 0 R >>",
                "<< /Type /Page /Parent 3 0 R /Annots 7 0 R >>",
                "<< /Type /Page /Parent 3 0 R /Resources << >> /Annots [] >>",
                "[]",
                "[5 0 R 6 0 R]",
            ];
            let (mut doc, mut plain) = (open(&objs), open(&objs));
            for i in 0..3 * CALLS.len() {
                let (page, which) = (i % 3, i / 3);
                let got = call(&mut doc, page, which, i, false);
                assert_eq!(walks_to_look(&doc), 0, "not kept: {kids} call {i}");
                check(&doc);
                assert_eq!(
                    got,
                    call(&mut plain, page, which, i, true),
                    "{kids} call {i}"
                );
                // The shared array is changed in place for both pages, until
                // a field gives its page an array of its own.
                if CALLS[which] == "delete link" {
                    assert_eq!(doc.annotations(0).unwrap(), doc.annotations(2).unwrap());
                    assert!(!doc.annotations(0).unwrap().is_empty());
                }
            }
            assert!(save(&doc) == save(&plain), "{kids}");
        }
    }

    /// Calls on `objs` give what they give when each walks the tree, and
    /// leave the cache as a walk would: every call first, then all on each
    /// of two pages.
    fn calls_as_walking(objs: &[&str]) {
        let all: Vec<usize> = (0..2 * CALLS.len()).collect();
        let one = |first| {
            std::iter::once(first)
                .chain(all.iter().copied())
                .collect::<Vec<_>>()
        };
        for first in 0..2 * CALLS.len() {
            let (mut doc, mut plain) = (open(objs), open(objs));
            for (n, i) in one(first).into_iter().enumerate() {
                let (page, which) = (i % 2, i / 2);
                let what = format!("{objs:?}: {} on {page}, first {first}", CALLS[which]);
                let got = call(&mut doc, page, which, n, false);
                assert_eq!(got, call(&mut plain, page, which, n, true), "{what}");
                check(&doc);
                plain.trailer_mut();
                assert_eq!(
                    doc.pages().map_err(|e| e.to_string()),
                    plain.pages().map_err(|e| e.to_string()),
                    "{what}"
                );
            }
            let saved = |d: &Document| d.save(&SaveOptions::default()).map_err(|e| e.to_string());
            assert!(saved(&doc) == saved(&plain), "{objs:?}, first {first}");
        }
    }

    /// Whether call `which` on `page` of `objs` leaves the tree cached.
    fn kept_after(objs: &[&str], page: usize, which: &str) -> bool {
        let mut doc = open(objs);
        let which = CALLS.iter().position(|c| *c == which).unwrap();
        call(&mut doc, page, which, 0, false).unwrap();
        let kept = walks_to_look(&doc) == 0;
        check(&doc);
        kept
    }

    const SQUARE: &str = "/Subtype /Square /Rect [1 1 9 9]";

    fn leaf(extra: &str) -> String {
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] {extra} >>")
    }

    #[test]
    fn an_annotation_that_the_tree_holds() {
        let two = node("[3 0 R 4 0 R]");
        let other = leaf(SQUARE);
        // The annotation is the other page, also under another generation.
        for annots in ["/Annots [4 0 R]", "/Annots [4 1 R]"] {
            let objs = [CATALOG, &two, &leaf(annots), &other];
            calls_as_walking(&objs);
            for which in ["update", "set text", "pop-up", "reply"] {
                assert!(kept_after(&objs, 0, which), "{annots} {which}");
            }
        }
        // It is its own page, the page with /Annots.
        let own = leaf(&format!("/Annots [3 0 R] {SQUARE}"));
        let objs = [CATALOG, &two, &own, &leaf("")];
        calls_as_walking(&objs);
        for which in ["update", "set text", "pop-up"] {
            assert!(kept_after(&objs, 0, which), "own page: {which}");
        }
        // A node, and the catalog.
        let inner = format!("<< /Type /Pages /Parent 2 0 R /Kids [5 0 R] /Rotate 90 {SQUARE} >>");
        let untyped = format!("<< /Parent 2 0 R /Kids [5 0 R] {SQUARE} >>");
        for inner in [&inner, &untyped] {
            let objs = [CATALOG, &two, &leaf("/Annots [4 0 R]"), inner, &leaf("")];
            calls_as_walking(&objs);
            // A pop-up looks again after it wrote the node.
            for which in ["update", "set text"] {
                assert!(!kept_after(&objs, 0, which), "node: {which}");
            }
        }
        let cat = format!("<< /Type /Catalog /Pages 2 0 R {SQUARE} >>");
        let objs = [cat.as_str(), &two, &leaf("/Annots [1 0 R]"), &leaf("")];
        calls_as_walking(&objs);
        for which in ["update", "set text", "pop-up"] {
            assert!(kept_after(&objs, 0, which), "catalog: {which}");
        }
    }

    #[test]
    fn annots_that_the_tree_holds() {
        let by_ref = "<< /Type /Pages /Kids 5 0 R >>";
        // The root's /Kids array, so a new annotation is a new kid.
        let objs = [
            CATALOG,
            by_ref,
            &leaf("/Annots 5 0 R"),
            &leaf(""),
            "[3 0 R 4 0 R]",
        ];
        calls_as_walking(&objs);
        for which in ["square", "uri link", "page link"] {
            assert!(!kept_after(&objs, 0, which), "{which}");
        }
        // The same array through a chain of references.
        let objs = [
            CATALOG,
            by_ref,
            &leaf("/Annots 6 0 R"),
            &leaf(""),
            "6 0 R",
            "[3 0 R 4 0 R]",
        ];
        calls_as_walking(&objs);
        assert!(!kept_after(&objs, 0, "square"));
        assert!(kept_after(&objs, 1, "square"));
        // The chain's first link, which is no array: the page is written.
        let objs = [
            CATALOG,
            by_ref,
            &leaf("/Annots 5 0 R"),
            &leaf(""),
            "6 0 R",
            "[3 0 R 4 0 R]",
        ];
        calls_as_walking(&objs);
        assert!(kept_after(&objs, 0, "square"));
        // An inner node's /Kids.
        let objs = [
            CATALOG,
            &node("[3 0 R 4 0 R]"),
            &leaf("/Annots 6 0 R"),
            "<< /Type /Pages /Kids 6 0 R >>",
            &leaf(""),
            "[5 0 R]",
        ];
        calls_as_walking(&objs);
        assert!(!kept_after(&objs, 0, "square"));
        // The page itself, and a list of the page itself.
        for annots in ["/Annots 3 0 R", "/Annots [3 0 R]"] {
            let objs = [CATALOG, &node("[3 0 R 4 0 R]"), &leaf(annots), &leaf("")];
            calls_as_walking(&objs);
        }
    }

    /// Objects 5 and up don't exist, so new objects take their numbers.
    #[test]
    fn dangling_annots_take_new_numbers() {
        for annots in [
            "/Annots 5 0 R",
            "/Annots 6 0 R",
            "/Annots [5 0 R 6 0 R 7 0 R 8 0 R]",
        ] {
            let objs = [
                CATALOG,
                &node("[3 0 R 4 0 R]"),
                &leaf(annots),
                &leaf(annots),
            ];
            calls_as_walking(&objs);
        }
    }

    #[test]
    fn a_form_that_the_tree_holds() {
        let with = |form: &str| format!("<< /Type /Catalog /Pages 2 0 R /AcroForm {form} >>");
        let two = node("[3 0 R 4 0 R]");
        // The form is the other page: the field's page is page 0.
        let cat = with("4 0 R");
        let objs = [cat.as_str(), &two, &leaf(""), &leaf("")];
        calls_as_walking(&objs);
        assert!(kept_after(&objs, 0, "text field"));
        assert!(kept_after(&objs, 1, "text field"));
        assert!(kept_after(&objs, 0, "square"));
        // A node, the catalog, a /Kids array, and nothing there.
        let inner = "<< /Type /Pages /Parent 2 0 R /Kids [5 0 R] >>";
        let objs = [cat.as_str(), &two, &leaf(""), inner, &leaf("")];
        calls_as_walking(&objs);
        assert!(!kept_after(&objs, 0, "text field"));
        let cat = with("1 0 R");
        let objs = [cat.as_str(), &two, &leaf(""), &leaf("")];
        calls_as_walking(&objs);
        assert!(kept_after(&objs, 0, "text field"));
        for form in ["5 0 R", "9 0 R"] {
            let cat = with(form);
            let by_ref = "<< /Type /Pages /Kids 5 0 R >>";
            calls_as_walking(&[cat.as_str(), by_ref, &leaf(""), &leaf(""), "[3 0 R 4 0 R]"]);
        }
        // Only the catalog's /AcroForm is written when there is no form.
        let objs = [CATALOG, &two, &leaf(""), &leaf("")];
        assert!(kept_after(&objs, 0, "text field"));
        // The catalog is a page too.
        let objs = [CATALOG, &node("[3 0 R 1 0 R]"), &leaf("")];
        calls_as_walking(&objs);
        assert!(kept_after(&objs, 0, "text field"));
    }

    #[test]
    fn annotation_calls_on_damaged_trees() {
        for kids in [
            "[3 0 R 5 0 R 6 0 R 7 0 R]",
            "[3 0 R 8 0 R 9 0 R]",
            "[3 0 R 4 0 R 3 0 R]",
            "[3 0 R 3 1 R 4 0 R]",
            "[3 0 R 42 4 0 R]",
        ] {
            let objs = [CATALOG, &node(kids), &leaf(""), &leaf("")];
            calls_as_walking(&objs);
            assert!(!kept_after(&objs, 0, "square"), "{kids}");
        }
        // Pages found by scanning.
        let objs = [
            "<< /Type /Catalog >>",
            &node("[3 0 R]"),
            &leaf(""),
            &leaf(""),
        ];
        calls_as_walking(&objs);
        assert!(!kept_after(&objs, 0, "square"));
    }

    /// Where the tree can't be kept, a call walks as often as it always did:
    /// its warnings are repeated as before.
    #[test]
    fn a_tree_that_cant_be_kept_is_walked_as_before() {
        let walked = |objs: &[&str], which: &str| {
            let mut doc = open(objs);
            let which = CALLS.iter().position(|c| *c == which).unwrap();
            let start = walks();
            call(&mut doc, 0, 0, 0, false).unwrap();
            let before = walks() - start;
            call(&mut doc, 0, which, 1, false).unwrap();
            (before, walks() - start - before)
        };
        // A missing kid: two walks to add, one to change.
        let objs = [CATALOG, &node("[3 0 R 40 0 R]"), &leaf("")];
        for (which, n) in [
            ("square", 2),
            ("pop-up", 2),
            ("reply", 2),
            ("uri link", 2),
            ("update", 1),
            ("set text", 1),
            ("delete annotation", 1),
            ("text field", 1),
        ] {
            assert_eq!(walked(&objs, which), (2, n), "{which}");
        }
        // A sound tree, but the pop-up's parent is a page of it.
        let objs = [
            CATALOG,
            &node("[3 0 R 4 0 R]"),
            &leaf("/Annots [4 0 R]"),
            &leaf(SQUARE),
        ];
        let mut doc = open(&objs);
        let start = walks();
        call(&mut doc, 0, 4, 0, false).unwrap();
        assert_eq!(walks() - start, 2);
    }

    /// A page referred to with the wrong generation: keeping the tree adds
    /// no warning to the one walk's.
    #[test]
    fn keeping_the_tree_repeats_no_warning() {
        let objs = [
            CATALOG,
            &node("[3 1 R]"),
            &leaf("/Annots 5 0 R"),
            &format!("<< {SQUARE} >>"),
            "[4 0 R]",
        ];
        // Writing /Annots reads the page once more, as it always has.
        for (which, warnings) in [
            ("update", 1),
            ("set text", 1),
            ("delete annotation", 2),
            ("uri link", 2),
        ] {
            let mut doc = open(&objs);
            let start = walks();
            let which = CALLS.iter().position(|c| *c == which).unwrap();
            call(&mut doc, 0, which, 0, false).unwrap();
            assert_eq!(walks() - start, 1);
            assert_eq!(walks_to_look(&doc), 0);
            let warned: usize = doc.warning_counts().values().sum();
            assert_eq!(warned, warnings, "{:?}", doc.warnings());
        }
    }

    #[test]
    fn a_call_that_fails_midway_leaves_the_right_tree() {
        let objs = many(4, "");
        let objs = strs(&objs);
        for (which, name) in CALLS.iter().enumerate() {
            // Object numbers run out after `room` new ones.
            for room in 0..12 {
                let limits = Limits {
                    max_objects: (objs.len() + 3 + room) as u64,
                    ..Limits::default()
                };
                let mut doc = open_limited(&objs, limits);
                let _ = call(&mut doc, 0, 0, 0, false);
                let _ = call(&mut doc, 0, which, 1, false);
                assert_eq!(walks_to_look(&doc), 0, "{name} room {room}");
                check(&doc);
            }
        }
    }

    #[test]
    fn annotation_calls_among_other_edits() {
        let objs = many(8, "");
        let (mut doc, mut plain) = (open(&strs(&objs)), open(&strs(&objs)));
        let snap = (doc.snapshot(), plain.snapshot());
        let edit = |doc: &mut Document, i: usize| match i % 5 {
            0 => draw(doc, 1, i, None).unwrap(),
            1 => doc.rotate_pages(&[0], 90).unwrap(),
            // In a new tree for both, which takes a new object for its root.
            2 if doc.pages().unwrap().len() > 3 => {
                doc.trailer_mut();
                doc.delete_pages(&[2]).unwrap();
            }
            3 => {
                let order: Vec<usize> = (0..doc.pages().unwrap().len()).rev().collect();
                doc.reorder_pages(&order).unwrap();
            }
            _ => {}
        };
        for i in 0..6 * CALLS.len() {
            let which = i % CALLS.len();
            let page = i % 2;
            let got = call(&mut doc, page, which, i, false);
            assert_eq!(got, call(&mut plain, page, which, i, true), "call {i}");
            check(&doc);
            edit(&mut doc, i);
            check(&doc);
            plain.trailer_mut();
            edit(&mut plain, i);
            if i == 40 {
                doc.restore(snap.0.clone());
                plain.restore(snap.1.clone());
                check(&doc);
            }
        }
        assert!(save(&doc) == save(&plain));
    }

    #[test]
    fn page_edits_walk_the_tree_once() {
        type Edit = fn(&mut Document, usize) -> crate::error::Result<()>;
        let edits: [Edit; 7] = [
            |d, p| d.rotate_pages(&[p], 90),
            |d, p| d.set_page_box(&[p], PageBox::Crop, Some(Rect::new(5.0, 5.0, 80.0, 70.0))),
            |d, p| d.set_page_box(&[p], PageBox::Crop, None),
            |d, p| d.set_page_box(&[p], PageBox::Media, Some(Rect::new(0.0, 0.0, 99.0, 90.0))),
            |d, p| d.resize_pages(&[p], Resize::Scale(0.5)),
            |d, p| d.redact(p, &[Rect::new(1.0, 1.0, 9.0, 9.0)]).map(drop),
            |d, p| {
                let shape = AnnotKind::Square([1.0, 1.0, 9.0, 9.0]);
                d.add_annotation(p, &Annotation::new(shape)).map(drop)
            },
        ];
        for kids in ["[5 0 R 6 0 R]", "8 0 R"] {
            // Every edit after every other, on each page.
            for first in 0..edits.len() {
                let mut doc = nested(kids);
                let start = walks();
                for e in edits.iter().cycle().skip(first).take(edits.len()) {
                    for page in 0..3 {
                        e(&mut doc, page).unwrap();
                    }
                }
                assert_eq!(walks() - start, 1, "{kids} from {first}");
                check(&doc);
                let mut doc = nested(kids);
                for (n, e) in edits.iter().cycle().skip(first).take(14).enumerate() {
                    e(&mut doc, n % 3).unwrap();
                    check(&doc);
                }
            }
        }
        // More pages at once than are kept track of, and as many.
        for n in [MAX_CHANGED, MAX_CHANGED + 1] {
            let mut doc = open(&strs(&many(20, "")));
            doc.rotate_pages(&(0..n).collect::<Vec<_>>(), 90).unwrap();
            assert_eq!(walks_to_look(&doc), usize::from(n > MAX_CHANGED));
            check(&doc);
        }
    }

    /// Any object written over any other, with trees of all shapes.
    #[test]
    fn any_write_leaves_the_tree_a_walk_gives() {
        let mut x = 0x9e37_79b9_u32;
        let mut below = |n: u32| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x % n
        };
        let mut kept = 0;
        for round in 0..3000 {
            let mut doc = open(&[
                "<< /Type /Catalog /Pages 2 0 R >>",
                "<< /Type /Pages /Kids [3 0 R 4 0 R] /MediaBox [0 0 300 200] /Rotate 90 >>",
                "<< /Type /Pages /Kids 7 0 R /CropBox [0 0 50 50] >>",
                "<< /Type /Page /Parent 2 0 R /Rotate 180 >>",
                "<< /Type /Page /Parent 3 0 R /CropBox [1 1 9 9] >>",
                "<< /Type /Page /Parent 3 0 R >>",
                "[5 0 R 6 0 R]",
                "<< /Other 1 >>",
            ]);
            for _ in 0..12 {
                let held = (below(8) == 0).then(|| doc.page_tree().ok());
                let mut refs = |n| {
                    let kid = |_| Object::Ref(ObjId::new(3 + below(8), 0));
                    Object::Array((0..n).map(kid).collect())
                };
                let kids = refs(round % 3);
                let mut d = Dict::new();
                for key in ["Rotate", "CropBox", "Resources", "MediaBox"] {
                    if below(3) == 0 {
                        d.insert(Name::from(key), Object::Integer(i64::from(below(4)) * 90));
                    }
                }
                let obj = match below(9) {
                    0 => Object::Null,
                    1 => kids,
                    k => {
                        match below(12) {
                            0 => d.insert(Name::from("Kids"), kids),
                            1 => d.insert(Name::from("Kids"), Object::Ref(ObjId::new(7, 0))),
                            _ => None,
                        };
                        match k {
                            2 => {}
                            3 => {
                                d.insert(Name::from("Type"), Object::Name(Name::from("Pages")));
                            }
                            _ => {
                                d.insert(Name::from("Type"), Object::Name(Name::from("Page")));
                            }
                        }
                        Object::Dict(d)
                    }
                };
                let num = 1 + below(11);
                match (below(6), num) {
                    (0, _) => {
                        doc.add(obj).unwrap();
                    }
                    (_, 1) => {
                        let mut cat = doc.catalog().unwrap().clone();
                        let to = if below(3) == 0 { 3 } else { 2 };
                        cat.insert(Name::from("Pages"), Object::Ref(ObjId::new(to, 0)));
                        cat.insert(Name::from("Lang"), Object::Integer(i64::from(below(9))));
                        doc.set(ObjId::new(1, 0), Object::Dict(cat));
                    }
                    _ => doc.set(ObjId::new(num, 0), obj),
                }
                drop(held);
                // Now and then, several writes between two looks.
                if below(3) != 0 {
                    kept += usize::from(walks_to_look(&doc) == 0);
                    check(&doc);
                }
            }
        }
        assert!(kept > 3000, "{kept}");
    }

    /// The tree in the file is as `build` makes one: each node's `/Count`
    /// and `/Parent`, no empty node, nothing inherited.
    fn check_built(doc: &Document) {
        let tree = doc.walk_page_tree().unwrap();
        assert!(tree.sound);
        for (id, kids) in &tree.branches {
            let node = doc.get(*id).unwrap().as_dict().unwrap();
            let mut below = 0;
            assert!(!kids.is_empty() && kids.len() <= MAX_KIDS);
            for kid in kids {
                let k = doc.get(*kid).unwrap().as_dict().unwrap();
                assert_eq!(k.get(b"Parent"), Some(&Object::Ref(*id)));
                below += match k.get(b"Count") {
                    Some(Object::Integer(n)) => *n,
                    _ => 1,
                };
            }
            assert_eq!(node.get(b"Count"), Some(&Object::Integer(below)));
            assert!(INHERITABLE.iter().all(|k| node.get(k).is_none()));
        }
    }

    /// Every page by a name of its own (`/Mark`), with where each of its
    /// links, the outline, the names and the open action lead.
    fn picture(doc: &Document) -> Vec<String> {
        let mark = |i: usize| doc.pages().unwrap()[i].dict.get(b"Mark").cloned();
        let to = |t: &OutlineTarget| match t {
            OutlineTarget::Page { page, .. } => format!("{:?}", mark(*page)),
            other => format!("{other:?}"),
        };
        let mut out = Vec::new();
        for (i, page) in doc.pages().unwrap().iter().enumerate() {
            let mut dict = page.dict.clone();
            for k in [b"Parent".as_slice(), b"Annots", b"Contents", b"Resources"] {
                dict.remove(k);
            }
            let links = doc.links(i).unwrap();
            let links: Vec<_> = links.iter().map(|l| to(&l.target)).collect();
            out.push(format!("{dict:?} {links:?}"));
        }
        for item in doc.outline().unwrap() {
            out.push(to(&item.target));
        }
        for name in ["one", "two"] {
            let at = doc.named_destination(name.as_bytes());
            out.push(format!("{:?}", at.map(|(p, _)| mark(p))));
        }
        let open = doc.catalog().unwrap().get(b"OpenAction").cloned();
        out.push(match open {
            Some(Object::Array(a)) => match a[0] {
                Object::Integer(n) => format!("{:?}", mark(n as usize)),
                Object::Ref(r) => {
                    let at = doc.pages().unwrap().iter().position(|p| p.id == r);
                    format!("{:?}", at.map(mark))
                }
                _ => "?".into(),
            },
            o => format!("{o:?}"),
        });
        out
    }

    /// Pages coming and going in place, among other edits and destinations
    /// that name pages by number, give what a new tree each time gives.
    #[test]
    fn pages_come_and_go_in_place_as_in_a_new_tree() {
        let mut x = 0x2545_f491_u32;
        let mut below = move |n: usize| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as usize % n
        };
        let dest = |n: usize| {
            Object::Array(vec![
                Object::Integer(n as i64),
                Object::Name(Name::from("Fit")),
            ])
        };
        let dict = |entries: Vec<(&str, Object)>| {
            let mut d = Dict::new();
            for (k, v) in entries {
                d.insert(Name::from(k), v);
            }
            Object::Dict(d)
        };
        let link = |n: usize| {
            dict(vec![
                ("Subtype", Object::Name(Name::from("Link"))),
                ("Rect", Object::Array(vec![Object::Integer(1); 4])),
                ("Dest", dest(n)),
            ])
        };
        let mut in_place = 0;
        for round in 0..60 {
            let start = [3, 40, 90][round % 3];
            let mut objs = many(start, "");
            objs[0] = "<< /Type /Catalog /Pages 2 0 R /OpenAction [1 /Fit] /Dests 900 0 R \
                       /Outlines 901 0 R >>"
                .into();
            let make = || {
                let mut doc = open(&strs(&objs));
                for i in 0..start {
                    let id = doc.pages().unwrap()[i].id;
                    let mut d = doc.get(id).unwrap().as_dict().unwrap().clone();
                    d.insert(Name::from("Mark"), Object::Integer(i as i64));
                    // Two pages have a link by number, one past the end.
                    if i % 2 == 0 && i < 3 {
                        let own = link([1, start + 2][i / 2]);
                        let own = Object::Ref(doc.add(own).unwrap());
                        d.insert(Name::from("Annots"), Object::Array(vec![own]));
                    }
                    doc.set(id, Object::Dict(d));
                }
                let title = Object::Name(Name::from("t"));
                let r = |n| Object::Ref(ObjId::new(n, 0));
                doc.set(
                    ObjId::new(900, 0),
                    dict(vec![("one", dest(2)), ("two", dest(0))]),
                );
                doc.set(ObjId::new(901, 0), dict(vec![("First", r(902))]));
                doc.set(
                    ObjId::new(902, 0),
                    dict(vec![("Title", title), ("Dest", dest(1))]),
                );
                // Links on no page yet, some past the last page.
                for n in 0..40 {
                    doc.set(ObjId::new(910 + n, 0), link(n as usize % (start + 9)));
                }
                doc
            };
            let (mut doc, mut plain) = (make(), make());
            for step in 0..40 {
                let count = doc.page_tree().unwrap().pages.len();
                let (what, p, q, many) = (below(12), below(count), below(count), below(4) == 0);
                let after = below(count + 1);
                let some: Vec<usize> = if many {
                    (0..count.min(12)).filter(|i| i % 3 != 1).collect()
                } else {
                    vec![p]
                };
                let source = make();
                for (forget, d) in [(false, &mut doc), (true, &mut plain)] {
                    if forget {
                        d.trailer_mut();
                    }
                    let id = d.pages().unwrap()[p].id;
                    let before = walks();
                    match what {
                        0..=2 => d
                            .insert_blank_page(after, Some((50.0 + step as f64, 60.0)))
                            .unwrap(),
                        3..=4 if count > some.len() => d.delete_pages(&some).unwrap(),
                        5 => d.insert_pages_from(after, &source, &[0, 2]).unwrap(),
                        6 => d.copy_pages(after, &some).unwrap(),
                        7 => {
                            let mut order: Vec<usize> = (0..count).collect();
                            order.swap(p, q);
                            d.reorder_pages(&order).unwrap();
                        }
                        8 => d.rotate_pages(&some, 90).unwrap(),
                        // A link by number: a new one, or one there before.
                        9 => {
                            let link = match step % 2 {
                                0 => d.add(link(q)).unwrap(),
                                _ => ObjId::new(910 + step as u32, 0),
                            };
                            let mut own = d.get(id).unwrap().as_dict().unwrap().clone();
                            own.insert(
                                Name::from("Annots"),
                                Object::Array(vec![Object::Ref(link)]),
                            );
                            d.set(id, Object::Dict(own));
                        }
                        10 if step % 2 == 0 => {
                            let names = dict(vec![("one", dest(q)), ("two", dest(p))]);
                            d.set(ObjId::new(900, 0), names);
                        }
                        10 => {
                            let mut cat = d.catalog().unwrap().clone();
                            cat.insert(Name::from("OpenAction"), dest(q));
                            d.set(ObjId::new(1, 0), Object::Dict(cat));
                        }
                        _ => {
                            let title = Object::Name(Name::from("t"));
                            let item = dict(vec![("Title", title), ("Dest", dest(q))]);
                            d.set(ObjId::new(902, 0), item);
                        }
                    }
                    if !forget && what < 5 {
                        in_place += usize::from(walks() == before);
                    }
                }
                check(&doc);
                assert_eq!(
                    picture(&doc),
                    picture(&plain),
                    "round {round} step {step}: {what}"
                );
                if what < 8 && doc.page_tree().unwrap().pages.len() != count {
                    check_built(&doc);
                }
            }
        }
        assert!(in_place > 400, "{in_place}");
    }

    #[test]
    fn a_node_that_grows_too_large_has_the_tree_built_again() {
        let mut doc = open(&strs(&many(4, "")));
        let start = walks();
        for i in 0..600 {
            doc.insert_blank_page(1 + i, None).unwrap();
        }
        assert!(walks() - start <= 5, "{}", walks() - start);
        check(&doc);
        check_built(&doc);
        // Down to one page: nodes that empty go, the root stays.
        let start = walks();
        for i in (1..604).rev() {
            doc.delete_pages(&[i / 2]).unwrap();
        }
        assert_eq!(walks(), start);
        check(&doc);
        check_built(&doc);
        assert_eq!(doc.pages().unwrap().len(), 1);
        assert!(doc.delete_pages(&[0]).is_err());
    }

    /// A destination that wasn't there when all were pinned, and then is.
    #[test]
    fn a_new_object_can_be_a_missing_destination() {
        for n in 5..14 {
            let item = format!("<< /Title (t) /Dest {n} 0 R >>");
            let objs = [
                "<< /Type /Catalog /Pages 2 0 R /Outlines << /First 4 0 R >> >>",
                "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
                "<< /Type /Page /Parent 2 0 R >>",
                item.as_str(),
            ];
            let run = |plain: bool| {
                let mut doc = open(&objs);
                doc.insert_blank_page(1, None).unwrap();
                doc.insert_blank_page(1, None).unwrap();
                let fit = Object::Name(Name::from("Fit"));
                doc.add(Object::Array(vec![Object::Integer(1), fit]))
                    .unwrap();
                for _ in 0..2 {
                    if plain {
                        doc.trailer_mut();
                    }
                    doc.insert_blank_page(0, None).unwrap();
                }
                format!("{:?}", doc.outline().unwrap()[0].target)
            };
            assert_eq!(run(false), run(true), "{n}");
        }
    }
}
