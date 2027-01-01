//! [`DocxWriter`], fed page by page, and [`Document::to_docx`], which reads
//! the pages of a document for it.

use std::collections::{HashMap, VecDeque};

use crate::codecs::Codecs;
use crate::document::Document;
use crate::error::{Error, ErrorKind, LimitKind, Result};
use crate::links::Link;
use crate::metadata::Metadata;
use crate::object::ObjId;
use crate::outline::{OutlineItem, OutlineTarget};
use crate::pagetree::PageInfo;
use crate::render::vector::VectorOptions;
use crate::render::{DEFAULT_MAX_RENDER_BYTES, FontSet, PixelFormat, RenderCache, RenderOptions};

use super::DocxMode;
use super::layout::store::Store;
use super::layout::{Input, Pages, analyse, assemble, png};
use super::model::{self, Doc, Picture};
use super::{Docx, DocxLayout, DocxPage, DocxRegion, DocxWarning, write};

/// The most pixels of one picture drawn from a page; a larger part is drawn
/// coarser.
const MAX_REGION_PIXELS: f64 = 25e6;
/// The longest side, in pixels, of a page that parts are drawn from.
const MAX_PAGE_SIDE: f64 = 30_000.0;

/// What [`Document::to_docx`] does.
#[derive(Debug, Clone, PartialEq)]
pub struct DocxOptions {
    pub layout: DocxLayout,
    /// The pages to convert (0-based), in this order; `None` is all.
    pub pages: Option<Vec<usize>>,
    /// As [`RenderOptions::fonts`].
    pub fonts: FontSet,
    /// As [`RenderOptions::codecs`].
    pub codecs: Codecs,
    /// As [`RenderOptions::layers`].
    pub layers: Vec<(ObjId, bool)>,
    /// As [`RenderOptions::max_bytes`], for each page's drawing and
    /// pictures.
    pub max_bytes: usize,
}

impl Default for DocxOptions {
    fn default() -> Self {
        DocxOptions {
            layout: DocxLayout::default(),
            pages: None,
            fonts: FontSet::default(),
            codecs: Codecs::default(),
            layers: Vec::new(),
            max_bytes: DEFAULT_MAX_RENDER_BYTES,
        }
    }
}

fn invalid(message: &str) -> Error {
    Error::new(ErrorKind::InvalidArgument, message.to_owned())
}

/// Makes a `.docx` of pages given one at a time.
#[derive(Default)]
pub struct DocxWriter {
    layout: DocxLayout,
    store: Store,
    pages: Pages,
    /// The pictures still to be added, and the quarter turns each takes.
    waiting: VecDeque<(usize, u8)>,
    warnings: Vec<DocxWarning>,
}

/// The links a document can keep, as the model has them.
fn model_links(links: Vec<Link>) -> Vec<([f64; 4], model::Link)> {
    links
        .into_iter()
        .filter_map(|l| {
            let target = match l.target {
                OutlineTarget::Uri(uri)
                    if uri.len() <= 4000 && crate::markdown::web_or_mail(&uri) =>
                {
                    model::Link::Web(uri)
                }
                OutlineTarget::Page { page, .. } => {
                    model::Link::Bookmark(format!("page_{}", page.saturating_add(1)))
                }
                _ => return None,
            };
            Some((l.rect, target))
        })
        .take(4000)
        .collect()
}

impl DocxWriter {
    pub fn new(layout: DocxLayout) -> Result<DocxWriter> {
        if !(36.0..=600.0).contains(&layout.picture_dpi) {
            return Err(invalid("picture dpi must be between 36 and 600"));
        }
        let mut writer = DocxWriter {
            layout,
            ..DocxWriter::default()
        };
        writer.store.fonts.keep = layout.keep_fonts;
        Ok(writer)
    }

