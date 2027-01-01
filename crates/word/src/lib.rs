//! PDF to Word (D315) as a WebAssembly module of its own. It ships in the
//! codecs package, `@sahil_fruitwala/quire-pdf-codecs/word`, because the
//! main module has no room for it.
//!
//! [`Writer`] is the engine's `DocxWriter`. The main module reads the pages
//! and draws their pictures; the JavaScript between the two hands each page
//! over as flat arrays, whose lengths are all checked here.

use std::sync::Arc;

use quire_pdf::font::FontStyle;
use quire_pdf::{
    DocxLayout, DocxMode, DocxPage, DocxWriter, Error, ErrorKind, LimitKind, Link, Metadata,
    OutlineItem, OutlineTarget, PageInfo, Rect, Result, TextBlock, TextChar, TextFont, TextLine,
    TextPage, View,
};
use wasm_bindgen::prelude::*;

/// Engine errors cross as JSON strings, as in the main module; the JS
/// wrapper parses them into a `QuireError`.
fn to_js_err(e: Error) -> JsValue {
    let quote = |s: &str| {
        let mut out = String::from("\"");
        for c in s.chars() {
            match c {
                '"' | '\\' => out.extend(['\\', c]),
                c if u32::from(c) < 0x20 => out.push(' '),
                c => out.push(c),
            }
        }
        out.push('"');
        out
    };
    // The kinds the converter gives.
    let code = match e.kind {
        ErrorKind::InvalidArgument => "invalid-argument",
        ErrorKind::Unsupported => "unsupported",
        ErrorKind::Limit(LimitKind::Work) => "limit:work",
        _ => "internal",
    };
    JsValue::from_str(&format!(
        "{{\"code\":{},\"msg\":{}}}",
        quote(code),
        quote(e.message())
    ))
}

fn invalid(message: &str) -> Error {
    Error::new(ErrorKind::InvalidArgument, message.to_owned())
}

/// `values` as groups of `N`, one for each of `count` things.
fn groups<'a, T, const N: usize>(
    values: &'a [T],
    count: usize,
    what: &str,
) -> Result<&'a [[T; N]]> {
    let (groups, rest) = values.as_chunks::<N>();
    if groups.len() != count || !rest.is_empty() {
        return Err(invalid(&format!("{what} has the wrong length")));
    }
    Ok(groups)
}

/// The next `count` of `items`.
fn take<T>(items: &mut impl Iterator<Item = T>, count: u32) -> Result<Vec<T>> {
    let count = count as usize;
    // Not `with_capacity(count)`: the count is the caller's word.
    let taken: Vec<T> = items.by_ref().take(count).collect();
    if taken.len() != count {
        return Err(invalid("the counts add up to more than there is"));
    }
    Ok(taken)
}

fn rect([x0, y0, x1, y1]: [f64; 4]) -> Rect {
    Rect::new(x0, y0, x1, y1)
}

/// A page's text as columns: a number of lines for each block, a number of
/// characters for each line, and the characters of all lines in order.
struct Columns<'a> {
    size: &'a [f64],
    font_names: Vec<String>,
    font_flags: &'a [u8],
    block_boxes: &'a [f64],
    block_lines: &'a [u32],
    line_boxes: &'a [f64],
    line_chars: &'a [u32],
    chars: &'a str,
    char_boxes: &'a [f64],
    char_styles: &'a [u32],
}

