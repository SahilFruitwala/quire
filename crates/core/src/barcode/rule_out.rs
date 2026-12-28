//! Tests, far cheaper than `rxing`'s decoders, of whether an area can hold
//! their kind of code.
//!
//! The PDF417 and MaxiCode tests are the first part of `rxing`'s own search,
//! on the same black and white pixels: what they rule out, its decoders
//! would not have read. The linear test asks for what the second line that
//! bears a code out needs. Each takes time linear in the area's pixels.

use rxing::common::BitMatrix;

/// The widths of the runs of one shade along a line, the first of them
/// white (and 0 if the line starts black), so black ones are at odd places.
/// `words` are the line's pixels, the first in the lowest bit, set if dark.
pub(super) fn runs(words: &[usize], length: usize, out: &mut Vec<u32>) {
    out.clear();
    let width = |from: usize, to: usize| u32::try_from(to.saturating_sub(from)).unwrap_or(u32::MAX);
    let (mut start, mut before) = (0usize, 0usize);
    for (at, &word) in words.iter().enumerate() {
        // The pixels that differ from the one before them.
        let mut changes = word ^ ((word << 1) | before);
        before = word >> (usize::BITS - 1);
        while changes != 0 {
            let x = at
                .saturating_mul(usize::BITS as usize)
                .saturating_add(changes.trailing_zeros() as usize);
            if x >= length {
                break;
            }
            out.push(width(start, x));
            start = x;
            changes &= changes.wrapping_sub(1);
        }
    }
    out.push(width(start, length));
}

/// The runs of row `y`.
fn row_runs(matrix: &BitMatrix, y: u32, out: &mut Vec<u32>) {
    let row = matrix.getRow(y);
    runs(row.getBitArray(), matrix.width() as usize, out);
}

/// Swap the rows and columns of a square of bits, one row a word, halving
/// the squares swapped each time.
pub(super) fn transpose(square: &mut [usize; usize::BITS as usize]) {
    let mut half = usize::BITS / 2;
    // The first `half` of every `2 × half` bits.
    let mut mask = usize::MAX >> half;
    while half > 0 {
        for pair in square.chunks_exact_mut((half as usize).saturating_mul(2)) {
            let (first, second) = pair.split_at_mut(half as usize);
            for (a, b) in first.iter_mut().zip(second) {
                let differ = ((*a >> half) ^ *b) & mask;
                *a ^= differ << half;
                *b ^= differ;
            }
        }
        half /= 2;
        mask ^= mask << half;
    }
}

/// The columns of `matrix`, each the words [`runs`] takes, and the number of
/// words in one.
pub(super) fn columns_of(matrix: &BitMatrix) -> (Vec<usize>, usize) {
    const BITS: usize = usize::BITS as usize;
    let (width, height) = (matrix.width() as usize, matrix.height());
    let tall = (height as usize).div_ceil(BITS).max(1);
    let mut columns = vec![0usize; width.saturating_mul(tall)];
    let mut square = [0usize; BITS];
    for (at, top) in (0..height).step_by(BITS).enumerate() {
        let rows: Vec<_> = (top..height.min(top.saturating_add(usize::BITS)))
            .map(|y| matrix.getRow(y))
            .collect();
        for word in 0..width.div_ceil(BITS) {
            square.fill(0);
            for (to, row) in square.iter_mut().zip(&rows) {
                *to = row.getBitArray().get(word).copied().unwrap_or(0);
            }
            transpose(&mut square);
            let first = word.saturating_mul(BITS);
            for (x, &bits) in (first..width).zip(&square) {
                if let Some(to) = columns.get_mut(x.saturating_mul(tall).saturating_add(at)) {
                    *to = bits;
                }
            }
        }
    }
    (columns, tall)
}

// Linear codes.

/// Fewest runs on a row of a linear code (the shortest have over 20).
const LINEAR_RUNS: usize = 20;
/// How far a row is from the one it is compared with. A second line must
/// read the same 6 to 14 pixels off, so a code that is read covers the line
/// 6 off too.
const ROWS_APART: usize = 6;
/// Runs in a row that must be alike on the two, and the most times the
/// widest may be the narrowest, each taken with the run after it (a code's
/// are 2 to 10 modules).
const ALIKE: usize = 12;
const SPREAD: u32 = 6;
/// How far to either side a run of the other row may start: 6 rows down,
/// bars turned 45° are 6 pixels over.
const SHIFT: u32 = 6;

