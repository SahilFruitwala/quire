//! Organize pages in place (D42, D56, D119): rotate, delete, reorder,
//! insert blank pages, and copy pages in from another document or within
//! this one.
//!
//! All are ordinary edits of the open document, like filling or
//! annotating: they go through the overlay, so later edits, a full save or
//! an incremental signature all see them.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::document::Document;
use crate::error::{Error, ErrorKind, Result, Warning, WarningCode};
use crate::object::{Dict, Name, ObjId, Object};
use crate::pagetree::{INHERITABLE, Page, PageTree};

fn invalid(msg: impl Into<String>) -> Error {
    Error::new(ErrorKind::InvalidArgument, msg.into())
}

/// The pages at 0-based `indices`, each once, in document order.
pub(crate) fn selected(doc: &Document, indices: &[usize]) -> Result<Vec<Page>> {
    let tree = doc.page_tree()?;
    let count = tree.pages.len();
    let mut set = BTreeSet::new();
    for &i in indices {
        if i >= count {
            return Err(invalid(format!(
                "page index {i} out of range (document has {count})"
            )));
        }
        set.insert(i);
    }
    if set.is_empty() {
        return Err(invalid("empty page selection"));
    }
    Ok(set
        .into_iter()
        .filter_map(|i| tree.pages.get(i).cloned())
        .collect())
}

/// The page's own dictionary, or for a page whose object is missing (a
/// blank stand-in, see the page-tree walk) the stand-in dictionary.
pub(crate) fn own_dict(doc: &Document, page: &Page) -> Dict {
    match doc.get(page.id) {
        Ok(Object::Dict(d)) => d.clone(),
        _ => page.dict.clone(),
    }
}

/// Give `pages` a new balanced page tree in the given order and point the
/// catalog at it. Inherited attributes are copied onto each page, since
/// the old intermediate nodes become unreachable and drop out of the save.
pub(crate) fn rebuild_tree(doc: &mut Document, pages: &[Page]) -> Result<()> {
    let leaves: Vec<(ObjId, Dict)> = pages
        .iter()
        .map(|p| {
            let mut d = own_dict(doc, p);
            for key in INHERITABLE {
                if d.get(key).is_none()
                    && let Some(v) = p.dict.get(key)
                {
                    d.insert(Name::new(key), v.clone());
                }
            }
            (p.id, d)
        })
        .collect();
    let root = doc.add(Object::Null)?;
    crate::merge::build_tree_at(doc, root, leaves)?;
    // Point the catalog at the new tree.
    match doc.trailer().get(b"Root") {
        Some(Object::Ref(cat_id)) => {
            let cat_id = *cat_id;
            let mut cat = doc.catalog()?.clone();
            cat.insert(Name::from("Pages"), Object::Ref(root));
            doc.set(cat_id, Object::Dict(cat));
        }
        _ => {
            let mut cat = doc.catalog()?.clone();
            cat.insert(Name::from("Pages"), Object::Ref(root));
            doc.trailer_mut()
                .insert(Name::from("Root"), Object::Dict(cat));
        }
    }
    Ok(())
}

/// Most outline items and name-tree nodes visited when pinning
/// destinations (loops are cut by a visited set as well).
const MAX_DEST_HOLDERS: usize = 1_000_000;

/// Destinations being pinned to `pages`.
struct Edits<'a> {
    pages: &'a [Page],
    /// Object id → new value.
    new: BTreeMap<ObjId, Object>,
    /// The smallest page number found that is past the last page: it names
    /// a page once there are more.
    beyond: usize,
}

