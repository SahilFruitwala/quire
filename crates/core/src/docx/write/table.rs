//! Tables: the model's cells laid into a grid, with merged places.

use std::fmt::Write as _;

use super::super::model::{Block, Cell, Table, VAlign};
use super::body::{Place, THIN, shading, spacer};
use super::{Writer, xml};

/// Most columns Word takes, and rows.
const MAX_COLUMNS: usize = 63;
const MAX_ROWS: usize = 32_767;
/// A row up to this high is kept on one page; a higher one could be cut off.
const UNSPLIT: f64 = 360.0;

/// A cell with its place in the grid.
struct Merged<'a> {
    row: usize,
    columns: usize,
    rows: usize,
    cell: &'a Cell,
    /// Cells whose place this one already had; their text joins its own.
    more: Vec<&'a Cell>,
}

/// The widths of the grid in twips; what is past Word's columns joins the
/// last.
fn widths(t: &Table) -> Vec<i64> {
    if t.widths.is_empty() {
        let count = t
            .rows
            .iter()
            .flat_map(|r| &r.cells)
            .map(|c| c.column.saturating_add(1))
            .max()
            .unwrap_or(1)
            .min(MAX_COLUMNS);
        let each = 9360i64.checked_div(count as i64).unwrap_or(9360);
        return vec![each.max(1); count];
    }
    let mut out: Vec<i64> = Vec::new();
    for (i, &width) in t.widths.iter().enumerate() {
        let width = xml::length(width).max(1);
        match out.last_mut() {
            Some(last) if i >= MAX_COLUMNS => {
                *last = last.saturating_add(width).min(31_680);
            }
            _ => out.push(width),
        }
    }
    out
}

/// Each cell's place, and which holds each place of the grid, row by row.
/// The first cell to reach a place keeps it, and later spans stop short.
fn lay(t: &Table, columns: usize) -> (Vec<Merged<'_>>, Vec<Option<usize>>) {
    let rows = t.rows.len().min(MAX_ROWS);
    let mut grid: Vec<Option<usize>> = vec![None; rows.saturating_mul(columns)];
    let mut cells: Vec<Merged<'_>> = Vec::new();
    let at = |row: usize, column: usize| row.saturating_mul(columns).saturating_add(column);
    for (r, row) in t.rows.iter().enumerate() {
        let r = r.min(rows.saturating_sub(1));
        for cell in &row.cells {
            let c = cell.column.min(columns.saturating_sub(1));
            if let Some(&Some(holder)) = grid.get(at(r, c)) {
                if let Some(holder) = cells.get_mut(holder) {
                    holder.more.push(cell);
                }
                continue;
            }
            let free = |row: usize, column: usize| grid.get(at(row, column)) == Some(&None);
            let wide = cell.column_span.clamp(1, columns.saturating_sub(c).max(1));
            let across = 1usize.saturating_add(
                (1..wide)
                    .take_while(|&k| free(r, c.saturating_add(k)))
                    .count(),
            );
            let tall = cell.row_span.clamp(1, rows.saturating_sub(r).max(1));
            let down = 1usize.saturating_add(
                (1..tall)
                    .take_while(|&k| {
                        (c..c.saturating_add(across)).all(|x| free(r.saturating_add(k), x))
                    })
                    .count(),
            );
            for row in r..r.saturating_add(down) {
                for column in c..c.saturating_add(across) {
                    if let Some(place) = grid.get_mut(at(row, column)) {
                        *place = Some(cells.len());
                    }
                }
            }
            cells.push(Merged {
                row: r,
                columns: across,
                rows: down,
                cell,
                more: Vec::new(),
            });
        }
    }
    (cells, grid)
}