    /// Read a page and return the parts of it to draw as pictures, each to
    /// be given to [`DocxWriter::add_picture`] in order before the next
    /// page. A link's page target counts the pages given to this writer.
    pub fn add_page(&mut self, page: DocxPage) -> Result<Vec<DocxRegion>> {
        if !self.waiting.is_empty() {
            return Err(invalid("a picture of the last page is still to be added"));
        }
        let at = self.pages.len();
        let links = model_links(page.links);
        let layout = self.layout;
        let input = |text, links, mode| Input {
            text,
            svg: page.svg,
            links,
            mode,
            borderless: layout.borderless,
            headers: layout.headers,
        };
        // Only a choice left open can be made again.
        let auto = layout.mode == DocxMode::Auto;
        let again = auto.then(|| (page.text.clone(), links.clone()));
        let mut analysed = analyse(input(page.text, links, layout.mode), &mut self.store);
        if analysed.spills()
            && let Some((text, links)) = again
        {
            analysed = analyse(input(text, links, DocxMode::Fixed), &mut self.store);
        }
        for &(code, message) in &analysed.warnings {
            self.warn(code, message.to_owned(), at);
        }
        if let Some(lost) = &analysed.lost {
            self.warn("text-check", lost.clone(), at);
        }
        self.waiting.extend(analysed.waiting.iter().copied());
        let regions = analysed.regions.clone();
        self.pages.push(analysed);
        Ok(regions)
    }

    fn warn(&mut self, code: &'static str, message: String, page: usize) {
        self.warnings.push(DocxWarning {
            code,
            message,
            page,
        });
    }

    /// The picture of the next region [`DocxWriter::add_page`] returned, as
    /// a PNG or JPEG file.
    pub fn add_picture(&mut self, data: Vec<u8>, jpeg: bool) -> Result<()> {
        let Some((index, quarters)) = self.waiting.pop_front() else {
            return Err(invalid("no picture is waited for"));
        };
        let (data, jpeg) = png::turn(data, jpeg, quarters);
        if let Some(p) = self.store.pictures.get_mut(index) {
            *p = Picture { data, jpeg };
        }
        Ok(())
    }

    /// The next picture couldn't be drawn: a blank stands in for it, with a
    /// warning.
    pub fn picture_failed(&mut self, message: impl Into<String>) -> Result<()> {
        let page = self.pages.len().saturating_sub(1);
        self.warn("page-failed", message.into(), page);
        self.add_picture(crate::render::encode::png(&[255, 0], 1, 1, 4), false)
    }

    /// A page that failed: an empty page of its size, with a warning.
    pub fn skip_page(&mut self, width: f64, height: f64, message: impl Into<String>) {
        let at = self.pages.len();
        self.warn("page-failed", message.into(), at);
        self.pages.blank(width, height);
    }

    pub(super) fn build(
        self,
        meta: &Metadata,
        outline: &[OutlineItem],
    ) -> Result<(Doc, Vec<DocxWarning>)> {
        if !self.waiting.is_empty() {
            return Err(invalid("a picture of the last page is still to be added"));
        }
        let doc = assemble(
            self.pages,
            self.store,
            self.layout.page_breaks,
            meta,
            outline,
        );
        Ok((doc, self.warnings))
    }

    /// Decide what needs the whole document, and write it.
    pub fn finish(self, meta: &Metadata, outline: &[OutlineItem]) -> Result<Docx> {
        let (doc, warnings) = self.build(meta, outline)?;
        Ok(Docx {
            data: write::write(&doc)?,
            warnings,
        })
    }
}

/// The part of a page of `size` points `rect` covers, as `[x, y, width,
/// height]` pixels at the resolution returned, which is at most `dpi`. Also
/// for the WebAssembly module, whose pictures the main module draws.
#[doc(hidden)]
#[allow(clippy::arithmetic_side_effects)] // f64 only
pub fn picture_window(size: [f64; 2], rect: [f64; 4], dpi: f64) -> ([u32; 4], f64) {
    let [width, height] = size;
    let [x0, y0, x1, y1] = rect;
    let area = ((x1 - x0) * (y1 - y0)).max(1.0);
    let dpi = dpi
        .min(72.0 * (MAX_REGION_PIXELS / area).sqrt())
        .min(72.0 * MAX_PAGE_SIDE / width.max(height).max(1.0));
    let scale = dpi / 72.0;
    let axis = |from: f64, to: f64, size: f64| {
        // As the renderer sizes the page.
        let side = (size * scale - 1e-6).ceil().max(1.0);
        // Not `clamp`, which panics on the NaN a caller could pass.
        let at = (from * scale).floor().max(0.0).min(side - 1.0);
        let end = (to * scale).ceil().max(at + 1.0).min(side);
        (at as u32, (end - at) as u32)
    };
    let (x, w) = axis(x0, x1, width);
    let (y, h) = axis(y0, y1, height);
    ([x, y, w, h], dpi)
}

