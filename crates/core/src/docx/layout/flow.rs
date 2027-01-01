//! Columns (step 8): where a page's lines stand side by side, and what that
//! is: text columns, a table of labels and values, or lines with tab stops.

mod beside;

use std::collections::HashSet;

use self::beside::wrap_beside;
use super::super::model::{Block, Cell, Inline, Row, Table};
use super::chars::Line;
use super::index::{Box4, join};
use super::paragraph::{Column, Para, median, paragraphs};
use super::pictures::align;
use super::rows::{append, numeral, rows, tabbed};
use super::runs::Source;
use super::tables::blocks;

/// Something in a column.
#[derive(Debug)]
pub(super) enum Item {
    Para(Box<Para>),
    Table {
        table: Table,
        /// Its left edge on the page.
        left: f64,
        top: f64,
        bottom: f64,
    },
}

impl Item {
    pub fn top(&self) -> f64 {
        match self {
            Item::Para(p) => p.top,
            Item::Table { top, .. } => *top,
        }
    }

    pub fn bottom(&self) -> f64 {
        match self {
            Item::Para(p) => p.bottom,
            Item::Table { bottom, .. } => *bottom,
        }
    }
}

/// One column of a zone, between its edges on the page.
#[derive(Debug)]
pub(super) struct Col {
    pub left: f64,
    pub right: f64,
    pub items: Vec<Item>,
}

/// A stretch down the page with one number of columns.
#[derive(Debug)]
pub(super) struct Zone {
    pub columns: Vec<Col>,
}

/// Something set as a block of its own: a table or a picture.
pub(super) struct Piece {
    pub bbox: Box4,
    pub item: Item,
    /// For a picture, where it is on the page, should it come to float.
    pub float: Option<(f64, f64)>,
}

/// A line or a block, by its place in its list.
#[derive(Clone, Copy)]
enum Element {
    Line(usize),
    Block(usize),
}

/// Most sides of a split, and most groups a run of them goes over.
const MAX_SIDES: usize = 6;
const MAX_RUN: usize = 1000;

struct Flow<'a> {
    lines: Vec<Option<Line>>,
    blocks: Vec<Option<Piece>>,
    source: Source<'a>,
    edges: Column,
    gutter: f64,
    size: f64,
    dropped: &'a mut String,
    /// Pictures the text goes round, by how far down they are.
    floats: Vec<(f64, Inline)>,
}

/// The first and past-the-last group of a run of columns, and their spans.
type Run = (usize, usize, Vec<(f64, f64)>);

/// Elements overlapping in height.
struct Group {
    elements: Vec<Element>,
    spans: Vec<(f64, f64)>,
    top: f64,
    bottom: f64,
    blocks: Vec<usize>,
}

