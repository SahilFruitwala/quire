//! Boxes looked up by place: a grid of square cells over the page.

use std::collections::HashMap;

/// A box over more cells than this is kept in a list of its own.
const SPREAD: i64 = 64;
/// Most boxes kept in one cell or in that list: more than a page can use at
/// one place.
const PILE: usize = 256;

/// `[x0 y0 x1 y1]`.
pub(super) type Box4 = [f64; 4];

pub(super) fn overlap(a: Box4, b: Box4) -> bool {
    a[0] <= b[2] && b[0] <= a[2] && a[1] <= b[3] && b[1] <= a[3]
}

pub(super) fn holds(b: Box4, x: f64, y: f64) -> bool {
    x >= b[0] && x <= b[2] && y >= b[1] && y <= b[3]
}

pub(super) fn join(a: Box4, b: Box4) -> Box4 {
    [
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[2].max(b[2]),
        a[3].max(b[3]),
    ]
}

pub(super) const NOTHING: Box4 = [
    f64::INFINITY,
    f64::INFINITY,
    f64::NEG_INFINITY,
    f64::NEG_INFINITY,
];

#[allow(clippy::arithmetic_side_effects)] // f64 only
pub(super) fn area(b: Box4) -> f64 {
    (b[2] - b[0]).max(0.0) * (b[3] - b[1]).max(0.0)
}

#[derive(Default)]
pub(super) struct Grid {
    size: f64,
    cells: HashMap<(i64, i64), Vec<usize>>,
    large: Vec<usize>,
    boxes: Vec<Box4>,
}

impl Grid {
    pub fn new(size: f64) -> Grid {
        Grid {
            size: size.max(1.0),
            ..Grid::default()
        }
    }

    #[allow(clippy::arithmetic_side_effects, clippy::cast_possible_truncation)] // f64 only
    fn range(&self, b: Box4) -> [i64; 4] {
        b.map(|v| (v.clamp(-1e7, 1e7) / self.size).floor() as i64)
    }

    /// Add a box; returns its number, counted from 0.
    pub fn insert(&mut self, b: Box4) -> usize {
        let id = self.boxes.len();
        self.boxes.push(b);
        let [x0, y0, x1, y1] = self.range(b);
        let wide = x1.saturating_sub(x0).saturating_add(1);
        let high = y1.saturating_sub(y0).saturating_add(1);
        if wide.saturating_mul(high) > SPREAD {
            if self.large.len() < PILE {
                self.large.push(id);
            }
            return id;
        }
        for x in x0..=x1 {
            for y in y0..=y1 {
                let cell = self.cells.entry((x, y)).or_default();
                if cell.len() < PILE {
                    cell.push(id);
                }
            }
        }
        id
    }

    /// The numbers of the boxes that touch `q`, in order.
    pub fn query(&self, q: Box4) -> Vec<usize> {
        let [x0, y0, x1, y1] = self.range(q);
        let wide = x1.saturating_sub(x0).saturating_add(1);
        let high = y1.saturating_sub(y0).saturating_add(1);
        let mut found: Vec<usize> = self.large.clone();
        if wide.saturating_mul(high) > SPREAD.saturating_mul(16) {
            found = (0..self.boxes.len()).collect();
        } else {
            for x in x0..=x1 {
                for y in y0..=y1 {
                    found.extend(self.cells.get(&(x, y)).into_iter().flatten());
                }
            }
            found.sort_unstable();
            found.dedup();
        }
        found.retain(|&i| self.boxes.get(i).is_some_and(|&b| overlap(b, q)));
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_small_and_large_boxes_once() {
        let mut g = Grid::new(10.0);
        g.insert([0.0, 0.0, 25.0, 5.0]);
        g.insert([0.0, 0.0, 1000.0, 1000.0]);
        g.insert([500.0, 500.0, 501.0, 501.0]);
        assert_eq!(g.query([1.0, 1.0, 30.0, 4.0]), [0, 1]);
        assert_eq!(g.query([500.0, 500.0, 500.5, 500.5]), [1, 2]);
        assert_eq!(g.query([-1e9, -1e9, 1e9, 1e9]), [0, 1, 2]);
    }
}
