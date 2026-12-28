//! Where a search's matches are among a page's characters, for `search` and
//! `redact`.

use std::collections::HashMap;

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
    if matches.is_empty() {
        return Vec::new();
    }
    let corners = Corners::of(lines);
    matches
        .iter()
        .map(|quads| quads.iter().map(|q| corners.run(lines, q)).collect())
        .collect()
}

/// Two corners of a quad, by their bits.
type Key = [u64; 4];

/// `None` for a NaN, which equals nothing.
fn key(p: (f64, f64), q: (f64, f64)) -> Option<Key> {
    let k = [p.0, p.1, q.0, q.1];
    // Adding zero makes -0.0, which equals 0.0, have its bits too.
    (!k.iter().any(|v| v.is_nan())).then(|| k.map(|v| (v + 0.0).to_bits()))
}

/// For each pair of corners, the lines with a character there, in order,
/// with that character's index.
type Index = HashMap<Key, Vec<(usize, usize)>>;

/// Where a page's characters are, so that a match is found without reading
/// every line for it.
struct Corners {
    /// The first character of each line with these origin-side corners.
    starts: Index,
    /// The last with these far-side corners.
    ends: Index,
}

impl Corners {
    fn of(lines: &[&TextLine]) -> Corners {
        let mut starts = Index::new();
        let mut ends = Index::new();
        for (l, line) in lines.iter().enumerate() {
            for (c, ch) in line.chars.iter().enumerate() {
                if let Some(k) = key(ch.quad[0], ch.quad[3]) {
                    let at = starts.entry(k).or_default();
                    if at.last().is_none_or(|&(last, _)| last != l) {
                        at.push((l, c));
                    }
                }
                if let Some(k) = key(ch.quad[1], ch.quad[2]) {
                    let at = ends.entry(k).or_default();
                    match at.last_mut() {
                        Some(last) if last.0 == l => last.1 = c,
                        _ => at.push((l, c)),
                    }
                }
            }
        }
        Corners { starts, ends }
    }

    /// The engine gives a quad that starts where the first matched character
    /// does and ends where the last does. In right-to-left text that is not
    /// all of the characters between, so the box is taken around each of
    /// them. The first line with both ends is the match's.
    fn run(&self, lines: &[&TextLine], quad: &Quad) -> Run {
        let [a, b, c, d] = *quad;
        let starts = key(a, d).and_then(|k| self.starts.get(&k));
        let ends = key(b, c).and_then(|k| self.ends.get(&k));
        if let (Some(starts), Some(ends)) = (starts, ends) {
            // Go through the shorter list and look each line up in the other.
            let swap = ends.len() < starts.len();
            let (short, long) = if swap { (ends, starts) } else { (starts, ends) };
            for &(index, near) in short {
                let found = long.binary_search_by_key(&index, |&(l, _)| l);
                let Some(&(_, far)) = found.ok().and_then(|i| long.get(i)) else {
                    continue;
                };
                let (first, last) = if swap { (far, near) } else { (near, far) };
                if let Some(chars) = lines.get(index).and_then(|l| l.chars.get(first..=last)) {
                    return Run {
                        at: Some((index, first, last)),
                        bbox: bounds(chars.iter().flat_map(|ch| ch.quad)),
                    };
                }
            }
        }
        Run {
            at: None,
            bbox: bounds(*quad),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quire_pdf::TextChar;

    /// The index finds what reading every line for the quad found: the first
    /// line with both ends, from the first such start to the last such end.
    #[test]
    fn the_index_finds_what_reading_every_line_did() {
        // Few places, so that quads recur within and across lines.
        let at = |n: u32| [(f64::from(n), 0.0), (f64::from(n) + 1.0, 0.0)];
        let quad = |from: u32, to: u32| -> Quad {
            let ([a, _], [_, b]) = (at(from), at(to));
            [a, b, (b.0, 1.0), (a.0, 1.0)]
        };
        let mut seed = 1u32;
        let mut below = |n: u32| {
            seed = seed.wrapping_mul(48_271) % 0x7fff_ffff;
            seed % n
        };
        let owned: Vec<TextLine> = (0..12)
            .map(|_| TextLine {
                bbox: Rect::new(0.0, 0.0, 1.0, 1.0),
                dir: (1.0, 0.0),
                vertical: false,
                chars: (0..below(6))
                    .map(|_| {
                        let n = below(5);
                        TextChar {
                            c: 'a',
                            quad: quad(n, n),
                            origin: (0.0, 0.0),
                            size: 1.0,
                            font: 0,
                            colour: 0,
                            synthetic: false,
                        }
                    })
                    .collect(),
            })
            .collect();
        let lines: Vec<&TextLine> = owned.iter().collect();
        let corners = Corners::of(&lines);
        for from in 0..5 {
            for to in 0..5 {
                let q = quad(from, to);
                let want = lines.iter().enumerate().find_map(|(l, line)| {
                    let chars = &line.chars;
                    let first = chars
                        .iter()
                        .position(|c| c.quad[0] == q[0] && c.quad[3] == q[3])?;
                    let last = chars
                        .iter()
                        .rposition(|c| c.quad[1] == q[1] && c.quad[2] == q[2])?;
                    chars.get(first..=last).map(|_| (l, first, last))
                });
                assert_eq!(corners.run(&lines, &q).at, want, "{from} {to}");
            }
        }
        // -0.0 is 0.0.
        let mut q = quad(0, 0);
        q[0].1 = -0.0;
        assert_eq!(
            corners.run(&lines, &q).at,
            corners.run(&lines, &quad(0, 0)).at
        );
    }
}