/// `w:tcPr`, in the order of `CT_TcPr`.
fn cell_properties(out: &mut String, width: i64, span: usize, merge: &str, cell: Option<&Cell>) {
    let _ = write!(out, "<w:tcPr><w:tcW w:w=\"{width}\" w:type=\"dxa\"/>");
    if span > 1 {
        let _ = write!(out, "<w:gridSpan w:val=\"{span}\"/>");
    }
    out.push_str(merge);
    if let Some(cell) = cell {
        let [left, top, right, bottom] = cell.borders;
        if cell.borders.iter().any(Option::is_some) {
            out.push_str("<w:tcBorders>");
            for (side, border) in [
                ("top", top),
                ("left", left),
                ("bottom", bottom),
                ("right", right),
            ] {
                if let Some(border) = border {
                    let _ = write!(
                        out,
                        "<w:{side} w:val=\"single\" w:sz=\"{}\" w:space=\"0\" w:color=\"{}\"/>",
                        xml::eighths(border.width),
                        xml::colour(border.colour)
                    );
                }
            }
            out.push_str("</w:tcBorders>");
        }
        shading(out, cell.shade);
        let [left, top, right, bottom] = cell.padding.map(xml::length);
        let _ = write!(
            out,
            "<w:tcMar><w:top w:w=\"{top}\" w:type=\"dxa\"/><w:left w:w=\"{left}\" w:type=\"dxa\"/>\
             <w:bottom w:w=\"{bottom}\" w:type=\"dxa\"/><w:right w:w=\"{right}\" w:type=\"dxa\"/></w:tcMar>"
        );
        match cell.valign {
            VAlign::Top => {}
            VAlign::Center => out.push_str("<w:vAlign w:val=\"center\"/>"),
            VAlign::Bottom => out.push_str("<w:vAlign w:val=\"bottom\"/>"),
        }
    }
    out.push_str("</w:tcPr>");
}

impl<'a> Writer<'a> {
    pub(super) fn table(&mut self, out: &mut String, t: &'a Table, place: Place, depth: usize) {
        let widths = widths(t);
        let columns = widths.len();
        let (cells, grid) = lay(t, columns);
        let total = widths
            .iter()
            .fold(0i64, |a, &w| a.saturating_add(w))
            .min(31_680);
        let _ = write!(
            out,
            "<w:tbl><w:tblPr><w:tblW w:w=\"{total}\" w:type=\"dxa\"/>\
             <w:tblInd w:w=\"{}\" w:type=\"dxa\"/><w:tblLayout w:type=\"fixed\"/>\
             <w:tblCellMar><w:left w:w=\"0\" w:type=\"dxa\"/><w:right w:w=\"0\" w:type=\"dxa\"/></w:tblCellMar>\
             </w:tblPr><w:tblGrid>",
            xml::twips(t.indent)
        );
        for width in &widths {
            let _ = write!(out, "<w:gridCol w:w=\"{width}\"/>");
        }
        out.push_str("</w:tblGrid>");
        for (r, row) in t.rows.iter().take(MAX_ROWS).enumerate() {
            out.push_str("<w:tr>");
            let height = xml::length(row.height);
            let split = row.height > UNSPLIT;
            if !split || height > 0 || row.header {
                out.push_str("<w:trPr>");
                if !split {
                    out.push_str("<w:cantSplit/>");
                }
                if height > 0 {
                    let _ = write!(out, "<w:trHeight w:val=\"{height}\" w:hRule=\"atLeast\"/>");
                }
                if row.header {
                    out.push_str("<w:tblHeader/>");
                }
                out.push_str("</w:trPr>");
            }
            let mut c = 0;
            while c < columns {
                let holder = grid
                    .get(r.saturating_mul(columns).saturating_add(c))
                    .copied()
                    .flatten()
                    .and_then(|i| cells.get(i));
                let span = holder.map_or(1, |m| m.columns);
                let width = widths
                    .iter()
                    .skip(c)
                    .take(span)
                    .fold(0i64, |a, &w| a.saturating_add(w))
                    .min(31_680);
                out.push_str("<w:tc>");
                match holder {
                    Some(m) if m.row == r => {
                        let merge = if m.rows > 1 {
                            "<w:vMerge w:val=\"restart\"/>"
                        } else {
                            ""
                        };
                        cell_properties(out, width, span, merge, Some(m.cell));
                        let blocks: Vec<&Block> = std::iter::once(m.cell)
                            .chain(m.more.iter().copied())
                            .flat_map(|cell| &cell.blocks)
                            .collect();
                        if blocks.is_empty() {
                            spacer(out, THIN, "");
                        } else {
                            self.blocks(out, &blocks, place, depth.saturating_add(1), "");
                        }
                    }
                    other => {
                        // Below a merged cell, or a place no cell covers.
                        let merge = if other.is_some() { "<w:vMerge/>" } else { "" };
                        cell_properties(out, width, span, merge, other.map(|m| m.cell));
                        spacer(out, THIN, "");
                    }
                }
                out.push_str("</w:tc>");
                c = c.saturating_add(span);
            }
            out.push_str("</w:tr>");
        }
        out.push_str("</w:tbl>");
    }
}