/// Rewrite destinations that name a page by number (`[3 /XYZ …]`) into
/// ones naming the page object (`[12 0 R /XYZ …]`), so they keep pointing
/// at the same page when pages move (D56). ISO 32000-1 §12.3.2.2 allows a
/// page number only for remote GoTo, but some writers (wkhtmltopdf) use
/// it for local destinations and viewers read it as a page index. Covers
/// outline items, link annotations, GoTo actions, `/OpenAction` and named
/// destinations (catalog `/Dests` and the `/Names /Dests` tree). Returns
/// up to how many pages that holds: a number past the last page names one
/// once there are more.
fn pin_page_numbers(doc: &mut Document, pages: &[Page]) -> Result<usize> {
    let mut edits = Edits {
        pages,
        new: BTreeMap::new(),
        beyond: usize::MAX,
    };
    // Nothing else can name a page by number since the last time (D255).
    if let Some((some, beyond)) = doc.unpinned_pages() {
        edits.beyond = beyond;
        let some = pages.iter().filter(|p| some.contains(&p.id));
        pin_links(doc, some, &mut edits);
        let beyond = edits.beyond;
        for (id, obj) in edits.new {
            doc.set(id, obj);
        }
        return Ok(beyond);
    }
    let cat_id = match doc.trailer().get(b"Root") {
        Some(Object::Ref(id)) => Some(*id),
        _ => None,
    };
    let mut cat = doc.catalog()?.clone();
    let mut cat_changed = false;

    // /OpenAction: a destination array or an action.
    if let Some(v) = cat.get(b"OpenAction").cloned() {
        let new = match doc.resolve(&v).ok() {
            Some(Object::Array(_)) => pin_dest(doc, &mut edits, &v),
            Some(Object::Dict(_)) => pin_action(doc, &mut edits, &v),
            _ => None,
        };
        if let Some(new) = new {
            cat.insert(Name::from("OpenAction"), new);
            cat_changed = true;
        }
    }
    // Catalog /Dests (PDF 1.1).
    if let Some(v) = cat.get(b"Dests").cloned() {
        let holder = match &v {
            Object::Ref(id) => Some(*id),
            _ => None,
        };
        if let Some(d) = doc.resolve(&v).ok().and_then(Object::as_dict).cloned() {
            let mut d2 = d.clone();
            let mut changed = false;
            for (k, val) in d.iter() {
                if let Some(new) = pin_dest(doc, &mut edits, val) {
                    d2.insert(k.clone(), new);
                    changed = true;
                }
            }
            if changed {
                match holder {
                    Some(id) => {
                        edits.new.insert(id, Object::Dict(d2));
                    }
                    None => {
                        cat.insert(Name::from("Dests"), Object::Dict(d2));
                        cat_changed = true;
                    }
                }
            }
        }
    }
    // /Names /Dests name tree (PDF 1.2). Nodes are normally indirect; a
    // direct root is left alone unless its own /Names change.
    let tree_root = doc
        .get_key(&cat, b"Names")
        .ok()
        .and_then(Object::as_dict)
        .and_then(|n| n.get(b"Dests"))
        .cloned();
    if let Some(root) = tree_root {
        let mut stack = vec![root];
        let mut seen = BTreeSet::new();
        let mut visited = 0usize;
        while let Some(node) = stack.pop() {
            visited = visited.saturating_add(1);
            if visited > MAX_DEST_HOLDERS {
                break;
            }
            let Object::Ref(id) = node else { continue };
            if !seen.insert(id) {
                continue;
            }
            let Some(d) = doc.get(id).ok().and_then(Object::as_dict).cloned() else {
                continue;
            };
            if let Some(Object::Array(kids)) = d.get(b"Kids") {
                stack.extend(kids.iter().rev().cloned());
            }
            if let Some(Object::Array(pairs)) = d.get(b"Names") {
                let mut pairs2 = pairs.clone();
                let mut changed = false;
                for (i, v) in pairs.iter().enumerate() {
                    if i % 2 == 1
                        && let Some(new) = pin_dest(doc, &mut edits, v)
                        && let Some(slot) = pairs2.get_mut(i)
                    {
                        *slot = new;
                        changed = true;
                    }
                }
                if changed {
                    let mut d2 = d.clone();
                    d2.insert(Name::from("Names"), Object::Array(pairs2));
                    edits.new.insert(id, Object::Dict(d2));
                }
            }
        }
    }
    // Outline items.
    if let Some(Object::Ref(root)) = doc
        .get_key(&cat, b"Outlines")
        .ok()
        .and_then(Object::as_dict)
        .and_then(|o| o.get(b"First"))
        .cloned()
    {
        let mut stack = vec![root];
        let mut seen = BTreeSet::new();
        while let Some(id) = stack.pop() {
            if seen.len() >= MAX_DEST_HOLDERS || !seen.insert(id) {
                continue;
            }
            let Some(d) = doc.get(id).ok().and_then(Object::as_dict).cloned() else {
                continue;
            };
            for key in [b"Next".as_slice(), b"First"] {
                if let Some(Object::Ref(k)) = d.get(key) {
                    stack.push(*k);
                }
            }
            if let Some(new) = pin_holder(doc, &mut edits, &d) {
                edits.new.insert(id, Object::Dict(new));
            }
        }
    }
    pin_links(doc, pages.iter(), &mut edits);

    let beyond = edits.beyond;
    for (id, obj) in edits.new {
        doc.set(id, obj);
    }
    if cat_changed {
        match cat_id {
            Some(id) => doc.set(id, Object::Dict(cat)),
            None => {
                doc.trailer_mut()
                    .insert(Name::from("Root"), Object::Dict(cat));
            }
        }
    }
    Ok(beyond)
}

/// Pin the link annotations of the pages `some`.
fn pin_links<'a>(doc: &Document, some: impl Iterator<Item = &'a Page>, edits: &mut Edits<'_>) {
    for page in some {
        let annots = match page.dict.get(b"Annots").map(|a| doc.resolve(a)) {
            Some(Ok(Object::Array(a))) => a.clone(),
            _ => continue,
        };
        for a in annots.iter() {
            let Object::Ref(aid) = a else { continue };
            let Some(d) = doc.get(*aid).ok().and_then(Object::as_dict).cloned() else {
                continue;
            };
            if d.get(b"Subtype").and_then(Object::as_name) != Some(b"Link") {
                continue;
            }
            if let Some(new) = pin_holder(doc, edits, &d) {
                edits.new.insert(*aid, Object::Dict(new));
            }
        }
    }
}

/// A destination value (`[n …]`, a reference to one, or a destination
/// dictionary with `/D`) pinned to its page object. Returns the new value
/// when the holder must change; an indirect array or dictionary is
/// rewritten through `edits` instead and `None` is returned.
fn pin_dest(doc: &Document, edits: &mut Edits<'_>, v: &Object) -> Option<Object> {
    match v {
        Object::Ref(id) => {
            let obj = doc.get(*id).ok()?;
            if let Some(new) = pin_inline(doc, edits, obj) {
                edits.new.insert(*id, new);
            }
            None
        }
        other => pin_inline(doc, edits, other),
    }
}