/// Whether `a` and `b`, the runs of two rows, have [`ALIKE`] in a row of
/// about the same size at about the same place. The bars of a linear code
/// do, turned or not; the letters of text don't.
///
/// A run is compared together with the one after it, from edge to like
/// edge: ink that spreads, or another row's threshold, makes bars wider and
/// spaces narrower but leaves their sum.
pub(super) fn reads_alike(a: &[u32], b: &[u32]) -> bool {
    let pair = |w: &[u32]| match w {
        [x, y, ..] => Some(x.saturating_add(*y)),
        _ => None,
    };
    // Runs alike in a row, for each difference of places.
    #[derive(Clone, Copy)]
    struct Chain {
        count: usize,
        /// The last of them, and the smallest and largest.
        last: usize,
        low: u32,
        high: u32,
    }
    let mut chain = [Chain {
        count: 0,
        last: usize::MAX,
        low: 0,
        high: 0,
    }; 64];
    // The first run of `b` that may still match, and where it starts.
    let (mut j, mut bx, mut ax) = (0usize, 0u32, 0u32);
    for (i, &run) in a.iter().enumerate() {
        let Some(wide) = a.get(i..).and_then(pair) else {
            break;
        };
        while bx.saturating_add(SHIFT) < ax {
            let Some(&w) = b.get(j) else {
                return false;
            };
            (j, bx) = (j.saturating_add(1), bx.saturating_add(w));
        }
        let (mut k, mut x) = (j, bx);
        while x <= ax.saturating_add(SHIFT) {
            let Some(rest) = b.get(k..) else {
                break;
            };
            let Some(other) = pair(rest) else {
                break;
            };
            // Of the same shade, and within a pixel or 30 %.
            let off = wide.abs_diff(other);
            if (i ^ k) & 1 == 0
                && (off <= 1 || off.saturating_mul(10) <= wide.max(other).saturating_mul(3))
                && let Some(c) = chain.get_mut(i.wrapping_sub(k) % 64)
            {
                let (low, high) = (c.low.min(wide), c.high.max(wide));
                // The next in the row, and no quiet zone or filled shape
                // among them.
                if c.last == i.wrapping_sub(1) && high <= low.saturating_mul(SPREAD) {
                    (c.count, c.low, c.high) = (c.count.saturating_add(1), low, high);
                } else {
                    (c.count, c.low, c.high) = (1, wide, wide);
                }
                c.last = i;
                if c.count >= ALIKE {
                    return true;
                }
            }
            x = x.saturating_add(rest.first().copied().unwrap_or(0));
            k = k.saturating_add(1);
        }
        ax = ax.saturating_add(run);
    }
    false
}

/// Of the rows `rows` of an area `height` high, those a linear code could
/// be read on: with enough runs, and a row near with much the same. `row`
/// gives the runs of a row, and the rows read are `step` apart.
///
/// The rows are those of the matrix, and `rxing` sharpens and thresholds
/// each on its own: of a code so poor that only a row or two decode, those
/// may be ruled out.
///
/// Where the area is cut from a larger image, `cut` is the white around it:
/// the row that bears a code out may then be past the area's edge, so rows
/// that close to it are not compared.
pub(super) fn linear_rows(
    rows: impl Iterator<Item = usize>,
    height: usize,
    step: usize,
    cut: Option<usize>,
    mut row: impl FnMut(usize, &mut Vec<u32>),
) -> Vec<usize> {
    // One of the rows read anyway, if one is near: nearer than 6 is as
    // safe.
    let apart = match ROWS_APART.checked_div(step) {
        Some(n) if n > 0 => n.saturating_mul(step),
        _ => ROWS_APART,
    };
    let (mut here, mut there) = (Vec::new(), Vec::new());
    rows.filter(|&y| {
        row(y, &mut here);
        if here.len() < LINEAR_RUNS {
            return false;
        }
        let at_edge = cut.is_some_and(|margin| {
            let inside = margin.saturating_add(ROWS_APART);
            y < inside || y.saturating_add(inside) >= height
        });
        at_edge
            || [
                y.checked_add(apart).filter(|&n| n < height),
                y.checked_sub(apart),
            ]
            .into_iter()
            .flatten()
            .any(|other| {
                row(other, &mut there);
                reads_alike(&here, &there)
            })
    })
    .collect()
}

