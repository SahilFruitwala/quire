//! A PDF as a Word document (D315): [`Document::to_docx`].
//!
//! Each page gives its text ([`crate::text`]), its links and its drawing as
//! SVG ([`crate::render::svg`]). [`drawing`] reads the lines, shapes and
//! images back out of the SVG, [`layout`] makes paragraphs, lists, tables,
//! columns, pictures, headers and footers of it all ([`model`]), and
//! [`write`] writes those as WordprocessingML in a ZIP.
//!
//! [`DocxWriter`] is the converter without a document, fed page by page. The
//! WebAssembly module runs it on what the JavaScript binding gives, so that
//! there is one implementation.

mod convert;
mod drawing;
mod layout;
mod model;
#[cfg(test)]
mod tests;
mod write;

pub use convert::{DocxOptions, DocxWriter, picture_file, picture_window};

use crate::links::Link;
use crate::text::TextPage;

/// How the pages of the PDF become pages of the document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DocxMode {
    /// [`DocxMode::Fixed`] for a page that was laid out freely, as an
    /// advertisement, a newspaper or a slide is, else [`DocxMode::Flow`].
    #[default]
    Auto,
    /// Paragraphs, lists, tables and columns: text to edit.
    Flow,
    /// A picture of all but the text, and the text in boxes at its places:
    /// the page as it looks.
    Fixed,
}

/// What a [`DocxWriter`] does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DocxLayout {
    /// Text that flows, pages laid out as they are, or a choice for each
    /// page. Default [`DocxMode::Auto`].
    pub mode: DocxMode,
    /// Start each page of the PDF on a new page. False lets the text run
    /// on, and joins paragraphs that go over a page's end. Default true.
    pub page_breaks: bool,
    /// Make headers and footers of what repeats at the top and bottom of
    /// the pages; false leaves it in the text. Default true.
    pub headers: bool,
    /// As [`crate::TableOptions::borderless`]. Default false.
    pub borderless: bool,
    /// The resolution of charts, drawings and other parts of a page that
    /// become pictures, 36 to 600. Default 200.
    pub picture_dpi: f64,
    /// Name every font as the PDF does. False replaces a font that is not
    /// common on computers with Arial, Times New Roman or Courier New, its
    /// characters scaled to their widths in the PDF. Default false.
    pub keep_fonts: bool,
}

impl Default for DocxLayout {
    fn default() -> Self {
        DocxLayout {
            mode: DocxMode::Auto,
            page_breaks: true,
            headers: true,
            borderless: false,
            picture_dpi: 200.0,
            keep_fonts: false,
        }
    }
}

/// What a page gives a [`DocxWriter`].
#[derive(Debug)]
pub struct DocxPage<'a> {
    /// With the default [`crate::TextOptions`].
    pub text: TextPage,
    /// [`crate::Document::render_page_svg`], annotations and all.
    pub svg: &'a str,
    /// Links with their rectangles in displayed-page coordinates (origin top
    /// left, y down).
    pub links: Vec<Link>,
}

/// A part of the page to draw as a picture.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct DocxRegion {
    /// `[x0 y0 x1 y1]` in displayed-page points.
    pub rect: [f64; 4],
    /// Whether to draw the text too
    /// ([`crate::RenderOptions::text`]); false under text the document has.
    pub text: bool,
}

/// Something a conversion couldn't keep, with its 0-based page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocxWarning {
    /// `"page-as-picture"`, `"unreadable-text"`, `"hidden-text"` or
    /// `"page-failed"`.
    pub code: &'static str,
    pub message: String,
    pub page: usize,
}

/// A converted document.
#[derive(Debug)]
#[non_exhaustive]
pub struct Docx {
    pub data: Vec<u8>,
    pub warnings: Vec<DocxWarning>,
}
