//! Bullets drawn as small filled shapes: each becomes a "•" at the start of
//! its line, so that the lines make a list.

use std::collections::HashMap;

use super::super::drawing::{Drawing, Shape, inked};
use super::chars::{Atom, Ch, Line, Style};
use super::index::Grid;

/// Whether a shape could be a bullet: small, about as high as wide, filled.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn dot(s: &Shape) -> bool {
    let (w, h) = (s.bbox[2] - s.bbox[0], s.bbox[3] - s.bbox[1]);
    s.alpha >= 0.5
        && s.fill.is_some_and(inked)
        && (1.0..=9.0).contains(&w)
        && (1.0..=9.0).contains(&h)
        && (w - h).abs() <= 0.35 * w.max(h)
}

/// The bullet before `line`: its index among the shapes.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn before(line: &Line, grid: &Grid, dots: &[(usize, Shape)]) -> Option<(usize, Shape)> {
    let size = line.size;
    let q = [
        line.x0 - 3.0 * size,
        line.base - 0.7 * size,
        line.x0 - 0.2 * size,
        line.base - 0.1 * size,
    ];
    grid.query(q)
        .into_iter()
        .filter_map(|i| dots.get(i))
        .filter(|(_, s)| {
            let middle = f64::midpoint(s.bbox[1], s.bbox[3]);
            s.bbox[2] - s.bbox[0] <= 0.6 * size
                && s.bbox[2] <= q[2]
                && s.bbox[0] >= q[0]
                && (q[1]..=q[3]).contains(&middle)
        })
        .max_by(|a, b| a.1.bbox[0].total_cmp(&b.1.bbox[0]))
        .copied()
}

/// Put a "•" before each line that a small shape stands before, where two or
/// more stand at one edge, and take those shapes out of the drawing.
pub(super) fn mark(drawing: &mut Drawing, lines: &mut [Line], chars: &mut Vec<Ch>) {
    let dots: Vec<(usize, Shape)> = drawing
        .shapes
        .iter()
        .enumerate()
        .filter(|(_, s)| dot(s))
        .map(|(i, s)| (i, *s))
        .take(2000)
        .collect();
    if dots.len() < 2 {
        return;
    }
    let mut grid = Grid::new(32.0);
    for (_, s) in &dots {
        grid.insert(s.bbox);
    }
    #[allow(clippy::cast_possible_truncation)] // a position on a page
    let edge = |s: &Shape| s.bbox[0].round() as i64;
    let found: Vec<(usize, usize, Shape)> = lines
        .iter()
        .enumerate()
        .filter_map(|(i, l)| before(l, &grid, &dots).map(|(at, s)| (i, at, s)))
        .collect();
    let mut at_edge: HashMap<i64, usize> = HashMap::new();
    for (_, _, s) in &found {
        let n = at_edge.entry(edge(s)).or_default();
        *n = n.saturating_add(1);
    }
    let mut gone = vec![false; drawing.shapes.len()];
    for (i, at, shape) in found {
        let Some(line) = lines.get_mut(i) else {
            continue;
        };
        let used = gone.get_mut(at);
        if at_edge.get(&edge(&shape)).is_none_or(|&n| n < 2) || used.as_deref() != Some(&false) {
            continue;
        }
        if let Some(used) = used {
            *used = true;
        }
        let colour = shape.fill.unwrap_or_default();
        let font = line.chars(chars).next().map_or(0, |c| c.style.font);
        let bullet = Ch {
            c: '•',
            b: shape.bbox,
            base: line.base,
            size: line.size,
            space: false,
            style: Style {
                font,
                colour,
                ..Style::default()
            },
        };
        line.atoms
            .splice(0..0, [Atom::Ch(chars.len()), Atom::Space]);
        line.x0 = shape.bbox[0];
        chars.push(bullet);
    }
    let mut at = 0usize;
    drawing.shapes.retain(|_| {
        let keep = gone.get(at) != Some(&true);
        at = at.saturating_add(1);
        keep
    });
}