// PDF417.

/// The bars and spaces a PDF417 starts and stops with.
const PDF417_START: [u32; 8] = [8, 1, 1, 1, 1, 1, 1, 3];
const PDF417_STOP: [u32; 9] = [7, 1, 1, 3, 1, 1, 1, 2, 1];
/// Lines apart `rxing` looks for them.
const PDF417_STEP: u32 = 5;

/// `rxing`'s measure of how far runs are from a pattern, and its limits:
/// 0.8 of a module for one run, 0.42 of the total on average.
fn matches_pdf417(runs: impl Iterator<Item = u32> + Clone, pattern: &[u32]) -> bool {
    let total: u64 = runs.clone().map(u64::from).sum();
    let modules: u32 = pattern.iter().sum();
    if total < u64::from(modules) {
        return false;
    }
    let module = total as f64 / f64::from(modules);
    let mut off = 0.0;
    for (run, &wanted) in runs.zip(pattern) {
        let by = (f64::from(run) - f64::from(wanted) * module).abs();
        if by > 0.8 * module {
            return false;
        }
        off += by;
    }
    off / (total as f64) < 0.42
}

/// Turn the runs of a line into those of the line read from its other end.
pub(super) fn turn_round(runs: &mut Vec<u32>) {
    // An even number ends in black.
    let black = runs.len().is_multiple_of(2);
    runs.reverse();
    // No white at the start of the line is no run at its end.
    if runs.len() > 1 && runs.last() == Some(&0) {
        runs.pop();
    }
    if black {
        runs.insert(0, 0);
    }
}

/// How far left of where it is told to look `rxing` moves, along dark
/// pixels, and how far a pattern's ends may move from one line to the next.
const PDF417_BACK: u32 = 3;
const PDF417_DRIFT: u32 = 5;

/// The first place at or after `from` where the runs of a line hold
/// `pattern`, as `rxing` finds it: where it starts and ends.
pub(super) fn find_pdf417(runs: &[u32], from: u32, pattern: &[u32]) -> Option<(u32, u32)> {
    let mut before = 0u32;
    // Pairs of a space and the bar after it.
    for (i, &[space, bar]) in runs.as_chunks::<2>().0.iter().enumerate() {
        let at = i.saturating_mul(2);
        let start = before.saturating_add(space);
        let end = start.saturating_add(bar);
        before = end;
        if end <= from {
            continue;
        }
        // Looking from inside a bar, only so much of it is seen.
        let start = start.max(from.saturating_sub(PDF417_BACK));
        let first = end.saturating_sub(start);
        let rest = at.saturating_add(2)..at.saturating_add(1).saturating_add(pattern.len());
        let last = rest.end >= runs.len();
        let rest = runs.get(rest)?;
        // Within the limits for one run, the first bar is over three of the
        // space after it: most places end here.
        if rest.first().is_none_or(|&s| first < s.saturating_mul(3)) {
            continue;
        }
        let window = std::iter::once(first).chain(rest.iter().copied());
        if matches_pdf417(window.clone(), pattern) {
            let across = window.fold(start, u32::saturating_add);
            // At the end of the line it gives the last pixel.
            return Some((start, across.saturating_sub(u32::from(last))));
        }
    }
    None
}

/// Lines `rxing` passes over without the pattern before it gives up on a
/// code, and the fewest lines a code is high.
const PDF417_SKIPPED: u32 = 25;
const PDF417_HEIGHT: u32 = 10;

