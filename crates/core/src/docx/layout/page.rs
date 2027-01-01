//! One page, from its text and drawing to the zones, blocks and pictures
//! that the document is then made of. The steps are numbered as in D315.

use crate::tables::{find_tables, page_chars, rounded};
use crate::text::TextPage;

use super::super::drawing::{self, Drawing, inked};
use super::super::model::{Link, Placed};
use super::super::{DocxMode, DocxRegion};
use super::bullets;
use super::chars::{self, Atom, Ch, Line, common, garbled};
use super::decor::{Borders, decorate};
use super::figures::{self, Figures, PageRule, figures};
use super::fixed;
use super::flow::{Item, Zone, zones};
use super::fonts::Face;
use super::frame::Frame;
use super::index::{Box4, Grid, NOTHING, join};
use super::paragraph::{Column, Para, paragraphs};
use super::pictures::{self, Block};
use super::rows;
use super::runs::Source;
use super::sideways;
use super::store::Store;
use super::tables::{TableItem, tables};

/// What a page is analysed from.
pub(crate) struct Input<'a> {
    pub text: TextPage,
    pub svg: &'a str,
    /// Links by their rectangles on the page.
    pub links: Vec<(Box4, Link)>,
    pub mode: DocxMode,
    pub borderless: bool,
    pub headers: bool,
}

/// A row at the top or bottom of a page.
#[derive(Debug)]
pub(super) struct Edge {
    pub para: Para,
    pub x0: f64,
    pub x1: f64,
    pub base: f64,
}

/// A page as analysed. Positions are in the frame it was read in.
#[derive(Debug, Default)]
pub(super) struct Page {
    pub width: f64,
    pub height: f64,
    /// Vertical writing: the frame is a quarter turn from the page.
    pub vertical: bool,
    /// The edges its text is set between.
    pub left: f64,
    pub right: f64,
    pub zones: Vec<Zone>,
    pub head: Vec<Edge>,
    pub foot: Vec<Edge>,
    /// Pictures under the text.
    pub behind: Vec<Placed>,
    /// Laid out as it is, in boxes, not as text that flows.
    pub fixed: bool,
}

impl Page {
    /// The paragraphs of the text, in order: not those of tables.
    pub fn paragraphs_mut(&mut self) -> impl Iterator<Item = &mut Para> {
        self.zones
            .iter_mut()
            .flat_map(|z| &mut z.columns)
            .flat_map(|c| &mut c.items)
            .filter_map(|i| match i {
                Item::Para(p) => Some(&mut **p),
                Item::Table { .. } => None,
            })
    }
}

/// What [`analyse`] makes of a page.
#[derive(Default)]
pub(crate) struct Analysed {
    pub(super) page: Page,
    /// The parts to be drawn as pictures, on the page as given.
    pub regions: Vec<DocxRegion>,
    /// The picture each region fills, and the quarter turns it takes.
    pub waiting: Vec<(usize, u8)>,
    /// Warning codes and messages.
    pub warnings: Vec<(&'static str, &'static str)>,
    /// Characters found nowhere, or twice; kept by debug builds only.
    pub lost: Option<String>,
    /// The share of the page that is painted, in percent; told when the
    /// layout was left to be chosen.
    pub(super) painted: usize,
}

const UNREADABLE: &str =
    "text that can't be read (fonts without a Unicode map) was kept as a picture";

/// The quarter turns that make most of the page's text read upright, and
/// whether it is vertical writing.
fn orientation(text: &TextPage) -> (u8, bool) {
    let (mut all, mut vertical, mut up, mut down) = (0usize, 0usize, 0usize, 0usize);
    for l in text.lines() {
        let n = l.chars.iter().filter(|c| !c.c.is_whitespace()).count();
        all = all.saturating_add(n);
        if l.vertical {
            vertical = vertical.saturating_add(n);
        } else if l.dir.1 < -0.998 {
            up = up.saturating_add(n);
        } else if l.dir.1 > 0.998 {
            down = down.saturating_add(n);
        }
    }
    let most = |n: usize| all > 0 && n.saturating_mul(10) >= all.saturating_mul(7);
    if most(vertical) {
        (3, true)
    } else if most(up) {
        (1, false)
    } else if most(down) {
        (3, false)
    } else {
        (0, false)
    }
}

/// Whether anything at all shows.
fn drawn(d: &Drawing) -> bool {
    !d.images.is_empty()
        || !d.glyphs.is_empty()
        || d.shapes.iter().any(|s| {
            s.alpha >= 0.05
                && (s.fill.is_some_and(inked) || s.stroke.is_some_and(|(c, _)| inked(c)))
        })
}