/// An error that a page can't be skipped for.
fn fatal(e: &Error) -> bool {
    matches!(
        e.kind,
        ErrorKind::InvalidArgument | ErrorKind::Limit(LimitKind::Work)
    )
}

/// The outline with its page targets counting the converted pages; targets
/// elsewhere lead nowhere.
fn renumbered(items: Vec<OutlineItem>, place: &HashMap<usize, usize>) -> Vec<OutlineItem> {
    items
        .into_iter()
        .map(|mut item| {
            if let OutlineTarget::Page { page, view } = item.target {
                item.target =
                    place
                        .get(&page)
                        .map_or(OutlineTarget::None, |&page| OutlineTarget::Page {
                            page,
                            view,
                        });
            }
            item.children = renumbered(item.children, place);
            item
        })
        .collect()
}

/// The pages being converted.
struct Run<'a> {
    opts: &'a DocxOptions,
    /// Where each page of the document is among the converted ones.
    place: HashMap<usize, usize>,
    writer: DocxWriter,
    cache: RenderCache,
    buf: Vec<u8>,
}

impl Run<'_> {
    fn page(&mut self, doc: &Document, index: usize) -> Result<()> {
        let opts = self.opts;
        let text = doc.drawn_text(index, true, &opts.layers, opts.max_bytes)?;
        let svg = doc.render_page_svg(
            index,
            &VectorOptions {
                fonts: opts.fonts.clone(),
                codecs: opts.codecs.clone(),
                layers: opts.layers.clone(),
                max_bytes: opts.max_bytes,
                ..VectorOptions::default()
            },
        )?;
        let info = doc.page_info(index)?;
        let links = doc
            .links(index)?
            .into_iter()
            .filter_map(|mut link| {
                link.rect = crate::markdown::displayed_rect(link.rect, &info);
                if let OutlineTarget::Page { page, view } = link.target {
                    let page = *self.place.get(&page)?;
                    link.target = OutlineTarget::Page { page, view };
                }
                Some(link)
            })
            .collect();
        let regions = self.writer.add_page(DocxPage {
            text,
            svg: &svg,
            links,
        })?;
        drop(svg);
        // The whole page without its text, and with it, once drawn.
        let mut whole: [Option<Whole>; 2] = [None, None];
        for &region in &regions {
            let many = regions.iter().filter(|r| r.text == region.text).count() > FEW;
            if let Some(slot) = whole.get_mut(usize::from(region.text))
                && many
                && slot.is_none()
            {
                *slot = self.whole(doc, index, &info, region.text)?;
            }
            let cut = whole
                .get(usize::from(region.text))
                .and_then(Option::as_ref)
                .and_then(|w| w.cut(&info, region.rect));
            let drawn = match cut {
                Some((pixels, w, h)) => Ok(picture_file(&pixels, w, h)),
                None => self.draw(doc, index, &info, region),
            };
            match drawn {
                Ok((data, jpeg)) => self.writer.add_picture(data, jpeg)?,
                Err(e) if fatal(&e) => return Err(e),
                Err(e) => self.writer.picture_failed(e.to_string())?,
            }
        }
        Ok(())
    }

    /// Draw a region of a page into the buffer; its width and height.
    fn render(
        &mut self,
        doc: &Document,
        index: usize,
        info: &PageInfo,
        region: DocxRegion,
    ) -> Result<(u32, u32, f64)> {
        let opts = self.opts;
        let size = [info.width, info.height];
        let (window, dpi) = picture_window(size, region.rect, opts.layout.picture_dpi);
        let render = RenderOptions {
            dpi: Some(dpi),
            region: Some(window),
            format: PixelFormat::Rgb,
            fonts: opts.fonts.clone(),
            codecs: opts.codecs.clone(),
            layers: opts.layers.clone(),
            max_bytes: opts.max_bytes,
            text: region.text,
            ..RenderOptions::default()
        };
        let layout = doc.render_page_into(index, &render, &mut self.cache, &mut self.buf)?;
        Ok((layout.width, layout.height, dpi))
    }

    /// A region of a page as a picture file.
    fn draw(
        &mut self,
        doc: &Document,
        index: usize,
        info: &PageInfo,
        region: DocxRegion,
    ) -> Result<(Vec<u8>, bool)> {
        let (width, height, _) = self.render(doc, index, info, region)?;
        Ok(picture_file(&self.buf, width, height))
    }

    /// The whole page, to cut regions from; `None` when it can't be drawn,
    /// and each region is then drawn by itself.
    fn whole(
        &mut self,
        doc: &Document,
        index: usize,
        info: &PageInfo,
        text: bool,
    ) -> Result<Option<Whole>> {
        let rect = [0.0, 0.0, info.width, info.height];
        match self.render(doc, index, info, DocxRegion { rect, text }) {
            Ok((width, _, dpi)) => Ok(Some(Whole {
                pixels: std::mem::take(&mut self.buf),
                width,
                dpi,
            })),
            Err(e) if fatal(&e) => Err(e),
            Err(_) => Ok(None),
        }
    }
}