/// Whether `rxing` would go on to decode for a pattern it first finds on
/// line `top` of `lines`: it goes back over the lines before that have it,
/// then forwards for as long as it finds it at about the same place. `find`
/// looks on one line, from a column on.
fn follows_pdf417(
    mut top: u32,
    lines: u32,
    mut find: impl FnMut(u32, u32) -> Option<(u32, u32)>,
) -> bool {
    let Some(mut at) = find(top, 0) else {
        return false;
    };
    while let Some(before) = top.checked_sub(1) {
        let Some(place) = find(before, 0) else {
            break;
        };
        (top, at) = (before, place);
    }
    let (mut last, mut skipped) = (top, 0u32);
    for line in top.saturating_add(1)..lines {
        let near = |place: &(u32, u32)| {
            place.0.abs_diff(at.0) < PDF417_DRIFT && place.1.abs_diff(at.1) < PDF417_DRIFT
        };
        if let Some(place) = find(line, at.0).filter(near) {
            (at, last, skipped) = (place, line, 0);
        } else if skipped > PDF417_SKIPPED {
            break;
        } else {
            skipped = skipped.saturating_add(1);
        }
    }
    last.saturating_sub(top) >= PDF417_HEIGHT
}

/// Whether a PDF417 could be read in `matrix`, at any of the four turns.
/// This is `rxing`'s own search for the start and stop patterns, without
/// turning the matrix.
pub(super) fn may_hold_pdf417(matrix: &BitMatrix) -> bool {
    // Upright, or upside down: then the last row comes first.
    let upright = [false, true].into_iter().any(|backwards| {
        finds_pdf417(matrix.height(), backwards, |line, runs| {
            row_runs(matrix, line, runs);
            if backwards {
                turn_round(runs);
            }
        })
    });
    if upright {
        return true;
    }
    // A quarter turn either way: turned 90°, the last column comes first.
    let (columns, tall) = columns_of(matrix);
    [false, true].into_iter().any(|backwards| {
        finds_pdf417(matrix.width(), !backwards, |line, out| {
            let column = columns.chunks_exact(tall).nth(line as usize);
            runs(column.unwrap_or_default(), matrix.height() as usize, out);
            if backwards {
                turn_round(out);
            }
        })
    })
}

/// Whether [`follows_pdf417`] the start or the stop pattern on `lines`
/// lines of the matrix, counted `from_end` or not. `load` gives the runs of
/// one.
fn finds_pdf417(lines: u32, from_end: bool, mut load: impl FnMut(u32, &mut Vec<u32>)) -> bool {
    let mut held = Vec::new();
    let mut find = |line: u32, from: u32, pattern: &[u32]| {
        let line = if from_end {
            lines.saturating_sub(1).saturating_sub(line)
        } else {
            line
        };
        load(line, &mut held);
        find_pdf417(&held, from, pattern)
    };
    // Each pattern is followed from the first line found to have it.
    let mut left = [Some(&PDF417_START[..]), Some(&PDF417_STOP[..])];
    for top in (0..lines).step_by(PDF417_STEP as usize) {
        for slot in &mut left {
            let Some(pattern) = *slot else {
                continue;
            };
            if find(top, 0, pattern).is_none() {
                continue;
            }
            if follows_pdf417(top, lines, |line, from| find(line, from, pattern)) {
                return true;
            }
            *slot = None;
        }
    }
    false
}

// MaxiCode.

/// `rxing`'s test of the 11 runs across a bullseye, dark to dark.
fn is_bullseye(runs: &[u32]) -> bool {
    // Two runs of one shade, both within half of their mean, are within three
    // times each other: most windows end here.
    let apart = |a: u32, b: u32| a >= b.saturating_mul(3) || b >= a.saturating_mul(3);
    if let [a, b, c, d, ..] = *runs
        && (apart(a, c) || apart(b, d))
    {
        return false;
    }
    let sum = |even: bool| {
        runs.iter()
            .enumerate()
            .filter(|&(i, _)| i != 5 && (i % 2 == 0) == even)
            .fold(0u32, |t, (_, &r)| t.saturating_add(r))
    };
    let (bars, spaces) = (sum(true) as f32 / 5.0, sum(false) as f32 / 5.0);
    runs.iter().enumerate().all(|(i, &r)| {
        let wanted = if i % 2 == 0 { bars } else { spaces };
        i == 5 || (wanted - r as f32).abs() < wanted / 2.0
    })
}

