//! Word documents (D315).

use std::fmt::Write as _;

use quire_pdf::{DocxLayout, DocxMode, DocxOptions, DocxWarning};

use crate::{
    QuireBuffer, QuireDoc, QuireStatus, Result, bad, doc_ref, fonts, guard, json_str, out_ptr,
    page_list, read_options,
};

/// `QuireDocxOptions::mode`: `QUIRE_DOCX_FIXED` for a page that was laid out
/// freely, as an advertisement or a slide is, else `QUIRE_DOCX_FLOW`.
pub const QUIRE_DOCX_AUTO: u32 = 0;
/// Paragraphs, lists, tables and columns: text to edit.
pub const QUIRE_DOCX_FLOW: u32 = 1;
/// A picture of all but the text, and the text in boxes at its places: the
/// page as it looks.
pub const QUIRE_DOCX_FIXED: u32 = 2;

/// Options for `quire_to_docx`. Fill with `quire_docx_options_init`, then
/// set fields.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct QuireDocxOptions {
    /// `sizeof(QuireDocxOptions)`, set by `quire_docx_options_init`.
    pub struct_size: usize,
    /// A `QUIRE_DOCX_*` value. Default `QUIRE_DOCX_AUTO`.
    pub mode: u32,
    /// Start each page of the PDF on a new page. False lets the text run on,
    /// and joins paragraphs that go over a page's end. Default true.
    pub page_breaks: bool,
    /// Make headers and footers of what repeats at the top and bottom of the
    /// pages; false leaves it in the text. Default true.
    pub headers: bool,
    /// Also find tables with no lines, as in `QuireTableOptions`. Default
    /// false.
    pub borderless: bool,
    /// Name every font as the PDF does. False replaces a font that is not
    /// common on computers with Arial, Times New Roman or Courier New.
    /// Default false.
    pub keep_fonts: bool,
    /// The resolution of charts, drawings and other parts of a page that
    /// become pictures, 36 to 600. Default 200.
    pub picture_dpi: f64,
    /// `page_count` 1-based page numbers, in the order wanted (a page may
    /// repeat), or NULL and 0 for every page. Default NULL.
    pub pages: *const u32,
    pub page_count: usize,
    /// Most bytes each page's drawing and each of its pictures may take; a
    /// page over it is refused (`invalid-argument`). Default 256 MiB.
    pub max_bytes: usize,
}

impl Default for QuireDocxOptions {
    fn default() -> Self {
        let o = DocxOptions::default();
        QuireDocxOptions {
            struct_size: size_of::<QuireDocxOptions>(),
            mode: QUIRE_DOCX_AUTO,
            page_breaks: o.layout.page_breaks,
            headers: o.layout.headers,
            borderless: o.layout.borderless,
            keep_fonts: o.layout.keep_fonts,
            picture_dpi: o.layout.picture_dpi,
            pages: std::ptr::null(),
            page_count: 0,
            max_bytes: o.max_bytes,
        }
    }
}

/// Fill `opts` with the defaults and its `struct_size`.
///
/// # Safety
/// `opts` is NULL or valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_docx_options_init(opts: *mut QuireDocxOptions) {
    // SAFETY: per this function's contract.
    if let Some(o) = unsafe { opts.as_mut() } {
        *o = QuireDocxOptions::default();
    }
}

impl QuireDocxOptions {
    /// # Safety
    /// `pages` is NULL or valid for `page_count` values.
    unsafe fn engine(&self) -> Result<DocxOptions> {
        let mode = match self.mode {
            QUIRE_DOCX_AUTO => DocxMode::Auto,
            QUIRE_DOCX_FLOW => DocxMode::Flow,
            QUIRE_DOCX_FIXED => DocxMode::Fixed,
            _ => return Err(bad("mode is a QUIRE_DOCX_* value")),
        };
        let pages = if self.pages.is_null() && self.page_count == 0 {
            None
        } else {
            // SAFETY: per this function's contract.
            Some(unsafe { page_list(self.pages, self.page_count) }?)
        };
        Ok(DocxOptions {
            layout: DocxLayout {
                mode,
                page_breaks: self.page_breaks,
                headers: self.headers,
                borderless: self.borderless,
                picture_dpi: self.picture_dpi,
                keep_fonts: self.keep_fonts,
            },
            pages,
            max_bytes: self.max_bytes,
            ..DocxOptions::default()
        })
    }
}

fn warnings_json(warnings: &[DocxWarning]) -> Vec<u8> {
    let mut s = String::from("[");
    for (i, w) in warnings.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str("{\"code\":");
        json_str(&mut s, w.code);
        s.push_str(",\"msg\":");
        json_str(&mut s, &w.message);
        let _ = write!(s, ",\"page\":{}}}", w.page.saturating_add(1));
    }
    s.push(']');
    s.into_bytes()
}

/// The document as a Word file (`.docx`, D315) into `*out`: its text as
/// paragraphs, lists, tables, columns, headers and footers, with its
/// pictures. It uses the fonts of `quire_register_font` and the layers of
/// `quire_set_render_layers`. A page that can't be read is left empty, with
/// a warning. `warnings`, unless NULL, gets what couldn't be kept as a UTF-8
/// JSON array of `{"code", "msg", "page"}`, `page` 1-based; `code` is
/// `"page-as-picture"` (no text: run OCR first), `"unreadable-text"`,
/// `"hidden-text"` or `"page-failed"`. `opts` may be NULL for the defaults.
///
/// # Safety
/// `doc` is a live handle; `opts` is NULL or a struct filled by
/// `quire_docx_options_init` whose `pages` is valid for `page_count`
/// values; `out` is valid for writes; `warnings` is NULL or valid for
/// writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_to_docx(
    doc: *const QuireDoc,
    opts: *const QuireDocxOptions,
    out: *mut QuireBuffer,
    warnings: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let mut warnings = unsafe { warnings.as_mut() };
        if let Some(w) = warnings.as_deref_mut() {
            *w = QuireBuffer::EMPTY;
        }
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        // SAFETY: per this function's contract.
        let o = unsafe { read_options(opts, QuireDocxOptions::default()) }?;
        // SAFETY: per this function's contract.
        let mut o = unsafe { o.engine() }?;
        o.fonts = fonts();
        o.layers = d.layers.clone();
        let docx = d.doc.to_docx(&o)?;
        if let Some(w) = warnings {
            *w = QuireBuffer::from_vec(warnings_json(&docx.warnings));
        }
        *out = QuireBuffer::from_vec(docx.data);
        Ok(())
    })
}
