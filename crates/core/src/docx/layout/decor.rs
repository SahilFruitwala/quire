//! Lines and boxes that belong to the text (step 6): underlines, strikes,
//! and the shading behind a line. What is one is taken out of the drawing
//! before it is looked at for pictures.

use crate::tables::Found;

use super::super::drawing::{Drawing, Kind, Shape, Stroke, inked};
use super::chars::{Ch, Line};
use super::index::{Box4, Grid, holds};

/// What the pass over the drawing left.
#[derive(Default)]
pub(super) struct Decor {
    /// The shapes used up, by their place in the drawing.
    pub shapes: Vec<bool>,
    /// The drawn line pieces used up.
    pub strokes: Vec<bool>,
    /// Shading behind a whole paragraph: the line's place in the list, and
    /// its colour.
    pub paragraphs: Vec<(usize, u32)>,
}

/// The tables' cell edges, to tell their borders from other lines.
pub(super) struct Borders {
    boxes: Grid,
    cells: Vec<Box4>,
}

impl Borders {
    pub fn new(tables: &[Found]) -> Borders {
        let mut boxes = Grid::new(32.0);
        let mut cells = Vec::new();
        for cell in tables.iter().flat_map(|t| &t.table.cells).take(50_000) {
            boxes.insert(cell.bbox);
            cells.push(cell.bbox);
        }
        Borders { boxes, cells }
    }

    /// Whether the piece runs along the edge of a cell.
    #[allow(clippy::arithmetic_side_effects)] // f64 only
    pub fn along(&self, s: &Stroke) -> bool {
        let q = if s.horizontal {
            [s.from, s.at - 3.0, s.to, s.at + 3.0]
        } else {
            [s.at - 3.0, s.from, s.at + 3.0, s.to]
        };
        self.boxes.query(q).into_iter().any(|i| {
            self.cells.get(i).is_some_and(|c| {
                let (a, b) = if s.horizontal {
                    (c[1], c[3])
                } else {
                    (c[0], c[2])
                };
                (s.at - a).abs() <= 2.5 || (s.at - b).abs() <= 2.5
            })
        })
    }
}

/// The lines of the page, looked up by place.
struct Text<'a> {
    lines: &'a [Line],
    grid: Grid,
}

impl<'a> Text<'a> {
    fn new(lines: &'a [Line]) -> Text<'a> {
        let mut grid = Grid::new(32.0);
        for l in lines {
            grid.insert(l.bbox());
        }
        Text { lines, grid }
    }

    fn near(&self, q: Box4) -> impl Iterator<Item = (usize, &'a Line)> + '_ {
        self.grid
            .query(q)
            .into_iter()
            .filter_map(|i| self.lines.get(i).map(|l| (i, l)))
    }
}

/// The characters of `line` whose centres lie between `from` and `to`, and
/// where those that show start and end.
fn over(line: &Line, chars: &[Ch], from: f64, to: f64) -> (Vec<usize>, f64, f64) {
    let mut found = Vec::new();
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    for atom in &line.atoms {
        let super::chars::Atom::Ch(i) = atom else {
            continue;
        };
        let Some(c) = chars.get(*i) else { continue };
        let x = c.centre().0;
        if x >= from && x <= to {
            found.push(*i);
            if !c.space {
                lo = lo.min(c.b[0].max(from));
                hi = hi.max(c.b[2].min(to));
            }
        }
    }
    (found, lo, hi)
}

/// Whether the text from `lo` to `hi` is whole words of `line`: no letter or
/// digit goes on at either end.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn whole_words(line: &Line, chars: &[Ch], lo: f64, hi: f64) -> bool {
    let room = 0.1 * line.size;
    !line.chars(chars).any(|c| {
        let x = c.centre().0;
        c.c.is_alphanumeric()
            && ((x < lo && c.b[2] >= lo - room) || (x > hi && c.b[0] <= hi + room))
    })
}

/// Underline or strike the characters a thin horizontal line runs under or
/// through.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn underline(s: &Stroke, text: &Text, chars: &mut [Ch]) -> bool {
    let length = s.to - s.from;
    let mut used = false;
    let q = [s.from, s.at - 20.0, s.to, s.at + 20.0];
    let mut hits: Vec<(Vec<usize>, bool)> = Vec::new();
    let mut covered = 0.0;
    let (mut start, mut end, mut em) = (f64::INFINITY, f64::NEG_INFINITY, 0.0f64);
    for (_, line) in text.near(q) {
        let size = line.size;
        let dy = s.at - line.base;
        if s.width > f64::max(2.5, 0.15 * size) {
            continue;
        }
        let under = dy >= -1.0 && dy <= 0.25 * size + 1.0;
        let through = dy >= -0.55 * size && dy <= -0.18 * size;
        if !under && !through {
            continue;
        }
        let (found, lo, hi) = over(line, chars, s.from - 1.0, s.to + 1.0);
        // A line under words reaches from the first letter to the last; the
        // short straight edges of letters drawn outlined reach neither.
        let room = 0.2 * size + 1.0;
        let reached = found
            .iter()
            .filter_map(|&i| chars.get(i))
            .all(|c| c.space || (c.b[0] >= s.from - room && c.b[2] <= s.to + room));
        if hi <= lo || length < 1.2 * size || !reached || !whole_words(line, chars, lo, hi) {
            continue;
        }
        covered += hi - lo;
        (start, end, em) = (start.min(lo), end.max(hi), em.max(size));
        hits.push((found, under));
    }
    // The text must be as long as the line, and end where it does, or it is
    // a rule of its own.
    let room = 0.3 * em + 1.0;
    if covered < 0.8 * length || start - s.from > room || s.to - end > room {
        return false;
    }
    for (found, under) in hits {
        for i in found {
            if let Some(c) = chars.get_mut(i) {
                if under {
                    c.style.underline = true;
                } else {
                    c.style.strike = true;
                }
                used = true;
            }
        }
    }
    used
}

