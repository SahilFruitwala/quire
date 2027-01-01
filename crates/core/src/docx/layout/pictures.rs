//! Putting a page's pictures, boxes and tables where they belong among its
//! lines (steps 5 and 6).

use std::collections::{HashMap, HashSet};

use super::super::drawing::Drawing;
use super::super::model::{
    Align, Block as Model, Border, Cell, Float, Inline, Paragraph, Placed, Row, Table, Wrap,
};
use super::chars::{Atom, Line, garbled};
use super::figures::{Art, Boxed, Shown};
use super::flow::{Item, Piece};
use super::index::{Box4, NOTHING, holds, join};
use super::page::Sheet;
use super::paragraph::{Column, Para};
use super::png;
use super::runs::Source;
use super::tables::{TableItem, blocks, inside};

/// Something with a place of its own among the lines.
pub(super) enum Block {
    Table(TableItem),
    Picture { bbox: Box4, placed: Placed },
}

impl From<TableItem> for Block {
    fn from(table: TableItem) -> Block {
        Block::Table(table)
    }
}

impl Block {
    pub fn bbox(&self) -> Box4 {
        match self {
            Block::Table(t) => t.bbox,
            Block::Picture { bbox, .. } => *bbox,
        }
    }

    /// As the flow takes it, set between `edges`.
    #[allow(clippy::arithmetic_side_effects)] // f64 only
    pub fn piece(self, sheet: &Sheet, edges: Column) -> Piece {
        let bbox = self.bbox();
        let mut float = None;
        let item = match self {
            Block::Table(t) => Item::Table {
                table: t.table,
                left: t.bbox[0],
                top: t.bbox[1],
                bottom: t.bbox[3],
            },
            Block::Picture { placed, .. } => {
                let at = sheet.placed(bbox);
                float = Some((at[0], at[1]));
                let (align, indent) = align(bbox, edges);
                Item::Para(Box::new(Para {
                    p: Paragraph {
                        align,
                        indent,
                        content: vec![Inline::Picture(placed)],
                        ..Paragraph::default()
                    },
                    top: bbox[1],
                    bottom: bbox[3],
                    ..Para::default()
                }))
            }
        };
        Piece { bbox, item, float }
    }
}

/// How a picture's paragraph is set so that it stands at its place in a
/// column between `edges`, and never past them: a picture pushed out of a
/// table's cell does not show.
#[allow(clippy::arithmetic_side_effects)] // f64 only
pub(super) fn align([x0, _, x1, _]: Box4, edges: Column) -> (Align, f64) {
    let width = edges.right - edges.left;
    let centre = (f64::midpoint(x0, x1) - f64::midpoint(edges.left, edges.right)).abs();
    if centre <= 0.05 * width {
        (Align::Center, 0.0)
    } else if (x1 - edges.right).abs() <= 6.0 {
        (Align::End, 0.0)
    } else {
        let room = (width - (x1 - x0)).max(0.0);
        (Align::Start, (x0 - edges.left).clamp(0.0, room.min(1584.0)))
    }
}

/// Replace a line that can't be read with a picture of it.
pub(super) fn unreadable_lines(
    sheet: &mut Sheet,
    lines: &mut [Line],
    chars: &[super::chars::Ch],
) -> bool {
    let mut any = false;
    for line in lines {
        if !garbled(line.chars(chars), 4) {
            continue;
        }
        let bbox = line.atoms.iter().fold(NOTHING, |b, a| match a {
            Atom::Ch(i) => chars.get(*i).map_or(b, |c| join(b, c.b)),
            _ => b,
        });
        let (width, height) = sheet.size(bbox);
        let Some(index) = sheet.region(bbox, true) else {
            return any;
        };
        for atom in &line.atoms {
            if let Atom::Ch(i) = atom
                && let Some(p) = sheet.pictured.get_mut(*i)
            {
                *p = true;
            }
        }
        line.atoms = vec![Atom::Picture {
            index,
            width,
            height,
        }];
        line.solo = true;
        any = true;
    }
    any
}

/// A page colour, as one pixel stretched under the page.
pub(super) fn background(sheet: &mut Sheet, colour: Option<u32>) {
    let Some(colour) = colour else {
        return;
    };
    let [_, r, g, b] = colour.to_be_bytes();
    let file = crate::render::encode::png(&[r, g, b], 1, 1, 2);
    let (width, height) = sheet.size([0.0, 0.0, sheet.width, sheet.height]);
    if let Some(picture) = sheet.store.picture(file, false) {
        sheet
            .out
            .page
            .behind
            .push(floating(picture, width, height, (0.0, 0.0), Wrap::Behind));
    }
}

