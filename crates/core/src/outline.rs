//! Document outline (bookmarks): read the tree and replace it (D60, #129).
//!
//! The tree is read whole and written whole, like metadata (D54): inserting,
//! deleting, moving or retitling items is an edit of the returned tree
//! followed by [`Document::set_outline`]. Each item read carries its source
//! object id, so a written item keeps everything Quire does not model (other
//! actions, structure links, unknown keys), and an unchanged title or
//! target keeps its original bytes (a named destination stays named).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::document::Document;
use crate::error::{Error, ErrorKind, Result};
use crate::fill::{decode_text, text_string};
use crate::object::{Dict, Name, ObjId, Object, PdfString};
use crate::pagetree::PageTree;

/// Most outline items read.
const MAX_ITEMS: usize = 1_000_000;
/// Deepest nesting read or written (top-level items are depth 0). Deeper
/// items are not read.
pub const MAX_OUTLINE_DEPTH: usize = 256;

/// How the destination page is shown (ISO 32000-1 §12.3.2.2, Table 151).
/// Coordinates are in the page's default user space; `None` is a PDF
/// `null` (the viewer keeps its current value).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum View {
    /// `/XYZ`: the point (left, top) at the top-left corner, at `zoom`
    /// (1.0 = 100%; `None` or 0 keeps the current zoom).
    Xyz {
        left: Option<f64>,
        top: Option<f64>,
        zoom: Option<f64>,
    },
    /// `/Fit`: the whole page in the window.
    Fit,
    /// `/FitH`: the page width in the window, `top` at the top edge.
    FitH { top: Option<f64> },
    /// `/FitV`: the page height in the window, `left` at the left edge.
    FitV { left: Option<f64> },
    /// `/FitR`: the rectangle in the window.
    FitR {
        left: f64,
        bottom: f64,
        right: f64,
        top: f64,
    },
    /// `/FitB`: the page's bounding box in the window.
    FitB,
    /// `/FitBH`: the bounding box width in the window.
    FitBH { top: Option<f64> },
    /// `/FitBV`: the bounding box height in the window.
    FitBV { left: Option<f64> },
}

/// Where an outline item leads.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum OutlineTarget {
    /// Nowhere (a heading for its children).
    None,
    /// A page of this document, 0-based, shown as `view`.
    Page { page: usize, view: View },
    /// A URI action.
    Uri(String),
    /// Something Quire does not model: another action (named, remote file,
    /// launch, JavaScript …), or a destination that names no page of the
    /// document. Only read; writing it keeps what the item `id` has.
    Other,
}

/// One outline item and its children.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct OutlineItem {
    pub title: String,
    pub target: OutlineTarget,
    /// Children shown when the outline opens (`/Count` > 0). Read as
    /// false, and ignored on write, for an item without children.
    pub open: bool,
    pub bold: bool,
    pub italic: bool,
    /// Text colour, RGB in 0–1; `None` is the default (black).
    pub color: Option<[f64; 3]>,
    pub children: Vec<OutlineItem>,
    /// The item this was read from. On write, an item with an id keeps the
    /// source item's other keys; leave it `None` for new items. Each id
    /// may be used once.
    pub id: Option<ObjId>,
}

impl OutlineItem {
    /// A new closed item with default style and no children.
    pub fn new(title: impl Into<String>, target: OutlineTarget) -> Self {
        OutlineItem {
            title: title.into(),
            target,
            open: false,
            bold: false,
            italic: false,
            color: None,
            children: Vec::new(),
            id: None,
        }
    }
}

fn invalid(msg: impl Into<String>) -> Error {
    Error::new(ErrorKind::InvalidArgument, msg.into())
}

fn number(o: &Object) -> Option<f64> {
    match o {
        Object::Integer(i) => Some(*i as f64),
        Object::Real(r) if r.is_finite() => Some(*r),
        _ => None,
    }
}

/// A source outline item, flattened.
struct Raw {
    id: ObjId,
    dict: Dict,
    parent: Option<usize>,
}

/// See [`Reader::page_index`].
const FEW_LOOKS: usize = 8;