/// Where a line has a gap too wide for running text, and so is two pieces
/// side by side.
/// A picture standing in the gap makes no cut: it is a character there.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn gaps(from: usize, to: usize, chars: &[Ch], most: f64, pictures: &Grid) -> Vec<usize> {
    let mut out = Vec::new();
    let mut last: Option<&Ch> = None;
    for (i, c) in chars.iter().enumerate().take(to).skip(from) {
        if c.space {
            continue;
        }
        if let Some(a) = last
            && (c.b[0] - a.b[2]).max(a.b[0] - c.b[2]) > most * c.size.min(a.size)
            && pictures
                .query([
                    a.b[2].min(c.b[2]),
                    c.base - 0.5 * c.size,
                    a.b[0].max(c.b[0]),
                    c.base,
                ])
                .is_empty()
        {
            out.push(i);
        }
        last = Some(c);
    }
    out
}

/// The lines of the text, in reading order. The text module puts what shares
/// a baseline in one line; a wide gap parts it again, so that columns and tab
/// stops are seen. A line of a block of several may be justified, with wide
/// gaps between its words.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn text_lines(text: &TextPage, chars: &[Ch], drawing: &Drawing) -> Vec<Line> {
    // Pictures small enough to be characters of a line.
    let mut pictures = Grid::new(32.0);
    for image in &drawing.images {
        if image.bbox[3] - image.bbox[1] < 40.0 {
            pictures.insert(image.bbox);
        }
    }
    let mut at = 0usize;
    let mut order = 0usize;
    let mut out = Vec::new();
    for (block, b) in text.blocks.iter().enumerate() {
        let most = if b.lines.len() == 1 { 2.0 } else { 3.0 };
        for l in &b.lines {
            let end = at.saturating_add(l.chars.len());
            let level = l.dir.0 > 0.998 && !l.vertical;
            let cuts = if level {
                gaps(at, end, chars, most, &pictures)
            } else {
                Vec::new()
            };
            for cut in cuts.into_iter().take(32).chain([end]) {
                let atoms = (at..cut).map(Atom::Ch).collect();
                out.extend(Line::new(atoms, chars, block, order));
                order = order.saturating_add(1);
                at = cut;
            }
            at = end;
        }
    }
    out
}

/// The lines without the characters `gone` marks.
pub(super) fn without(lines: Vec<Line>, chars: &[Ch], gone: &[bool]) -> Vec<Line> {
    let kept = |a: &Atom| !matches!(a, Atom::Ch(i) if gone.get(*i) == Some(&true));
    lines
        .into_iter()
        .filter_map(|l| {
            if l.atoms.iter().all(kept) {
                return Some(l);
            }
            let atoms = l.atoms.into_iter().filter(kept).collect();
            let mut new = Line::new(atoms, chars, l.block, l.order)?;
            new.shade = l.shade;
            new.solo = l.solo;
            Some(new)
        })
        .collect()
}

/// What the steps share.
pub(super) struct Sheet<'a> {
    pub frame: Frame,
    pub vertical: bool,
    pub width: f64,
    pub height: f64,
    pub store: &'a mut Store,
    pub out: Analysed,
    /// Characters left out on purpose: hyphens and leader dots.
    pub dropped: String,
    /// The characters that went into pictures.
    pub pictured: Vec<bool>,
    /// The page is a scan, whose picture must not show under its text.
    pub scan: bool,
}

impl Sheet<'_> {
    pub fn warn(&mut self, code: &'static str, message: &'static str) {
        if !self.out.warnings.iter().any(|w| w.0 == code) {
            self.out.warnings.push((code, message));
        }
    }

    /// Where a box of the frame is on the page of the document, which a
    /// vertical page keeps unturned.
    pub fn placed(&self, b: Box4) -> Box4 {
        if self.vertical {
            let scale = self.frame.scale;
            #[allow(clippy::arithmetic_side_effects)] // f64 only
            let b = self.frame.back(b).map(|v| v * scale);
            b
        } else {
            b
        }
    }

    #[allow(clippy::arithmetic_side_effects)] // f64 only
    pub fn size(&self, b: Box4) -> (f64, f64) {
        let b = self.placed(b);
        ((b[2] - b[0]).max(1.0), (b[3] - b[1]).max(1.0))
    }

    /// A picture that the caller draws from `b`, with the text there when
    /// `text`; `None` past the limit.
    pub fn region(&mut self, b: Box4, text: bool) -> Option<usize> {
        let index = self.store.waiting()?;
        // A vertical page stays as it is; a turned one is read turned.
        let quarters = if self.vertical {
            0
        } else {
            self.frame.quarters
        };
        self.out.regions.push(DocxRegion {
            rect: self.frame.back(b),
            text,
        });
        self.out.waiting.push((index, quarters));
        Some(index)
    }

    /// The whole page as one picture under nothing.
    fn whole_page(&mut self) {
        let all = [0.0, 0.0, self.width, self.height];
        let (width, height) = self.size(all);
        if let Some(picture) = self.region(all, true) {
            self.out.page.behind.push(Placed {
                picture,
                width,
                height,
                float: Some(super::super::model::Float {
                    x: 0.0,
                    y: 0.0,
                    wrap: super::super::model::Wrap::Behind,
                }),
            });
        }
    }
}

