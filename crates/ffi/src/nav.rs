//! Metadata, outline, links, named destinations and page labels (D151).
//!
//! Reads come back as JSON, shaped as the JS API's values, except that
//! page numbers are 1-based here. Writes take C structs.

use std::collections::BTreeMap;
use std::ffi::c_char;
use std::fmt::Write as _;

use quire_pdf::{LabelStyle, Metadata, ObjId, OutlineItem, OutlineTarget, PageLabelRange, View};

use crate::{
    QuireBuffer, QuireDoc, QuireStatus, Result, bad, doc_mut, doc_ref, guard, json_num, json_str,
    opt_str, out_ptr, page_index,
};

// ---- Metadata ----

/// Document metadata for `quire_set_metadata` (D54): each field is a
/// UTF-8 string, or NULL to remove it. Dates are ISO 8601
/// (`2024-05-01T12:00:00Z`).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct QuireMetadata {
    pub title: *const c_char,
    pub author: *const c_char,
    pub subject: *const c_char,
    pub keywords: *const c_char,
    pub creator: *const c_char,
    pub producer: *const c_char,
    pub creation_date: *const c_char,
    pub mod_date: *const c_char,
}

/// The metadata (D54) as a UTF-8 JSON object: `title`, `author`,
/// `subject`, `keywords`, `creator`, `producer`, `creationDate` and
/// `modDate` (ISO 8601), each left out when absent.
///
/// # Safety
/// `doc` is a live handle; `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_metadata_json(
    doc: *const QuireDoc,
    out: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        let m = d.doc.metadata()?;
        let mut s = String::from("{");
        for (key, v) in [
            ("title", &m.title),
            ("author", &m.author),
            ("subject", &m.subject),
            ("keywords", &m.keywords),
            ("creator", &m.creator),
            ("producer", &m.producer),
            ("creationDate", &m.creation_date),
            ("modDate", &m.mod_date),
        ] {
            if let Some(v) = v {
                if s.len() > 1 {
                    s.push(',');
                }
                json_str(&mut s, key);
                s.push(':');
                json_str(&mut s, v);
            }
        }
        s.push('}');
        *out = QuireBuffer::from_vec(s.into_bytes());
        Ok(())
    })
}

/// Replace the metadata (D54): each non-NULL field is set, each NULL one
/// removed.
///
/// # Safety
/// `doc` is a live handle; `m` points to a `QuireMetadata` whose fields
/// are NULL or NUL-terminated strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_set_metadata(
    doc: *mut QuireDoc,
    m: *const QuireMetadata,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let m = unsafe { m.as_ref() }.ok_or_else(|| bad("metadata is NULL"))?;
        // SAFETY: each field is NULL or a string, per the contract.
        let s = |p, what| unsafe { opt_str(p, what) };
        let meta = Metadata {
            title: s(m.title, "title")?,
            author: s(m.author, "author")?,
            subject: s(m.subject, "subject")?,
            keywords: s(m.keywords, "keywords")?,
            creator: s(m.creator, "creator")?,
            producer: s(m.producer, "producer")?,
            creation_date: s(m.creation_date, "creation_date")?,
            mod_date: s(m.mod_date, "mod_date")?,
        };
        // SAFETY: per this function's contract.
        let d = unsafe { doc_mut(doc) }?;
        d.doc.set_metadata(&meta)
    })
}

// ---- Targets ----

/// `QuireTarget::kind`: nowhere (an outline heading for its children).
pub const QUIRE_TARGET_NONE: u32 = 0;
/// A page of the document, shown as `view`.
pub const QUIRE_TARGET_PAGE: u32 = 1;
/// A URI.
pub const QUIRE_TARGET_URI: u32 = 2;
/// Something Quire reads but does not model (another action, or a
/// destination that names no page). Only in outline items read from the
/// document, which keep it through their `id`.
pub const QUIRE_TARGET_OTHER: u32 = 3;

/// `QuireTarget::view`, with the `view_nums` each uses (NaN for null,
/// which keeps the viewer's current value): the whole page in the window.
pub const QUIRE_VIEW_FIT: u32 = 0;
/// `left`, `top`, `zoom` (1 = 100%).
pub const QUIRE_VIEW_XYZ: u32 = 1;
/// The page width in the window; `top`.
pub const QUIRE_VIEW_FIT_H: u32 = 2;
/// The page height in the window; `left`.
pub const QUIRE_VIEW_FIT_V: u32 = 3;
/// A rectangle in the window: `left`, `bottom`, `right`, `top`, all
/// required.
pub const QUIRE_VIEW_FIT_R: u32 = 4;
/// The page's content bounding box in the window.
pub const QUIRE_VIEW_FIT_B: u32 = 5;
/// Its width; `top`.
pub const QUIRE_VIEW_FIT_BH: u32 = 6;
/// Its height; `left`.
pub const QUIRE_VIEW_FIT_BV: u32 = 7;

