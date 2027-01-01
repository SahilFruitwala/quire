//! The tables `crate::tables` finds, with their borders, shading and the
//! alignment of their text (step 4).

use crate::tables::{Found, Glyph, TableCell};

use super::super::drawing::{Drawing, Kind, Stroke, inked};
use super::super::model::{Align, Block, Border, Cell, Row, Table, VAlign};
use super::chars::{Atom, Ch, Line};
use super::index::{Box4, Grid, area};
use super::paragraph::{Column, Para, paragraphs};
use super::runs::Source;

/// A table and where it is.
pub(super) struct TableItem {
    pub table: Table,
    pub bbox: Box4,
}

/// The drawn lines and shaded boxes, looked up by place.
struct Marks<'a> {
    strokes: &'a [Stroke],
    lines: Grid,
    fills: Vec<(Box4, u32)>,
    shading: Grid,
}

impl<'a> Marks<'a> {
    #[allow(clippy::arithmetic_side_effects)] // f64 only
    fn new(drawing: &'a Drawing) -> Marks<'a> {
        let mut lines = Grid::new(32.0);
        for s in &drawing.strokes {
            lines.insert(if s.horizontal {
                [s.from, s.at, s.to, s.at]
            } else {
                [s.at, s.from, s.at, s.to]
            });
        }
        let mut shading = Grid::new(32.0);
        let mut fills = Vec::new();
        for s in &drawing.shapes {
            if s.kind == Kind::Rect
                && s.alpha >= 0.5
                && let Some(c) = s.fill
            {
                shading.insert(s.bbox);
                fills.push((s.bbox, c));
            }
        }
        Marks {
            strokes: &drawing.strokes,
            lines,
            fills,
            shading,
        }
    }

    /// The border on one side of a cell: drawn lines cover 60% of it.
    #[allow(clippy::arithmetic_side_effects)] // f64 only
    fn border(&self, horizontal: bool, at: f64, from: f64, to: f64) -> Option<Border> {
        let q = if horizontal {
            [from, at - 2.5, to, at + 2.5]
        } else {
            [at - 2.5, from, at + 2.5, to]
        };
        let mut pieces: Vec<(f64, f64, &Stroke)> = self
            .lines
            .query(q)
            .into_iter()
            .filter_map(|i| self.strokes.get(i))
            .filter(|s| s.horizontal == horizontal)
            .filter_map(|s| {
                let (a, b) = (s.from.max(from), s.to.min(to));
                (b > a).then_some((a, b, s))
            })
            .take(400)
            .collect();
        pieces.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut covered = 0.0;
        let mut reach = from;
        for &(a, b, _) in &pieces {
            covered += (b - a.max(reach)).max(0.0);
            reach = reach.max(b);
        }
        if covered < 0.6 * (to - from) || covered <= 0.0 {
            return None;
        }
        let (_, _, s) = pieces
            .iter()
            .max_by(|a, b| (a.1 - a.0).total_cmp(&(b.1 - b.0)))?;
        Some(Border {
            width: s.width.clamp(0.25, 12.0),
            colour: s.colour,
        })
    }

    /// The colour of the topmost box covering most of the cell.
    #[allow(clippy::arithmetic_side_effects)] // f64 only
    fn shade(&self, cell: Box4) -> Option<u32> {
        let (x, y) = (
            f64::midpoint(cell[0], cell[2]),
            f64::midpoint(cell[1], cell[3]),
        );
        let covers = |b: &Box4| {
            let part = [
                cell[0].max(b[0]),
                cell[1].max(b[1]),
                cell[2].min(b[2]),
                cell[3].min(b[3]),
            ];
            area(part) >= 0.7 * area(cell)
        };
        self.shading
            .query([x, y, x, y])
            .into_iter()
            .rev()
            .filter_map(|i| self.fills.get(i))
            .find(|(b, _)| covers(b))
            .map(|&(_, c)| c)
            .filter(|&c| inked(c))
    }
}

/// Where the lines sit in their cell.
struct Fit {
    align: Align,
    valign: VAlign,
    padding: [f64; 4],
}

#[allow(clippy::arithmetic_side_effects)] // f64 only
fn fit(lines: &[Line], cell: Box4) -> Fit {
    let gaps = lines.iter().map(|l| (l.x0 - cell[0], cell[2] - l.x1));
    let left = gaps.clone().fold(f64::INFINITY, |m, g| m.min(g.0));
    let right = gaps.clone().fold(f64::INFINITY, |m, g| m.min(g.1));
    let align = if lines.is_empty() {
        Align::Start
    } else if gaps.clone().all(|(l, r)| (l - r).abs() <= 3.0 && l > 2.5) {
        Align::Center
    } else if gaps.clone().all(|(l, r)| r <= 0.5 * l && l > 8.0) {
        Align::End
    } else {
        Align::Start
    };
    let (top, bottom) = match (lines.first(), lines.last()) {
        (Some(a), Some(b)) => (a.bbox()[1] - cell[1], cell[3] - b.bbox()[3]),
        _ => (0.0, 0.0),
    };
    let valign = if top > 3.0 && (top - bottom).abs() <= f64::max(2.0, 0.25 * top) {
        VAlign::Center
    } else if top > 5.0 && bottom < 0.4 * top {
        VAlign::Bottom
    } else {
        VAlign::Top
    };
    let clean = |v: f64, most: f64| {
        if v.is_finite() {
            v.clamp(0.0, most)
        } else {
            0.0
        }
    };
    // The side the text starts from is as drawn; the other keeps little, so
    // that a font a shade wider doesn't break its words.
    let (before, after) = match align {
        Align::End => (clean(left, 2.0), clean(right, 5.4)),
        Align::Start => (clean(left, 5.4), clean(right, 2.0)),
        Align::Justify => (clean(left, 5.4), clean(right, 5.4)),
        Align::Center => (clean(left, 2.0), clean(right, 2.0)),
    };
    Fit {
        align,
        valign,
        padding: [before, clean(top, 4.0), after, 0.0],
    }
}

/// The lines of a cell, and the characters they use.
fn cell_lines(cell: &[Vec<Glyph>], chars: &[Ch], used: &mut [bool]) -> Vec<Line> {
    cell.iter()
        .filter_map(|glyphs| {
            let atoms = glyphs
                .iter()
                .map(|g| {
                    if g.gap {
                        return Atom::Space;
                    }
                    if let Some(u) = used.get_mut(g.at) {
                        *u = true;
                    }
                    Atom::Ch(g.at)
                })
                .collect();
            Line::new(atoms, chars, 0, 0)
        })
        .collect()
}

/// The paragraphs of a cell or a box, set between its edges less `padding`.
#[allow(clippy::arithmetic_side_effects)] // f64 only
pub(super) fn inside(
    lines: &[Line],
    source: Source,
    cell: Box4,
    padding: [f64; 4],
    dropped: &mut String,
) -> Vec<Para> {
    let column = Column {
        left: cell[0] + padding[0],
        right: cell[2] - padding[2],
    };
    paragraphs(lines, source, column, true, dropped)
}

/// Set the space between the paragraphs, from `top` on, and make blocks of
/// them.
#[allow(clippy::arithmetic_side_effects)] // f64 only
pub(super) fn blocks(paras: Vec<Para>, top: f64) -> Vec<Block> {
    let mut above = top;
    paras
        .into_iter()
        .map(|mut para| {
            para.p.before = (para.top - above).clamp(0.0, 1584.0);
            above = para.bottom;
            super::lists::keep_marker(&mut para);
            Block::Paragraph(para.p)
        })
        .collect()
}

/// Keep a cell's text no taller than the cell, or its row would grow: less
/// space above first, then lines set closer.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn squeeze(paras: &mut [Para], padding: &mut [f64; 4], height: f64) {
    let lines: f64 = paras
        .iter()
        .map(|p| p.p.pitch.unwrap_or(0.0) * p.lines as f64)
        .sum();
    if !(lines > 0.0 && height > 0.0) || padding[1] + lines <= height {
        return;
    }
    padding[1] = (height - lines).clamp(0.0, padding[1]);
    let factor = height / lines;
    if factor < 1.0 {
        for p in paras {
            let least = p.size;
            p.p.pitch = p.p.pitch.map(|v| (v * factor).max(least.min(v)));
        }
    }
}