fn pin_inline(doc: &Document, edits: &mut Edits<'_>, o: &Object) -> Option<Object> {
    match o {
        Object::Array(a) => {
            let Some(Object::Integer(k)) = a.first() else {
                return None;
            };
            let k = usize::try_from(*k).ok()?;
            let Some(page) = edits.pages.get(k).map(|p| p.id) else {
                edits.beyond = edits.beyond.min(k);
                return None;
            };
            let mut a2 = a.clone();
            if let Some(first) = a2.get_mut(0) {
                *first = Object::Ref(page);
            }
            Some(Object::Array(a2))
        }
        Object::Dict(d) => {
            let new = pin_dest(doc, edits, d.get(b"D")?)?;
            let mut d2 = d.clone();
            d2.insert(Name::from("D"), new);
            Some(Object::Dict(d2))
        }
        _ => None,
    }
}

/// A GoTo action (direct or indirect) with its `/D` pinned.
fn pin_action(doc: &Document, edits: &mut Edits<'_>, v: &Object) -> Option<Object> {
    let (holder, action) = match v {
        Object::Ref(id) => (Some(*id), doc.get(*id).ok()?.as_dict()?),
        Object::Dict(d) => (None, d),
        _ => return None,
    };
    if action.get(b"S").and_then(Object::as_name) != Some(b"GoTo") {
        return None;
    }
    let new = pin_dest(doc, edits, action.get(b"D")?)?;
    let mut a2 = action.clone();
    a2.insert(Name::from("D"), new);
    match holder {
        Some(id) => {
            edits.new.insert(id, Object::Dict(a2));
            None
        }
        None => Some(Object::Dict(a2)),
    }
}

/// An outline item or link annotation with its `/Dest` or GoTo `/A`
/// pinned, when the dictionary itself must change.
fn pin_holder(doc: &Document, edits: &mut Edits<'_>, d: &Dict) -> Option<Dict> {
    let (key, new) = if let Some(dest) = d.get(b"Dest") {
        (b"Dest".as_slice(), pin_dest(doc, edits, dest)?)
    } else {
        (b"A".as_slice(), pin_action(doc, edits, d.get(b"A")?)?)
    };
    let mut d2 = d.clone();
    d2.insert(Name::new(key), new);
    Some(d2)
}

impl Document {
    /// Rotate the pages at 0-based `pages` clockwise by `degrees`, a
    /// multiple of 90 (negative turns counter-clockwise). The turn adds to
    /// each page's current, possibly inherited, `/Rotate`; the result is
    /// written on the page itself. A page listed twice turns once.
    pub fn rotate_pages(&mut self, pages: &[usize], degrees: i64) -> Result<()> {
        if degrees % 90 != 0 {
            return Err(invalid("rotation must be a multiple of 90 degrees"));
        }
        for page in selected(self, pages)? {
            // Off-grid values (invalid per ISO 32000-1 §7.7.3.3) are read
            // as the multiple of 90 below them, as viewers commonly do.
            let current = match page.dict.get(b"Rotate") {
                Some(Object::Integer(r)) => *r,
                Some(Object::Real(r)) if r.is_finite() => r.rem_euclid(360.0).floor() as i64,
                _ => 0,
            }
            .rem_euclid(360);
            let current = current.saturating_sub(current.rem_euclid(90));
            let mut dict = own_dict(self, &page);
            dict.insert(
                Name::from("Rotate"),
                Object::Integer(current.saturating_add(degrees).rem_euclid(360)),
            );
            self.set(page.id, Object::Dict(dict));
        }
        Ok(())
    }

    /// Delete the pages at 0-based `pages`; at least one page must remain.
    ///
    /// The kept pages get a new balanced page tree (inherited attributes
    /// are copied onto each page, since the old intermediate nodes go
    /// away), and each deleted page object becomes null. References to a
    /// deleted page from elsewhere (outline entries, links, named
    /// destinations, structure elements) therefore resolve to null, which
    /// viewers treat as a destination that goes nowhere. Content shared
    /// only by deleted pages drops out of the next save.
    pub fn delete_pages(&mut self, pages: &[usize]) -> Result<()> {
        let mut gone: BTreeSet<ObjId> = BTreeSet::new();
        gone.extend(selected(self, pages)?.iter().map(|p| p.id));
        let tree = self.page_tree()?;
        if tree.pages.iter().all(|p| gone.contains(&p.id)) {
            return Err(invalid("cannot delete every page"));
        }
        let pinned = pin_page_numbers(self, &tree.pages)?;
        let left = self.delete_kept(tree, &gone, pinned).err();
        let rebuilt = left.is_some();
        if let Some(tree) = left {
            let kept = tree.pages.iter().filter(|p| !gone.contains(&p.id));
            let kept: Vec<Page> = kept.cloned().collect();
            drop(tree);
            rebuild_tree(self, &kept)?;
        }
        for id in &gone {
            self.set(*id, Object::Null);
        }
        if rebuilt {
            self.keep_built(&[], pinned)
        } else {
            Ok(())
        }
    }

    /// Put the pages in a new order: `order` lists every 0-based page
    /// index exactly once, the new first page first. Page objects keep
    /// their ids, so outline entries, links, named destinations and form
    /// widgets still point at the same pages. The pages get a new balanced
    /// page tree, as for [`Document::delete_pages`]. The current order is
    /// a no-op.
    pub fn reorder_pages(&mut self, order: &[usize]) -> Result<()> {
        let tree = self.page_tree()?;
        let count = tree.pages.len();
        if order.len() != count {
            return Err(invalid(format!(
                "order lists {} pages; the document has {count} (each page exactly once; \
                 use delete_pages to remove pages)",
                order.len()
            )));
        }
        let mut seen = vec![false; count];
        let mut pages = Vec::with_capacity(count);
        for &i in order {
            let (Some(slot), Some(page)) = (seen.get_mut(i), tree.pages.get(i)) else {
                return Err(invalid(format!(
                    "page index {i} out of range (document has {count})"
                )));
            };
            if std::mem::replace(slot, true) {
                return Err(invalid(format!("page index {i} listed twice")));
            }
            pages.push(page.clone());
        }
        if order.iter().enumerate().all(|(k, &i)| k == i) {
            return Ok(());
        }
        let pinned = pin_page_numbers(self, &tree.pages)?;
        drop(tree);
        rebuild_tree(self, &pages)?;
        self.keep_built(&[], pinned)
    }
}