/// Shade what a low filled box lies behind; `width` is that of the page's
/// text. True when the box is the line's and no picture.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn behind(
    shape: &Shape,
    text: &Text,
    chars: &mut [Ch],
    width: f64,
    paragraphs: &mut Vec<(usize, u32)>,
) -> bool {
    let [x0, y0, x1, y1] = shape.bbox;
    let (w, h) = (x1 - x0, y1 - y0);
    let fill = shape.fill.filter(|&c| inked(c));
    let mut used = false;
    for (at, line) in text.near(shape.bbox) {
        let size = line.size;
        let middle = line.base - 0.3 * size;
        if !(h >= 0.6 * size && h <= 2.5 * size && middle >= y0 && middle <= y1) {
            continue;
        }
        let (found, lo, hi) = over(line, chars, x0, x1);
        let reach = hi - lo;
        if hi <= lo {
            continue;
        }
        let whole = line.x0 >= x0 - 1.0 && line.x1 <= x1 + 1.0;
        if whole && w >= 0.85 * width {
            if let Some(fill) = fill {
                paragraphs.push((at, fill));
            }
            used = true;
        } else if w <= reach + 3.0 * size {
            for i in found {
                if let Some(c) = chars.get_mut(i)
                    && fill.is_some()
                {
                    c.style.shade = fill;
                }
            }
            used = true;
        }
    }
    used
}

/// Go over the drawing for what decorates the text.
pub(super) fn decorate(
    drawing: &Drawing,
    lines: &[Line],
    chars: &mut [Ch],
    borders: &Borders,
    width: f64,
) -> Decor {
    let text = Text::new(lines);
    let mut out = Decor {
        shapes: vec![false; drawing.shapes.len()],
        strokes: vec![false; drawing.strokes.len()],
        paragraphs: Vec::new(),
    };
    // The places of the lines used, to drop their shapes too.
    let mut used = Grid::new(32.0);
    #[allow(clippy::arithmetic_side_effects)] // f64 only
    let around = |s: &Stroke| [s.from - 1.0, s.at - 1.5, s.to + 1.0, s.at + 1.5];
    let mut places = Vec::new();
    for (i, s) in drawing.strokes.iter().enumerate() {
        if s.horizontal
            && !borders.along(s)
            && underline(s, &text, chars)
            && let Some(u) = out.strokes.get_mut(i)
        {
            *u = true;
            used.insert(around(s));
            places.push(around(s));
        }
    }
    for (i, shape) in drawing.shapes.iter().enumerate() {
        let [x0, y0, x1, y1] = shape.bbox;
        let taken = match shape.kind {
            Kind::Rule => {
                let (x, y) = (f64::midpoint(x0, x1), f64::midpoint(y0, y1));
                used.query(shape.bbox)
                    .into_iter()
                    .any(|u| places.get(u).is_some_and(|&b| holds(b, x, y)))
            }
            Kind::Rect => {
                shape.alpha >= 0.05 && behind(shape, &text, chars, width, &mut out.paragraphs)
            }
            Kind::Other => false,
        };
        if let Some(s) = out.shapes.get_mut(i) {
            *s = taken;
        }
    }
    out
}
