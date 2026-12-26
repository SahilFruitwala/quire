//! Where a search's matches are among a page's characters, for `search` and
//! `redact`.

use quire_pdf::text::Quad;
use quire_pdf::{Rect, SearchOptions, TextLine, TextPage};

/// The part of one match on one line.
pub struct Run {
    /// Index of the line in the page's lines, and the first and last of its
    /// characters that matched.
    pub at: Option<(usize, usize, usize)>,
    /// Around all of the matched characters.
    pub bbox: Rect,
}

pub fn bounds(points: impl IntoIterator<Item = (f64, f64)>) -> Rect {
    let mut points = points.into_iter();
    let (x, y) = points.next().unwrap_or_default();
    let mut r = Rect::new(x, y, x, y);
    for (x, y) in points {
        r.include(x, y);
    }
    r
}

/// Every match of `query` on `page`, whose lines are `lines`, as its runs.
pub fn find(
    page: &TextPage,
    lines: &[&TextLine],
    query: &str,
    opts: &SearchOptions,
) -> Vec<Vec<Run>> {
    let matches = page.search(query, opts);
    matches
        .iter()
        .map(|quads| quads.iter().map(|q| run(lines, q)).collect())
        .collect()
}

/// The engine gives a quad that starts where the first matched character does
/// and ends where the last does. In right-to-left text that is not all of the
/// characters between, so the box is taken around each of them.
fn run(lines: &[&TextLine], quad: &Quad) -> Run {
    let [a, b, c, d] = *quad;
    for (index, line) in lines.iter().enumerate() {
        let first = line
            .chars
            .iter()
            .position(|ch| ch.quad[0] == a && ch.quad[3] == d);
        let last = line
            .chars
            .iter()
            .rposition(|ch| ch.quad[1] == b && ch.quad[2] == c);
        let (Some(first), Some(last)) = (first, last) else {
            continue;
        };
        if let Some(chars) = line.chars.get(first..=last) {
            return Run {
                at: Some((index, first, last)),
                bbox: bounds(chars.iter().flat_map(|ch| ch.quad)),
            };
        }
    }
    Run {
        at: None,
        bbox: bounds(*quad),
    }
}