/// The runs from (`x`, `y`) down, or up: the light middle of a bullseye,
/// then its rings, as `rxing` counts them, over at most `limit` pixels.
fn rings(matrix: &BitMatrix, x: u32, y: u32, down: bool, limit: u32) -> [u32; 6] {
    let mut runs = [0u32; 6];
    let (mut y, mut dark, mut which) = (y, false, 0usize);
    for _ in 0..limit {
        if y == 0 || y >= matrix.height() {
            break;
        }
        if matrix.get(x, y) != dark {
            (dark, which) = (!dark, which.saturating_add(1));
        }
        let Some(run) = runs.get_mut(which) else {
            break;
        };
        *run = run.saturating_add(1);
        y = if down {
            y.saturating_add(1)
        } else {
            y.saturating_sub(1)
        };
    }
    runs
}

/// Whether a bullseye's rings are down column `x` through `y` as well,
/// `across` being how wide they are along the row.
fn bullseye_down(matrix: &BitMatrix, x: u32, y: u32, across: u32) -> bool {
    // No symbol is 8 times as high as wide, and a test that stops here takes
    // no longer than the row's did.
    let limit = across.saturating_mul(4);
    let [a0, a1, a2, a3, a4, a5] = rings(matrix, x, y, true, limit);
    let [b0, b1, b2, b3, b4, b5] = rings(matrix, x, y, false, limit);
    let middle = a0.saturating_add(b0);
    is_bullseye(&[a5, a4, a3, a2, a1, middle, b1, b2, b3, b4, b5])
}

