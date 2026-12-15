//! Page selections in merge, and inserting and copying pages (D151).

use std::ffi::c_char;
use std::ptr;

use quire_pdf::{Document, ImposeOptions, MergeInput, MergeOptions, PageBox, Rect, Resize};

use crate::{
    QuireDoc, QuireStatus, Result, bad, doc_mut, doc_ref, guard, opt_str, out_ptr, page_index,
    read_options,
};

/// A page selection from C: `count` 1-based page numbers at `pages`, or a
/// range string `spec` (`"1, 3-5, 9-7"`; ranges may run backwards), at most one of them; `None` when
/// neither is given. Returns 0-based indices.
///
/// # Safety
/// `pages` is NULL or valid for `count` values; `spec` is NULL or a
/// NUL-terminated string.
pub(crate) unsafe fn selection(
    doc: &Document,
    pages: *const u32,
    count: usize,
    spec: *const c_char,
) -> Result<Option<Vec<usize>>> {
    // SAFETY: per this function's contract.
    let spec = unsafe { opt_str(spec, "spec") }?;
    match (spec, count) {
        (Some(_), 1..) => Err(bad("give pages or spec, not both")),
        (Some(spec), 0) => {
            let n = doc.page_tree()?.pages.len();
            Ok(Some(quire_pdf::parse_page_ranges(&spec, n)?))
        }
        (None, 0) => Ok(None),
        (None, _) => {
            if pages.is_null() {
                return Err(bad("pages is NULL"));
            }
            // SAFETY: non-null and valid for `count` values per the caller.
            let list = unsafe { std::slice::from_raw_parts(pages, count) };
            list.iter()
                .map(|&p| page_index(p))
                .collect::<Result<_>>()
                .map(Some)
        }
    }
}

/// One input of `quire_merge_with`.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct QuireMergeInput {
    /// The document to take pages from.
    pub doc: *const QuireDoc,
    /// `page_count` 1-based page numbers, in the order wanted (repeats
    /// allowed), or NULL and 0.
    pub pages: *const u32,
    pub page_count: usize,
    /// Or a 1-based range string such as `"1, 3-5, 9-7"` (ranges may run backwards); NULL for none.
    /// With neither `pages` nor `spec`, every page is taken.
    pub spec: *const c_char,
    /// The title of this input's bookmark when merging with bookmarks
    /// (UTF-8), or NULL for the document's title or a default.
    pub title: *const c_char,
}

/// Merge the selected pages of `inputs[0..count]`, in order, into a new
/// document (D16); with `bookmarks`, one outline item per input (D58),
/// titled by its `title`. The inputs are unchanged; one document may be
/// given more than once. On success `*out` is a new handle.
/// `quire_merge_with_options` adds more options.
///
/// # Safety
/// `inputs` is valid for `count` structs, each with a live `doc` and
/// `pages`, `spec` and `title` valid as their comments say; `out` is valid
/// for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_merge_with(
    inputs: *const QuireMergeInput,
    count: usize,
    bookmarks: bool,
    out: *mut *mut QuireDoc,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        unsafe { merge_inputs(inputs, count, bookmarks, false, out) }
    })
}

/// Options for `quire_merge_with_options`. Fill with
/// `quire_merge_options_init`, then set fields.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct QuireMergeOptions {
    /// `sizeof(QuireMergeOptions)`, set by `quire_merge_options_init`.
    pub struct_size: usize,
    /// One top-level outline item per input (D58), titled by its `title`.
    /// Default false.
    pub bookmarks: bool,
    /// Drop the logical structure tree (tagging), as for an untagged
    /// input: no `/StructTreeRoot`, and no structure keys on pages,
    /// annotations or XObjects. Marked content in the pages is left as
    /// is. Faster on tagged files, but the output is not tagged; no
    /// warning is issued (D190). Default false: the tree is kept.
    pub drop_structure_tree: bool,
}

impl Default for QuireMergeOptions {
    fn default() -> Self {
        let m = MergeOptions::default();
        QuireMergeOptions {
            struct_size: size_of::<QuireMergeOptions>(),
            bookmarks: m.bookmarks,
            drop_structure_tree: m.drop_structure_tree,
        }
    }
}

