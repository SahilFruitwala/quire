//! Fit a match's box between its neighbours.
//!
//! The engine removes every glyph whose box touches a redaction box, and a
//! glyph box runs from the font's ascent to its descent. A match's own box
//! would so take parts of the lines above and below when the leading is
//! tight, and kerned neighbours on the same line.

use quire_pdf::Rect;

/// Kept between a trimmed edge and a neighbour: touching counts as overlap.
const EPSILON: f64 = 0.01;
/// Most the top and the bottom give way, as a part of the box's height.
const VERTICAL: f64 = 0.25;
/// Most the sides give way, as a part of the outermost character's width.
const SIDE: f64 = 1.0 / 3.0;
/// Most matches times kept characters that a page is trimmed for. A real page
/// stays far below this (5,000 characters is at most about 6 million); beyond
/// it matches keep their whole boxes, which removes more, never less.
const MAX_PAIRS: usize = 500_000_000;

/// Whether `trim`, run for each of `matches` over `others` kept characters,
/// stays within [`MAX_PAIRS`].
pub fn affordable(matches: usize, others: usize) -> bool {
    matches.saturating_mul(others) <= MAX_PAIRS
}

fn touches(a: &Rect, b: &Rect) -> bool {
    a.x0 <= b.x1 && a.x1 >= b.x0 && a.y0 <= b.y1 && a.y1 >= b.y0
}

fn inset(r: Rect, [top, bottom, left, right]: [f64; 4]) -> Rect {
    Rect {
        x0: r.x0 + left,
        y0: r.y0 + top,
        x1: r.x1 - right,
        y1: r.y1 - bottom,
    }
}

/// `area` pulled in, as far as needed and allowed, so that it stays off
/// `others`, the boxes of the characters to keep. `matched` are the boxes of
/// the characters to remove; the result touches every one of them. Where a
/// neighbour can't be cleared it is left under the box, and lost. Boxes are
/// in displayed coordinates, y down, around upright text.
pub fn trim(area: Rect, matched: &[Rect], others: &[Rect]) -> Rect {
    let width = |r: Option<&Rect>| r.map_or(0.0, |r| r.x1 - r.x0);
    let height = area.y1 - area.y0;
    let leftmost = matched.iter().min_by(|a, b| a.x0.total_cmp(&b.x0));
    let rightmost = matched.iter().max_by(|a, b| a.x1.total_cmp(&b.x1));
    let limits = [
        VERTICAL * height,
        VERTICAL * height,
        SIDE * width(leftmost),
        SIDE * width(rightmost),
    ];
    let mut insets = [0.0f64; 4];
    for other in others {
        if !touches(&inset(area, insets), other) {
            continue;
        }
        let needed = [
            other.y1 + EPSILON - area.y0,
            area.y1 - other.y0 + EPSILON,
            other.x1 + EPSILON - area.x0,
            area.x1 - other.x0 + EPSILON,
        ];
        // The side that gives up the smallest part of what it may.
        let cheapest = insets
            .iter_mut()
            .zip(needed.iter().zip(&limits))
            .filter(|(_, (need, limit))| need <= limit)
            .min_by(|(_, a), (_, b)| (a.0 / a.1).total_cmp(&(b.0 / b.1)));
        if let Some((side, (&need, _))) = cheapest {
            *side = side.max(need);
        }
    }
    let trimmed = inset(area, insets);
    if matched.iter().all(|m| touches(&trimmed, m)) {
        trimmed
    } else {
        area
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A line of 10 pt high boxes from `x`, 5 pt wide each, at `y`.
    fn line(x: f64, y: f64, n: u32) -> Vec<Rect> {
        (0..n)
            .map(|i| {
                let x = x + 5.0 * f64::from(i);
                Rect::new(x, y, x + 5.0, y + 10.0)
            })
            .collect()
    }

    fn clear(r: &Rect, others: &[Rect]) -> bool {
        others.iter().all(|o| !touches(r, o))
    }

    #[test]
    fn nothing_near_leaves_the_box() {
        let area = Rect::new(10.0, 20.0, 20.0, 30.0);
        let got = trim(area, &line(10.0, 20.0, 2), &line(40.0, 20.0, 2));
        assert_eq!(got, area);
    }

    #[test]
    fn tight_lines_above_and_below() {
        let area = Rect::new(10.0, 20.0, 20.0, 30.0);
        // Leading of 8 pt for boxes 10 pt high.
        let mut others = line(0.0, 12.0, 8);
        others.extend(line(0.0, 28.0, 8));
        let got = trim(area, &line(10.0, 20.0, 2), &others);
        assert!(clear(&got, &others), "{got:?}");
        // Only as far as the neighbours reach: 2 pt into each side.
        assert!((got.y0 - 22.01).abs() < 1e-9 && (got.y1 - 27.99).abs() < 1e-9);
        assert!(got.x0 - area.x0 < 0.02 && area.x1 - got.x1 < 0.02);
    }

    #[test]
    fn touching_and_kerned_neighbours_on_the_line() {
        let area = Rect::new(10.0, 20.0, 20.0, 30.0);
        let others = [
            Rect::new(5.0, 20.0, 10.0, 30.0),
            Rect::new(19.0, 20.0, 24.0, 30.0),
        ];
        let got = trim(area, &line(10.0, 20.0, 2), &others);
        assert!(clear(&got, &others), "{got:?}");
        assert_eq!((got.x0, got.x1), (10.01, 18.99));
        assert_eq!((got.y0, got.y1), (20.0, 30.0));
    }

    #[test]
    fn a_neighbour_too_deep_is_given_up() {
        let area = Rect::new(10.0, 20.0, 20.0, 30.0);
        // They reach half way into the box's height.
        let others = line(10.0, 15.0, 2);
        assert_eq!(trim(area, &line(10.0, 20.0, 2), &others), area);
    }

    #[test]
    fn never_misses_a_matched_character() {
        let area = Rect::new(10.0, 20.0, 20.0, 30.0);
        // A small raised character in the match, within the top quarter.
        let matched = [
            Rect::new(10.0, 20.0, 15.0, 30.0),
            Rect::new(15.0, 20.0, 20.0, 22.0),
        ];
        let others = line(15.0, 12.5, 1);
        assert_eq!(trim(area, &matched, &others), area);
    }

    #[test]
    fn affordable_up_to_the_bound() {
        assert!(affordable(MAX_PAIRS, 1));
        assert!(!affordable(MAX_PAIRS + 1, 1));
        assert!(!affordable(usize::MAX, usize::MAX));
    }
}