/// Read a page. `store` gets its fonts and pictures.
pub(crate) fn analyse(input: Input, store: &mut Store) -> Analysed {
    let Input {
        mut text,
        svg,
        mut links,
        mode,
        borderless,
        headers,
    } = input;
    let (quarters, vertical) = orientation(&text);
    let frame = Frame::new(text.width, text.height, quarters);
    frame.text(&mut text);
    let mut drawing = drawing::read(svg);
    frame.drawing(&mut drawing);
    for link in &mut links {
        link.0 = frame.rect(link.0);
    }
    let (width, height) = frame.size();
    let mut sheet = Sheet {
        frame,
        vertical,
        width,
        height,
        store,
        out: Analysed::default(),
        dropped: String::new(),
        pictured: Vec::new(),
        scan: false,
    };
    sheet.out.page = Page {
        width,
        height,
        vertical,
        left: 72.0f64.min(width / 4.0),
        right: width - 72.0f64.min(width / 4.0),
        ..Page::default()
    };
    // 1. Hidden text.
    let scan = chars::hide(&mut text, &mut drawing).scan;
    sheet.scan = scan;
    if scan {
        sheet.warn(
            "hidden-text",
            "the page is a scan: its text layer was kept and its picture left out",
        );
    }
    let fonts = &mut sheet.store.fonts;
    let faces: Vec<Face> = text.fonts.iter().map(|f| fonts.face(f)).collect();
    for line in text.lines() {
        let words = line.chars.chunk_by(|a, b| {
            a.font == b.font && !(a.synthetic || b.synthetic || a.c == ' ' || b.c == ' ')
        });
        for word in words.filter(|w| w.iter().all(|c| !c.synthetic && c.c != ' ')) {
            if let Some(&face) = word.first().and_then(|c| faces.get(c.font)) {
                fonts.measure(face, word);
            }
        }
    }
    let mut chars = chars::characters(&text, &links);
    sheet.pictured = vec![false; chars.len()];
    if garbled(chars.iter(), 20) {
        // 2. Unreadable text.
        sheet.warn("unreadable-text", UNREADABLE);
        sheet.pictured.fill(true);
        sheet.whole_page();
    } else if chars.iter().all(|c| c.space) {
        // 3. No text.
        if drawn(&drawing) {
            sheet.warn(
                "page-as-picture",
                "the page has no text and was kept as a picture; run OCR first to make it editable",
            );
            sheet.whole_page();
        }
    } else {
        content(
            &mut sheet,
            &text,
            &mut drawing,
            &mut chars,
            &faces,
            &links,
            // A scan flows unless it was asked for as it is.
            if scan && mode == DocxMode::Auto {
                DocxMode::Flow
            } else {
                mode
            },
            borderless,
            headers,
        );
    }
    if cfg!(debug_assertions) {
        sheet.out.lost =
            super::check::lost(&sheet.out.page, &chars, &sheet.pictured, &sheet.dropped);
    }
    sheet.out
}

