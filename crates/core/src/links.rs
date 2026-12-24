//! Links (#130, D100): list a page's link annotations, add URI and
//! page links, delete them, and resolve named destinations.
//!
//! Rectangles are in the page's default user space, as for
//! [`Document::add_annotation`]. Targets are the outline's
//! ([`OutlineTarget`]): a named destination is resolved to its page.

use crate::document::Document;
use crate::error::{Error, ErrorKind, Result};
use crate::object::{Dict, Name, ObjId, Object, PdfString};
use crate::outline::{OutlineTarget, Reader, View, check_target, write_target};
use crate::pagetree::PageTree;

/// A link annotation on a page.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Link {
    /// `[x0 y0 x1 y1]` in default user space, normalised (x0 ≤ x1,
    /// y0 ≤ y1).
    pub rect: [f64; 4],
    /// Where it leads. `Other` is an action Quire does not model (remote
    /// file, launch, named, JavaScript …) or a destination that names no
    /// page of this document; `None` is a link with no target.
    pub target: OutlineTarget,
    /// The annotation's object, for [`Document::delete_link`]. `None` for
    /// a link written directly in the `/Annots` array, which can't be
    /// deleted by id.
    pub id: Option<ObjId>,
}

fn invalid(m: &str) -> Error {
    Error::new(ErrorKind::InvalidArgument, m.to_owned())
}

impl Document {
    /// The `/Annots` entries of page `page` (0-based), resolved one level.
    #[inline(never)]
    pub(crate) fn page_annots(&self, page: usize) -> Result<(ObjId, Vec<Object>)> {
        let tree = self.page_tree()?;
        self.annots_in(&tree, page)
    }

    /// [`Document::page_annots`] after a call added objects and set `wrote`:
    /// from `tree`, walked before, unless a walk might now differ.
    pub(crate) fn annots_after(
        &self,
        tree: &PageTree,
        page: usize,
        wrote: &[Option<ObjId>],
    ) -> Result<(ObjId, Vec<Object>)> {
        if self.still_walks(tree, wrote) {
            self.annots_in(tree, page)
        } else {
            self.page_annots(page)
        }
    }

    fn annots_in(&self, tree: &PageTree, page: usize) -> Result<(ObjId, Vec<Object>)> {
        let pg = tree
            .pages
            .get(page)
            .ok_or_else(|| invalid("page index out of range"))?;
        let annots = match self.get_key(&pg.dict, b"Annots") {
            Ok(Object::Array(a)) => a.clone(),
            _ => Vec::new(),
        };
        Ok((pg.id, annots))
    }

    /// The links of page `page` (0-based), in `/Annots` order.
    pub fn links(&self, page: usize) -> Result<Vec<Link>> {
        let (_, annots) = self.page_annots(page)?;
        let mut reader = Reader::new(self);
        let mut out = Vec::new();
        for a in &annots {
            let id = match a {
                Object::Ref(id) => Some(*id),
                _ => None,
            };
            let Some(d) = self.resolve(a).ok().and_then(Object::as_dict) else {
                continue;
            };
            let sub = self.get_key(d, b"Subtype").ok().and_then(Object::as_name);
            if sub != Some(b"Link") {
                continue;
            }
            let r = self.numbers(d, b"Rect").unwrap_or_default();
            let [x0, y0, x1, y1] = r.as_slice() else {
                continue;
            };
            out.push(Link {
                rect: [x0.min(*x1), y0.min(*y1), x0.max(*x1), y0.max(*y1)],
                target: reader.target(d),
                id,
            });
        }
        Ok(out)
    }

    /// Add a link over `rect` (default user space) on page `page`, to a
    /// page of this document or a URI, drawn without a border. Returns
    /// the annotation's object id.
    pub fn add_link(
        &mut self,
        page: usize,
        rect: [f64; 4],
        target: &OutlineTarget,
    ) -> Result<ObjId> {
        if !rect.iter().all(|v| v.is_finite()) {
            return Err(invalid("link rectangle numbers must be finite"));
        }
        let tree = self.page_tree()?;
        let pg = tree
            .pages
            .get(page)
            .ok_or_else(|| invalid("page index out of range"))?
            .id;
        check_target(target, tree.pages.len())?;
        let name = |s: &str| Object::Name(Name::from(s));
        let [x0, y0, x1, y1] = rect;
        let mut d = Dict::new();
        for (k, v) in [
            ("Type", name("Annot")),
            ("Subtype", name("Link")),
            (
                "Rect",
                Object::Array(
                    [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)]
                        .map(Object::Real)
                        .into(),
                ),
            ),
            ("Border", Object::Array(vec![Object::Integer(0); 3])),
            ("F", Object::Integer(4)),
            ("P", Object::Ref(pg)),
        ] {
            d.push_new(Name::from(k), v);
        }
        if !matches!(target, OutlineTarget::Page { .. } | OutlineTarget::Uri(_)) {
            return Err(invalid("a new link goes to a page or a URI"));
        }
        write_target(&mut d, target, &|i| tree.pages.get(i).map(|p| p.id))?;
        let id = self.add(Object::Dict(d))?;
        let (_, mut annots) = self.annots_after(&tree, page, &[])?;
        annots.push(Object::Ref(id));
        let array = self.set_annots(pg, annots)?;
        self.keep_page_tree_after(tree, page, &[array]);
        Ok(id)
    }

    /// Delete the link `id` from page `page`. The link is found by object
    /// number (a file has one live object per number), so a generation of
    /// 0 finds it too.
    pub fn delete_link(&mut self, page: usize, id: ObjId) -> Result<()> {
        let is_link = self
            .annotations(page)?
            .iter()
            .any(|a| a.id.num == id.num && a.subtype == "Link");
        if !is_link {
            return Err(invalid("no link with that id on this page"));
        }
        self.delete_annotation(page, id)
    }

    /// Write a page's `/Annots`. An indirect array is rewritten in place,
    /// so other references to it stay valid; that object is returned, and
    /// `None` when the page's dictionary was written instead.
    pub(crate) fn set_annots(&mut self, page: ObjId, annots: Vec<Object>) -> Result<Option<ObjId>> {
        let Some(mut pd) = self.get(page)?.as_dict().cloned() else {
            return Err(invalid("page object is not a dictionary"));
        };
        match pd.get(b"Annots") {
            Some(Object::Ref(r)) if matches!(self.get(*r), Ok(Object::Array(_))) => {
                let r = *r;
                self.set(r, Object::Array(annots));
                return Ok(Some(r));
            }
            _ => {
                if annots.is_empty() {
                    pd.remove(b"Annots");
                } else {
                    pd.insert(Name::from("Annots"), Object::Array(annots));
                }
                self.set(page, Object::Dict(pd));
            }
        }
        Ok(None)
    }

    /// The page (0-based) and view of the named destination `name`, from
    /// the `/Names /Dests` tree or the catalog `/Dests`. `None` when the
    /// name is unknown or names no page of this document.
    pub fn named_destination(&self, name: &[u8]) -> Option<(usize, View)> {
        let key = Object::String(PdfString {
            bytes: name.to_vec(),
            hex: false,
        });
        match Reader::new(self).page_target(&key) {
            OutlineTarget::Page { page, view } => Some((page, view)),
            _ => None,
        }
    }
}
