//! Pictures with text beside them: floated for the text to wrap round.

use std::collections::HashSet;

use super::super::super::model::{Float, Inline, Wrap};
use super::super::chars::Line;
use super::super::index::Box4;
use super::super::paragraph::Column;
use super::{Element, Flow, Item, Piece};

/// Float a picture that has several lines of the column beside it, for the
/// text to wrap round: set between those lines it would part them. Returns
/// the floated pictures and where their tops are.
pub(super) fn wrap_beside(
    pieces: &mut Vec<Piece>,
    lines: &mut [Line],
    column: Column,
) -> Vec<(f64, Inline)> {
    let mut floated = Vec::new();
    pieces.retain_mut(|piece| {
        let (Item::Para(para), Some(_)) = (&mut piece.item, piece.float) else {
            return true;
        };
        let b = piece.bbox;
        let level = |l: &Line| l.base > b[1] && l.base - l.size < b[3];
        let mut beside = lines.iter().filter(|l| level(l));
        // Text set from one edge: centred lines would not stay put.
        let start = beside.clone().map(|l| l.x0).next().unwrap_or(0.0);
        if beside.clone().count() < 2
            || beside.any(|l| {
                (l.x0 - start).abs() > 2.0 * l.size || (l.x0 < b[2] - 2.0 && l.x1 > b[0] + 2.0)
            })
        {
            return true;
        }
        for mut inline in std::mem::take(&mut para.p.content) {
            if let Inline::Picture(placed) = &mut inline {
                placed.float = Some(Float {
                    x: b[0] - column.left,
                    y: b[1],
                    wrap: Wrap::Beside,
                });
            }
            floated.push((b[1], inline));
        }
        widen(lines.iter_mut().filter(|l| level(l)), b, column);
        false
    });
    floated
}

/// Set the lines beside a picture across their whole width again, as the
/// text processor will wrap them round it.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn widen<'l>(lines: impl Iterator<Item = &'l mut Line>, picture: Box4, edges: Column) {
    let after = f64::midpoint(picture[0], picture[2]);
    let lines: Vec<&mut Line> = lines.collect();
    let (mut left, mut right) = (f64::INFINITY, f64::NEG_INFINITY);
    for l in &lines {
        if l.x0 > after {
            left = left.min(l.x0);
        } else {
            right = right.max(l.x1);
        }
    }
    for l in lines {
        if l.x0 > after {
            l.x0 -= (left - edges.left).max(0.0);
        } else {
            l.x1 += (edges.right - right).max(0.0);
        }
    }
}

impl Flow<'_> {
    /// Anchor a picture floated from `y` down in the nearest paragraph of
    /// its own column, which may be in a cell.
    #[allow(clippy::arithmetic_side_effects)] // f64 only
    pub(super) fn anchor(
        &mut self,
        items: &mut [Item],
        y: f64,
        mut inline: Inline,
        column: Column,
    ) {
        let near = items
            .iter()
            .enumerate()
            .filter_map(|(i, item)| match item {
                Item::Para(p) => Some((i, (p.top - y).abs())),
                Item::Table { .. } => None,
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|n| n.0);
        // A paragraph begins with its space before, where the one above ends.
        let above = near
            .and_then(|i| items.get(i.checked_sub(1)?))
            .map(Item::bottom);
        let para = near.and_then(|i| match items.get_mut(i) {
            Some(Item::Para(p)) => Some(p),
            _ => None,
        });
        if let Inline::Picture(placed) = &mut inline
            && let Some(float) = &mut placed.float
        {
            if let Some(p) = &para {
                float.y = y - above.unwrap_or(p.top).min(p.top);
            } else {
                float.x += column.left;
                float.wrap = Wrap::Square;
            }
        }
        match para {
            Some(p) => p.p.content.insert(0, inline),
            None => self.floats.push((y, inline)),
        }
    }

    pub(super) fn is_picture(&self, e: Element) -> bool {
        matches!(e, Element::Block(i) if self
            .blocks
            .get(i)
            .and_then(Option::as_ref)
            .is_some_and(|p| p.float.is_some()))
    }

    /// When the run is one column of text and pictures beside it, float
    /// them and set the text across the whole width again, as the text
    /// processor will wrap it round them. Returns the text.
    #[allow(clippy::arithmetic_side_effects)] // f64 only
    pub(super) fn around(&mut self, parts: &[Vec<Element>]) -> Option<Vec<Element>> {
        let pictured = |p: &[Element]| p.iter().all(|&e| self.is_picture(e));
        let (texts, pictures): (Vec<_>, Vec<_>) = parts.iter().partition(|p| !pictured(p));
        let [text] = texts.as_slice() else {
            return None;
        };
        // A line or two by a picture is a letterhead or a caption, which a
        // table holds together better.
        if pictures.is_empty()
            || text.len() < 3
            || text.iter().any(|&e| matches!(e, Element::Block(_)))
        {
            return None;
        }
        let text: Vec<Element> = (*text).clone();
        for e in pictures.into_iter().flatten().copied() {
            let b = self.bbox(e);
            self.unindent(&text, b);
            let Element::Block(i) = e else {
                continue;
            };
            let Some(piece) = self.blocks.get_mut(i).and_then(Option::take) else {
                continue;
            };
            if let (Item::Para(para), Some((x, y))) = (piece.item, piece.float) {
                for mut inline in para.p.content {
                    if let Inline::Picture(placed) = &mut inline {
                        placed.float = Some(Float {
                            x,
                            y,
                            wrap: Wrap::Square,
                        });
                    }
                    self.floats.push((b[1], inline));
                }
            }
        }
        Some(text)
    }

    /// Move the lines that keep clear of a picture out to the page's edge.
    pub(super) fn unindent(&mut self, text: &[Element], picture: Box4) {
        let chosen: HashSet<usize> = text
            .iter()
            .filter_map(|&e| match e {
                Element::Line(i) => Some(i),
                Element::Block(_) => None,
            })
            .collect();
        let level = |l: &Line| l.base > picture[1] && l.base - l.size < picture[3];
        let beside = self
            .lines
            .iter_mut()
            .enumerate()
            .filter(|(i, _)| chosen.contains(i))
            .filter_map(|(_, l)| l.as_mut())
            .filter(|l| level(l));
        widen(beside, picture, self.edges);
    }
}