/// Largest page side in points: ISO 32000-1 Annex C's 14,400 units.
const MAX_SIDE: f64 = 14_400.0;
/// Smallest page side in points (Annex C: 3 units).
const MIN_SIDE: f64 = 3.0;

/// `at` as an insertion index (0..=count) into `pages`.
fn insertion(at: usize, count: usize) -> Result<usize> {
    if at > count {
        return Err(out_of_range("insertion index", at, count));
    }
    Ok(at)
}

/// "`what` `i` out of range (document has `count`)": one formatting site
/// for the insert and copy errors (WASM size, D119).
#[inline(never)]
fn out_of_range(what: &str, i: usize, count: usize) -> Error {
    invalid(format!("{what} {i} out of range (document has {count})"))
}

/// The pages at 0-based `indices`, in that order (repeats allowed).
#[inline(never)]
fn pick<'p>(pages: &'p [Page], indices: &[usize]) -> Result<Vec<&'p Page>> {
    if indices.is_empty() {
        return Err(invalid("empty page selection"));
    }
    indices
        .iter()
        .map(|&i| {
            pages
                .get(i)
                .ok_or_else(|| out_of_range("page index", i, pages.len()))
        })
        .collect()
}

/// Warn that `n` items weren't copied, for `why`.
#[inline(never)]
fn not_copied(doc: &Document, code: WarningCode, n: usize, why: &str) -> Result<()> {
    if n == 0 {
        return Ok(());
    }
    doc.warn(Warning::about(code, None, format!("{n} {why}")))
}

/// Put `new` (pages already written to the document) into `before`, the
/// page list taken before they were added, at `at`, and rebuild the tree,
/// pinning destinations that name a page by number first (D56). The list
/// must be taken first: a document whose pages were found by scanning
/// would find the new pages too (D119).
fn insert_into_tree(
    doc: &mut Document,
    at: usize,
    before: Arc<PageTree>,
    new: Vec<Page>,
) -> Result<()> {
    let pinned = pin_page_numbers(doc, &before.pages)?;
    let Err(before) = doc.insert_kept(before, at, &new, pinned) else {
        return Ok(());
    };
    let ids: Vec<ObjId> = new.iter().map(|p| p.id).collect();
    let mut pages = before.pages.clone();
    drop(before);
    let tail = pages.split_off(at.min(pages.len()));
    pages.extend(new);
    pages.extend(tail);
    rebuild_tree(doc, &pages)?;
    doc.keep_built(&ids, pinned)
}

/// Remove keys that tie an object to its source's structure tree (D34):
/// they would point into this document's parent tree at someone else's
/// entries. Returns whether any were there.
fn strip_struct_keys(o: &mut Object) -> bool {
    let d = match o {
        Object::Dict(d) => d,
        Object::Stream(s) => &mut s.dict,
        _ => return false,
    };
    let a = d.remove(b"StructParent").is_some();
    let b = d.remove(b"StructParents").is_some();
    a || b
}

impl Document {
    /// Insert a blank page so that it becomes page `at` (0-based, `0..=count`;
    /// `count` appends). `size` is width and height in points; `None` uses
    /// the displayed size of the page now at `at` (the last page when
    /// appending), or US Letter in a document without pages.
    pub fn insert_blank_page(&mut self, at: usize, size: Option<(f64, f64)>) -> Result<()> {
        let before = self.page_tree()?;
        let count = before.pages.len();
        let at = insertion(at, count)?;
        let (w, h) = match size {
            Some(s) => s,
            None if count == 0 => (612.0, 792.0),
            None => {
                let i = self.page_info(at.min(count.saturating_sub(1)))?;
                (i.width, i.height)
            }
        };
        for v in [w, h] {
            if !v.is_finite() || !(MIN_SIDE..=MAX_SIDE).contains(&v) {
                return Err(invalid(format!(
                    "page sides must be {MIN_SIDE}–{MAX_SIDE} points, not {v}"
                )));
            }
        }
        let mut d = Dict::new();
        d.insert(Name::from("Type"), Object::Name(Name::from("Page")));
        d.insert(
            Name::from("MediaBox"),
            Object::Array(vec![
                Object::Integer(0),
                Object::Integer(0),
                Object::Real(w),
                Object::Real(h),
            ]),
        );
        d.insert(Name::from("Resources"), Object::Dict(Dict::new()));
        let id = self.add(Object::Dict(d.clone()))?;
        insert_into_tree(self, at, before, vec![Page { id, dict: d }])
    }