/// Fill `opts` with the defaults and its `struct_size`.
///
/// # Safety
/// `opts` is NULL or valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_merge_options_init(opts: *mut QuireMergeOptions) {
    // SAFETY: per this function's contract.
    if let Some(o) = unsafe { opts.as_mut() } {
        *o = QuireMergeOptions::default();
    }
}

/// `quire_merge_with` with an options struct. `opts` may be NULL for the
/// defaults: no bookmarks, the structure tree kept.
///
/// # Safety
/// `inputs` is valid for `count` structs, each with a live `doc` and
/// `pages`, `spec` and `title` valid as their comments say; `opts` is NULL
/// or a struct filled by `quire_merge_options_init`; `out` is valid for
/// writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_merge_with_options(
    inputs: *const QuireMergeInput,
    count: usize,
    opts: *const QuireMergeOptions,
    out: *mut *mut QuireDoc,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let o = unsafe { read_options(opts, QuireMergeOptions::default()) }?;
        // SAFETY: per this function's contract.
        unsafe { merge_inputs(inputs, count, o.bookmarks, o.drop_structure_tree, out) }
    })
}

/// The body of `quire_merge_with` and `quire_merge_with_options`.
///
/// # Safety
/// As for `quire_merge_with`.
unsafe fn merge_inputs(
    inputs: *const QuireMergeInput,
    count: usize,
    bookmarks: bool,
    drop_structure_tree: bool,
    out: *mut *mut QuireDoc,
) -> Result<()> {
    // SAFETY: per this function's contract.
    let out = unsafe { out_ptr(out, "out") }?;
    *out = ptr::null_mut();
    if count == 0 {
        return Err(bad("no documents to merge"));
    }
    if inputs.is_null() {
        return Err(bad("inputs is NULL"));
    }
    // SAFETY: non-null and valid for `count` structs per the contract.
    let inputs = unsafe { std::slice::from_raw_parts(inputs, count) };
    let mut docs = Vec::with_capacity(count);
    let mut pages = Vec::with_capacity(count);
    let mut titles = Vec::with_capacity(count);
    for i in inputs {
        // SAFETY: a live handle per the contract.
        let d = unsafe { doc_ref(i.doc) }?;
        // SAFETY: per the contract.
        pages.push(unsafe { selection(&d.doc, i.pages, i.page_count, i.spec) }?);
        // SAFETY: per the contract.
        titles.push(unsafe { opt_str(i.title, "title") }?);
        docs.push(d);
    }
    *out = merge(&docs, &pages, titles, bookmarks, drop_structure_tree)?;
    Ok(())
}

/// Merge `docs` (each with its page selection) into a new handle that
/// inherits their warnings (D17).
pub(crate) fn merge(
    docs: &[&QuireDoc],
    pages: &[Option<Vec<usize>>],
    titles: Vec<Option<String>>,
    bookmarks: bool,
    drop_structure_tree: bool,
) -> Result<*mut QuireDoc> {
    let inputs: Vec<MergeInput<'_>> = docs
        .iter()
        .zip(pages)
        .map(|(d, p)| MergeInput {
            doc: &d.doc,
            pages: p.as_deref(),
        })
        .collect();
    let mut opts = MergeOptions::default();
    opts.bookmarks = bookmarks;
    opts.drop_structure_tree = drop_structure_tree;
    opts.titles = titles;
    let merged = quire_pdf::merge_with(&inputs, &opts)?;
    let mut inherited = Vec::new();
    for d in docs {
        inherited.extend(d.inherited.iter().cloned());
        inherited.extend(d.doc.warnings());
    }
    Ok(QuireDoc::new(merged, inherited))
}

/// A 1-based insertion position (`1..=page count + 1`) as a 0-based index.
fn insert_at(doc: &Document, at: u32) -> Result<usize> {
    let n = doc.page_tree()?.pages.len();
    let i = page_index(at)?;
    if i > n {
        return Err(bad(&format!("at is 1-{}", n.saturating_add(1))));
    }
    Ok(i)
}

/// Insert a blank page so it becomes page `at` (1-based; page count + 1
/// appends) (D119). With `width` and `height` both 0 it takes the
/// displayed size of the page it goes before (the last page when
/// appending); otherwise both are its size in points.
///
/// # Safety
/// `doc` is a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_insert_blank_page(
    doc: *mut QuireDoc,
    at: u32,
    width: f64,
    height: f64,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let d = unsafe { doc_mut(doc) }?;
        let index = insert_at(&d.doc, at)?;
        let size = if width == 0.0 && height == 0.0 {
            None
        } else if width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0 {
            Some((width, height))
        } else {
            return Err(bad("width and height are both 0, or both positive"));
        };
        d.doc.insert_blank_page(index, size)
    })
}