/// The edges between `count` columns or rows, from the cells' boxes.
fn edges(cells: &[TableCell], count: usize, across: bool) -> Vec<f64> {
    let mut out = vec![f64::NAN; count.saturating_add(1)];
    for c in cells {
        let (at, span, a, b) = if across {
            (c.column, c.column_span, c.bbox[0], c.bbox[2])
        } else {
            (c.row, c.row_span, c.bbox[1], c.bbox[3])
        };
        if let Some(e) = out.get_mut(at) {
            *e = a;
        }
        if let Some(e) = out.get_mut(at.saturating_add(span)) {
            *e = b;
        }
    }
    let mut last = out.iter().copied().find(|v| v.is_finite()).unwrap_or(0.0);
    for e in &mut out {
        if e.is_finite() {
            last = *e;
        } else {
            *e = last;
        }
    }
    out
}

#[allow(clippy::arithmetic_side_effects)] // f64 only
fn sizes(edges: &[f64]) -> Vec<f64> {
    edges
        .windows(2)
        .map(|w| match w {
            [a, b] => (b - a).clamp(1.0, 1584.0),
            _ => 1.0,
        })
        .collect()
}

/// Whether the first row is the table's head: all bold, or shaded and the
/// second not so.
fn headed(rows: &[Row]) -> bool {
    let (Some(first), Some(second)) = (rows.first(), rows.get(1)) else {
        return false;
    };
    let texts = || {
        first
            .cells
            .iter()
            .flat_map(|c| &c.blocks)
            .flat_map(|b| match b {
                Block::Paragraph(p) => p.content.as_slice(),
                Block::Table(_) => &[],
            })
    };
    let bold = texts().next().is_some()
        && texts().all(|i| match i {
            super::super::model::Inline::Text { style, .. } => style.bold,
            _ => true,
        });
    let shade = |r: &Row| r.cells.first().and_then(|c| c.shade);
    bold || (first.cells.iter().all(|c| c.shade.is_some()) && shade(first) != shade(second))
}