/// Where an outline item or a link leads.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct QuireTarget {
    /// A `QUIRE_TARGET_*` value.
    pub kind: u32,
    /// With `QUIRE_TARGET_PAGE`: the page, 1-based.
    pub page: u32,
    /// With `QUIRE_TARGET_PAGE`: a `QUIRE_VIEW_*` value (0 is Fit).
    pub view: u32,
    /// The view's numbers, in the order its `QUIRE_VIEW_*` comment gives;
    /// NaN is null.
    pub view_nums: [f64; 4],
    /// With `QUIRE_TARGET_URI`: the URI (UTF-8).
    pub uri: *const c_char,
}

fn view_of(kind: u32, nums: [f64; 4]) -> Result<View> {
    let [a, b, c, d] = nums.map(|x| (!x.is_nan()).then_some(x));
    let req = |v: Option<f64>| v.ok_or_else(|| bad("FitR needs left, bottom, right and top"));
    Ok(match kind {
        QUIRE_VIEW_FIT => View::Fit,
        QUIRE_VIEW_XYZ => View::Xyz {
            left: a,
            top: b,
            zoom: c,
        },
        QUIRE_VIEW_FIT_H => View::FitH { top: a },
        QUIRE_VIEW_FIT_V => View::FitV { left: a },
        QUIRE_VIEW_FIT_R => View::FitR {
            left: req(a)?,
            bottom: req(b)?,
            right: req(c)?,
            top: req(d)?,
        },
        QUIRE_VIEW_FIT_B => View::FitB,
        QUIRE_VIEW_FIT_BH => View::FitBH { top: a },
        QUIRE_VIEW_FIT_BV => View::FitBV { left: a },
        _ => return Err(bad("view is a QUIRE_VIEW_* value")),
    })
}

impl QuireTarget {
    /// # Safety
    /// `uri` is NULL or a NUL-terminated string.
    unsafe fn engine(&self) -> Result<OutlineTarget> {
        Ok(match self.kind {
            QUIRE_TARGET_NONE => OutlineTarget::None,
            QUIRE_TARGET_PAGE => OutlineTarget::Page {
                page: page_index(self.page)?,
                view: view_of(self.view, self.view_nums)?,
            },
            QUIRE_TARGET_URI => OutlineTarget::Uri(
                // SAFETY: per this function's contract.
                unsafe { opt_str(self.uri, "uri") }?
                    .ok_or_else(|| bad("a URI target needs uri"))?,
            ),
            QUIRE_TARGET_OTHER => OutlineTarget::Other,
            _ => return Err(bad("kind is a QUIRE_TARGET_* value")),
        })
    }
}

/// A target's JSON fields, each after a comma: `"page"` (1-based) and
/// `"view"`, `"uri"`, or `"other":true`; nothing for no target.
fn target_json(s: &mut String, target: &OutlineTarget) {
    match target {
        OutlineTarget::Page { page, view } => {
            let _ = write!(s, ",\"page\":{},\"view\":", page.saturating_add(1));
            view_json(s, view);
        }
        OutlineTarget::Uri(u) => {
            s.push_str(",\"uri\":");
            json_str(s, u);
        }
        OutlineTarget::Other => s.push_str(",\"other\":true"),
        _ => {}
    }
}

fn view_json(s: &mut String, view: &View) {
    let (name, keys, vals): (&str, &[&str], [Option<f64>; 4]) = match *view {
        View::Xyz { left, top, zoom } => ("XYZ", &["left", "top", "zoom"], [left, top, zoom, None]),
        View::Fit => ("Fit", &[], [None; 4]),
        View::FitH { top } => ("FitH", &["top"], [top, None, None, None]),
        View::FitV { left } => ("FitV", &["left"], [left, None, None, None]),
        View::FitR {
            left,
            bottom,
            right,
            top,
        } => (
            "FitR",
            &["left", "bottom", "right", "top"],
            [Some(left), Some(bottom), Some(right), Some(top)],
        ),
        View::FitB => ("FitB", &[], [None; 4]),
        View::FitBH { top } => ("FitBH", &["top"], [top, None, None, None]),
        View::FitBV { left } => ("FitBV", &["left"], [left, None, None, None]),
    };
    s.push_str("{\"type\":");
    json_str(s, name);
    for (k, v) in keys.iter().zip(vals) {
        s.push(',');
        json_str(s, k);
        s.push(':');
        match v {
            Some(x) => json_num(s, x),
            None => s.push_str("null"),
        }
    }
    s.push('}');
}

