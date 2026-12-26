//! Tables and Markdown (D296).

use std::fmt::Write as _;

use quire_pdf::{MarkdownOptions, Table, TableOptions};

use crate::{
    QuireBuffer, QuireDoc, QuireStatus, doc_ref, guard, json_num, json_str, out_ptr, page_index,
    read_options,
};

/// Options for `quire_page_tables_json`. Fill with
/// `quire_table_options_init`, then set fields.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct QuireTableOptions {
    /// `sizeof(QuireTableOptions)`, set by `quire_table_options_init`.
    pub struct_size: usize,
    /// Keep text drawn twice over itself (fake bold) once. Default true.
    pub dedupe: bool,
    /// Keep ligature characters (U+FB01 ...) instead of spelling them out.
    /// Default false.
    pub ligatures: bool,
    /// Also find tables with no lines, from aligned columns of short text.
    /// Default false.
    pub borderless: bool,
}

impl Default for QuireTableOptions {
    fn default() -> Self {
        let t = TableOptions::default();
        QuireTableOptions {
            struct_size: size_of::<QuireTableOptions>(),
            dedupe: t.dedupe,
            ligatures: t.ligatures,
            borderless: t.borderless,
        }
    }
}

/// Fill `opts` with the defaults and its `struct_size`.
///
/// # Safety
/// `opts` is NULL or valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_table_options_init(opts: *mut QuireTableOptions) {
    // SAFETY: per this function's contract.
    if let Some(o) = unsafe { opts.as_mut() } {
        *o = QuireTableOptions::default();
    }
}

/// Options for `quire_page_markdown`. Fill with
/// `quire_markdown_options_init`, then set fields.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct QuireMarkdownOptions {
    /// `sizeof(QuireMarkdownOptions)`, set by `quire_markdown_options_init`.
    pub struct_size: usize,
    /// As in `QuireTableOptions`. Default true.
    pub dedupe: bool,
    /// As in `QuireTableOptions`. Default false.
    pub ligatures: bool,
    /// Order blocks by layout (columns) instead of the order the content
    /// draws them. Default true.
    pub reading_order: bool,
    /// As in `QuireTableOptions`. Default false.
    pub borderless: bool,
    /// Write tables as tables; false leaves their text as paragraphs.
    /// Default true.
    pub tables: bool,
}

impl Default for QuireMarkdownOptions {
    fn default() -> Self {
        let m = MarkdownOptions::default();
        QuireMarkdownOptions {
            struct_size: size_of::<QuireMarkdownOptions>(),
            dedupe: m.dedupe,
            ligatures: m.ligatures,
            reading_order: m.reading_order,
            borderless: m.borderless,
            tables: m.tables,
        }
    }
}

/// Fill `opts` with the defaults and its `struct_size`.
///
/// # Safety
/// `opts` is NULL or valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_markdown_options_init(opts: *mut QuireMarkdownOptions) {
    // SAFETY: per this function's contract.
    if let Some(o) = unsafe { opts.as_mut() } {
        *o = QuireMarkdownOptions::default();
    }
}

fn json_box(s: &mut String, b: [f64; 4]) {
    s.push('[');
    for (i, v) in b.into_iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        json_num(s, v);
    }
    s.push(']');
}

fn tables_json(tables: &[Table]) -> String {
    let mut s = String::from("[");
    for (i, t) in tables.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str("{\"bbox\":");
        json_box(&mut s, t.bbox);
        let _ = write!(
            s,
            ",\"borders\":\"{}\",\"columnCount\":{},\"rows\":[",
            t.borders.as_str(),
            t.column_count
        );
        for (r, row) in t.rows.iter().enumerate() {
            s.push_str(if r > 0 { ",[" } else { "[" });
            for (k, text) in row.iter().enumerate() {
                if k > 0 {
                    s.push(',');
                }
                json_str(&mut s, text);
            }
            s.push(']');
        }
        s.push_str("],\"cells\":[");
        for (n, c) in t.cells.iter().enumerate() {
            if n > 0 {
                s.push(',');
            }
            let _ = write!(
                s,
                "{{\"row\":{},\"column\":{},\"rowSpan\":{},\"columnSpan\":{},\"bbox\":",
                c.row, c.column, c.row_span, c.column_span
            );
            json_box(&mut s, c.bbox);
            s.push_str(",\"text\":");
            json_str(&mut s, &c.text);
            s.push('}');
        }
        s.push_str("]}");
    }
    s.push(']');
    s
}

/// Page `page`'s tables, top to bottom, as a UTF-8 JSON array of
/// `{"bbox", "borders", "columnCount", "rows", "cells": [{"row", "column",
/// "rowSpan", "columnSpan", "bbox", "text"}]}`. `borders` is `"grid"`
/// (crossing lines), `"rows"` (horizontal rules only) or `"none"`; `rows`
/// holds the text of every position, a merged cell's at its top left.
/// `row` and `column` are 0-based; boxes are `[x0, y0, x1, y1]` in the
/// coordinates of `quire_page_text_json`. `opts` may be NULL for the
/// defaults.
///
/// # Safety
/// `doc` is a live handle; `opts` is NULL or a struct filled by
/// `quire_table_options_init`; `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_page_tables_json(
    doc: *const QuireDoc,
    page: u32,
    opts: *const QuireTableOptions,
    out: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        // SAFETY: per this function's contract.
        let o = unsafe { read_options(opts, QuireTableOptions::default()) }?;
        let tables = d.doc.page_tables(
            page_index(page)?,
            &TableOptions {
                dedupe: o.dedupe,
                ligatures: o.ligatures,
                borderless: o.borderless,
            },
        )?;
        *out = QuireBuffer::from_vec(tables_json(&tables).into_bytes());
        Ok(())
    })
}

/// Page `page` as GitHub Flavored Markdown, UTF-8 and not NUL-terminated:
/// headings, paragraphs, lists, tables, code blocks, bold, italic, and web
/// and mail links. Text is escaped so that it can't add markup. Empty for
/// a page with no text, else ending in one newline. `opts` may be NULL for
/// the defaults.
///
/// # Safety
/// `doc` is a live handle; `opts` is NULL or a struct filled by
/// `quire_markdown_options_init`; `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_page_markdown(
    doc: *const QuireDoc,
    page: u32,
    opts: *const QuireMarkdownOptions,
    out: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        // SAFETY: per this function's contract.
        let o = unsafe { read_options(opts, QuireMarkdownOptions::default()) }?;
        let md = d.doc.page_markdown(
            page_index(page)?,
            &MarkdownOptions {
                dedupe: o.dedupe,
                ligatures: o.ligatures,
                reading_order: o.reading_order,
                borderless: o.borderless,
                tables: o.tables,
            },
        )?;
        *out = QuireBuffer::from_vec(md.into_bytes());
        Ok(())
    })
}