/// Copy pages of `src` so the first becomes page `at` of `doc` (1-based;
/// page count + 1 appends) (D119). The pages are a selection as in
/// `QuireMergeInput` (`count` numbers at `pages`, or `spec`, or every
/// page with neither). `src` may be `doc` itself: the copies then share
/// the originals' content. Content, fonts and images are copied once per
/// call; each copy gets its own annotations. Links to pages not copied,
/// and form widgets, are left out (see the warnings).
///
/// # Safety
/// `doc` and `src` are live handles (possibly the same one); `pages` is
/// NULL or valid for `count` values; `spec` is NULL or a NUL-terminated
/// string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_insert_pages(
    doc: *mut QuireDoc,
    at: u32,
    src: *const QuireDoc,
    pages: *const u32,
    count: usize,
    spec: *const c_char,
) -> QuireStatus {
    guard(|| {
        if src.is_null() {
            return Err(bad("src is NULL"));
        }
        if ptr::eq(src, doc.cast_const()) {
            // SAFETY: per this function's contract; `src` is the same
            // handle, so no other reference to it is made.
            let d = unsafe { doc_mut(doc) }?;
            // SAFETY: per this function's contract.
            let sel = unsafe { selection(&d.doc, pages, count, spec) }?;
            let index = insert_at(&d.doc, at)?;
            let sel = match sel {
                Some(s) => s,
                None => (0..d.doc.page_tree()?.pages.len()).collect(),
            };
            return d.doc.copy_pages(index, &sel);
        }
        // SAFETY: per this function's contract; a different handle.
        let s = unsafe { doc_ref(src) }?;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_mut(doc) }?;
        // SAFETY: per this function's contract.
        let sel = match unsafe { selection(&s.doc, pages, count, spec) }? {
            Some(sel) => sel,
            None => (0..s.doc.page_tree()?.pages.len()).collect(),
        };
        let index = insert_at(&d.doc, at)?;
        d.doc.insert_pages_from(index, &s.doc, &sel)
    })
}

/// `quire_set_page_box` box kinds (ISO 32000-1 §14.11.2).
pub const QUIRE_BOX_MEDIA: u32 = 0;
pub const QUIRE_BOX_CROP: u32 = 1;
pub const QUIRE_BOX_BLEED: u32 = 2;
pub const QUIRE_BOX_TRIM: u32 = 3;
pub const QUIRE_BOX_ART: u32 = 4;

/// Set or remove one of the five page boxes on the selected pages (`count`
/// 1-based page numbers at `pages`, or `spec` range string) (D121). `rect`
/// is `[x0, y0, x1, y1]` in default user space, or NULL to remove the box
/// (not allowed for `QUIRE_BOX_MEDIA`).
///
/// # Safety
/// `doc` is a live handle; `pages` is NULL or valid for `count` values;
/// `spec` is NULL or a NUL-terminated string; `rect` is NULL or valid for 4
/// doubles.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_set_page_box(
    doc: *mut QuireDoc,
    pages: *const u32,
    count: usize,
    spec: *const c_char,
    box_kind: u32,
    rect: *const [f64; 4],
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let d = unsafe { doc_mut(doc) }?;
        // SAFETY: per this function's contract.
        let sel = unsafe { selection(&d.doc, pages, count, spec) }?
            .ok_or_else(|| bad("no pages selected"))?;
        let kind = match box_kind {
            QUIRE_BOX_MEDIA => PageBox::Media,
            QUIRE_BOX_CROP => PageBox::Crop,
            QUIRE_BOX_BLEED => PageBox::Bleed,
            QUIRE_BOX_TRIM => PageBox::Trim,
            QUIRE_BOX_ART => PageBox::Art,
            _ => return Err(bad("box_kind is a QUIRE_BOX_* value")),
        };
        // SAFETY: NULL or valid for 4 doubles per the contract.
        let rect = unsafe { rect.as_ref() }.map(|&[a, b, c, d]| Rect::new(a, b, c, d));
        d.doc.set_page_box(&sel, kind, rect)
    })
}

