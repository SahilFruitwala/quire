//! Organize pages in place (D42, D56): rotate, delete and reorder.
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

/// Give `pages` a new balanced page tree in the given order and point the
/// catalog at it. Inherited attributes are copied onto each page, since
/// the old intermediate nodes become unreachable and drop out of the save.
fn rebuild_tree(doc: &mut Document, pages: &[Page]) -> Result<()> {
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
        rebuild_tree(self, &kept)?;
        for id in &gone {
            self.set(*id, Object::Null);
        }
        Ok(())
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
        rebuild_tree(self, &pages)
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