/// Past this many regions a page is drawn once and they are cut from it:
/// each drawing runs the whole page.
const FEW: usize = 2;

/// A page drawn whole, 3 bytes a pixel.
struct Whole {
    pixels: Vec<u8>,
    width: u32,
    dpi: f64,
}

impl Whole {
    /// The pixels of `rect`, with their width and height.
    fn cut(&self, info: &PageInfo, rect: [f64; 4]) -> Option<(Vec<u8>, u32, u32)> {
        let ([x, y, w, h], _) = picture_window([info.width, info.height], rect, self.dpi);
        let stride = (self.width as usize).checked_mul(3)?;
        let from = (x as usize).checked_mul(3)?;
        let row = (w as usize).checked_mul(3)?;
        let mut out = Vec::new();
        for line in self
            .pixels
            .chunks_exact(stride.max(1))
            .skip(y as usize)
            .take(h as usize)
        {
            out.extend_from_slice(line.get(from..from.checked_add(row)?)?);
        }
        (out.len() == row.checked_mul(h as usize)?).then_some((out, w, h))
    }
}

/// RGB pixels as a PNG, or a JPEG when that is much smaller; whether it is
/// one.
#[doc(hidden)]
pub fn picture_file(pixels: &[u8], width: u32, height: u32) -> (Vec<u8>, bool) {
    let png = crate::render::encode::png(pixels, width, height, 2);
    match crate::images::encode_jpeg(pixels, width as usize, height as usize, 3, 90) {
        Some(jpeg) if jpeg.len() < (png.len() / 3).saturating_mul(2) => (jpeg, true),
        _ => (png, false),
    }
}

impl Document {
    /// The document as a Word file (D315): its text as paragraphs, lists,
    /// tables, columns, headers and footers, with its pictures. A page that
    /// can't be read is left empty, with a warning.
    pub fn to_docx(&self, opts: &DocxOptions) -> Result<Docx> {
        let (doc, warnings) = self.docx_model(opts)?;
        Ok(Docx {
            data: write::write(&doc)?,
            warnings,
        })
    }

    /// [`Document::to_docx`] before it is written.
    pub(super) fn docx_model(&self, opts: &DocxOptions) -> Result<(Doc, Vec<DocxWarning>)> {
        let writer = DocxWriter::new(opts.layout)?;
        let count = self.page_tree()?.pages.len();
        let chosen = match &opts.pages {
            None => (0..count).collect(),
            Some(pages) => {
                if pages.iter().any(|&p| p >= count) {
                    return Err(invalid("page index out of range"));
                }
                pages.clone()
            }
        };
        let mut place = HashMap::new();
        for (at, &page) in chosen.iter().enumerate() {
            place.entry(page).or_insert(at);
        }
        let mut run = Run {
            opts,
            place,
            writer,
            cache: RenderCache::new(),
            buf: Vec::new(),
        };
        for &index in &chosen {
            let before = run.writer.pages.len();
            match run.page(self, index) {
                Ok(()) => {}
                Err(e) if fatal(&e) => return Err(e),
                Err(e) if run.writer.pages.len() == before => {
                    let size = self
                        .page_info(index)
                        .map_or((612.0, 792.0), |i| (i.width, i.height));
                    run.writer.skip_page(size.0, size.1, e.to_string());
                }
                Err(e) => return Err(e),
            }
        }
        let outline = renumbered(self.outline().unwrap_or_default(), &run.place);
        let meta = self.metadata().unwrap_or_default();
        let (model, mut warnings) = run.writer.build(&meta, &outline)?;
        for warning in &mut warnings {
            warning.page = chosen.get(warning.page).copied().unwrap_or(warning.page);
        }
        Ok((model, warnings))
    }
}