impl Columns<'_> {
    fn text(self) -> Result<TextPage> {
        let &[width, height] = self.size else {
            return Err(invalid("size is [width, height]"));
        };
        if !(width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0) {
            return Err(invalid("size is [width, height], both above 0"));
        }
        if self.font_flags.len() != self.font_names.len() {
            return Err(invalid("fontFlags has the wrong length"));
        }
        let fonts: Vec<TextFont> = self
            .font_names
            .into_iter()
            .zip(self.font_flags)
            .map(|(name, &flags)| TextFont {
                name: Arc::from(name),
                style: FontStyle {
                    bold: flags & 1 != 0,
                    italic: flags & 2 != 0,
                    mono: flags & 4 != 0,
                    serif: flags & 8 != 0,
                },
            })
            .collect();
        let count = self.chars.chars().count();
        let boxes = groups::<_, 11>(self.char_boxes, count, "charBoxes")?;
        let styles = groups::<_, 3>(self.char_styles, count, "charStyles")?;
        let mut chars = Vec::with_capacity(count);
        for (c, (&b, &[font, colour, synthetic])) in
            self.chars.chars().zip(boxes.iter().zip(styles))
        {
            let [ax, ay, bx, by, cx, cy, dx, dy, x, y, size] = b;
            let font = font as usize;
            if font >= fonts.len() {
                return Err(invalid("a character's font is not among the fonts"));
            }
            chars.push(TextChar {
                c,
                quad: [(ax, ay), (bx, by), (cx, cy), (dx, dy)],
                origin: (x, y),
                size,
                font,
                colour,
                synthetic: synthetic != 0,
            });
        }
        let line_boxes = groups::<_, 7>(self.line_boxes, self.line_chars.len(), "lineBoxes")?;
        let mut chars = chars.into_iter();
        let mut lines = Vec::with_capacity(line_boxes.len());
        for (&[x0, y0, x1, y1, dx, dy, vertical], &n) in line_boxes.iter().zip(self.line_chars) {
            lines.push(TextLine {
                bbox: rect([x0, y0, x1, y1]),
                dir: (dx, dy),
                vertical: vertical != 0.0,
                chars: take(&mut chars, n)?,
            });
        }
        let block_boxes = groups::<_, 4>(self.block_boxes, self.block_lines.len(), "blockBoxes")?;
        let mut lines = lines.into_iter();
        let mut blocks = Vec::with_capacity(block_boxes.len());
        for (&b, &n) in block_boxes.iter().zip(self.block_lines) {
            blocks.push(TextBlock {
                bbox: rect(b),
                lines: take(&mut lines, n)?,
            });
        }
        if chars.next().is_some() || lines.next().is_some() {
            return Err(invalid("the counts add up to less than there is"));
        }
        Ok(TextPage {
            width,
            height,
            fonts,
            blocks,
        })
    }
}

/// A page's links as the engine takes them. `geometry` is `[x0, y0, x1, y1,
/// rotate, userUnit]` of the crop box, by which the `rects`, in the page's
/// user space, are turned into those of the page as shown. A link with no
/// page (-1) has its address in `uris`.
fn links(geometry: &[f64], rects: &[f64], pages: &[i32], uris: Vec<String>) -> Result<Vec<Link>> {
    let &[x0, y0, x1, y1, rotate, user_unit] = geometry else {
        return Err(invalid("geometry is [x0, y0, x1, y1, rotate, userUnit]"));
    };
    let crop_box = rect([x0, y0, x1, y1]);
    // Only the crop box, the turn and the unit are read.
    let info = PageInfo {
        media_box: crop_box,
        crop_box,
        bleed_box: crop_box,
        trim_box: crop_box,
        art_box: crop_box,
        rotate: rotate as i64,
        user_unit,
        width: 0.0,
        height: 0.0,
    };
    let rects = groups::<_, 4>(rects, pages.len(), "linkRects")?;
    if uris.len() != pages.len() {
        return Err(invalid("linkUris has the wrong length"));
    }
    Ok(rects
        .iter()
        .zip(pages)
        .zip(uris)
        .map(|((&r, &page), uri)| {
            let target = match usize::try_from(page) {
                Ok(page) => OutlineTarget::Page {
                    page,
                    view: View::Fit,
                },
                Err(_) => OutlineTarget::Uri(uri),
            };
            Link::unsaved(quire_pdf::displayed_rect(r, &info), target)
        })
        .collect())
}