// ---- Outline ----

/// One outline item for `quire_set_outline`, which takes the tree
/// flattened in preorder (each item, then its children).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct QuireOutlineItem {
    /// UTF-8.
    pub title: *const c_char,
    /// Depth: 0 for a top-level item, its parent's plus 1 for a child.
    pub level: u32,
    /// The `id` this item was read with from `quire_outline_json`, so it
    /// keeps what Quire does not model; 0 for a new item.
    pub id: u32,
    /// Children shown when the outline opens.
    pub open: bool,
    pub bold: bool,
    pub italic: bool,
    /// Whether `color` applies; otherwise the default (black).
    pub has_color: bool,
    /// Text colour, RGB 0–1.
    pub color: [f64; 3],
    pub target: QuireTarget,
}

fn outline_json(s: &mut String, items: &[OutlineItem]) {
    s.push('[');
    for (i, it) in items.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push('{');
        if let Some(id) = it.id {
            let _ = write!(s, "\"id\":{},", id.num);
        }
        s.push_str("\"title\":");
        json_str(s, &it.title);
        target_json(s, &it.target);
        let _ = write!(
            s,
            ",\"open\":{},\"bold\":{},\"italic\":{}",
            it.open, it.bold, it.italic
        );
        if let Some(c) = it.color {
            s.push_str(",\"color\":[");
            for (k, v) in c.iter().enumerate() {
                if k > 0 {
                    s.push(',');
                }
                json_num(s, *v);
            }
            s.push(']');
        }
        s.push_str(",\"children\":");
        outline_json(s, &it.children);
        s.push('}');
    }
    s.push(']');
}

/// The outline (bookmarks, D60) as a UTF-8 JSON array of items: `id`
/// (when read from the file), `title`, `open`, `bold`, `italic`, `color`
/// (`[r, g, b]`, when set), `children`, and the target: `page` (1-based)
/// and `view` (`{"type": "XYZ", "left": ..., "top": ..., "zoom": ...}`,
/// null for unset numbers), `uri`, `other: true`, or none of these.
///
/// # Safety
/// `doc` is a live handle; `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_outline_json(
    doc: *const QuireDoc,
    out: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        let mut s = String::new();
        outline_json(&mut s, &d.doc.outline()?);
        *out = QuireBuffer::from_vec(s.into_bytes());
        Ok(())
    })
}

/// Replace the outline with `items[0..count]`, a tree flattened in
/// preorder; NULL and 0 remove it (D60). Insert, delete, move and retitle
/// by editing the tree `quire_outline_json` returns.
///
/// # Safety
/// `doc` is a live handle; `items` is NULL or valid for `count` items
/// whose strings are NULL or NUL-terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_set_outline(
    doc: *mut QuireDoc,
    items: *const QuireOutlineItem,
    count: usize,
) -> QuireStatus {
    guard(|| {
        let items: &[QuireOutlineItem] = if count == 0 {
            &[]
        } else if items.is_null() {
            return Err(bad("items is NULL"));
        } else {
            // SAFETY: non-null and valid for `count` items per the contract.
            unsafe { std::slice::from_raw_parts(items, count) }
        };
        // SAFETY: per this function's contract.
        let d = unsafe { doc_mut(doc) }?;
        // Object numbers back to ids, with generations from the current
        // outline.
        let mut known = BTreeMap::new();
        let current = d.doc.outline()?;
        let mut stack: Vec<&OutlineItem> = current.iter().collect();
        while let Some(i) = stack.pop() {
            if let Some(id) = i.id {
                known.insert(id.num, id);
            }
            stack.extend(i.children.iter());
        }
        // `path[d]` is the open item at depth d; finished items move into
        // their parent's children (or `tops`).
        let mut tops: Vec<OutlineItem> = Vec::new();
        let mut path: Vec<OutlineItem> = Vec::new();
        fn close(path: &mut Vec<OutlineItem>, tops: &mut Vec<OutlineItem>) {
            if let Some(done) = path.pop() {
                match path.last_mut() {
                    Some(p) => p.children.push(done),
                    None => tops.push(done),
                }
            }
        }
        for it in items {
            let level = it.level as usize;
            if level > path.len() {
                return Err(bad("outline levels skip a level"));
            }
            while path.len() > level {
                close(&mut path, &mut tops);
            }
            // SAFETY: strings are NULL or NUL-terminated per the contract.
            let title = unsafe { opt_str(it.title, "title") }?
                .ok_or_else(|| bad("outline item title is NULL"))?;
            // SAFETY: as above.
            let mut item = OutlineItem::new(title, unsafe { it.target.engine() }?);
            item.open = it.open;
            item.bold = it.bold;
            item.italic = it.italic;
            item.color = it.has_color.then_some(it.color);
            if it.id != 0 {
                item.id = Some(known.get(&it.id).copied().unwrap_or(ObjId {
                    num: it.id,
                    generation: 0,
                }));
            }
            path.push(item);
        }
        while !path.is_empty() {
            close(&mut path, &mut tops);
        }
        d.doc.set_outline(&tops)
    })
}

