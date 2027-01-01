//! The converter's rules (D315), tested on the model it makes of pages drawn
//! with the [`Drawing`] API.

#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::arithmetic_side_effects,
    clippy::float_cmp
)]

mod blocks;
mod drawn;
mod hostile;
mod pages;
mod text;

use crate::content::Rect;
use crate::document::{Document, OpenOptions};
use crate::draw::{Color, DrawMode, Drawing, FillRule};
use crate::font::FontStyle;
use crate::metadata::Metadata;
use crate::stamp::ImageFit;
use crate::text::{TextBlock, TextChar, TextFont, TextLine, TextPage};
use crate::textdraw::DrawFont;

use super::model::{Block, Doc, Inline, Paragraph, Table};
use super::{DocxLayout, DocxOptions, DocxPage, DocxWarning, DocxWriter};

const W: f64 = 400.0;
const H: f64 = 500.0;

/// A document of pages of `size`, with what each of `draw` draws.
fn sized(size: (f64, f64), draw: &[&dyn Fn(&mut Drawing)]) -> Document {
    let mut doc = Document::empty(OpenOptions::default());
    for (i, draw) in draw.iter().enumerate() {
        doc.insert_blank_page(i, Some(size)).unwrap();
        let mut d = Drawing::new();
        draw(&mut d);
        if !d.is_empty() {
            doc.draw(i, &d, DrawMode::Append).unwrap();
        }
    }
    doc
}

fn page(draw: impl Fn(&mut Drawing)) -> Document {
    sized((W, H), &[&draw])
}

/// The model of `doc`, with no character lost or shown twice.
fn convert_with(doc: &Document, layout: DocxLayout) -> (Doc, Vec<DocxWarning>) {
    let opts = DocxOptions {
        layout,
        ..DocxOptions::default()
    };
    let (model, warnings) = doc.docx_model(&opts).unwrap();
    let lost: Vec<_> = warnings.iter().filter(|w| w.code == "text-check").collect();
    assert!(lost.is_empty(), "{lost:?}");
    (model, warnings)
}

fn convert(doc: &Document) -> Doc {
    convert_with(doc, DocxLayout::default()).0
}

fn font(d: &mut Drawing, x: f64, y: f64, s: &str, size: f64, name: &str) {
    d.text(x, y, s, DrawFont::Standard(name.to_owned()), size);
}

fn say(d: &mut Drawing, x: f64, y: f64, s: &str) {
    font(d, x, y, s, 10.0, "Helvetica");
}

fn line(d: &mut Drawing, x0: f64, y0: f64, x1: f64, y1: f64) {
    d.move_to(x0, y0).line_to(x1, y1).stroke();
}

/// A filled rectangle; black again afterwards.
fn fill(d: &mut Drawing, x: f64, y: f64, w: f64, h: f64, colour: (f64, f64, f64)) {
    d.fill_color(Color::Rgb(colour.0, colour.1, colour.2));
    d.rect(x, y, w, h).fill(FillRule::NonZero);
    d.fill_color(Color::Gray(0.0));
}

/// A `w` by `h` PNG of one grey.
fn png(w: u32, h: u32, grey: u8) -> Vec<u8> {
    let row: Vec<u8> = vec![grey; w as usize];
    let pixels: Vec<u8> = row.repeat(h as usize);
    crate::render::encode::png(&pixels, w, h, 0)
}

fn image(d: &mut Drawing, x: f64, y: f64, w: f64, h: f64, grey: u8) {
    d.image(
        &png(8, 8, grey),
        Rect::new(x, y, x + w, y + h),
        ImageFit::Fill,
    );
}

/// What a paragraph says, with `\t` for a tab, `\n` for a line break and
/// `\f` for a column break.
fn says(p: &Paragraph) -> String {
    p.content
        .iter()
        .map(|i| match i {
            Inline::Text { text, .. } => text.clone(),
            Inline::Tab => "\t".to_owned(),
            Inline::LineBreak => "\n".to_owned(),
            Inline::ColumnBreak => "\u{c}".to_owned(),
            Inline::PageNumber(_) => "#".to_owned(),
            Inline::Picture(_) => "\u{fffc}".to_owned(),
            Inline::Box(_) => String::new(),
        })
        .collect()
}

fn blocks(doc: &Doc) -> impl Iterator<Item = &Block> {
    doc.sections.iter().flat_map(|s| &s.blocks)
}

/// The body's paragraphs, not those of tables.
fn paragraphs(doc: &Doc) -> Vec<&Paragraph> {
    blocks(doc)
        .filter_map(|b| match b {
            Block::Paragraph(p) => Some(p),
            Block::Table(_) => None,
        })
        .collect()
}