/// Resize the selected pages (`count` 1-based page numbers at `pages`, or
/// `spec` range string) along with their content (D121): by `scale` when
/// `scale > 0`, otherwise to `width` × `height` points as shown.
///
/// # Safety
/// `doc` is a live handle; `pages` is NULL or valid for `count` values;
/// `spec` is NULL or a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_resize_pages(
    doc: *mut QuireDoc,
    pages: *const u32,
    count: usize,
    spec: *const c_char,
    width: f64,
    height: f64,
    scale: f64,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let d = unsafe { doc_mut(doc) }?;
        // SAFETY: per this function's contract.
        let sel = unsafe { selection(&d.doc, pages, count, spec) }?
            .ok_or_else(|| bad("no pages selected"))?;
        let size = if scale > 0.0 {
            if width != 0.0 || height != 0.0 {
                return Err(bad("give width and height, or scale, not both"));
            }
            Resize::Scale(scale)
        } else {
            Resize::To(width, height)
        };
        d.doc.resize_pages(&sel, size)
    })
}

/// Options for `quire_impose`. Fill with `quire_impose_options_init`, then
/// set fields.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct QuireImposeOptions {
    /// `sizeof(QuireImposeOptions)`, set by `quire_impose_options_init`.
    pub struct_size: usize,
    /// Pages across each sheet, 1–16. Default 2.
    pub cols: u32,
    /// Pages down each sheet, 1–16. Default 1.
    pub rows: u32,
    /// Sheet width and height in points; both 0 fits the first page's
    /// displayed size into every cell. Default 0, 0.
    pub sheet_width: f64,
    pub sheet_height: f64,
    /// Margin around the cells, in points. Default 0.
    pub margin: f64,
    /// Gap between cells, in points. Default 0.
    pub gap: f64,
}

impl Default for QuireImposeOptions {
    fn default() -> Self {
        let o = ImposeOptions::default();
        QuireImposeOptions {
            struct_size: size_of::<QuireImposeOptions>(),
            cols: o.cols,
            rows: o.rows,
            sheet_width: 0.0,
            sheet_height: 0.0,
            margin: o.margin,
            gap: o.gap,
        }
    }
}

/// Fill `opts` with the defaults and its `struct_size`.
///
/// # Safety
/// `opts` is NULL or valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_impose_options_init(opts: *mut QuireImposeOptions) {
    // SAFETY: per this function's contract.
    if let Some(o) = unsafe { opts.as_mut() } {
        *o = QuireImposeOptions::default();
    }
}

/// Impose the selected pages of `src` (`count` 1-based page numbers at
/// `pages`, or `spec` range string, or every page with neither) onto N-up
/// sheets into a new document `*out` (D121). `opts` may be NULL for the
/// defaults (2×1, sheet fitted to the first page).
///
/// # Safety
/// `src` is a live handle; `pages` is NULL or valid for `count` values;
/// `spec` is NULL or a NUL-terminated string; `opts` is NULL or a struct
/// filled by `quire_impose_options_init`; `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_impose(
    src: *const QuireDoc,
    pages: *const u32,
    count: usize,
    spec: *const c_char,
    opts: *const QuireImposeOptions,
    out: *mut *mut QuireDoc,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = ptr::null_mut();
        // SAFETY: per this function's contract.
        let s = unsafe { doc_ref(src) }?;
        // SAFETY: per this function's contract.
        let sel = unsafe { selection(&s.doc, pages, count, spec) }?;
        // SAFETY: per this function's contract.
        let o = unsafe { read_options(opts, QuireImposeOptions::default()) }?;
        let sheet = if o.sheet_width == 0.0 && o.sheet_height == 0.0 {
            None
        } else if o.sheet_width > 0.0 && o.sheet_height > 0.0 {
            Some((o.sheet_width, o.sheet_height))
        } else {
            return Err(bad(
                "sheet_width and sheet_height are both 0, or both positive",
            ));
        };
        let imp = ImposeOptions {
            cols: o.cols,
            rows: o.rows,
            sheet,
            margin: o.margin,
            gap: o.gap,
        };
        let doc = quire_pdf::impose(&s.doc, sel.as_deref(), &imp)?;
        let mut inherited = s.inherited.clone();
        inherited.extend(s.doc.warnings());
        *out = QuireDoc::new(doc, inherited);
        Ok(())
    })
}