/// The outline from its items in preorder, each with its depth from 0 and
/// its page, or -1.
fn outline(titles: Vec<String>, levels: &[u32], pages: &[i32]) -> Result<Vec<OutlineItem>> {
    // As `outline::MAX_OUTLINE_DEPTH`.
    const MAX_DEPTH: usize = quire_pdf::outline::MAX_OUTLINE_DEPTH;
    if levels.len() != titles.len() || pages.len() != titles.len() {
        return Err(invalid("the outline's arrays differ in length"));
    }
    // The item being read at each depth.
    let mut open: Vec<OutlineItem> = Vec::new();
    let mut roots = Vec::new();
    let close = |open: &mut Vec<OutlineItem>, roots: &mut Vec<OutlineItem>, depth: usize| {
        while open.len() > depth {
            let Some(item) = open.pop() else { break };
            match open.last_mut() {
                Some(parent) => parent.children.push(item),
                None => roots.push(item),
            }
        }
    };
    for ((title, &level), &page) in titles.into_iter().zip(levels).zip(pages) {
        let depth = level as usize;
        if depth > open.len() || depth >= MAX_DEPTH {
            return Err(invalid("an outline level is too deep"));
        }
        close(&mut open, &mut roots, depth);
        let target = match usize::try_from(page) {
            Ok(page) => OutlineTarget::Page {
                page,
                view: View::Fit,
            },
            Err(_) => OutlineTarget::None,
        };
        open.push(OutlineItem::new(title, target));
    }
    close(&mut open, &mut roots, 0);
    Ok(roots)
}

/// A page range such as `"1-3, 7"`, 1-based, as 0-based pages.
#[wasm_bindgen(js_name = parsePages)]
pub fn parse_pages(spec: &str, count: u32) -> Result<Vec<u32>, JsValue> {
    let count = usize::try_from(count).unwrap_or(usize::MAX);
    let pages = quire_pdf::parse_page_ranges(spec, count).map_err(to_js_err)?;
    Ok(pages
        .into_iter()
        .filter_map(|page| u32::try_from(page).ok())
        .collect())
}

/// Where to draw `rect` of a page of `size` points: `[x, y, width, height,
/// dpi]`, the first four in pixels of the whole page at that resolution.
#[wasm_bindgen(js_name = pictureWindow)]
pub fn picture_window(size: &[f64], rect: &[f64], dpi: f64) -> Result<Vec<f64>, JsValue> {
    let (&[width, height], &[x0, y0, x1, y1]) = (size, rect) else {
        return Err(to_js_err(invalid(
            "size is [width, height] and rect [x0, y0, x1, y1]",
        )));
    };
    let (window, dpi) = quire_pdf::picture_window([width, height], [x0, y0, x1, y1], dpi);
    let mut out: Vec<f64> = window.into_iter().map(f64::from).collect();
    out.push(dpi);
    Ok(out)
}

/// A converted document and what it couldn't keep, as columns.
#[wasm_bindgen(getter_with_clone)]
pub struct Done {
    pub data: Vec<u8>,
    pub codes: Vec<String>,
    pub messages: Vec<String>,
    /// 0-based, counting the pages given.
    pub pages: Vec<u32>,
}

/// The converter, fed page by page.
#[wasm_bindgen]
pub struct Writer(DocxWriter);

#[wasm_bindgen]
impl Writer {
    /// `mode`: 0 auto, 1 flow, 2 fixed.
    #[wasm_bindgen(constructor)]
    pub fn new(
        mode: u8,
        page_breaks: bool,
        headers: bool,
        borderless: bool,
        picture_dpi: f64,
        keep_fonts: bool,
    ) -> Result<Writer, JsValue> {
        let mode = match mode {
            0 => DocxMode::Auto,
            1 => DocxMode::Flow,
            2 => DocxMode::Fixed,
            _ => return Err(to_js_err(invalid("unknown mode"))),
        };
        DocxWriter::new(DocxLayout {
            mode,
            page_breaks,
            headers,
            borderless,
            picture_dpi,
            keep_fonts,
        })
        .map(Writer)
        .map_err(to_js_err)
    }