// ---- Links ----

/// The links of page `page` (#130) as a UTF-8 JSON array, in annotation
/// order: `id` (for `quire_delete_link`, when the link is its own
/// object), `rect` (`[x0, y0, x1, y1]` in PDF points, default user space)
/// and the target fields of `quire_outline_json` items. Named
/// destinations are resolved to their page.
///
/// # Safety
/// `doc` is a live handle; `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_links_json(
    doc: *const QuireDoc,
    page: u32,
    out: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        let links = d.doc.links(page_index(page)?)?;
        let mut s = String::from("[");
        for (i, l) in links.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            s.push('{');
            if let Some(id) = l.id {
                let _ = write!(s, "\"id\":{},", id.num);
            }
            s.push_str("\"rect\":[");
            for (k, v) in l.rect.iter().enumerate() {
                if k > 0 {
                    s.push(',');
                }
                json_num(&mut s, *v);
            }
            s.push(']');
            target_json(&mut s, &l.target);
            s.push('}');
        }
        s.push(']');
        *out = QuireBuffer::from_vec(s.into_bytes());
        Ok(())
    })
}

/// Add a borderless link on page `page` over `rect[0..4]` (`x0, y0, x1,
/// y1` in PDF points) to `target`, a page or a URI (#130). On success
/// `*id` is the new link's id.
///
/// # Safety
/// `doc` is a live handle; `rect` is valid for 4 values; `target` points
/// to a `QuireTarget` whose `uri` is NULL or NUL-terminated; `id` is valid
/// for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_add_link(
    doc: *mut QuireDoc,
    page: u32,
    rect: *const f64,
    target: *const QuireTarget,
    id: *mut u32,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let id = unsafe { out_ptr(id, "id") }?;
        *id = 0;
        if rect.is_null() {
            return Err(bad("rect is NULL"));
        }
        // SAFETY: non-null and valid for 4 values per the contract.
        let r = unsafe { rect.cast::<[f64; 4]>().read_unaligned() };
        // SAFETY: per this function's contract.
        let t = unsafe { target.as_ref() }.ok_or_else(|| bad("target is NULL"))?;
        if !matches!(t.kind, QUIRE_TARGET_PAGE | QUIRE_TARGET_URI) {
            return Err(bad("a link leads to a page or a URI"));
        }
        // SAFETY: `uri` is NULL or a string per the contract.
        let target = unsafe { t.engine() }?;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_mut(doc) }?;
        *id = d.doc.add_link(page_index(page)?, r, &target)?.num;
        Ok(())
    })
}

/// Delete link `id` (from `quire_links_json`) from page `page`.
///
/// # Safety
/// `doc` is a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_delete_link(doc: *mut QuireDoc, page: u32, id: u32) -> QuireStatus {
    guard(|| {
        if id == 0 {
            return Err(bad("link ids are positive"));
        }
        // SAFETY: per this function's contract.
        let d = unsafe { doc_mut(doc) }?;
        d.doc.delete_link(
            page_index(page)?,
            ObjId {
                num: id,
                generation: 0,
            },
        )
    })
}