fn floating(picture: usize, width: f64, height: f64, (x, y): (f64, f64), wrap: Wrap) -> Placed {
    Placed {
        picture,
        width,
        height,
        float: Some(Float { x, y, wrap }),
    }
}

/// The picture of a piece of art, from the drawing or to be drawn.
fn picture(
    sheet: &mut Sheet,
    drawing: &Drawing,
    art: &Art,
    seen: &mut HashMap<u32, Option<usize>>,
) -> Option<usize> {
    match art.shown {
        Shown::Region => sheet.region(art.bbox, !art.behind),
        Shown::Image(i) => {
            let id = drawing.images.get(i)?.id;
            *seen.entry(id).or_insert_with(|| {
                let (file, jpeg) = png::smaller(drawing.png(id)?);
                sheet.store.picture(file, jpeg)
            })
        }
    }
}

/// A picture no taller than this many text sizes (1.6 line heights) is
/// one of its line's characters.
const SMALL: f64 = 1.9;

/// Where a picture goes into a line: as one of its characters.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn within(line: &Line, b: Box4) -> bool {
    let y = f64::midpoint(b[1], b[3]);
    let [_, y0, _, y1] = line.bbox();
    b[3] - b[1] < SMALL * line.size
        && y >= y0
        && y <= y1
        && b[0] >= line.x0 - 3.0 * line.size
        && b[2] <= line.x1 + 3.0 * line.size
}

#[allow(clippy::arithmetic_side_effects)] // f64 only
fn inline_into(line: &mut Line, atom: Atom, b: Box4, source: Source) {
    let at = line
        .atoms
        .iter()
        .position(
            |a| matches!(a, Atom::Ch(i) if source.chars.get(*i).is_some_and(|c| c.b[0] > b[0])),
        )
        .unwrap_or(line.atoms.len());
    let apart = matches!(line.atoms.get(at), Some(Atom::Ch(i))
        if source.chars.get(*i).is_some_and(|c| !c.space && c.b[0] - b[2] > 0.15 * c.size));
    line.atoms.insert(at, atom);
    if apart {
        line.atoms.insert(at.saturating_add(1), Atom::Space);
    }
    line.x0 = line.x0.min(b[0]);
    line.x1 = line.x1.max(b[2]);
}

/// Put a picture at the end of the table cell it lies in.
fn into_cell(tables: &mut [TableItem], b: Box4, placed: Placed) -> bool {
    let (x, y) = (f64::midpoint(b[0], b[2]), f64::midpoint(b[1], b[3]));
    let Some(t) = tables.iter_mut().find(|t| holds(t.bbox, x, y)) else {
        return false;
    };
    // The cell, told by the widths and heights before it.
    #[allow(clippy::arithmetic_side_effects)] // f64 only
    let find = |start: f64, sizes: &mut dyn Iterator<Item = f64>, at: f64| {
        let mut edge = start;
        let mut index = 0usize;
        for (i, size) in sizes.enumerate() {
            if at < edge {
                break;
            }
            index = i;
            edge += size;
        }
        index
    };
    let column = find(t.bbox[0], &mut t.table.widths.iter().copied(), x);
    #[allow(clippy::arithmetic_side_effects)] // f64 only
    let across = {
        let left = t.bbox[0] + t.table.widths.iter().take(column).sum::<f64>();
        (b[0] - left) / t.table.widths.get(column).copied().unwrap_or(0.0).max(1.0)
    };
    let row = find(t.bbox[1], &mut t.table.rows.iter().map(|r| r.height), y);
    let cell = t
        .table
        .rows
        .iter_mut()
        .take(row.saturating_add(1))
        .enumerate()
        .flat_map(|(r, line)| line.cells.iter_mut().map(move |c| (r, c)))
        .find(|(r, c)| {
            column >= c.column
                && column < c.column.saturating_add(c.column_span)
                && row < r.saturating_add(c.row_span)
        });
    let Some((_, cell)) = cell else {
        return false;
    };
    // An icon beside the cell's text goes into its words: at their start
    // when drawn at the cell's left, otherwise at their end.
    let words = cell.blocks.iter_mut().find_map(|block| match block {
        Model::Paragraph(p) if small(&p.content, placed.height) => Some(p),
        _ => None,
    });
    if let Some(p) = words {
        let at = if across < 0.25 { 0 } else { p.content.len() };
        p.content.insert(at, Inline::Picture(placed));
    } else {
        cell.blocks.push(Model::Paragraph(Paragraph {
            content: vec![Inline::Picture(placed)],
            ..Paragraph::default()
        }));
    }
    true
}