    /// Copy the pages at 0-based `pages` of `src`, in the order given
    /// (repeats allowed), into this document so that the first becomes page
    /// `at` (`0..=count`). Everything a page reaches (content, fonts,
    /// images, annotations) is copied once per call and shared by the
    /// copies; each copy gets its own annotations.
    ///
    /// Only pages are copied: the source's outline, named destinations,
    /// attachments and structure tree stay behind. Links to pages that
    /// aren't copied are dropped, as are form widgets (their fields would
    /// need merging into this document's form), each with a warning.
    /// Optional content the pages use is added to this document's.
    pub fn insert_pages_from(&mut self, at: usize, src: &Document, pages: &[usize]) -> Result<()> {
        let before = self.page_tree()?;
        let count = before.pages.len();
        let at = insertion(at, count)?;
        let tree = src.page_tree()?;
        let selected = pick(&tree.pages, pages)?;
        let mut copier = crate::merge::Copier::new(src, &tree.nodes);
        copier.names = crate::merge::nav::named_dests(src);
        // New ids first, so links between copied pages are remapped.
        let mut ids = Vec::with_capacity(selected.len());
        for page in &selected {
            let id = self.add(Object::Null)?;
            copier.page_map.entry(page.id).or_insert(id);
            ids.push(id);
        }
        let mut new = Vec::with_capacity(selected.len());
        let mut copied = Vec::new();
        let mut seen = BTreeSet::new();
        for (page, id) in selected.iter().zip(ids) {
            // Annotations belong to one page (/P): a repeated page's copy
            // gets its own.
            if !seen.insert(page.id) {
                copied.extend(copier.forget_markup());
            }
            let mut dict = copier.page_dict(page, self)?;
            copier.drain(self)?;
            dict.remove(b"StructParents");
            // /P names the page's first copy; point each at its own.
            crate::merge::set_owner(self, &dict, id);
            self.set(id, Object::Dict(dict.clone()));
            new.push(Page { id, dict });
        }
        copied.extend(copier.map.values().copied());
        // Optional content: groups the pages use must be listed in the
        // catalog's /OCProperties, or viewers may ignore them.
        let uses_oc = copied.iter().any(|id| {
            matches!(self.get(*id), Ok(Object::Dict(d))
                if d.get(b"Type").and_then(Object::as_name) == Some(b"OCG"))
        });
        let src_oc = src.catalog()?.get(b"OCProperties").cloned();
        if uses_oc && let Some(props) = src_oc {
            let props = copier.copy(&props, self)?;
            copier.drain(self)?;
            copied.extend(copier.map.values().copied());
            let mut cat = self.catalog()?.clone();
            let mut acc = cat
                .get(b"OCProperties")
                .and_then(|o| self.resolve(o).ok())
                .and_then(Object::as_dict)
                .cloned();
            crate::merge::merge_oc(&mut acc, self, &props);
            if let Some(acc) = acc {
                cat.insert(Name::from("OCProperties"), Object::Dict(acc));
                self.set_catalog(cat);
            }
        }
        for id in &copied {
            let Ok(o) = self.get(*id) else { continue };
            let mut o = o.clone();
            if strip_struct_keys(&mut o) {
                self.set(*id, o);
            }
        }
        not_copied(
            self,
            WarningCode::DroppedLinks,
            copier.dropped_links,
            "link annotation(s) not copied (target page not copied)",
        )?;
        not_copied(
            self,
            WarningCode::DroppedAcroform,
            copier.dropped_widgets,
            "form widget(s) not copied (fields can't be copied between documents)",
        )?;
        insert_into_tree(self, at, before, new)
    }

    /// Copy pages of this document: the pages at 0-based `pages`, in the
    /// order given (repeats allowed), are copied so that the first becomes
    /// page `at` (`0..=count`, counted before the copy). Copies share the
    /// originals' content and resources; each gets its own annotations.
    /// Form widgets aren't copied (a field's widgets are its own), with a
    /// warning, and copies leave the structure tree.
    pub fn copy_pages(&mut self, at: usize, pages: &[usize]) -> Result<()> {
        let before = self.page_tree()?;
        let count = before.pages.len();
        let at = insertion(at, count)?;
        let sources: Vec<Page> = pick(&before.pages, pages)?.into_iter().cloned().collect();
        let mut new = Vec::with_capacity(sources.len());
        let mut widgets = 0usize;
        for page in sources {
            let id = self.add(Object::Null)?;
            let mut dict = page.dict.clone();
            for key in [&b"Parent"[..], b"StructParents", b"B", b"PieceInfo"] {
                dict.remove(key);
            }
            if let Some(annots) = dict.remove(b"Annots") {
                let (kept, dropped) = self.copy_annots(&annots, id)?;
                widgets = widgets.saturating_add(dropped);
                if !kept.is_empty() {
                    dict.insert(Name::from("Annots"), Object::Array(kept));
                }
            }
            self.set(id, Object::Dict(dict.clone()));
            new.push(Page { id, dict });
        }
        not_copied(
            self,
            WarningCode::DroppedAcroform,
            widgets,
            "form widget(s) not copied (a field's widgets are its own)",
        )?;
        insert_into_tree(self, at, before, new)
    }

    /// New copies of a page's annotations for page `page`: `/P` points at
    /// it, and popups, replies and parents among them at each other's
    /// copies; everything else they reference (appearances) is shared.
    /// Widgets are left out; returns the copies and how many were.
    fn copy_annots(&mut self, annots: &Object, page: ObjId) -> Result<(Vec<Object>, usize)> {
        let list = match self.resolve(annots)? {
            Object::Array(a) => a.clone(),
            _ => return Ok((Vec::new(), 0)),
        };
        let mut widgets = 0usize;
        let mut kept: Vec<(Option<ObjId>, Dict)> = Vec::new();
        for a in &list {
            let Some(d) = self.resolve(a)?.as_dict() else {
                continue;
            };
            if d.get(b"Subtype").and_then(Object::as_name) == Some(b"Widget") {
                widgets = widgets.saturating_add(1);
                continue;
            }
            kept.push((a.as_ref_id(), d.clone()));
        }
        let mut map = BTreeMap::new();
        for (old, _) in &kept {
            if let Some(old) = old {
                map.insert(*old, self.add(Object::Null)?);
            }
        }
        let mut out = Vec::with_capacity(kept.len());
        for (old, mut d) in kept {
            d.insert(Name::from("P"), Object::Ref(page));
            d.remove(b"StructParent");
            for (_, v) in d.iter_mut() {
                if let Object::Ref(r) = v
                    && let Some(n) = map.get(r)
                {
                    *v = Object::Ref(*n);
                }
            }
            match old.and_then(|o| map.get(&o)) {
                Some(n) => {
                    self.set(*n, Object::Dict(d));
                    out.push(Object::Ref(*n));
                }
                None => out.push(Object::Dict(d)),
            }
        }
        Ok((out, widgets))
    }
}