/// Merge spans, closing gaps smaller than `gap`.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn merged(mut spans: Vec<(f64, f64)>, gap: f64) -> Vec<(f64, f64)> {
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out: Vec<(f64, f64)> = Vec::new();
    for (a, b) in spans {
        match out.last_mut() {
            Some(last) if a - last.1 < gap => last.1 = last.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

fn union(a: &[(f64, f64)], b: &[(f64, f64)], gap: f64) -> Vec<(f64, f64)> {
    merged(a.iter().chain(b).copied().collect(), gap)
}

impl Flow<'_> {
    fn bbox(&self, e: Element) -> Box4 {
        match e {
            Element::Line(i) => self
                .lines
                .get(i)
                .and_then(Option::as_ref)
                .map_or([0.0; 4], |l| {
                    #[allow(clippy::arithmetic_side_effects)] // f64 only
                    let b = [l.x0, l.base - 0.7 * l.size, l.x1, l.base + 0.1 * l.size];
                    b
                }),
            Element::Block(i) => self
                .blocks
                .get(i)
                .and_then(Option::as_ref)
                .map_or([0.0; 4], |b| b.bbox),
        }
    }

    fn block_of(&self, e: Element) -> Option<usize> {
        match e {
            Element::Line(i) => self.lines.get(i).and_then(Option::as_ref).map(|l| l.block),
            Element::Block(_) => None,
        }
    }

    /// Everything, gathered into groups that overlap in height, top first.
    fn groups(&self) -> Vec<Group> {
        let mut all: Vec<(Box4, Element)> = (0..self.lines.len())
            .map(Element::Line)
            .chain((0..self.blocks.len()).map(Element::Block))
            .map(|e| (self.bbox(e), e))
            .collect();
        all.sort_by(|a, b| a.0[1].total_cmp(&b.0[1]));
        let mut out: Vec<Group> = Vec::new();
        for (b, e) in all {
            match out.last_mut() {
                Some(g) if b[1] < g.bottom => {
                    g.elements.push(e);
                    g.spans.push(self.span(e, b));
                    g.bottom = g.bottom.max(b[3]);
                }
                _ => out.push(Group {
                    elements: vec![e],
                    spans: vec![self.span(e, b)],
                    top: b[1],
                    bottom: b[3],
                    blocks: Vec::new(),
                }),
            }
        }
        for g in &mut out {
            g.spans = merged(std::mem::take(&mut g.spans), self.gutter);
            g.blocks = g
                .elements
                .iter()
                .filter_map(|&e| self.block_of(e))
                .collect();
        }
        out
    }

    /// The width an element takes of its group. Text is set closer to a
    /// picture than to a column beside it, so a picture counts as narrower.
    #[allow(clippy::arithmetic_side_effects)] // f64 only
    fn span(&self, e: Element, b: Box4) -> (f64, f64) {
        let cut = if self.is_picture(e) {
            (self.gutter - 2.0).min((b[2] - b[0]) / 4.0)
        } else {
            0.0
        };
        (b[0] + cut, b[2] - cut)
    }

    /// The run of groups from `start` that keep a gutter, and its sides.
    /// `from` is the first group not yet used.
    #[allow(clippy::arithmetic_side_effects)] // f64 and in-range indices
    fn run(&self, groups: &[Group], from: usize, start: usize) -> Option<Run> {
        let first = groups.get(start)?;
        let mut sides = first.spans.clone();
        if sides.len() < 2 || sides.len() > MAX_SIDES {
            return None;
        }
        let mut known: HashSet<usize> = first.blocks.iter().copied().collect();
        // A group joins when a gutter stays, and, if it has nothing side by
        // side, it is near or goes on a text block of the run.
        let join = |g: &Group,
                    gap: f64,
                    reach: f64,
                    sides: &mut Vec<(f64, f64)>,
                    known: &mut HashSet<usize>| {
            let new = union(sides, &g.spans, self.gutter);
            let beside = g.spans.len() >= 2;
            let goes_on = g.blocks.iter().any(|b| known.contains(b));
            if new.len() < 2 || new.len() > MAX_SIDES || gap > reach || !(beside || goes_on) {
                return false;
            }
            *sides = new;
            known.extend(g.blocks.iter().copied());
            true
        };
        let mut end = start + 1;
        let mut bottom = first.bottom;
        while let Some(g) = groups.get(end).filter(|_| end - start < MAX_RUN) {
            if !join(g, g.top - bottom, 3.0 * self.size, &mut sides, &mut known) {
                break;
            }
            bottom = bottom.max(g.bottom);
            end += 1;
        }
        let mut begin = start;
        let mut top = first.top;
        while begin > from
            && start - begin < MAX_RUN
            && let Some(g) = groups.get(begin - 1)
            && join(g, top - g.bottom, 1.5 * self.size, &mut sides, &mut known)
        {
            top = g.top;
            begin -= 1;
        }
        Some((begin, end, sides))
    }

    /// The elements of the run on each side.
    fn split(&self, groups: &[Group], sides: &[(f64, f64)]) -> Vec<Vec<Element>> {
        let mut out: Vec<Vec<Element>> = sides.iter().map(|_| Vec::new()).collect();
        for &e in groups.iter().flat_map(|g| &g.elements) {
            let b = self.bbox(e);
            let x = f64::midpoint(b[0], b[2]);
            let side = sides.iter().rposition(|s| x >= s.0).unwrap_or(0);
            if let Some(list) = out.get_mut(side) {
                list.push(e);
            }
        }
        out
    }

    fn lines_of<'s>(&'s self, elements: &'s [Element]) -> impl Iterator<Item = &'s Line> + 's {
        elements.iter().filter_map(|e| match e {
            Element::Line(i) => self.lines.get(*i).and_then(Option::as_ref),
            Element::Block(_) => None,
        })
    }

    /// Whether every side is running text: enough lines, mostly wide.
    #[allow(clippy::arithmetic_side_effects)] // f64 only
    fn prose(&self, parts: &[Vec<Element>], sides: &[(f64, f64)]) -> bool {
        parts.iter().zip(sides).all(|(part, side)| {
            let widths: Vec<f64> = self.lines_of(part).map(|l| l.x1 - l.x0).collect();
            // A column of numbers or labels is narrow however full it is.
            side.1 - side.0 >= 8.0 * self.size
                && widths.len() >= 5
                && median(widths).is_some_and(|w| w >= 0.6 * (side.1 - side.0))
        })
    }

    /// Whether the sides must lie beside each other, not one above another.
    #[allow(clippy::arithmetic_side_effects)] // f64 only
    fn beside(&self, parts: &[Vec<Element>]) -> bool {
        let heights: Vec<(f64, f64)> = parts
            .iter()
            .map(|p| {
                p.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |m, &e| {
                    let b = self.bbox(e);
                    (m.0.min(b[1]), m.1.max(b[3]))
                })
            })
            .collect();
        heights.windows(2).all(|w| match w {
            [a, b] => a.1.min(b.1) - a.0.max(b.0) >= 0.3 * (a.1 - a.0).min(b.1 - b.0),
            _ => true,
        })
    }

    /// Whether the rows are lines with tab stops: one row, or a table of
    /// contents.
    fn tabular(&self, parts: &[Vec<Element>]) -> bool {
        if parts
            .iter()
            .flatten()
            .any(|e| matches!(e, Element::Block(_)))
        {
            return false;
        }
        if parts.iter().all(|p| p.len() == 1) {
            return true;
        }
        let last: Vec<String> = parts
            .last()
            .map(|p| {
                self.lines_of(p)
                    .map(|l| l.text(self.source.chars))
                    .collect()
            })
            .unwrap_or_default();
        let numbered = !last.is_empty() && last.iter().all(|t| numeral(t));
        let dotted = parts.iter().flatten().any(|e| match e {
            Element::Line(i) => self
                .lines
                .get(*i)
                .and_then(Option::as_ref)
                .is_some_and(|l| l.text(self.source.chars).ends_with("....")),
            Element::Block(_) => false,
        });
        numbered || dotted
    }

    /// Whether the sides are columns of a list set in rows: short lines,
    /// nearly all level with a line of another side.
    #[allow(clippy::arithmetic_side_effects)] // f64 and line counts
    fn aligned(&self, parts: &[Vec<Element>]) -> bool {
        if parts
            .iter()
            .flatten()
            .any(|e| matches!(e, Element::Block(_)))
        {
            return false;
        }
        let mut all: Vec<(f64, usize, f64)> = parts
            .iter()
            .enumerate()
            .flat_map(|(side, p)| self.lines_of(p).map(move |l| (l.base, side, l.size)))
            .collect();
        all.sort_by(|a, b| a.0.total_cmp(&b.0));
        let level = |a: &(f64, usize, f64), b: &(f64, usize, f64)| {
            a.1 != b.1 && (a.0 - b.0).abs() <= 0.3 * a.2
        };
        let paired = all
            .iter()
            .enumerate()
            .filter(|&(i, a)| {
                let near = |b: &&(f64, usize, f64)| (a.0 - b.0).abs() <= 0.3 * a.2;
                let before = all.get(..i).unwrap_or_default().iter().rev();
                let after = all.get(i + 1..).unwrap_or_default().iter();
                before.take_while(near).take(MAX_SIDES).any(|b| level(a, b))
                    || after.take_while(near).take(MAX_SIDES).any(|b| level(a, b))
            })
            .count();
        all.len() >= 8 && paired * 5 >= all.len() * 4
    }

    /// Where the texts of rows of short labels start, when the two sides
    /// are such: every label has text on its line, and all text is set at
    /// one edge.
    #[allow(clippy::arithmetic_side_effects)] // f64 only
    fn labelled(&self, parts: &[Vec<Element>], sides: &[(f64, f64)]) -> Option<f64> {
        let ([labels, texts], [first, second]) = (parts, sides) else {
            return None;
        };
        let blocks = |p: &[Element]| p.iter().any(|e| matches!(e, Element::Block(_)));
        if labels.len() < 2 || texts.len() > MAX_RUN || blocks(labels) || blocks(texts) {
            return None;
        }
        let short = 0.25 * (second.1 - first.0);
        let mut bases: Vec<(f64, f64)> = self.lines_of(texts).map(|l| (l.base, l.x0)).collect();
        bases.sort_by(|a, b| a.0.total_cmp(&b.0));
        let edge = median(bases.iter().map(|b| b.1).collect())?;
        if bases.iter().any(|b| b.1 < edge - self.size) {
            return None;
        }
        self.lines_of(labels)
            .all(|l| {
                let at = bases.partition_point(|b| b.0 < l.base - 0.3 * l.size);
                l.x1 - l.x0 <= short
                    && bases.get(at).is_some_and(|b| {
                        b.0 <= l.base + 0.3 * l.size && (b.1 - edge).abs() <= self.size
                    })
            })
            .then_some(edge)
    }

    /// Put each label before the text on its line, with a tab between.
    #[allow(clippy::arithmetic_side_effects)] // f64 and in-range indices
    fn hang(&mut self, parts: &[Vec<Element>], edge: f64) -> Vec<Element> {
        let [labels, texts] = parts else {
            return Vec::new();
        };
        let mut texts: Vec<(f64, Element)> = texts.iter().map(|&e| (self.bbox(e)[3], e)).collect();
        texts.sort_by(|a, b| a.0.total_cmp(&b.0));
        for &label in labels {
            let low = self.bbox(label)[3];
            let Some(mut line) = self.take_line(label) else {
                continue;
            };
            let at = texts.partition_point(|t| t.0 < low - 0.4 * line.size);
            let Some(&(_, Element::Line(i))) = texts.get(at) else {
                continue;
            };
            let Some(slot) = self.lines.get_mut(i) else {
                continue;
            };
            let Some(text) = slot.take() else {
                continue;
            };
            let (x0, base, size) = (text.x0, text.base, text.size);
            let (block, order) = (text.block, text.order);
            append(&mut line, text, true, self.source.chars, self.dropped);
            *slot = Some(Line {
                base,
                size,
                block,
                order,
                solo: false,
                hang: Some(x0.max(edge - size)),
                ..line
            });
        }
        texts.into_iter().map(|t| t.1).collect()
    }

    fn take_line(&mut self, e: Element) -> Option<Line> {
        match e {
            Element::Line(i) => self.lines.get_mut(i).and_then(Option::take),
            Element::Block(_) => None,
        }
    }

    /// The items of the elements, set between the edges of `column`: lines
    /// by their baselines, and each block before the first line below it.
    fn items(&mut self, elements: &[Element], column: Column) -> Vec<Item> {
        let mut lines: Vec<Line> = Vec::new();
        let mut pieces: Vec<Piece> = Vec::new();
        for &e in elements {
            match e {
                Element::Line(_) => lines.extend(self.take_line(e)),
                Element::Block(i) => pieces.extend(self.blocks.get_mut(i).and_then(Option::take)),
            }
        }
        // What is drawn in one column can be drawn in any order.
        lines.sort_by(|a, b| a.base.total_cmp(&b.base).then(a.x0.total_cmp(&b.x0)));
        pieces.sort_by(|a, b| a.bbox[1].total_cmp(&b.bbox[1]));
        let beside = wrap_beside(&mut pieces, &mut lines, column);
        // Where each block goes among the lines: before the first that is
        // over it or wholly under it.
        let places: Vec<usize> = pieces
            .iter()
            .map(|p| {
                lines
                    .iter()
                    .position(|l| {
                        l.base > p.bbox[3]
                            || (l.base > p.bbox[1] && l.x0 < p.bbox[2] && l.x1 > p.bbox[0])
                    })
                    .unwrap_or(lines.len())
            })
            .collect();
        let mut order: Vec<usize> = (0..pieces.len()).collect();
        order.sort_by_key(|&i| places.get(i).copied().unwrap_or(0));
        let mut pieces: Vec<Option<Piece>> = pieces.into_iter().map(Some).collect();
        let mut out = Vec::new();
        let mut done = 0usize;
        for i in order {
            let at = places.get(i).copied().unwrap_or(lines.len());
            let run = lines.get(done..at).unwrap_or_default();
            out.extend(self.paragraphs(run, column));
            done = done.max(at);
            out.extend(pieces.get_mut(i).and_then(Option::take).map(|mut p| {
                // A picture is set within this column, not the page.
                if p.float.is_some()
                    && let Item::Para(para) = &mut p.item
                {
                    (para.p.align, para.p.indent) = align(p.bbox, column);
                }
                p.item
            }));
        }
        out.extend(self.paragraphs(lines.get(done..).unwrap_or_default(), column));
        for (y, inline) in beside {
            self.anchor(&mut out, y, inline, column);
        }
        out
    }

    fn paragraphs(&mut self, lines: &[Line], column: Column) -> Vec<Item> {
        paragraphs(lines, self.source, column, true, self.dropped)
            .into_iter()
            .map(|p| Item::Para(Box::new(p)))
            .collect()
    }

    /// A table of one row and no borders whose cells hold the sides.
    #[allow(clippy::arithmetic_side_effects)] // f64 only
    fn table(&mut self, parts: &[Vec<Element>], sides: &[(f64, f64)]) -> Piece {
        let mut bbox = [
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ];
        for &e in parts.iter().flatten() {
            bbox = join(bbox, self.bbox(e));
        }
        let mut widths = Vec::new();
        let mut cells = Vec::new();
        for (k, (part, side)) in parts.iter().zip(sides).enumerate() {
            let next = sides
                .get(k + 1)
                .map_or(side.1.max(self.edges.right), |n| n.0);
            widths.push((next - side.0).clamp(1.0, 1584.0));
            // A cell takes all the width up to the next, so that a font a
            // shade wider wraps no sooner.
            let right = match sides.get(k + 1) {
                Some(_) => (next - 0.3 * self.size).max(side.1),
                None => next,
            };
            let column = Column {
                left: side.0,
                right,
            };
            let paras: Vec<Item> = self.items(part, column);
            let mut inner = Vec::new();
            let mut run = Vec::new();
            let mut above = bbox[1];
            for item in paras {
                match item {
                    Item::Para(p) => run.push(*p),
                    Item::Table { table, bottom, .. } => {
                        inner.extend(blocks(std::mem::take(&mut run), above));
                        inner.push(Block::Table(table));
                        above = bottom;
                    }
                }
            }
            inner.extend(blocks(run, above));
            cells.push(Cell {
                column: k,
                column_span: 1,
                row_span: 1,
                blocks: inner,
                ..Cell::default()
            });
        }
        let left = sides.first().map_or(bbox[0], |s| s.0);
        Piece {
            bbox,
            float: None,
            item: Item::Table {
                table: Table {
                    widths,
                    rows: vec![Row {
                        height: bbox[3] - bbox[1],
                        header: false,
                        cells,
                    }],
                    ..Table::default()
                },
                left,
                top: bbox[1],
                bottom: bbox[3],
            },
        }
    }

    /// Make one line of each row of the run, with tab stops.
    fn join_rows(&mut self, parts: &[Vec<Element>]) -> Vec<Element> {
        let lines: Vec<Line> = parts
            .iter()
            .flatten()
            .filter_map(|&e| self.take_line(e))
            .collect();
        rows(lines)
            .into_iter()
            .filter_map(|row| tabbed(row, self.source.chars, self.dropped))
            .map(|line| {
                self.lines.push(Some(line));
                Element::Line(self.lines.len().saturating_sub(1))
            })
            .collect()
    }

    #[allow(clippy::arithmetic_side_effects)] // f64 and in-range indices
    fn zones(&mut self) -> Vec<Zone> {
        let groups = self.groups();
        let mut zones: Vec<Zone> = Vec::new();
        // What goes in one column, since the last zone of more.
        let mut single: Vec<Element> = Vec::new();
        let mut i = 0;
        let mut used = 0;
        while i < groups.len() {
            let found = self.run(&groups, used, i).filter(|(begin, end, sides)| {
                let parts = self.split(groups.get(*begin..*end).unwrap_or_default(), sides);
                sides.len() >= 2 && self.beside(&parts)
            });
            let Some((begin, end, sides)) = found else {
                i += 1;
                continue;
            };
            single.extend(
                groups
                    .get(used..begin)
                    .unwrap_or_default()
                    .iter()
                    .flat_map(|g| g.elements.iter().copied()),
            );
            let parts = self.split(groups.get(begin..end).unwrap_or_default(), &sides);
            let tabular = self.tabular(&parts);
            if let Some(text) = self.around(&parts) {
                single.extend(text);
            } else if !tabular && self.prose(&parts, &sides) && sides.len() <= 4 {
                self.close(&mut zones, &mut single);
                let columns = parts
                    .iter()
                    .zip(&sides)
                    .map(|(part, &(left, right))| Col {
                        left,
                        right,
                        items: self.items(part, Column { left, right }),
                    })
                    .collect();
                zones.push(Zone { columns });
            } else if tabular || (self.aligned(&parts) && self.labelled(&parts, &sides).is_none()) {
                single.extend(self.join_rows(&parts));
            } else if let Some(edge) = self.labelled(&parts, &sides) {
                single.extend(self.hang(&parts, edge));
            } else {
                let piece = self.table(&parts, &sides);
                self.blocks.push(Some(piece));
                single.push(Element::Block(self.blocks.len() - 1));
            }
            i = end;
            used = end;
        }
        single.extend(
            groups
                .get(used..)
                .unwrap_or_default()
                .iter()
                .flat_map(|g| g.elements.iter().copied()),
        );
        self.close(&mut zones, &mut single);
        zones
    }

    /// Make a zone of one column of what has gathered.
    fn close(&mut self, zones: &mut Vec<Zone>, single: &mut Vec<Element>) {
        if single.is_empty() {
            return;
        }
        let column = self.edges;
        let items = self.items(single, column);
        single.clear();
        zones.push(Zone {
            columns: vec![Col {
                left: column.left,
                right: column.right,
                items,
            }],
        });
    }
}

/// Order the page's lines and blocks into zones of columns. `size` is the
/// page's usual text size.
pub(super) fn zones(
    lines: Vec<Line>,
    blocks: Vec<Piece>,
    source: Source,
    edges: Column,
    size: f64,
    dropped: &mut String,
) -> (Vec<Zone>, Vec<(f64, Inline)>) {
    let mut flow = Flow {
        lines: lines.into_iter().map(Some).collect(),
        blocks: blocks.into_iter().map(Some).collect(),
        source,
        edges,
        gutter: f64::max(8.0, 0.8 * size),
        size: size.max(4.0),
        dropped,
        floats: Vec::new(),
    };
    let zones = flow.zones();
    (zones, flow.floats)
}
