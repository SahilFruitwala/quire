//! Page tree reading (ISO 32000-1 §7.7.3).
//!
//! Leaves are found depth-first in `/Kids` order with an explicit stack and a
//! visited set, so loops and shared nodes can't hang the walk. `/Count` is
//! ignored (it is often wrong). The four inheritable attributes are resolved
//! onto each page as the tree is walked.

use std::collections::{BTreeSet, HashMap, HashSet};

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
}

impl Document {
    /// The pages in order.
    pub fn pages(&self) -> Result<Vec<Page>> {
        Ok(self.page_tree()?.pages.clone())
    }

    /// Pages plus the ids of every page-tree node (uncached; see
    /// [`Document::page_tree`]).
    pub(crate) fn walk_page_tree(&self) -> Result<PageTree> {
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
        let mut tree = PageTree::default();
        // (node, inherited attributes from ancestors, index of its parent
        // in `tree.branches`)
        let mut stack: Vec<(ObjId, Dict, Option<usize>)> = vec![(root, Dict::new(), None)];
        while let Some((id, inherited, parent)) = stack.pop() {
            if !tree.nodes.insert(id) {
                self.warn(Warning::about(
                    WarningCode::BrokenPageTree,
                    Some(id),
                    "page tree node reached twice; skipped",
                ))?;
                continue;
            }
            let Some(dict) = self.get(id)?.as_dict() else {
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
            let ty = dict.get(b"Type").and_then(Object::as_name);
            let is_node =
                ty == Some(b"Pages") || (ty != Some(b"Page") && dict.get(b"Kids").is_some());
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
                let kids = match self.get_key(dict, b"Kids")? {
                    Object::Array(a) => a.as_slice(),
                    _ => {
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
                        _ => self.warn(Warning::about(
                            WarningCode::BrokenPageTree,
                            Some(id),
                            "/Kids entry is not a reference; skipped",
                        ))?,
                    }
                }
            } else {
                let mut page = dict.clone();
                for key in INHERITABLE {
                    if page.get(key).is_none()
                        && let Some(v) = inherited.get(key)
                    {
                        page.insert(Name::new(key), v.clone());
                    }
                }
                tree.pages.push(Page { id, dict: page });
            }
        }
        Ok(tree)
    }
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