#[cfg(test)]
mod tests {
    use crate::document::{Document, OpenOptions};
    use crate::object::Object;
    use crate::writer::SaveOptions;

    fn fixture(name: &str) -> Document {
        let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/corpus/generated")
            .join(name);
        let data = std::fs::read(&p).unwrap_or_default();
        Document::open(data, OpenOptions::default())
            .unwrap_or_else(|_| Document::empty(OpenOptions::default()))
    }

    fn reopen(doc: &Document) -> Option<Document> {
        let bytes = doc.save(&SaveOptions::default()).ok()?;
        Document::open(bytes, OpenOptions::default()).ok()
    }

    fn rotation(doc: &Document, i: usize) -> Option<i64> {
        let t = doc.page_tree().ok()?;
        match t.pages.get(i)?.dict.get(b"Rotate") {
            Some(Object::Integer(r)) => Some(*r),
            None => Some(0),
            _ => None,
        }
    }

    fn multi_page() -> Option<(Document, usize)> {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/corpus/generated");
        let mut names: Vec<_> = std::fs::read_dir(&dir)
            .ok()?
            .flatten()
            .map(|e| e.file_name())
            .collect();
        names.sort();
        names.into_iter().find_map(|n| {
            let doc = fixture(n.to_str()?);
            let count = doc.page_tree().ok()?.pages.len();
            (count >= 3 && !doc.was_encrypted()).then_some((doc, count))
        })
    }

    #[test]
    fn rotates_relative_and_survives_save() {
        let fx = multi_page();
        assert!(fx.is_some(), "no unencrypted fixture with 3+ pages");
        let Some((mut doc, _)) = fx else { return };
        let before = rotation(&doc, 0).unwrap_or(0);
        assert!(doc.rotate_pages(&[0, 0], 90).is_ok());
        assert_eq!(rotation(&doc, 0), Some((before + 90) % 360));
        assert!(doc.rotate_pages(&[0], -180).is_ok());
        assert_eq!(rotation(&doc, 0), Some((before + 270) % 360));
        let back = reopen(&doc);
        assert_eq!(
            back.as_ref().and_then(|d| rotation(d, 0)),
            Some((before + 270) % 360)
        );
        assert!(doc.rotate_pages(&[0], 45).is_err());
        assert!(doc.rotate_pages(&[99_999], 90).is_err());
        assert!(doc.rotate_pages(&[], 90).is_err());
    }

    #[test]
    fn deletes_pages_and_keeps_order() {
        let fx = multi_page();
        assert!(fx.is_some(), "no unencrypted fixture with 3+ pages");
        let Some((mut doc, count)) = fx else { return };
        let ids: Vec<_> = doc
            .page_tree()
            .map(|t| t.pages.iter().map(|p| p.id).collect())
            .unwrap_or_default();
        assert!(doc.delete_pages(&[1, 1]).is_ok());
        let after: Vec<_> = doc
            .page_tree()
            .map(|t| t.pages.iter().map(|p| p.id).collect())
            .unwrap_or_default();
        let mut want = ids.clone();
        want.remove(1);
        assert_eq!(after, want);
        let back = reopen(&doc);
        assert_eq!(
            back.and_then(|d| d.page_tree().ok().map(|t| t.pages.len())),
            Some(count - 1)
        );
        let all: Vec<usize> = (0..count - 1).collect();
        assert!(
            doc.delete_pages(&all).is_err(),
            "deleting every page must fail"
        );
    }

    fn ids(doc: &Document) -> Vec<crate::object::ObjId> {
        doc.page_tree()
            .map(|t| t.pages.iter().map(|p| p.id).collect())
            .unwrap_or_default()
    }

