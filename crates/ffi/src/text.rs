//! Text with options, structured text and search (#126, #127, D151).

use std::ffi::c_char;
use std::fmt::Write as _;

use quire_pdf::text::Quad;
use quire_pdf::{PatternOptions, SearchOptions, TextOptions, TextPage, TextPattern};

use crate::{
    QuireBuffer, QuireDoc, QuireStatus, Result, bad, doc_ref, guard, json_num, opt_str, out_ptr,
    page_index, read_options,
};

/// `QuireTextOptions::format`: plain text, each line followed by a
/// newline and a blank line after each block.
pub const QUIRE_TEXT_PLAIN: u32 = 0;
/// An HTML fragment with each block, line and styled span placed as on
/// the page (#127).
pub const QUIRE_TEXT_HTML: u32 = 1;

/// Options for `quire_page_text_with` and `quire_page_text_json`. Fill
/// with `quire_text_options_init`, then set fields.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct QuireTextOptions {
    /// `sizeof(QuireTextOptions)`, set by `quire_text_options_init`.
    pub struct_size: usize,
    /// Keep text drawn twice over itself (fake bold) once. Default true.
    pub dedupe: bool,
    /// Keep ligature characters (U+FB01 ...) instead of spelling them out.
    /// Default false.
    pub ligatures: bool,
    /// Order blocks by layout (columns) instead of the order the content
    /// draws them. Default true.
    pub reading_order: bool,
    /// Plain text only: join words broken across lines with a hyphen
    /// (D106). Default false.
    pub dehyphenate: bool,
    /// `quire_page_text_with` only: a `QUIRE_TEXT_*` value. Default
    /// `QUIRE_TEXT_PLAIN`.
    pub format: u32,
}

impl Default for QuireTextOptions {
    fn default() -> Self {
        let t = TextOptions::default();
        QuireTextOptions {
            struct_size: size_of::<QuireTextOptions>(),
            dedupe: t.dedupe,
            ligatures: t.ligatures,
            reading_order: t.reading_order,
            dehyphenate: false,
            format: QUIRE_TEXT_PLAIN,
        }
    }
}

/// Fill `opts` with the defaults and its `struct_size`.
///
/// # Safety
/// `opts` is NULL or valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_text_options_init(opts: *mut QuireTextOptions) {
    // SAFETY: per this function's contract.
    if let Some(o) = unsafe { opts.as_mut() } {
        *o = QuireTextOptions::default();
    }
}

impl QuireTextOptions {
    fn engine(&self) -> TextOptions {
        TextOptions {
            dedupe: self.dedupe,
            ligatures: self.ligatures,
            reading_order: self.reading_order,
        }
    }
}

/// Page `page`'s text (#126) with options, as plain text or HTML, UTF-8
/// and not NUL-terminated. `opts` may be NULL for the defaults, which is
/// `quire_page_text`.
///
/// # Safety
/// `doc` is a live handle; `opts` is NULL or a struct filled by
/// `quire_text_options_init`; `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_page_text_with(
    doc: *const QuireDoc,
    page: u32,
    opts: *const QuireTextOptions,
    out: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        // SAFETY: per this function's contract.
        let o = unsafe { read_options(opts, QuireTextOptions::default()) }?;
        let html = match o.format {
            QUIRE_TEXT_PLAIN => false,
            QUIRE_TEXT_HTML => true,
            _ => return Err(bad("format is a QUIRE_TEXT_* value")),
        };
        if html && o.dehyphenate {
            return Err(bad("dehyphenate applies to plain text only"));
        }
        let t = d.doc.page_text(page_index(page)?, &o.engine())?;
        let s = if html {
            t.to_html()
        } else if o.dehyphenate {
            t.text_dehyphenated()
        } else {
            t.text()
        };
        *out = QuireBuffer::from_vec(s.into_bytes());
        Ok(())
    })
}

/// Page `page`'s structured text (#126) as UTF-8 JSON: `{"width",
/// "height", "blocks": [{"bbox", "lines": [{"bbox", "dir", "vertical",
/// "text", "spans": [{"font", "bold", "italic", "mono", "serif", "size",
/// "color", "text"}]}]}]}`, boxes in displayed-page coordinates (points,
/// origin top-left, y down, after rotation). With `chars`, each span also
/// has `chars`: every character with its `quad` and `origin`. `opts` may
/// be NULL; its `format` and `dehyphenate` must be left at their defaults.
///
/// # Safety
/// As `quire_page_text_with`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_page_text_json(
    doc: *const QuireDoc,
    page: u32,
    opts: *const QuireTextOptions,
    chars: bool,
    out: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        // SAFETY: per this function's contract.
        let o = unsafe { read_options(opts, QuireTextOptions::default()) }?;
        if o.format != QUIRE_TEXT_PLAIN || o.dehyphenate {
            return Err(bad("format and dehyphenate don't apply to structured text"));
        }
        let t = d.doc.page_text(page_index(page)?, &o.engine())?;
        *out = QuireBuffer::from_vec(t.to_json(chars).into_bytes());
        Ok(())
    })
}