/// Whether a MaxiCode could be read in `matrix`: `rxing` looks for the
/// rings of its bullseye along every other row from the sixth, then down
/// the middle of what it finds, or a pixel to either side.
pub(super) fn may_hold_maxicode(matrix: &BitMatrix) -> bool {
    let mut row = Vec::new();
    (6..matrix.height().saturating_sub(6)).step_by(2).any(|y| {
        row_runs(matrix, y, &mut row);
        let mut end = 0u32;
        let mut ends = row.iter().map(|&r| {
            end = end.saturating_add(r);
            end
        });
        // Where the windows of 11 runs end, from the one at the first black
        // run.
        let mut last = ends.nth(11);
        row.windows(11).skip(1).step_by(2).any(|window| {
            let at = last;
            last = ends.nth(1);
            let (Some(at), true) = (at, is_bullseye(window)) else {
                return false;
            };
            let across = window.iter().fold(0u32, |t, &r| t.saturating_add(r));
            let middle = at.saturating_sub(across.saturating_add(1) / 2);
            [middle, middle.saturating_add(1), middle.saturating_sub(1)]
                .into_iter()
                .any(|x| x < matrix.width() && bullseye_down(matrix, x, y, across))
        })
    })
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
mod tests {
    use super::*;
    use crate::barcode::{Barcode, BarcodeKind, BarcodeOptions};

    /// xorshift: the same numbers every run.
    struct Random(u64);

    impl Random {
        fn below(&mut self, n: u32) -> u32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % u64::from(n)) as u32
        }
    }

    /// A matrix dark where `dark` says.
    fn matrix(width: u32, height: u32, mut dark: impl FnMut(u32, u32) -> bool) -> BitMatrix {
        let mut matrix = BitMatrix::new(width, height).unwrap();
        for y in 0..height {
            for x in 0..width {
                if dark(x, y) {
                    matrix.set(x, y);
                }
            }
        }
        matrix
    }

    /// `m` turned `quarters` quarter turns.
    fn turned(m: &BitMatrix, quarters: u32) -> BitMatrix {
        let (w, h) = (m.width(), m.height());
        match quarters % 4 {
            0 => m.clone(),
            1 => matrix(h, w, |x, y| m.get(y, h - 1 - x)),
            2 => matrix(w, h, |x, y| m.get(w - 1 - x, h - 1 - y)),
            _ => matrix(h, w, |x, y| m.get(w - 1 - y, x)),
        }
    }

    /// Short strokes on lines, as text is.
    fn lettering(random: &mut Random, width: u32, height: u32) -> BitMatrix {
        let mut page = BitMatrix::new(width, height).unwrap();
        for top in (10..height.saturating_sub(24)).step_by(24) {
            for left in (10..width.saturating_sub(16)).step_by(11) {
                for _ in 0..3 {
                    let (x, y) = (left + random.below(6), top + random.below(10));
                    let (w, h) = if random.below(2) == 0 {
                        (2, 4 + random.below(9))
                    } else {
                        (3 + random.below(6), 2)
                    };
                    for yy in y..y + h {
                        for xx in x..x + w {
                            page.set(xx, yy);
                        }
                    }
                }
            }
        }
        page
    }

    /// `code`, 3 pixels a module, in a white border, one pixel in `noise`
    /// flipped.
    fn drawn(code: &Barcode, random: &mut Random, noise: u32) -> BitMatrix {
        let (w, h) = (code.width() * 3 + 40, code.height() * 3 + 40);
        matrix(w, h, |x, y| {
            let dark = x >= 20
                && y >= 20
                && x < w - 20
                && y < h - 20
                && code.is_dark((x - 20) / 3, (y - 20) / 3);
            dark != (noise > 0 && random.below(noise) == 0)
        })
    }

    #[test]
    fn runs_start_with_white() {
        let mut out = Vec::new();
        runs(&[0b0111_0010], 9, &mut out);
        assert_eq!(out, [1, 1, 2, 3, 2]);
        runs(&[0b1], 2, &mut out);
        assert_eq!(out, [0, 1, 1]);
        // Across words.
        let bits = usize::BITS as usize;
        runs(&[usize::MAX, 0b11], bits + 4, &mut out);
        assert_eq!(out, [0, bits as u32 + 2, 2]);
        // Turned round twice, the same.
        for line in [vec![1, 1, 2, 3, 2], vec![0, 1, 1], vec![5, 2], vec![0, 4]] {
            let mut back = line.clone();
            turn_round(&mut back);
            turn_round(&mut back);
            assert_eq!(back, line);
        }
    }

    #[test]
    fn columns_are_the_matrix_on_its_side() {
        let mut random = Random(1);
        for (w, h) in [(1, 1), (70, 3), (3, 70), (130, 200)] {
            let m = matrix(w, h, |_, _| random.below(2) == 0);
            let (columns, tall) = columns_of(&m);
            for x in 0..w {
                let column = &columns[x as usize * tall..][..tall];
                for y in 0..h {
                    let bits = usize::BITS as usize;
                    let dark = column[y as usize / bits] >> (y as usize % bits) & 1;
                    assert_eq!(dark == 1, m.get(x, y), "{w}×{h} at {x}, {y}");
                }
            }
        }
    }

    /// The runs of a row of bars 1 to 4 modules of 3 pixels wide.
    fn bars(random: &mut Random) -> Vec<u32> {
        let mut row = vec![30];
        row.extend((0..41).map(|_| 3 * (1 + random.below(4))));
        row.push(30);
        row
    }

    #[test]
    fn rows_of_bars_read_alike_and_rows_of_text_do_not() {
        let mut random = Random(2);
        for _ in 0..50 {
            let row = bars(&mut random);
            assert!(reads_alike(&row, &row));
            // Ink spread, another threshold and a slight turn.
            let mut near = row.clone();
            near[0] += 4;
            for (i, run) in near.iter_mut().enumerate().skip(1) {
                *run = if i % 2 == 1 { *run + 1 } else { *run - 1 };
            }
            assert!(reads_alike(&row, &near));
            assert!(reads_alike(&near, &row));
        }
        let alike = (0..200)
            .filter(|_| {
                let mut line = || (0..60).map(|_| 1 + random.below(20)).collect::<Vec<_>>();
                let (a, b) = (line(), line());
                reads_alike(&a, &b)
            })
            .count();
        assert!(alike < 4, "{alike} of 200");
    }

    #[test]
    fn linear_rows_are_those_with_a_row_like_them() {
        let mut random = Random(3);
        let code = bars(&mut random);
        // Rows 20 to 49 are bars, the others short or unlike one another.
        let noise: Vec<Vec<u32>> = (0..80)
            .map(|_| (0..60).map(|_| 1 + random.below(20)).collect())
            .collect();
        let row = |y: usize, out: &mut Vec<u32>| {
            out.clear();
            match y {
                20..50 => out.extend_from_slice(&code),
                60.. => out.extend_from_slice(&noise[y]),
                _ => out.extend_from_slice(&[5, 5, 5]),
            }
        };
        let rows = linear_rows(0..80, 80, 1, None, row);
        assert_eq!(rows, (20..50).collect::<Vec<_>>());
        // At the edge of an area cut from a larger image, a row with enough
        // runs stays.
        let rows = linear_rows(0..80, 80, 1, Some(10), row);
        assert!(rows.contains(&70) && !rows.contains(&55) && !rows.contains(&5));
    }

    #[test]
    fn pdf417_patterns_are_found_as_rxing_finds_them() {
        let line = |pattern: &[u32], module: u32| {
            let mut runs = vec![10];
            runs.extend(pattern.iter().map(|&m| m * module));
            // More of the line after it.
            runs.push(10);
            runs
        };
        for pattern in [&PDF417_START[..], &PDF417_STOP[..]] {
            let width: u32 = pattern.iter().sum::<u32>() * 3;
            let runs = line(pattern, 3);
            assert_eq!(find_pdf417(&runs, 0, pattern), Some((10, 10 + width)));
            // From inside the first bar, up to 3 pixels of it are seen again.
            assert_eq!(
                find_pdf417(&runs, 12, pattern),
                Some((10, 10 + width)),
                "{pattern:?}"
            );
            // At the end of the line, it ends on the last pixel.
            assert_eq!(
                find_pdf417(&runs[..runs.len() - 1], 0, pattern),
                Some((10, 9 + width))
            );
            // Each run off by a pixel.
            let mut rough = runs.clone();
            for (i, run) in rough.iter_mut().enumerate().skip(1) {
                *run = if i % 2 == 1 { *run + 1 } else { *run - 1 };
            }
            assert!(find_pdf417(&rough, 0, pattern).is_some(), "{pattern:?}");
        }
        let mut random = Random(4);
        let found = (0..1_000)
            .filter(|_| {
                let runs: Vec<u32> = (0..40).map(|_| 1 + random.below(12)).collect();
                find_pdf417(&runs, 0, &PDF417_START).is_some()
            })
            .count();
        assert!(found < 10, "{found} of 1000");
    }

    #[test]
    fn a_pdf417_may_be_held_at_each_turn() {
        let code = Barcode::new(BarcodeKind::Pdf417, "rule out", &BarcodeOptions::default());
        let code = code.unwrap();
        let mut random = Random(5);
        for noise in [0, 300] {
            let upright = drawn(&code, &mut random, noise);
            for quarters in 0..4 {
                let m = turned(&upright, quarters);
                assert!(may_hold_pdf417(&m), "noise {noise}, turned {quarters}");
            }
        }
        for _ in 0..4 {
            assert!(!may_hold_pdf417(&lettering(&mut random, 300, 200)));
        }
        assert!(!may_hold_pdf417(&matrix(200, 200, |_, _| {
            random.below(2) == 0
        })));
    }

    #[test]
    fn a_maxicode_may_be_held_where_there_is_a_bullseye() {
        let mut random = Random(6);
        // A light middle and three dark rings, each 4 pixels wide.
        for noise in [0, 500] {
            let m = matrix(120, 120, |x, y| {
                let far = (f64::from(x) - 60.0).hypot(f64::from(y) - 60.0) as u32;
                let ring = far < 24 && (far / 4) % 2 == 1;
                ring != (noise > 0 && random.below(noise) == 0)
            });
            for quarters in 0..4 {
                let m = turned(&m, quarters);
                assert!(may_hold_maxicode(&m), "noise {noise}, turned {quarters}");
            }
        }
        for _ in 0..4 {
            assert!(!may_hold_maxicode(&lettering(&mut random, 300, 200)));
        }
        // Stripes are a bullseye along every row, and down no column.
        assert!(!may_hold_maxicode(&matrix(400, 400, |x, _| x / 2 % 2 == 0)));
    }
}
