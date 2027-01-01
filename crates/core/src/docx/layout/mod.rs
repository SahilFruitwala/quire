//! From pages to the paragraphs, tables and sections of a
//! [`super::model::Doc`] (D315). [`analyse`] reads one page, numbering its
//! steps as the design does; [`assemble`] decides what needs the whole
//! document.

mod anchor;
mod bullets;
mod chars;
mod check;
mod decor;
mod figures;
mod fit;
mod fixed;
mod flow;
mod fonts;
mod frame;
mod furniture;
mod headings;
mod index;
mod join;
mod lists;
mod meta;
mod page;
mod paragraph;
mod pictures;
pub(super) mod png;
mod rows;
mod runs;
mod sections;
mod sideways;
pub(super) mod store;
mod tables;

use std::collections::{HashMap, HashSet};

use crate::metadata::Metadata;
use crate::outline::OutlineItem;

use super::model::{Block, Doc, Font, Inline, Link, Paragraph};
use page::Page;
pub(super) use page::{Analysed, Input, analyse};
use store::Store;

/// Pages read, waiting to be put together.
#[derive(Default)]
pub(super) struct Pages(Vec<Page>);

impl Pages {
    pub fn push(&mut self, analysed: Analysed) {
        self.0.push(analysed.page);
    }

    /// A page with nothing on it.
    pub fn blank(&mut self, width: f64, height: f64) {
        let frame = frame::Frame::new(width, height, 0);
        let (width, height) = frame.size();
        let margin = 72.0f64.min(width / 4.0);
        #[allow(clippy::arithmetic_side_effects)] // f64 only
        let right = width - margin;
        self.0.push(Page {
            width,
            height,
            left: margin,
            right,
            ..Page::default()
        });
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }
}

/// Call `f` on each paragraph of the body, those of tables and boxes too.
fn each_paragraph(page: &mut Page, f: &mut dyn FnMut(&mut Paragraph)) {
    fn paragraph(p: &mut Paragraph, f: &mut dyn FnMut(&mut Paragraph)) {
        for inline in &mut p.content {
            if let Inline::Box(b) = inline {
                for p in &mut b.paragraphs {
                    paragraph(p, f);
                }
            }
        }
        f(p);
    }
    fn blocks(list: &mut [Block], f: &mut dyn FnMut(&mut Paragraph)) {
        for b in list {
            match b {
                Block::Paragraph(p) => paragraph(p, f),
                Block::Table(t) => {
                    for cell in t.rows.iter_mut().flat_map(|r| &mut r.cells) {
                        blocks(&mut cell.blocks, f);
                    }
                }
            }
        }
    }
    let items = page
        .zones
        .iter_mut()
        .flat_map(|z| &mut z.columns)
        .flat_map(|c| &mut c.items);
    for item in items {
        match item {
            flow::Item::Para(p) => paragraph(&mut p.p, f),
            flow::Item::Table { table, .. } => {
                for cell in table.rows.iter_mut().flat_map(|r| &mut r.cells) {
                    blocks(&mut cell.blocks, f);
                }
            }
        }
    }
}

/// Give every run its font in the document and the scale of its characters,
/// which only the whole document tells.
fn settle_fonts(pages: &mut [Page], fonts: fonts::Fonts) -> Vec<Font> {
    let (fonts, map) = fonts.finish();
    let mut settle = |p: &mut Paragraph| {
        for inline in &mut p.content {
            let style = match inline {
                Inline::Text { style, .. } | Inline::PageNumber(style) => style,
                _ => continue,
            };
            if let Some(&(font, scale)) = map.get(style.font) {
                (style.font, style.scale) = (font, scale);
            }
        }
    };
    for page in pages {
        each_paragraph(page, &mut settle);
        for edge in page.head.iter_mut().chain(&mut page.foot) {
            settle(&mut edge.para.p);
        }
    }
    fonts
}

/// Keep the links to pages of the document, and give the names they lead to.
fn bookmarks(pages: &mut [Page]) -> HashSet<String> {
    let count = pages.len();
    let there = |name: &str| {
        name.strip_prefix("page_")
            .and_then(|n| n.parse::<usize>().ok())
            .is_some_and(|n| (1..=count).contains(&n))
    };
    let mut used = HashSet::new();
    for page in pages {
        each_paragraph(page, &mut |p| {
            for inline in &mut p.content {
                if let Inline::Text { link, .. } = inline
                    && let Some(Link::Bookmark(name)) = link
                {
                    if there(name) {
                        used.insert(name.clone());
                    } else {
                        *link = None;
                    }
                }
            }
        });
    }
    used
}

/// The size most of the document's characters have.
fn body_size(pages: &mut [Page]) -> f64 {
    let mut counts: HashMap<u64, usize> = HashMap::new();
    for page in pages {
        each_paragraph(page, &mut |p| {
            for inline in &p.content {
                if let Inline::Text { text, style, .. } = inline {
                    let n = counts.entry(style.size.to_bits()).or_insert(0);
                    *n = n.saturating_add(text.chars().count());
                }
            }
        });
    }
    counts
        .into_iter()
        .map(|(size, n)| (n, size))
        // The larger of sizes that tie.
        .max_by(|a, b| {
            a.0.cmp(&b.0)
                .then(f64::from_bits(a.1).total_cmp(&f64::from_bits(b.1)))
        })
        .map_or(0.0, |(_, size)| f64::from_bits(size))
}

/// Make the document of its pages: headers and footers, headings, lists and
/// sections.
pub(super) fn assemble(
    pages: Pages,
    store: Store,
    page_breaks: bool,
    meta: &Metadata,
    outline: &[OutlineItem],
) -> Doc {
    let mut pages = pages.0;
    let fonts = settle_fonts(&mut pages, store.fonts);
    let furnished = furniture::take(&mut pages);
    let body = body_size(&mut pages);
    headings::mark(&mut pages, outline, body);
    let mut paras: Vec<_> = pages.iter_mut().flat_map(Page::paragraphs_mut).collect();
    let lists = lists::lists(&mut paras);
    let used = bookmarks(&mut pages);
    Doc {
        sections: sections::sections(pages, &furnished, page_breaks, &used),
        fonts,
        pictures: store.pictures,
        lists,
        meta: meta::meta(meta),
    }
}