fn convert(
    found: &Found,
    marks: &Marks,
    source: Source,
    used: &mut [bool],
    dropped: &mut String,
) -> TableItem {
    let count = found.table.rows.len();
    let xs = edges(&found.table.cells, found.table.column_count, true);
    let ys = edges(&found.table.cells, count, false);
    let mut rows: Vec<Row> = sizes(&ys)
        .into_iter()
        .map(|height| Row {
            height,
            ..Row::default()
        })
        .collect();
    for (cell, lines) in found.table.cells.iter().zip(&found.lines) {
        let lines = cell_lines(lines, source.chars, used);
        let fit = fit(&lines, cell.bbox);
        let mut paras = inside(&lines, source, cell.bbox, fit.padding, dropped);
        for para in &mut paras {
            if para.p.align != Align::Justify {
                para.p.align = fit.align;
                para.p.indent = 0.0;
                para.p.indent_end = 0.0;
                para.p.first_line = 0.0;
            }
        }
        let [x0, y0, x1, y1] = cell.bbox;
        let mut padding = fit.padding;
        #[allow(clippy::arithmetic_side_effects)] // f64 only
        squeeze(&mut paras, &mut padding, y1 - y0);
        #[allow(clippy::arithmetic_side_effects)] // f64 only
        let top = y0 + padding[1];
        let out = Cell {
            column: cell.column,
            column_span: cell.column_span,
            row_span: cell.row_span,
            borders: [
                marks.border(false, x0, y0, y1),
                marks.border(true, y0, x0, x1),
                marks.border(false, x1, y0, y1),
                marks.border(true, y1, x0, x1),
            ],
            padding,
            shade: marks.shade(cell.bbox),
            valign: fit.valign,
            blocks: blocks(paras, top),
        };
        if let Some(row) = rows.get_mut(cell.row) {
            row.cells.push(out);
        }
    }
    let header = headed(&rows);
    if let Some(first) = rows.first_mut() {
        first.header = header;
    }
    TableItem {
        table: Table {
            widths: sizes(&xs),
            rows,
            ..Table::default()
        },
        bbox: found.table.bbox,
    }
}

/// The page's tables. `used` gets the characters in their cells.
pub(super) fn tables(
    found: &[Found],
    drawing: &Drawing,
    source: Source,
    used: &mut [bool],
    dropped: &mut String,
) -> Vec<TableItem> {
    let marks = Marks::new(drawing);
    found
        .iter()
        .map(|t| convert(t, &marks, source, used, dropped))
        .collect()
}