/// Steps 4 to 9, for a page with text.
#[allow(clippy::too_many_arguments)]
fn content(
    sheet: &mut Sheet,
    text: &TextPage,
    drawing: &mut Drawing,
    chars: &mut Vec<Ch>,
    faces: &[Face],
    links: &[(Box4, Link)],
    mode: DocxMode,
    borderless: bool,
    headers: bool,
) {
    let mut lines = text_lines(text, chars, drawing);
    // 4. Tables.
    let ruled = std::mem::take(&mut drawing.ruled);
    let size = (rounded(sheet.width), rounded(sheet.height));
    let mut found = find_tables(&mut page_chars(text), ruled, size, borderless);
    // A form's field boxes look like a table, which they aren't: they stay
    // shapes.
    found.retain(|t| t.table.cells.len() >= 4 && !crossed(t.table.bbox, &lines, chars));
    // A vertical page is read turned, and stays text that flows.
    let free = !sheet.vertical
        && match mode {
            DocxMode::Flow => false,
            DocxMode::Fixed => true,
            DocxMode::Auto => {
                let tables: Vec<Box4> = found.iter().map(|f| f.table.bbox).collect();
                let page = (sheet.width, sheet.height);
                let signs = fixed::signs(&lines, chars, drawing, &tables, text, page);
                sheet.out.painted = signs.painted;
                fixed::fixed(&signs)
            }
        };
    if free {
        return as_it_is(sheet, text, drawing, lines, chars, faces, links);
    }
    // 6. Decoration, before the tables' text is made with it.
    let text_width = lines.iter().fold(NOTHING, |b, l| join(b, l.bbox()));
    let text_width = (text_width[2] - text_width[0]).max(0.0);
    let borders = Borders::new(&found);
    let decor = decorate(drawing, &lines, chars, &borders, text_width);
    for &(line, colour) in &decor.paragraphs {
        if let Some(l) = lines.get_mut(line) {
            l.shade = Some(colour);
        }
    }
    let lines = rows::drop_caps(lines, chars);
    let source = Source {
        chars,
        faces,
        links,
    };
    let mut tabled = vec![false; chars.len()];
    let mut tables = tables(&found, drawing, source, &mut tabled, &mut sheet.dropped);
    let mut lines = without(lines, chars, &tabled);
    bullets::mark(drawing, &mut lines, chars);
    tabled.resize(chars.len(), false);
    sheet.pictured.resize(chars.len(), false);
    let body = common(chars.iter().filter(|c| !c.space).map(|c| c.size));
    let gap = f64::max(8.0, 0.8 * body);
    lines = rows::pieces(lines, chars, gap, &mut sheet.dropped);
    // 7. Sideways text on an upright page.
    let (mut lines, sideways) = sideways::split(text, lines);
    // 5. Pictures.
    let mut shades = Vec::new();
    let mathematics: Vec<bool> = text
        .fonts
        .iter()
        .map(|f| figures::sets_mathematics(&f.name))
        .collect();
    let found_art = figures(
        &super::figures::Page {
            drawing,
            lines: &lines,
            chars,
            tabled: &tabled,
            tables: &found,
            width: sheet.width,
            height: sheet.height,
            text_width,
            mathematics: &mathematics,
        },
        &decor,
        &mut shades,
    );
    for (line, colour) in shades {
        if let Some(l) = lines.get_mut(line) {
            l.shade = Some(colour);
        }
    }
    let Figures {
        art,
        boxes,
        rules,
        background,
        taken,
    } = found_art;
    for (p, t) in sheet.pictured.iter_mut().zip(&taken) {
        *p |= t;
    }
    let mut lines = without(lines, chars, &taken);
    if pictures::unreadable_lines(sheet, &mut lines, chars) {
        sheet.warn("unreadable-text", UNREADABLE);
    }
    pictures::background(sheet, background);
    let source = Source {
        chars,
        faces,
        links,
    };
    let boxed = pictures::boxes(boxes, &mut lines, source, &mut sheet.dropped);
    let pictures = pictures::place(sheet, drawing, art, &mut lines, &mut tables, source);
    finish_flow(
        sheet,
        source,
        lines,
        Contents {
            tables,
            boxes: boxed,
            pictures,
            rules,
        },
        body,
        headers,
    );
    let sideways = sideways
        .into_iter()
        .map(|s| s.without(chars, &taken))
        .collect();
    sideways::boxes(sheet, sideways, text, chars, faces, links);
}

/// Whether a line of text runs on over the side of a box: characters near
/// each other, one inside and one outside.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn crossed(b: Box4, lines: &[Line], chars: &[Ch]) -> bool {
    lines
        .iter()
        .filter(|l| l.base > b[1] && l.base < b[3] && l.x0 < b[2] && l.x1 > b[0])
        .any(|l| {
            let mut last: Option<(&Ch, bool)> = None;
            l.chars(chars).filter(|c| !c.space).any(|c| {
                let x = c.centre().0;
                let inside = x > b[0] - 1.0 && x < b[2] + 1.0;
                let across =
                    last.is_some_and(|(a, was)| was != inside && c.b[0] - a.b[2] <= 1.5 * c.size);
                last = Some((c, inside));
                across
            })
        })
}

