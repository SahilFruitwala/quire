//! Organize pages in place (D42): rotate and delete.
//!
//! Both are ordinary edits of the open document, like filling or
//! annotating: they go through the overlay, so later edits, a full save or
//! an incremental signature all see them.

use std::collections::BTreeSet;

use crate::document::Document;
use crate::error::{Error, ErrorKind, Result};
use crate::object::{Dict, Name, ObjId, Object};
use crate::pagetree::{INHERITABLE, Page};

fn invalid(msg: impl Into<String>) -> Error {
    Error::new(ErrorKind::InvalidArgument, msg.into())
}

/// The pages at 0-based `indices`, each once, in document order.
fn selected(doc: &Document, indices: &[usize]) -> Result<Vec<Page>> {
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
fn own_dict(doc: &Document, page: &Page) -> Dict {
    match doc.get(page.id) {
        Ok(Object::Dict(d)) => d.clone(),
        _ => page.dict.clone(),
    }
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
        let gone: BTreeSet<ObjId> = selected(self, pages)?.iter().map(|p| p.id).collect();
        let tree = self.page_tree()?;
        let kept: Vec<Page> = tree
            .pages
            .iter()
            .filter(|p| !gone.contains(&p.id))
            .cloned()
            .collect();
        if kept.is_empty() {
            return Err(invalid("cannot delete every page"));
        }
        let leaves: Vec<(ObjId, Dict)> = kept
            .iter()
            .map(|p| {
                let mut d = own_dict(self, p);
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
        let root = self.add(Object::Null)?;
        crate::merge::build_tree_at(self, root, leaves)?;
        for id in &gone {
            self.set(*id, Object::Null);
        }
        // Point the catalog at the new tree.
        match self.trailer().get(b"Root") {
            Some(Object::Ref(cat_id)) => {
                let cat_id = *cat_id;
                let mut cat = self.catalog()?.clone();
                cat.insert(Name::from("Pages"), Object::Ref(root));
                self.set(cat_id, Object::Dict(cat));
            }
            _ => {
                let mut cat = self.catalog()?.clone();
                cat.insert(Name::from("Pages"), Object::Ref(root));
                self.trailer_mut()
                    .insert(Name::from("Root"), Object::Dict(cat));
            }
        }
        Ok(())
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