/// Reading context: page ids to indexes, named destinations on demand.
pub(crate) struct Reader<'a> {
    doc: &'a Document,
    tree: Option<Arc<PageTree>>,
    /// Pages looked up by id so far.
    looks: usize,
    /// The index of each page, once there were [`FEW_LOOKS`].
    pages: BTreeMap<ObjId, usize>,
    names: Option<BTreeMap<Vec<u8>, Vec<Object>>>,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(doc: &'a Document) -> Self {
        Reader {
            doc,
            tree: doc.page_tree().ok(),
            looks: 0,
            pages: BTreeMap::new(),
            names: None,
        }
    }

    /// The index of page `id`: the first few are looked for in the list, so
    /// reading one page's links takes no index of all pages (D254).
    fn page_index(&mut self, id: ObjId) -> Option<usize> {
        let pages = &self.tree.as_ref()?.pages;
        if self.looks < FEW_LOOKS {
            self.looks = self.looks.saturating_add(1);
            return pages.iter().position(|p| p.id == id);
        }
        if self.pages.is_empty() {
            // `extend`, not `collect`: collecting sorts, and a standard sort
            // is several KB of WASM per element type (D101).
            self.pages
                .extend(pages.iter().enumerate().map(|(i, p)| (p.id, i)));
        }
        self.pages.get(&id).copied()
    }

    fn named(&mut self, key: &[u8]) -> Option<Vec<Object>> {
        let doc = self.doc;
        self.names
            .get_or_insert_with(|| crate::merge::nav::named_dests(doc))
            .get(key)
            .cloned()
    }

    /// An explicit destination array from a destination value (array,
    /// name, string or dictionary with `/D`).
    fn dest_array(&mut self, v: &Object) -> Option<Vec<Object>> {
        match self.doc.resolve(v).ok()? {
            Object::Array(a) => Some(a.clone()),
            Object::Name(n) => {
                let k = n.as_bytes().to_vec();
                self.named(&k)
            }
            Object::String(s) => {
                let k = s.bytes.clone();
                self.named(&k)
            }
            Object::Dict(d) => match self.doc.get_key(d, b"D").ok()? {
                Object::Array(a) => Some(a.clone()),
                _ => None,
            },
            _ => None,
        }
    }

    #[inline(never)]
    pub(crate) fn page_target(&mut self, dest: &Object) -> OutlineTarget {
        let Some(arr) = self.dest_array(dest) else {
            return OutlineTarget::Other;
        };
        let page = match arr.first() {
            Some(Object::Ref(id)) => self.page_index(*id),
            // A page number (wkhtmltopdf, D56): viewers read it as an index.
            Some(Object::Integer(n)) => {
                let count = self.tree.as_ref().map_or(0, |t| t.pages.len());
                usize::try_from(*n).ok().filter(|n| *n < count)
            }
            _ => None,
        };
        let Some(page) = page else {
            return OutlineTarget::Other;
        };
        let args: Vec<Option<f64>> = arr
            .iter()
            .skip(2)
            .map(|o| self.doc.resolve(o).ok().and_then(number))
            .collect();
        let arg = |i: usize| args.get(i).copied().flatten();
        let kind = arr
            .get(1)
            .and_then(|o| self.doc.resolve(o).ok())
            .and_then(Object::as_name)
            .unwrap_or(b"XYZ");
        let view = match kind {
            b"Fit" => View::Fit,
            b"FitH" => View::FitH { top: arg(0) },
            b"FitV" => View::FitV { left: arg(0) },
            b"FitB" => View::FitB,
            b"FitBH" => View::FitBH { top: arg(0) },
            b"FitBV" => View::FitBV { left: arg(0) },
            b"FitR" => match (arg(0), arg(1), arg(2), arg(3)) {
                (Some(left), Some(bottom), Some(right), Some(top)) => View::FitR {
                    left,
                    bottom,
                    right,
                    top,
                },
                _ => View::Fit,
            },
            _ => View::Xyz {
                left: arg(0),
                top: arg(1),
                // A negative zoom means nothing; read it as null.
                zoom: arg(2).filter(|z| *z >= 0.0),
            },
        };
        OutlineTarget::Page { page, view }
    }

    #[inline(never)]
    pub(crate) fn target(&mut self, item: &Dict) -> OutlineTarget {
        if let Some(dest) = item.get(b"Dest") {
            return self.page_target(dest);
        }
        let Some(action) = item
            .get(b"A")
            .and_then(|a| self.doc.resolve(a).ok())
            .and_then(Object::as_dict)
            .cloned()
        else {
            return OutlineTarget::None;
        };
        match action
            .get(b"S")
            .and_then(|s| self.doc.resolve(s).ok())
            .and_then(Object::as_name)
        {
            Some(b"GoTo") => match action.get(b"D") {
                Some(d) => self.page_target(d),
                None => OutlineTarget::Other,
            },
            Some(b"URI") => match action.get(b"URI").and_then(|u| self.doc.resolve(u).ok()) {
                Some(Object::String(s)) => {
                    OutlineTarget::Uri(match String::from_utf8(s.bytes.clone()) {
                        Ok(u) => u,
                        Err(_) => s.bytes.iter().map(|c| char::from(*c)).collect(),
                    })
                }
                _ => OutlineTarget::Other,
            },
            _ => OutlineTarget::Other,
        }
    }

    fn title(&self, item: &Dict) -> String {
        match item.get(b"Title").and_then(|t| self.doc.resolve(t).ok()) {
            Some(Object::String(s)) => decode_text(&s.bytes),
            _ => String::new(),
        }
    }

    /// The modelled fields of a source item, without children.
    fn item(&mut self, id: ObjId, d: &Dict) -> OutlineItem {
        let res = |k: &[u8]| d.get(k).and_then(|o| self.doc.resolve(o).ok()).cloned();
        let flags = res(b"F").and_then(|f| f.as_integer()).unwrap_or(0);
        OutlineItem {
            title: self.title(d),
            target: self.target(d),
            open: d.get(b"First").is_some()
                && res(b"Count")
                    .and_then(|c| c.as_integer())
                    .is_some_and(|c| c > 0),
            italic: flags & 1 != 0,
            bold: flags & 2 != 0,
            color: self.color(d),
            children: Vec::new(),
            id: Some(id),
        }
    }

    /// `/C`, when it is three numbers other than black.
    fn color(&self, d: &Dict) -> Option<[f64; 3]> {
        match d.get(b"C").and_then(|o| self.doc.resolve(o).ok()) {
            Some(Object::Array(c)) if c.len() == 3 => {
                let v: Vec<f64> = c
                    .iter()
                    .filter_map(|o| self.doc.resolve(o).ok().and_then(number))
                    .map(|x| x.clamp(0.0, 1.0))
                    .collect();
                match v.as_slice() {
                    [r, g, b] if [*r, *g, *b] != [0.0; 3] => Some([*r, *g, *b]),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

impl Document {
    /// The page objects in order; none when the page tree is unreadable.
    #[inline(never)]
    pub(crate) fn page_ids(&self) -> Vec<ObjId> {
        self.page_tree()
            .map(|t| t.pages.iter().map(|p| p.id).collect())
            .unwrap_or_default()
    }

    /// The source outline items in preorder (each sibling chain in order,
    /// children right after their parent). Loops and repeats are cut, and
    /// items deeper than [`MAX_OUTLINE_DEPTH`] are left out.
    fn raw_outline(&self) -> Vec<Raw> {
        let mut out = Vec::new();
        let Some(first) = self
            .catalog()
            .ok()
            .and_then(|c| self.get_key(c, b"Outlines").ok())
            .and_then(Object::as_dict)
            .and_then(|o| o.get(b"First"))
            .cloned()
        else {
            return out;
        };
        let mut seen = BTreeSet::new();
        // (next item, parent, depth); a chain is walked one item at a time
        // so that children come right after their parent.
        let mut stack: Vec<(Object, Option<usize>, usize)> = vec![(first, None, 0)];
        while let Some((cur, parent, depth)) = stack.pop() {
            let Object::Ref(id) = cur else { continue };
            if !seen.insert(id) || out.len() >= MAX_ITEMS {
                continue;
            }
            let Some(dict) = self.get(id).ok().and_then(Object::as_dict).cloned() else {
                continue;
            };
            let idx = out.len();
            if let Some(n) = dict.get(b"Next") {
                stack.push((n.clone(), parent, depth));
            }
            if depth < MAX_OUTLINE_DEPTH
                && let Some(f) = dict.get(b"First")
            {
                stack.push((f.clone(), Some(idx), depth.saturating_add(1)));
            }
            out.push(Raw { id, dict, parent });
        }
        out
    }

    /// The outline tree. A document without one gives an empty list.
    pub fn outline(&self) -> Result<Vec<OutlineItem>> {
        let raw = self.raw_outline();
        let mut r = Reader::new(self);
        let mut items: Vec<OutlineItem> = raw.iter().map(|x| r.item(x.id, &x.dict)).collect();
        // Children have higher indexes than their parent: attach from the
        // end, then restore sibling order.
        let mut tops = Vec::new();
        for idx in (0..raw.len()).rev() {
            let (Some(node), Some(item)) = (raw.get(idx), items.get_mut(idx)) else {
                continue;
            };
            let mut item = std::mem::replace(item, OutlineItem::new("", OutlineTarget::None));
            item.children.reverse();
            match node.parent.and_then(|p| items.get_mut(p)) {
                Some(p) => p.children.push(item),
                None => tops.push(item),
            }
        }
        tops.reverse();
        Ok(tops)
    }

    /// Replace the outline with `items` (an empty list removes it). Items
    /// with an `id` from [`Document::outline`] keep their other keys; an
    /// unchanged outline is not an edit. Page indexes are 0-based.
    pub fn set_outline(&mut self, items: &[OutlineItem]) -> Result<()> {
        if self.outline()? == items {
            return Ok(());
        }
        let raw = self.raw_outline();
        let mut sources: BTreeMap<ObjId, Dict> = BTreeMap::new();
        sources.extend(raw.into_iter().map(|r| (r.id, r.dict)));
        // An unreadable page tree has no pages (as when reading).
        let page_ids = self.page_ids();

        // Flatten to preorder with parents, validating as we go.
        struct Flat<'i> {
            item: &'i OutlineItem,
            parent: Option<usize>,
            kids: Vec<usize>,
            /// Title, target and colour equal the source item's.
            same: [bool; 3],
            /// The source item's `/F`.
            old_flags: i64,
        }
        let mut reader = Reader::new(self);
        let mut flat: Vec<Flat<'_>> = Vec::new();
        let mut stack: Vec<(&OutlineItem, Option<usize>, usize)> =
            items.iter().rev().map(|i| (i, None, 0)).collect();
        let mut used = BTreeSet::new();
        while let Some((item, parent, depth)) = stack.pop() {
            if depth > MAX_OUTLINE_DEPTH {
                return Err(invalid(format!(
                    "outline nested deeper than {MAX_OUTLINE_DEPTH} levels"
                )));
            }
            if let Some(id) = item.id {
                if !sources.contains_key(&id) {
                    return Err(invalid(format!(
                        "outline item id {} is not an item of this document's outline",
                        id.num
                    )));
                }
                if !used.insert(id) {
                    return Err(invalid(format!("outline item id {} used twice", id.num)));
                }
            }
            validate(item, page_ids.len())?;
            let src = item.id.and_then(|id| sources.get(&id));
            let same = match src {
                Some(s) => [
                    reader.title(s) == item.title,
                    reader.target(s) == item.target,
                    reader.color(s) == item.color,
                ],
                None => [false; 3],
            };
            if item.target == OutlineTarget::Other && !same[1] {
                return Err(invalid(
                    "an outline item can keep its target (Other) only if it was read with one",
                ));
            }
            let old_flags = src
                .and_then(|s| s.get(b"F"))
                .and_then(|o| reader.doc.resolve(o).ok())
                .and_then(Object::as_integer)
                .unwrap_or(0);
            let idx = flat.len();
            if let Some(p) = parent.and_then(|p| flat.get_mut(p)) {
                p.kids.push(idx);
            }
            flat.push(Flat {
                item,
                parent,
                kids: Vec::new(),
                same,
                old_flags,
            });
            for c in item.children.iter().rev() {
                stack.push((c, Some(idx), depth.saturating_add(1)));
            }
        }
        drop(reader);

        // Visible descendants when open, children first.
        let n = flat.len();
        let mut visible = vec![0i64; n];
        for idx in (0..n).rev() {
            let Some(f) = flat.get(idx) else { continue };
            let total = f
                .kids
                .iter()
                .map(|k| {
                    let open = flat.get(*k).is_some_and(|c| c.item.open);
                    let below = if open {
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

        // Object ids: reuse the source item's, else a new one.
        let mut ids = Vec::with_capacity(n);
        for f in &flat {
            ids.push(match f.item.id {
                Some(id) => id,
                None => self.add(Object::Null)?,
            });
        }

        let cat = self.catalog()?.clone();
        let root_id = match cat.get(b"Outlines") {
            Some(Object::Ref(id)) if !items.is_empty() => *id,
            _ if items.is_empty() => ObjId {
                num: 0,
                generation: 0,
            },
            _ => self.add(Object::Null)?,
        };

        let tops: Vec<usize> = (0..n)
            .filter(|i| flat.get(*i).is_some_and(|x| x.parent.is_none()))
            .collect();
        let mut built = Vec::with_capacity(n);
        for (idx, f) in flat.iter().enumerate() {
            let src = f.item.id.and_then(|id| sources.get(&id));
            let mut d = src.cloned().unwrap_or_default();
            for k in [
                &b"Parent"[..],
                b"Prev",
                b"Next",
                b"First",
                b"Last",
                b"Count",
            ] {
                d.remove(k);
            }
            // Title: keep the source bytes when the text is unchanged.
            if !f.same[0] {
                d.insert(Name::from("Title"), text_string(&f.item.title));
            }
            // Target: keep the source entries when unchanged.
            if !f.same[1] {
                d.remove(b"Dest");
                d.remove(b"A");
                write_target(&mut d, &f.item.target, &|i| page_ids.get(i).copied())?;
            }
            // Style: other /F bits are kept.
            let flags =
                (f.old_flags & !3) | i64::from(f.item.italic) | (i64::from(f.item.bold) << 1);
            if flags == 0 {
                d.remove(b"F");
            } else if flags != f.old_flags {
                d.insert(Name::from("F"), Object::Integer(flags));
            }
            if !f.same[2] {
                match f.item.color {
                    Some(c) => {
                        d.insert(
                            Name::from("C"),
                            Object::Array(c.iter().map(|x| Object::Real(*x)).collect()),
                        );
                    }
                    None => {
                        d.remove(b"C");
                    }
                }
            }

            // Links.
            let parent = match f.parent.and_then(|p| ids.get(p)) {
                Some(p) => *p,
                None => root_id,
            };
            d.insert(Name::from("Parent"), Object::Ref(parent));
            let siblings: &[usize] = match f.parent.and_then(|p| flat.get(p)) {
                Some(p) => &p.kids,
                None => &tops,
            };
            let pos = siblings.iter().position(|s| *s == idx);
            let prev = pos
                .and_then(|p| p.checked_sub(1))
                .and_then(|p| siblings.get(p))
                .and_then(|i| ids.get(*i));
            let next = pos
                .and_then(|p| siblings.get(p.saturating_add(1)))
                .and_then(|i| ids.get(*i));
            if let Some(p) = prev {
                d.insert(Name::from("Prev"), Object::Ref(*p));
            }
            if let Some(nx) = next {
                d.insert(Name::from("Next"), Object::Ref(*nx));
            }
            if let (Some(first), Some(last)) = (
                f.kids.first().and_then(|i| ids.get(*i)),
                f.kids.last().and_then(|i| ids.get(*i)),
            ) {
                d.insert(Name::from("First"), Object::Ref(*first));
                d.insert(Name::from("Last"), Object::Ref(*last));
                let v = visible.get(idx).copied().unwrap_or(0);
                d.insert(
                    Name::from("Count"),
                    Object::Integer(if f.item.open { v } else { v.saturating_neg() }),
                );
            }
            built.push(d);
        }
        for (id, d) in ids.iter().zip(built) {
            self.set(*id, Object::Dict(d));
        }

        // The root, and the catalog entry.
        let mut cat = cat;
        if items.is_empty() {
            cat.remove(b"Outlines");
        } else {
            let mut root = self
                .get(root_id)
                .ok()
                .and_then(Object::as_dict)
                .cloned()
                .unwrap_or_default();
            root.insert(Name::from("Type"), Object::Name(Name::from("Outlines")));
            if let (Some(first), Some(last)) = (
                tops.first().and_then(|i| ids.get(*i)),
                tops.last().and_then(|i| ids.get(*i)),
            ) {
                root.insert(Name::from("First"), Object::Ref(*first));
                root.insert(Name::from("Last"), Object::Ref(*last));
            }
            let count = tops
                .iter()
                .map(|t| {
                    let open = flat.get(*t).is_some_and(|f| f.item.open);
                    let below = if open {
                        visible.get(*t).copied().unwrap_or(0)
                    } else {
                        0
                    };
                    below.saturating_add(1)
                })
                .fold(0i64, i64::saturating_add);
            root.insert(Name::from("Count"), Object::Integer(count));
            self.set(root_id, Object::Dict(root));
            cat.insert(Name::from("Outlines"), Object::Ref(root_id));
        }
        self.set_catalog(cat);
        Ok(())
    }
}

/// Check an item's own values (not its children).
fn validate(item: &OutlineItem, page_count: usize) -> Result<()> {
    if let Some(c) = item.color
        && !c.iter().all(|x| x.is_finite() && (0.0..=1.0).contains(x))
    {
        return Err(invalid("outline colour components must be numbers in 0–1"));
    }
    check_target(&item.target, page_count)
}

/// Check a page target's index and numbers.
#[inline(never)]
pub(crate) fn check_target(target: &OutlineTarget, page_count: usize) -> Result<()> {
    if let OutlineTarget::Page { page, view } = target {
        if *page >= page_count {
            return Err(invalid(format!(
                "destination page {page} is out of range (document has {page_count} pages)"
            )));
        }
        let finite = |v: &[Option<f64>]| v.iter().flatten().all(|x| x.is_finite());
        let ok = match *view {
            View::Xyz { left, top, zoom } => {
                finite(&[left, top, zoom]) && zoom.is_none_or(|z| z >= 0.0)
            }
            View::FitH { top } | View::FitBH { top } => finite(&[top]),
            View::FitV { left } | View::FitBV { left } => finite(&[left]),
            View::FitR {
                left,
                bottom,
                right,
                top,
            } => finite(&[Some(left), Some(bottom), Some(right), Some(top)]),
            View::Fit | View::FitB => true,
        };
        if !ok {
            return Err(invalid(
                "view values must be finite numbers (zoom not negative)",
            ));
        }
    }
    Ok(())
}

/// Put `/Dest` (a page) or `/A` (a URI) for `target` in `d`; nothing for
/// `None` or `Other`. `page_id` gives a page's object.
#[inline(never)]
pub(crate) fn write_target(
    d: &mut Dict,
    target: &OutlineTarget,
    page_id: &dyn Fn(usize) -> Option<ObjId>,
) -> Result<()> {
    match target {
        OutlineTarget::Page { page, view } => {
            let page = page_id(*page)
                .ok_or_else(|| invalid(format!("destination page {page} is out of range")))?;
            d.insert(Name::from("Dest"), dest_array(page, view));
        }
        OutlineTarget::Uri(u) => {
            let mut a = Dict::new();
            a.insert(Name::from("S"), Object::Name(Name::from("URI")));
            a.insert(
                Name::from("URI"),
                Object::String(PdfString {
                    bytes: uri_bytes(u),
                    hex: false,
                }),
            );
            d.insert(Name::from("A"), Object::Dict(a));
        }
        OutlineTarget::None | OutlineTarget::Other => {}
    }
    Ok(())
}

/// An explicit destination `[page /Kind args…]`.
fn dest_array(page: ObjId, view: &View) -> Object {
    let num = |v: Option<f64>| v.map_or(Object::Null, Object::Real);
    let name = |s: &str| Object::Name(Name::from(s));
    let mut a = vec![Object::Ref(page)];
    match *view {
        View::Xyz { left, top, zoom } => {
            a.extend([name("XYZ"), num(left), num(top), num(zoom)]);
        }
        View::Fit => a.push(name("Fit")),
        View::FitH { top } => a.extend([name("FitH"), num(top)]),
        View::FitV { left } => a.extend([name("FitV"), num(left)]),
        View::FitR {
            left,
            bottom,
            right,
            top,
        } => a.extend([
            name("FitR"),
            Object::Real(left),
            Object::Real(bottom),
            Object::Real(right),
            Object::Real(top),
        ]),
        View::FitB => a.push(name("FitB")),
        View::FitBH { top } => a.extend([name("FitBH"), num(top)]),
        View::FitBV { left } => a.extend([name("FitBV"), num(left)]),
    }
    Object::Array(a)
}

/// A URI as the 7-bit ASCII string §12.6.4.7 asks for: other characters
/// are percent-encoded as UTF-8.
fn uri_bytes(u: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(u.len());
    for b in u.bytes() {
        if b.is_ascii() && !b.is_ascii_control() {
            out.push(b);
        } else {
            out.extend_from_slice(format!("%{b:02X}").as_bytes());
        }
    }
    out
}