/// Search for `query` (UTF-8) (#127): case-insensitive unless
/// `case_sensitive`, whitespace and line breaks matching a space, and a
/// hyphen that ends a line optional. Searches every page, or only `page`
/// when it is not 0. The matches, in page and reading order, come back as
/// a UTF-8 JSON array of `{"page": n, "quads": [[x0, y0, x1, y1, x2, y2,
/// x3, y3], ...]}`, with `page` 1-based and one quad per line a match
/// touches (more where a line mixes directions and other text stands
/// between its parts), in the coordinates of `quire_page_text_json`.
///
/// # Safety
/// `doc` is a live handle; `query` is a NUL-terminated string; `out` is
/// valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_search(
    doc: *const QuireDoc,
    query: *const c_char,
    page: u32,
    case_sensitive: bool,
    out: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        // SAFETY: per this function's contract.
        let query = unsafe { opt_str(query, "query") }?.ok_or_else(|| bad("query is NULL"))?;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        let opts = SearchOptions { case_sensitive };
        *out = search_json(d, page, |t| t.search(&query, &opts))?;
        Ok(())
    })
}

/// Options for `quire_search_with`. Fill with `quire_search_options_init`,
/// then set fields.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct QuireSearchOptions {
    /// `sizeof(QuireSearchOptions)`, set by `quire_search_options_init`.
    pub struct_size: usize,
    /// The query is a regular expression, in the syntax of the Rust
    /// `regex` crate. Default false.
    pub pattern: bool,
    /// Match case exactly. Default false, for a pattern too.
    pub case_sensitive: bool,
    /// Take the accents off the page's text and off the query, so that
    /// "cafe" finds "Café"; a pattern's escapes stay as written. Default
    /// false.
    pub ignore_accents: bool,
    /// `pattern` only: keep line breaks, and let `^` and `$` match at them.
    /// Default false, when a line break reads as a space.
    pub multi_line: bool,
}

impl Default for QuireSearchOptions {
    fn default() -> Self {
        QuireSearchOptions {
            struct_size: size_of::<QuireSearchOptions>(),
            pattern: false,
            case_sensitive: false,
            ignore_accents: false,
            multi_line: false,
        }
    }
}

/// Fill `opts` with the defaults and its `struct_size`.
///
/// # Safety
/// `opts` is NULL or valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_search_options_init(opts: *mut QuireSearchOptions) {
    // SAFETY: per this function's contract.
    if let Some(o) = unsafe { opts.as_mut() } {
        *o = QuireSearchOptions::default();
    }
}

/// `quire_search` with options: a regular expression as the query, or
/// accents ignored (D296). The result is the same JSON. `opts` may be NULL
/// for the defaults, which is a case-insensitive `quire_search`.
///
/// A pattern sees the page as one string: words hyphenated across lines
/// joined, each run of whitespace one space (with `multi_line`, one `\n`
/// if it holds a line break), and none at either end. Matches of nothing,
/// or of spaces only, are skipped. Matching doesn't backtrack, so a
/// pattern can't take exponential time, and it may compile to 10 MB at
/// most; still limit the length of one from a stranger. A pattern that
/// isn't valid is an invalid-argument error, as is `multi_line` without
/// `pattern`.
///
/// # Safety
/// As `quire_search`; `opts` is NULL or a struct filled by
/// `quire_search_options_init`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_search_with(
    doc: *const QuireDoc,
    query: *const c_char,
    page: u32,
    opts: *const QuireSearchOptions,
    out: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        // SAFETY: per this function's contract.
        let query = unsafe { opt_str(query, "query") }?.ok_or_else(|| bad("query is NULL"))?;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        // SAFETY: per this function's contract.
        let o = unsafe { read_options(opts, QuireSearchOptions::default()) }?;
        if o.multi_line && !o.pattern {
            return Err(bad("multi_line applies to a pattern only"));
        }
        let plain = SearchOptions {
            case_sensitive: o.case_sensitive,
        };
        *out = if o.pattern {
            let pattern = TextPattern::new(
                &query,
                &PatternOptions {
                    case_sensitive: o.case_sensitive,
                    multi_line: o.multi_line,
                    ignore_accents: o.ignore_accents,
                },
            )?;
            search_json(d, page, |t| t.search_pattern(&pattern))?
        } else if o.ignore_accents {
            search_json(d, page, |t| t.search_ignoring_accents(&query, &plain))?
        } else {
            search_json(d, page, |t| t.search(&query, &plain))?
        };
        Ok(())
    })
}

/// What `find` matches on every page, or on `page` when it is not 0, as
/// `quire_search` gives it.
fn search_json(
    d: &QuireDoc,
    page: u32,
    find: impl Fn(&TextPage) -> Vec<Vec<Quad>>,
) -> Result<QuireBuffer> {
    let pages = if page == 0 {
        0..d.doc.page_tree()?.pages.len()
    } else {
        let i = page_index(page)?;
        i..i.saturating_add(1)
    };
    let mut s = String::from("[");
    let mut first = true;
    for i in pages {
        let t = d.doc.page_text(i, &TextOptions::default())?;
        for m in find(&t) {
            if !first {
                s.push(',');
            }
            first = false;
            let _ = write!(s, "{{\"page\":{},\"quads\":[", i.saturating_add(1));
            for (qi, q) in m.iter().enumerate() {
                if qi > 0 {
                    s.push(',');
                }
                s.push('[');
                for (k, (x, y)) in q.iter().enumerate() {
                    if k > 0 {
                        s.push(',');
                    }
                    json_num(&mut s, *x);
                    s.push(',');
                    json_num(&mut s, *y);
                }
                s.push(']');
            }
            s.push_str("]}");
        }
    }
    s.push(']');
    Ok(QuireBuffer::from_vec(s.into_bytes()))
}