/// What the body's paragraphs say, leaving out the empty ones.
fn texts(doc: &Doc) -> Vec<String> {
    paragraphs(doc)
        .into_iter()
        .map(says)
        .filter(|s| !s.is_empty())
        .collect()
}

fn tables(doc: &Doc) -> Vec<&Table> {
    blocks(doc)
        .filter_map(|b| match b {
            Block::Table(t) => Some(t),
            Block::Paragraph(_) => None,
        })
        .collect()
}

/// What each cell of a table says, row by row.
fn cells(t: &Table) -> Vec<Vec<String>> {
    t.rows
        .iter()
        .map(|r| {
            r.cells
                .iter()
                .map(|c| {
                    let paragraphs: Vec<String> = c
                        .blocks
                        .iter()
                        .filter_map(|b| match b {
                            Block::Paragraph(p) => Some(says(p)),
                            Block::Table(_) => None,
                        })
                        .collect();
                    paragraphs.join("|")
                })
                .collect()
        })
        .collect()
}

/// A line of hand-made text: where it starts, what it says, its size and the
/// way it runs.
struct Typed<'a> {
    at: (f64, f64),
    text: &'a str,
    size: f64,
    dir: (f64, f64),
    vertical: bool,
}

fn typed(at: (f64, f64), text: &str) -> Typed<'_> {
    Typed {
        at,
        text,
        size: 10.0,
        dir: (1.0, 0.0),
        vertical: false,
    }
}

/// A page's text made by hand, a block a line, every character half its size
/// wide.
fn text_page(size: (f64, f64), lines: &[Typed]) -> TextPage {
    let blocks = lines
        .iter()
        .map(|l| {
            let step = 0.5 * l.size;
            let (dx, dy) = l.dir;
            let chars: Vec<TextChar> = l
                .text
                .chars()
                .enumerate()
                .map(|(i, c)| {
                    let from = (l.at.0 + dx * step * i as f64, l.at.1 + dy * step * i as f64);
                    // Ascender to descender, across the writing direction.
                    let corner = |along: f64, up: f64| {
                        (from.0 + dx * along + dy * up, from.1 + dy * along - dx * up)
                    };
                    let [a, b] = [corner(0.0, 0.8 * l.size), corner(step, 0.8 * l.size)];
                    let [d, e] = [corner(0.0, -0.2 * l.size), corner(step, -0.2 * l.size)];
                    TextChar {
                        c,
                        quad: [a, b, e, d],
                        origin: from,
                        size: l.size,
                        font: 0,
                        colour: 0,
                        synthetic: false,
                    }
                })
                .collect();
            let (xs, ys): (Vec<f64>, Vec<f64>) = chars.iter().flat_map(|c| c.quad).unzip();
            let low = |v: &[f64]| v.iter().copied().fold(f64::INFINITY, f64::min);
            let high = |v: &[f64]| v.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let bbox = Rect {
                x0: low(&xs),
                y0: low(&ys),
                x1: high(&xs),
                y1: high(&ys),
            };
            TextBlock {
                bbox,
                lines: vec![TextLine {
                    bbox,
                    dir: l.dir,
                    vertical: l.vertical,
                    chars,
                }],
            }
        })
        .collect();
    TextPage {
        width: size.0,
        height: size.1,
        fonts: vec![TextFont {
            name: "Made".into(),
            style: FontStyle::default(),
        }],
        blocks,
    }
}

/// The model of one hand-made page with no drawing.
fn convert_typed(size: (f64, f64), lines: &[Typed]) -> (Doc, Vec<DocxWarning>) {
    let svg = format!("<svg viewBox=\"0 0 {} {}\"></svg>", size.0, size.1);
    convert_svg(size, lines, &svg)
}

/// The model of one hand-made page drawn as `svg` says.
fn convert_svg(size: (f64, f64), lines: &[Typed], svg: &str) -> (Doc, Vec<DocxWarning>) {
    convert_text(text_page(size, lines), svg)
}

/// The model of one page of text drawn as `svg` says.
fn convert_text(text: TextPage, svg: &str) -> (Doc, Vec<DocxWarning>) {
    let mut writer = DocxWriter::new(DocxLayout::default()).unwrap();
    let regions = writer
        .add_page(DocxPage {
            text,
            svg,
            links: Vec::new(),
        })
        .unwrap();
    for _ in regions {
        writer.add_picture(png(2, 2, 0), false).unwrap();
    }
    let (model, warnings) = writer.build(&Metadata::default(), &[]).unwrap();
    assert!(
        warnings.iter().all(|w| w.code != "text-check"),
        "{warnings:?}"
    );
    (model, warnings)
}
