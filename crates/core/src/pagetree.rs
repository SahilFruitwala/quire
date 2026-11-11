//! Page tree reading (ISO 32000-1 §7.7.3).
//!
//! Leaves are found depth-first in `/Kids` order with an explicit stack and a
//! visited set, so loops and shared nodes can't hang the walk. `/Count` is
//! ignored (it is often wrong). The four inheritable attributes are resolved
//! onto each page as the tree is walked.

use std::collections::BTreeSet;

use crate::document::Document;
use crate::error::{Error, ErrorKind, Result, Warning, WarningCode};
use crate::object::{Dict, Name, ObjId, Object};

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
                    let mut seen = BTreeSet::from([id]);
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
        // (node, inherited attributes from ancestors)
        let mut stack: Vec<(ObjId, Dict)> = vec![(root, Dict::new())];
        while let Some((id, inherited)) = stack.pop() {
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
                        Object::Ref(k) => stack.push((*k, inh.clone())),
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