    /// Read a page; returns the parts of it to draw as pictures, five numbers
    /// each: `x0 y0 x1 y1 text`, `text` 1 to draw the text too. Each is to be
    /// given to `addPixels` in order before the next page.
    ///
    /// The text is columns (see the fields of `Columns`): `fontFlags` has
    /// bold 1, italic 2, mono 4 and serif 8; `lineBoxes` seven numbers a line
    /// (box, direction, vertical); `charBoxes` eleven a character (quad,
    /// origin, size); `charStyles` three (font, colour, synthetic).
    #[wasm_bindgen(js_name = addPage)]
    #[allow(clippy::too_many_arguments)]
    pub fn add_page(
        &mut self,
        size: &[f64],
        font_names: Vec<String>,
        font_flags: &[u8],
        block_boxes: &[f64],
        block_lines: &[u32],
        line_boxes: &[f64],
        line_chars: &[u32],
        chars: &str,
        char_boxes: &[f64],
        char_styles: &[u32],
        svg: &str,
        geometry: &[f64],
        link_rects: &[f64],
        link_pages: &[i32],
        link_uris: Vec<String>,
    ) -> Result<Vec<f64>, JsValue> {
        let columns = Columns {
            size,
            font_names,
            font_flags,
            block_boxes,
            block_lines,
            line_boxes,
            line_chars,
            chars,
            char_boxes,
            char_styles,
        };
        let page = DocxPage {
            text: columns.text().map_err(to_js_err)?,
            svg,
            links: links(geometry, link_rects, link_pages, link_uris).map_err(to_js_err)?,
        };
        let regions = self.0.add_page(page).map_err(to_js_err)?;
        Ok(regions
            .iter()
            .flat_map(|r| {
                let [x0, y0, x1, y1] = r.rect;
                [x0, y0, x1, y1, f64::from(u8::from(r.text))]
            })
            .collect())
    }

    /// The picture of the next region, as RGB pixels, row by row.
    #[wasm_bindgen(js_name = addPixels)]
    pub fn add_pixels(&mut self, rgb: &[u8], width: u32, height: u32) -> Result<(), JsValue> {
        let size = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(3));
        if width == 0 || height == 0 || size != Some(rgb.len()) {
            return Err(to_js_err(invalid(
                "pixels are width x height x 3 bytes, neither 0",
            )));
        }
        let (data, jpeg) = quire_pdf::picture_file(rgb, width, height);
        self.0.add_picture(data, jpeg).map_err(to_js_err)
    }

    /// The next region couldn't be drawn: a blank stands in for it.
    #[wasm_bindgen(js_name = pictureFailed)]
    pub fn picture_failed(&mut self, message: String) -> Result<(), JsValue> {
        self.0.picture_failed(message).map_err(to_js_err)
    }

    /// A page that couldn't be read: an empty one of its size, with a
    /// warning.
    #[wasm_bindgen(js_name = skipPage)]
    pub fn skip_page(&mut self, width: f64, height: f64, message: String) {
        self.0.skip_page(width, height, message);
    }

    /// Write the document. `meta` is `[title, author, subject, keywords,
    /// creationDate, modDate]`, "" for none; the outline is in preorder, each
    /// item with its depth from 0 and its page, or -1. The writer is used up.
    pub fn finish(
        self,
        meta: Vec<String>,
        titles: Vec<String>,
        levels: &[u32],
        pages: &[i32],
    ) -> Result<Done, JsValue> {
        let meta: [String; 6] = meta
            .try_into()
            .map_err(|_| to_js_err(invalid("meta is six strings")))?;
        let [title, author, subject, keywords, created, modified] =
            meta.map(|s| (!s.is_empty()).then_some(s));
        let meta = Metadata {
            title,
            author,
            subject,
            keywords,
            creation_date: created,
            mod_date: modified,
            ..Metadata::default()
        };
        let outline = outline(titles, levels, pages).map_err(to_js_err)?;
        let docx = self.0.finish(&meta, &outline).map_err(to_js_err)?;
        let warnings = &docx.warnings;
        Ok(Done {
            codes: warnings.iter().map(|w| w.code.to_owned()).collect(),
            messages: warnings.iter().map(|w| w.message.clone()).collect(),
            pages: warnings
                .iter()
                .map(|w| u32::try_from(w.page).unwrap_or(u32::MAX))
                .collect(),
            data: docx.data,
        })
    }
}