/// A page laid out as it is, not as text that flows.
fn as_it_is(
    sheet: &mut Sheet,
    text: &TextPage,
    drawing: &Drawing,
    lines: Vec<Line>,
    chars: &mut [Ch],
    faces: &[Face],
    links: &[(Box4, Link)],
) {
    let (mut lines, sideways) = sideways::split(text, lines);
    if pictures::unreadable_lines(sheet, &mut lines, chars) {
        sheet.warn("unreadable-text", UNREADABLE);
    }
    let source = Source {
        chars,
        faces,
        links,
    };
    fixed::lay_out(sheet, drawing, &lines, source);
    sideways::boxes(sheet, sideways, text, chars, faces, links);
}

/// What the flow of a page is made of, besides its lines.
struct Contents {
    tables: Vec<TableItem>,
    boxes: Vec<Block>,
    pictures: Vec<Block>,
    rules: Vec<PageRule>,
}

/// The edges of the page's text: the narrower margin on both sides, where
/// the other side is only short lines.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn page_edges(width: f64, spans: impl Iterator<Item = (f64, f64)>) -> Column {
    let (x0, x1) = spans.fold((f64::INFINITY, f64::NEG_INFINITY), |m, s| {
        (m.0.min(s.0), m.1.max(s.1))
    });
    if !(x0.is_finite() && x1.is_finite()) {
        let margin = 72.0f64.min(width / 4.0);
        return Column {
            left: margin,
            right: width - margin,
        };
    }
    let mut margin = x0.min(width - x1).max(0.0);
    if margin > 144.0 {
        margin = 72.0;
    }
    Column {
        left: margin,
        right: (width - margin).max(x1.min(width)),
    }
}

/// 8, 9 and 13: the columns and paragraphs, and the rows at the edges.
fn finish_flow(
    sheet: &mut Sheet,
    source: Source,
    lines: Vec<Line>,
    contents: Contents,
    body: f64,
    headers: bool,
) {
    let Contents {
        tables,
        boxes,
        pictures,
        rules,
    } = contents;
    let mut blocks = boxes;
    blocks.extend(tables.into_iter().map(Block::from));
    blocks.extend(pictures);
    let span = blocks
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |m: (f64, f64), b| {
            (m.0.min(b.bbox()[1]), m.1.max(b.bbox()[3]))
        });
    let (lines, head, foot) = if headers {
        rows::edges(lines, source.chars, (sheet.width, sheet.height), span)
    } else {
        (lines, Vec::new(), Vec::new())
    };
    let spans = lines
        .iter()
        .map(|l| (l.x0, l.x1))
        .chain(blocks.iter().map(|b| (b.bbox()[0], b.bbox()[2])));
    let edges = page_edges(sheet.width, spans);
    sheet.out.page.left = edges.left;
    sheet.out.page.right = edges.right;
    let mut dropped = std::mem::take(&mut sheet.dropped);
    let pieces = blocks.into_iter().map(|b| b.piece(sheet, edges)).collect();
    let (mut zones, floats) = zones(lines, pieces, source, edges, body, &mut dropped);
    super::anchor::rules(&mut zones, &rules, sheet.width);
    for (y, inline) in floats {
        super::anchor::put(&mut zones, edges, y, inline);
    }
    sheet.out.page.zones = zones;
    sheet.out.page.head = edge_rows(head, source, edges, &mut dropped);
    sheet.out.page.foot = edge_rows(foot, source, edges, &mut dropped);
    sheet.dropped = dropped;
}

fn edge_rows(
    all: Vec<Vec<Line>>,
    source: Source,
    edges: Column,
    dropped: &mut String,
) -> Vec<Edge> {
    // Rows set close together can be one paragraph of the text.
    let mut groups: Vec<Vec<Line>> = Vec::new();
    for row in all {
        let Some(line) = rows::tabbed(row, source.chars, dropped) else {
            continue;
        };
        match groups.last_mut() {
            #[allow(clippy::arithmetic_side_effects)] // f64 only
            Some(group)
                if group
                    .last()
                    .is_some_and(|l| line.base - l.base < 1.6 * l.size) =>
            {
                group.push(line);
            }
            _ => groups.push(vec![line]),
        }
    }
    let mut out = Vec::new();
    for group in groups {
        let mut lines = group.as_slice();
        for para in paragraphs(&group, source, edges, true, dropped) {
            let (own, rest) = lines.split_at(para.lines.min(lines.len()));
            lines = rest;
            let x0 = own.iter().fold(f64::INFINITY, |m, l| m.min(l.x0));
            let x1 = own.iter().fold(f64::NEG_INFINITY, |m, l| m.max(l.x1));
            let base = own.first().map_or(0.0, |l| l.base);
            out.push(Edge { para, x0, x1, base });
        }
    }
    out
}