    /// Three pages, each drawing its own marker (`(A)`, `(B)`, `(C)`);
    /// pages 2 and 3 sit under a node that carries /MediaBox and /Rotate.
    fn three_pages() -> Option<Document> {
        let objs = [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 3 /MediaBox [0 0 300 400] >>",
            "<< /Type /Page /Parent 2 0 R /Contents 6 0 R >>",
            "<< /Type /Pages /Parent 2 0 R /Kids [5 0 R 9 0 R] /Count 2 /Rotate 90 /MediaBox [0 0 100 200] >>",
            "<< /Type /Page /Parent 4 0 R /Contents 7 0 R >>",
            "<< /Length 6 >>\nstream\n(A) Tj\nendstream",
            "<< /Length 6 >>\nstream\n(B) Tj\nendstream",
            "<< /Length 6 >>\nstream\n(C) Tj\nendstream",
            "<< /Type /Page /Parent 4 0 R /Contents 8 0 R >>",
        ];
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offs = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offs.push(out.len());
            out.extend(format!("{} 0 obj\n{o}\nendobj\n", i.saturating_add(1)).as_bytes());
        }
        let xref = out.len();
        out.extend(b"xref\n0 10\n0000000000 65535 f \n");
        for o in offs {
            out.extend(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend(
            format!("trailer\n<< /Size 10 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
        );
        Document::open(out, OpenOptions::default()).ok()
    }

    /// Each page's marker, size and rotation, in page order.
    fn summary(doc: &Document) -> Vec<(String, Option<Object>, Option<Object>)> {
        let Ok(t) = doc.page_tree() else {
            return Vec::new();
        };
        t.pages
            .iter()
            .map(|p| {
                let text = p
                    .dict
                    .get(b"Contents")
                    .and_then(|c| doc.resolve(c).ok())
                    .and_then(|c| match c {
                        Object::Stream(s) => doc.decoded(s).ok(),
                        _ => None,
                    })
                    .map(|b| String::from_utf8_lossy(&b).trim().to_string())
                    .unwrap_or_default();
                (
                    text,
                    p.dict.get(b"MediaBox").cloned(),
                    p.dict.get(b"Rotate").cloned(),
                )
            })
            .collect()
    }

    #[test]
    fn reorders_pages_and_survives_save() {
        let doc = three_pages();
        assert!(doc.is_some());
        let Some(mut doc) = doc else { return };
        let before = summary(&doc);
        let ids_before = ids(&doc);
        assert_eq!(before.len(), 3);
        assert!(doc.reorder_pages(&[2, 0, 1]).is_ok());
        let want: Vec<_> = [2, 0, 1]
            .iter()
            .filter_map(|&i| before.get(i).cloned())
            .collect();
        assert_eq!(summary(&doc), want);
        // Same page objects, just moved.
        let ids_want: Vec<_> = [2, 0, 1]
            .iter()
            .filter_map(|&i| ids_before.get(i).copied())
            .collect();
        assert_eq!(ids(&doc), ids_want);
        // Full save: markers, inherited sizes and rotations move with
        // their pages.
        assert_eq!(reopen(&doc).as_ref().map(summary), Some(want.clone()));
        // Incremental save: original bytes kept as the prefix, ids kept.
        let orig = doc.data().to_vec();
        let inc = doc
            .save(&SaveOptions {
                incremental: true,
                ..SaveOptions::default()
            })
            .ok();
        assert_eq!(inc.as_ref().map(|b| b.starts_with(&orig)), Some(true));
        let inc = inc.and_then(|b| {
            Document::open(
                b,
                OpenOptions {
                    strict: true,
                    ..OpenOptions::default()
                },
            )
            .ok()
        });
        assert_eq!(inc.as_ref().map(ids), Some(ids_want));
        assert_eq!(inc.as_ref().map(summary), Some(want));
    }

    /// A three-page file whose destinations name pages by number: an
    /// outline item (`/Dest [2 …]`), a named destination through catalog
    /// `/Dests` to an indirect array (`[1 …]`), a link on page 1 with a
    /// GoTo action (`[2 …]`), `/OpenAction [1 …]`, plus a remote GoTo and an
    /// out-of-range number that must stay as they are.
    fn numbered_dests() -> Option<Document> {
        let objs = [
            "<< /Type /Catalog /Pages 2 0 R /Outlines 6 0 R /Dests 8 0 R /OpenAction [1 /Fit] >>",
            "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 /MediaBox [0 0 100 100] >>",
            "<< /Type /Page /Parent 2 0 R /Annots [10 0 R 11 0 R 12 0 R] >>",
            "<< /Type /Page /Parent 2 0 R >>",
            "<< /Type /Page /Parent 2 0 R >>",
            "<< /Type /Outlines /First 7 0 R /Last 7 0 R /Count 1 >>",
            "<< /Title (C) /Parent 6 0 R /Dest [2 /XYZ 0 100 0] >>",
            "<< /b 9 0 R >>",
            "[1 /XYZ 0 50 0]",
            "<< /Type /Annot /Subtype /Link /Rect [0 0 10 10] /A << /S /GoTo /D [2 /Fit] >> >>",
            "<< /Type /Annot /Subtype /Link /Rect [0 0 10 10] /A << /S /GoToR /F (x.pdf) /D [0 /Fit] >> >>",
            "<< /Type /Annot /Subtype /Link /Rect [0 0 10 10] /Dest [7 /Fit] >>",
        ];
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offs = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offs.push(out.len());
            out.extend(format!("{} 0 obj\n{o}\nendobj\n", i.saturating_add(1)).as_bytes());
        }
        let xref = out.len();
        out.extend(b"xref\n0 13\n0000000000 65535 f \n");
        for o in offs {
            out.extend(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend(
            format!("trailer\n<< /Size 13 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
        );
        Document::open(out, OpenOptions::default()).ok()
    }

    /// The first element of the destination array at `path` from object
    /// `id` (each step a dictionary key; indirect values followed).
    fn dest_head(doc: &Document, id: u32, path: &[&[u8]]) -> Option<Object> {
        let mut o = doc
            .get(crate::object::ObjId {
                num: id,
                generation: 0,
            })
            .ok()?
            .clone();
        for k in path {
            o = doc.resolve(o.as_dict()?.get(k)?).ok()?.clone();
        }
        match o {
            Object::Array(a) => a.first().cloned(),
            _ => None,
        }
    }

    #[test]
    fn reorder_pins_page_number_destinations() {
        let Some(mut doc) = numbered_dests() else {
            panic!("fixture did not open");
        };
        let page = |n: u32| {
            Some(Object::Ref(crate::object::ObjId {
                num: n,
                generation: 0,
            }))
        };
        assert!(doc.reorder_pages(&[2, 1, 0]).is_ok());
        for d in [Some(&doc), reopen_incremental(&doc).as_ref()] {
            let Some(d) = d else {
                panic!("incremental save failed")
            };
            assert_eq!(dest_head(d, 7, &[b"Dest"]), page(5), "outline");
            assert_eq!(dest_head(d, 8, &[b"b"]), page(4), "named");
            assert_eq!(dest_head(d, 10, &[b"A", b"D"]), page(5), "GoTo link");
            assert_eq!(dest_head(d, 1, &[b"OpenAction"]), page(4), "OpenAction");
            assert_eq!(
                dest_head(d, 11, &[b"A", b"D"]),
                Some(Object::Integer(0)),
                "GoToR"
            );
            assert_eq!(
                dest_head(d, 12, &[b"Dest"]),
                Some(Object::Integer(7)),
                "out of range"
            );
        }
    }

    #[test]
    fn delete_pins_page_number_destinations() {
        let Some(mut doc) = numbered_dests() else {
            panic!("fixture did not open");
        };
        // Deleting page 2 must not shift `[2 …]` onto the old page 3's
        // neighbour, nor `[1 …]` onto page 3.
        assert!(doc.delete_pages(&[1]).is_ok());
        let page = |n: u32| {
            Some(Object::Ref(crate::object::ObjId {
                num: n,
                generation: 0,
            }))
        };
        assert_eq!(dest_head(&doc, 7, &[b"Dest"]), page(5));
        assert_eq!(dest_head(&doc, 8, &[b"b"]), page(4));
        assert_eq!(
            doc.get(crate::object::ObjId {
                num: 4,
                generation: 0
            })
            .ok(),
            Some(&Object::Null)
        );
    }

    fn reopen_incremental(doc: &Document) -> Option<Document> {
        let b = doc
            .save(&SaveOptions {
                incremental: true,
                ..SaveOptions::default()
            })
            .ok()?;
        Document::open(
            b,
            OpenOptions {
                strict: true,
                ..OpenOptions::default()
            },
        )
        .ok()
    }

    #[test]
    fn reorder_then_delete_and_rotate() {
        let Some(mut doc) = three_pages() else { return };
        assert!(doc.reorder_pages(&[1, 2, 0]).is_ok());
        assert!(doc.delete_pages(&[0]).is_ok());
        assert!(doc.rotate_pages(&[0], 90).is_ok());
        let got = summary(&doc);
        let marks: Vec<_> = got.iter().map(|(t, _, _)| t.as_str()).collect();
        assert_eq!(marks, ["(C) Tj", "(A) Tj"]);
        assert_eq!(
            got.first().and_then(|g| g.2.clone()),
            Some(Object::Integer(180))
        );
    }

    #[test]
    fn reorder_rejects_bad_orders_and_skips_identity() {
        let fx = multi_page();
        assert!(fx.is_some(), "no unencrypted fixture with 3+ pages");
        let Some((mut doc, count)) = fx else { return };
        let all: Vec<usize> = (0..count).collect();
        let mut dup = all.clone();
        dup[1] = 0;
        let mut out = all.clone();
        out[0] = count;
        for bad in [&all[1..], &dup[..], &out[..], &[][..]] {
            assert!(doc.reorder_pages(bad).is_err(), "{bad:?}");
        }
        let next = doc.next_object_number();
        assert!(doc.reorder_pages(&all).is_ok());
        assert_eq!(doc.next_object_number(), next, "identity must not edit");
    }

    #[test]
    fn reorder_keeps_inherited_attributes() {
        let fx = multi_page();
        assert!(fx.is_some(), "no unencrypted fixture with 3+ pages");
        let Some((mut doc, count)) = fx else { return };
        let attrs = |d: &Document| -> Vec<(Option<Object>, Option<Object>, bool)> {
            d.page_tree()
                .map(|t| {
                    t.pages
                        .iter()
                        .map(|p| {
                            (
                                p.dict.get(b"MediaBox").cloned(),
                                p.dict.get(b"Rotate").cloned(),
                                p.dict.get(b"Resources").is_some(),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default()
        };
        let before = attrs(&doc);
        let order: Vec<usize> = (0..count).rev().collect();
        assert!(doc.reorder_pages(&order).is_ok());
        let want: Vec<_> = before.into_iter().rev().collect();
        assert_eq!(reopen(&doc).as_ref().map(attrs), Some(want));
    }

    #[test]
    fn delete_keeps_inherited_attributes() {
        let fx = multi_page();
        assert!(fx.is_some(), "no unencrypted fixture with 3+ pages");
        let Some((mut doc, _)) = fx else { return };
        let boxes: Vec<_> = doc
            .page_tree()
            .map(|t| {
                t.pages
                    .iter()
                    .map(|p| {
                        (
                            p.dict.get(b"MediaBox").cloned(),
                            p.dict.get(b"Resources").is_some(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        assert!(doc.delete_pages(&[0]).is_ok());
        let back = reopen(&doc);
        let got: Vec<_> = back
            .and_then(|d| {
                d.page_tree().ok().map(|t| {
                    t.pages
                        .iter()
                        .map(|p| {
                            (
                                p.dict.get(b"MediaBox").cloned(),
                                p.dict.get(b"Resources").is_some(),
                            )
                        })
                        .collect()
                })
            })
            .unwrap_or_default();
        assert_eq!(got.as_slice(), boxes.get(1..).unwrap_or_default());
    }
}