/// Whether a picture this high is small beside the text of `content`.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn small(content: &[Inline], height: f64) -> bool {
    content
        .iter()
        .any(|c| matches!(c, Inline::Text { style, .. } if height < SMALL * style.size))
}

/// Give every picture its place: in a line, in a cell, under the text, or a
/// block of its own, which the flow may yet float beside the text.
pub(super) fn place(
    sheet: &mut Sheet,
    drawing: &Drawing,
    art: Vec<Art>,
    lines: &mut [Line],
    tables: &mut [TableItem],
    source: Source,
) -> Vec<Block> {
    let mut out = Vec::new();
    let mut seen = HashMap::new();
    let mut grid = super::index::Grid::new(32.0);
    for l in lines.iter() {
        grid.insert([0.0, l.bbox()[1], 1.0, l.bbox()[3]]);
    }
    for art in art.into_iter().take(2000) {
        let Some(index) = picture(sheet, drawing, &art, &mut seen) else {
            continue;
        };
        let b = art.bbox;
        let (width, height) = sheet.size(b);
        let at = sheet.placed(b);
        if art.behind {
            let placed = floating(index, width, height, (at[0], at[1]), Wrap::Behind);
            sheet.out.page.behind.push(placed);
            continue;
        }
        let placed = Placed {
            picture: index,
            width,
            height,
            float: None,
        };
        if into_cell(tables, b, placed) {
            continue;
        }
        // A picture at the foot of the page, with no text under it, would
        // push its own paragraph onto a page of its own.
        if b[3] > 0.93 * sheet.height && lines.iter().all(|l| l.base < b[1]) {
            let placed = floating(index, width, height, (at[0], at[1]), Wrap::Behind);
            sheet.out.page.behind.push(placed);
            continue;
        }
        let near = grid.query([0.0, b[1], 1.0, b[3]]);
        if let Some(&i) = near
            .iter()
            .find(|&&i| lines.get(i).is_some_and(|l| within(l, b)))
            && let Some(line) = lines.get_mut(i)
        {
            let atom = Atom::Picture {
                index,
                width,
                height,
            };
            inline_into(line, atom, b, source);
        } else {
            out.push(Block::Picture { bbox: b, placed });
        }
    }
    out
}

/// A one-cell table for each box of text; its lines leave the list.
#[allow(clippy::arithmetic_side_effects)] // f64 only
pub(super) fn boxes(
    boxes: Vec<Boxed>,
    lines: &mut Vec<Line>,
    source: Source,
    dropped: &mut String,
) -> Vec<Block> {
    let mut out = Vec::new();
    for b in boxes {
        let wanted: HashSet<usize> = b.lines.iter().copied().collect();
        let (mut held, rest): (Vec<Line>, Vec<Line>) = std::mem::take(lines)
            .into_iter()
            .partition(|l| wanted.contains(&l.order));
        *lines = rest;
        if held.is_empty() {
            continue;
        }
        held.sort_by_key(|l| l.order);
        let [x0, y0, x1, y1] = b.bbox;
        let gap = |v: f64, most: f64| {
            if v.is_finite() {
                v.clamp(0.0, most)
            } else {
                0.0
            }
        };
        let left = gap(
            held.iter().fold(f64::INFINITY, |m, l| m.min(l.x0 - x0)),
            24.0,
        );
        let right = gap(
            held.iter().fold(f64::INFINITY, |m, l| m.min(x1 - l.x1)),
            24.0,
        );
        let side = left.min(right);
        let top = held.first().map_or(0.0, |l| gap(l.bbox()[1] - y0, 24.0));
        let padding = [side, top, side, 0.0];
        let paras = inside(&held, source, b.bbox, padding, dropped);
        let border: Option<Border> = b.border;
        out.push(Block::Table(TableItem {
            table: Table {
                widths: vec![(x1 - x0).clamp(1.0, 1584.0)],
                rows: vec![Row {
                    height: (y1 - y0).clamp(1.0, 1584.0),
                    header: false,
                    cells: vec![Cell {
                        column: 0,
                        column_span: 1,
                        row_span: 1,
                        borders: [border; 4],
                        padding,
                        shade: b.shade,
                        blocks: blocks(paras, y0 + top),
                        ..Cell::default()
                    }],
                }],
                ..Table::default()
            },
            bbox: b.bbox,
        }));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_past_its_columns_edge_is_not_indented_out_of_it() {
        let column = Column {
            left: 100.0,
            right: 300.0,
        };
        let (side, indent) = align([250.0, 0.0, 400.0, 10.0], column);
        assert_eq!(side, Align::Start);
        assert!((indent - 50.0).abs() < 1e-9, "{indent}");
    }
}