/// The named destination `name` (UTF-8) as UTF-8 JSON, `{"page": n,
/// "view": {...}}` with `page` 1-based, or `null` when the document has
/// no such name or it leads to no page.
///
/// # Safety
/// `doc` is a live handle; `name` is a NUL-terminated string; `out` is
/// valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_destination_json(
    doc: *const QuireDoc,
    name: *const c_char,
    out: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        // SAFETY: per this function's contract.
        let name = unsafe { opt_str(name, "name") }?.ok_or_else(|| bad("name is NULL"))?;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        let s = match d.doc.named_destination(name.as_bytes()) {
            Some((page, view)) => {
                let mut s = String::new();
                target_json(&mut s, &OutlineTarget::Page { page, view });
                // `target_json` starts with a comma.
                s.replace_range(..1, "{");
                s.push('}');
                s
            }
            None => "null".to_owned(),
        };
        *out = QuireBuffer::from_vec(s.into_bytes());
        Ok(())
    })
}

// ---- Page labels ----

/// One range for `quire_set_page_labels` (#131).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct QuirePageLabelRange {
    /// The range's first page, 1-based.
    pub page: u32,
    /// `'D'` (1, 2), `'R'` (I, II), `'r'` (i, ii), `'A'` (A … Z, AA) or
    /// `'a'`; 0 for the prefix alone.
    pub style: c_char,
    /// UTF-8, or NULL for none.
    pub prefix: *const c_char,
    /// The number of the range's first page; 0 means 1.
    pub start: u32,
}

/// The page label ranges (#131) as a UTF-8 JSON array, by first page:
/// `{"page": n, "style": "r", "prefix": "A-", "start": 1}` with `page`
/// 1-based and `style` and `prefix` left out when absent; `[]` when the
/// document has none.
///
/// # Safety
/// `doc` is a live handle; `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_page_labels_json(
    doc: *const QuireDoc,
    out: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        let mut s = String::from("[");
        for (i, r) in d.doc.page_label_ranges().iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            let _ = write!(s, "{{\"page\":{}", r.start.saturating_add(1));
            if let Some(st) = r.style {
                let _ = write!(s, ",\"style\":\"{}\"", st.name());
            }
            if !r.prefix.is_empty() {
                s.push_str(",\"prefix\":");
                json_str(&mut s, &r.prefix);
            }
            let _ = write!(s, ",\"start\":{}}}", r.first);
        }
        s.push(']');
        *out = QuireBuffer::from_vec(s.into_bytes());
        Ok(())
    })
}

/// The label of page `page` ("iv", "A-3", ...) as UTF-8, not
/// NUL-terminated. Without page labels it is the page number; pages before
/// the first range have an empty label.
///
/// # Safety
/// `doc` is a live handle; `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_page_label(
    doc: *const QuireDoc,
    page: u32,
    out: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        *out = QuireBuffer::from_vec(d.doc.page_label(page_index(page)?)?.into_bytes());
        Ok(())
    })
}

/// Replace the page labels with `ranges[0..count]`; NULL and 0 remove
/// them. The first range starts at page 1 and the pages increase.
///
/// # Safety
/// `doc` is a live handle; `ranges` is NULL or valid for `count` ranges
/// whose `prefix` is NULL or NUL-terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_set_page_labels(
    doc: *mut QuireDoc,
    ranges: *const QuirePageLabelRange,
    count: usize,
) -> QuireStatus {
    guard(|| {
        let ranges: &[QuirePageLabelRange] = if count == 0 {
            &[]
        } else if ranges.is_null() {
            return Err(bad("ranges is NULL"));
        } else {
            // SAFETY: non-null and valid for `count` ranges per the contract.
            unsafe { std::slice::from_raw_parts(ranges, count) }
        };
        let mut out = Vec::with_capacity(ranges.len());
        for r in ranges {
            // `c_char` is signed on some targets: compare the byte.
            #[allow(clippy::cast_sign_loss)]
            let style = match r.style as u8 {
                0 => None,
                b => Some(
                    LabelStyle::from_name(&[b])
                        .ok_or_else(|| bad("style is 'D', 'R', 'r', 'A', 'a' or 0"))?,
                ),
            };
            let mut range = PageLabelRange::new(page_index(r.page)?, style);
            // SAFETY: NULL or a string per the contract.
            range.prefix = unsafe { opt_str(r.prefix, "prefix") }?.unwrap_or_default();
            range.first = r.start.max(1);
            out.push(range);
        }
        // SAFETY: per this function's contract.
        let d = unsafe { doc_mut(doc) }?;
        d.doc.set_page_labels(&out)
    })
}
