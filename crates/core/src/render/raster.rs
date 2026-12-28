//! Anti-aliased scan conversion (D62, #114).
//!
//! Exact area coverage by signed-area accumulation: each edge adds, to
//! the cells it crosses, the area it covers to their right, and a running
//! sum along a row turns that into coverage (the winding number, blurred
//! across edge pixels). Nonzero coverage is `min(|w|, 1)`; even-odd folds
//! `|w|` into a triangle wave. Rows are processed in bands so memory is
//! proportional to the width, not the area.

use super::path::P;

/// Rows accumulated at a time.
const BAND: usize = 16;
/// Edge spans in a row past which `fill` visits every cell instead.
const MAX_SPANS: usize = 64;
/// Fill width from which `fill` walks only the columns edges touch.
const SPARSE_WIDTH: usize = 128;

/// How overlapping subpaths combine (§8.5.3.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FillRule {
    NonZero,
    EvenOdd,
}

/// A rectangle of whole pixels, `x0 <= x1`, `y0 <= y1` (half-open).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IRect {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl IRect {
    pub fn new(x0: i32, y0: i32, x1: i32, y1: i32) -> IRect {
        IRect { x0, y0, x1, y1 }
    }

    pub fn width(&self) -> usize {
        usize::try_from(i64::from(self.x1).saturating_sub(i64::from(self.x0))).unwrap_or(0)
    }

    pub fn height(&self) -> usize {
        usize::try_from(i64::from(self.y1).saturating_sub(i64::from(self.y0))).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }

    pub fn intersect(&self, o: &IRect) -> IRect {
        let r = IRect {
            x0: self.x0.max(o.x0),
            y0: self.y0.max(o.y0),
            x1: self.x1.min(o.x1),
            y1: self.y1.min(o.y1),
        };
        if r.is_empty() { IRect::default() } else { r }
    }
}

/// Clamp a float to the i32 range, for pixel bounds.
fn to_i32(v: f64) -> i32 {
    if v.is_nan() {
        0
    } else {
        v.clamp(-1e9, 1e9) as i32
    }
}

/// The whole pixels touched by `polys`, within `area`.
pub fn bounds(polys: &[Vec<P>], area: IRect) -> IRect {
    let (mut x0, mut y0, mut x1, mut y1) = (
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    );
    for p in polys.iter().flatten() {
        if p.0.is_finite() && p.1.is_finite() {
            x0 = x0.min(p.0);
            y0 = y0.min(p.1);
            x1 = x1.max(p.0);
            y1 = y1.max(p.1);
        }
    }
    if x0 > x1 || y0 > y1 {
        return IRect::default();
    }
    IRect::new(
        to_i32(x0.floor()),
        to_i32(y0.floor()),
        to_i32(x1.ceil()),
        to_i32(y1.ceil()),
    )
    .intersect(&area)
}

/// An edge in band-local coordinates: x relative to the box, y absolute
/// relative to the box top. `y0 < y1`; `dir` is +1 downwards, -1 upwards.
#[derive(Debug, Clone, Copy)]
struct Edge {
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    dir: f64,
}

/// Add the edge `a → b` (box-relative) to `edges`, cut to `0 ≤ x ≤ w`:
/// parts left of the box become vertical at `x = 0` (they still cover the
/// whole row to their right), parts right of it are dropped.
fn push_edge(edges: &mut Vec<Edge>, a: P, b: P, w: f64) {
    if !(a.0.is_finite() && a.1.is_finite() && b.0.is_finite() && b.1.is_finite()) {
        return;
    }
    if a.1 == b.1 {
        return;
    }
    let mut cuts = [0.0f64, 1.0, 1.0, 1.0];
    let mut n = 1usize;
    if (a.0 - b.0).abs() > 0.0 {
        for x in [0.0, w] {
            let t = (x - a.0) / (b.0 - a.0);
            if t > 0.0 && t < 1.0 {
                if let Some(c) = cuts.get_mut(n) {
                    *c = t;
                }
                n = n.saturating_add(1);
            }
        }
    }
    if let Some(c) = cuts.get_mut(n) {
        *c = 1.0;
    }
    // Sorted in place: an allocation per edge was a cost of every fill.
    let ts = cuts.get_mut(..=n).unwrap_or(&mut []);
    ts.sort_by(f64::total_cmp);
    let at = |t: f64| (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
    for pair in ts.windows(2) {
        let [t0, t1] = [
            pair.first().copied().unwrap_or(0.0),
            pair.get(1).copied().unwrap_or(1.0),
        ];
        if t1 <= t0 {
            continue;
        }
        let (p, q) = (at(t0), at(t1));
        let mid = (p.0 + q.0) / 2.0;
        let (px, qx) = if mid <= 0.0 {
            (0.0, 0.0)
        } else if mid >= w {
            continue;
        } else {
            (p.0.clamp(0.0, w), q.0.clamp(0.0, w))
        };
        if p.1 == q.1 {
            continue;
        }
        let e = if p.1 < q.1 {
            Edge {
                x0: px,
                y0: p.1,
                x1: qx,
                y1: q.1,
                dir: 1.0,
            }
        } else {
            Edge {
                x0: qx,
                y0: q.1,
                x1: px,
                y1: p.1,
                dir: -1.0,
            }
        };
        edges.push(e);
    }
}

/// Add `v` at column `i` of `row`.
fn add(row: &mut [f64], i: f64, v: f64) {
    if i >= 0.0
        && let Some(c) = row.get_mut(i as usize)
    {
        *c += v;
    }
}

/// Accumulate the part of `e` inside rows `[top, top + rows)` into `acc`
/// (`rows` rows of `stride` cells), noting in `spans` each row's columns
/// it touched (half-open). Returns its work (the rows and columns crossed).
fn accumulate(
    acc: &mut [f64],
    spans: &mut [Vec<u64>],
    stride: usize,
    top: f64,
    rows: usize,
    e: &Edge,
) -> u64 {
    let bottom = top + rows as f64;
    let ys = e.y0.max(top);
    let ye = e.y1.min(bottom);
    if ys >= ye {
        return 0;
    }
    let dxdy = (e.x1 - e.x0) / (e.y1 - e.y0);
    let mut x = e.x0 + (ys - e.y0) * dxdy;
    let mut y = ys;
    while y < ye {
        let row_y = y.floor();
        let next = (row_y + 1.0).min(ye);
        let dy = next - y;
        let xn = x + dy * dxdy;
        let d = dy * e.dir;
        let r = (row_y - top).max(0.0) as usize;
        let start = r.saturating_mul(stride);
        if let Some(row) = acc.get_mut(start..start.saturating_add(stride)) {
            let (x0, x1) = if x < xn { (x, xn) } else { (xn, x) };
            let x0f = x0.floor();
            let x1c = x1.ceil();
            if let Some(sp) = spans.get_mut(r) {
                let lo = x0f.max(0.0) as usize;
                let hi = (x1c.max(x0f + 1.0) + 1.0).max(0.0) as usize;
                // Start in the high half, so a plain sort orders by it.
                sp.push(((lo as u64) << 32) | hi.min(stride) as u64);
            }
            if x1c <= x0f + 1.0 {
                // Within one pixel column.
                let xm = 0.5 * (x + xn) - x0f;
                add(row, x0f, d - d * xm);
                add(row, x0f + 1.0, d * xm);
            } else {
                let s = 1.0 / (x1 - x0);
                let f0 = x0 - x0f;
                let a0 = 0.5 * s * (1.0 - f0) * (1.0 - f0);
                let f1 = x1 - x1c + 1.0;
                let am = 0.5 * s * f1 * f1;
                add(row, x0f, d * a0);
                if x1c == x0f + 2.0 {
                    add(row, x0f + 1.0, d * (1.0 - a0 - am));
                } else {
                    let a1 = s * (1.5 - f0);
                    add(row, x0f + 1.0, d * (a1 - a0));
                    let mut xi = x0f + 2.0;
                    while xi < x1c - 1.0 {
                        add(row, xi, d * s);
                        xi += 1.0;
                    }
                    let a2 = a1 + (x1c - x0f - 3.0) * s;
                    add(row, x1c - 1.0, d * (1.0 - a2 - am));
                }
                add(row, x1c, d * am);
            }
        }
        x = xn;
        y = next;
    }
    ((ye - ys) * (8.0 + dxdy.abs())) as u64
}

/// Zero runs at least this long split a row into separate `emit` calls.
const GAP: usize = 32;

/// Fill `cov` from the running sum of `row`'s cells; whether any is
/// nonzero. One loop per rule, so the rule isn't matched per cell.
fn dense_row(rule: FillRule, row: &[f64], cov: &mut [u8]) -> bool {
    #[inline(always)]
    fn walk(row: &[f64], cov: &mut [u8], level: impl Fn(f64) -> u8) -> bool {
        let mut sum = 0.0f64;
        let mut any = false;
        // Coverage of the running sum (0 for a sum of 0). A cell no edge
        // touched adds 0, so the sum, and the coverage with it, are the
        // previous cell's: only the cells an edge touches are worked out
        // (D208).
        let mut v = 0u8;
        for (c, a) in cov.iter_mut().zip(row) {
            if *a != 0.0 {
                sum += *a;
                v = level(sum);
            }
            any |= v != 0;
            *c = v;
        }
        any
    }
    match rule {
        FillRule::NonZero => walk(row, cov, |s| coverage(FillRule::NonZero, s)),
        FillRule::EvenOdd => walk(row, cov, |s| coverage(FillRule::EvenOdd, s)),
    }
}

/// Coverage 0–255 for a running winding sum under `rule`.
#[inline]
fn coverage(rule: FillRule, sum: f64) -> u8 {
    let v = match rule {
        FillRule::NonZero => sum.abs().min(1.0),
        FillRule::EvenOdd => {
            // `a % 2.0` without `fmod`, a software routine that was ~13% of
            // preview time on tier-C image pages. Exact: halving, `floor`
            // and doubling are exact, and the subtraction is exact by
            // Sterbenz's lemma.
            let a = sum.abs();
            let m = a - 2.0 * (a * 0.5).floor();
            if m > 1.0 { 2.0 - m } else { m }
        }
    };
    (v * 255.0 + 0.5) as u8
}

/// `fill`'s working buffers, kept between calls on a thread (D172): pages
/// with many small paths spent their time allocating and freeing them.
#[derive(Default)]
struct Scratch {
    edges: Vec<Edge>,
    active: Vec<Edge>,
    acc: Vec<f64>,
    cov: Vec<u8>,
    spans: Vec<Vec<u64>>,
}

impl Scratch {
    /// Let go of buffers a huge fill grew, so the thread doesn't hold them.
    fn trim(&mut self) {
        const MAX_EDGES: usize = 1 << 16;
        const MAX_CELLS: usize = 1 << 18;
        if self.edges.capacity() > MAX_EDGES {
            self.edges = Vec::new();
        }
        if self.active.capacity() > MAX_EDGES {
            self.active = Vec::new();
        }
        if self.acc.capacity() > MAX_CELLS {
            self.acc = Vec::new();
        }
        if self.cov.capacity() > MAX_CELLS {
            self.cov = Vec::new();
        }
        if self.spans.iter().any(|s| s.capacity() > MAX_EDGES) {
            self.spans = Vec::new();
        }
    }
}

thread_local! {
    static SCRATCH: std::cell::RefCell<Scratch> = std::cell::RefCell::new(Scratch::default());
}

/// Scan-convert closed polygons (device pixels, y down) inside `area`.
/// `emit(y, x0, coverage)` is called for each row with any coverage;
/// `coverage[i]` is the pixel at `x0 + i`, 0–255. Returns the work done,
/// without the emitted pixels' painting (`Limits::max_work`).
pub fn fill(
    polys: &[Vec<P>],
    rule: FillRule,
    area: IRect,
    emit: &mut dyn FnMut(i32, i32, &[u8]),
) -> u64 {
    fill_window(polys, rule, area, area, &mut |y, x0, cov, _| {
        emit(y, x0, cov)
    })
}

/// `fill_window`'s output: row, start of the piece in the window, its
/// coverage, and where the uncut piece started.
pub type WindowEmit<'a> = dyn FnMut(i32, i32, &[u8], i32) + 'a;

/// [`fill`], emitting only what lies in `window` (a region of the page,
/// plan 3.2): each piece is cut to it, and bands of rows wholly outside it
/// are skipped. Coverage is worked out exactly as [`fill`] over `area` works
/// it out (the same bounds, bands and order of sums), so every pixel
/// emitted equals [`fill`]'s. `emit(y, x0, coverage, start)` also gets
/// where the uncut piece started.
pub fn fill_window(
    polys: &[Vec<P>],
    rule: FillRule,
    area: IRect,
    window: IRect,
    emit: &mut WindowEmit<'_>,
) -> u64 {
    // A fill from inside `emit` (none today) gets buffers of its own.
    let reused = SCRATCH.with(|s| {
        let Ok(mut s) = s.try_borrow_mut() else {
            return None;
        };
        let work = fill_with(&mut s, polys, rule, area, window, emit);
        s.trim();
        Some(work)
    });
    match reused {
        Some(work) => work,
        None => fill_with(&mut Scratch::default(), polys, rule, area, window, emit),
    }
}

fn fill_with(
    s: &mut Scratch,
    polys: &[Vec<P>],
    rule: FillRule,
    area: IRect,
    window: IRect,
    emit: &mut WindowEmit<'_>,
) -> u64 {
    // Finding the bounds and the edges.
    let points = polys.iter().map(Vec::len).sum::<usize>();
    let mut work = (points as u64).saturating_mul(30);
    let b = bounds(polys, area);
    if b.is_empty() || b.intersect(&window).is_empty() {
        return work;
    }
    let mut cut = |y: i32, x0: i32, cov: &[u8]| {
        if y < window.y0 || y >= window.y1 {
            return;
        }
        let len = i32::try_from(cov.len()).unwrap_or(i32::MAX);
        let from = window.x0.saturating_sub(x0).clamp(0, len);
        let to = window.x1.saturating_sub(x0).clamp(0, len);
        let (Ok(f), Ok(t)) = (usize::try_from(from), usize::try_from(to)) else {
            return;
        };
        if let Some(run) = cov.get(f..t).filter(|r| !r.is_empty()) {
            emit(y, x0.saturating_add(from), run, x0);
        }
    };
    let emit: &mut dyn FnMut(i32, i32, &[u8]) = &mut cut;
    let (w, h) = (b.width(), b.height());
    let (ox, oy) = (f64::from(b.x0), f64::from(b.y0));
    let wf = w as f64;
    let Scratch {
        edges,
        active,
        acc,
        cov,
        spans,
    } = s;
    edges.clear();
    for poly in polys {
        let n = poly.len();
        if n < 2 {
            continue;
        }
        for (i, a) in poly.iter().enumerate() {
            let next = if i.saturating_add(1) == n {
                0
            } else {
                i.saturating_add(1)
            };
            if let Some(q) = poly.get(next) {
                push_edge(edges, (a.0 - ox, a.1 - oy), (q.0 - ox, q.1 - oy), wf);
            }
        }
    }
    if edges.is_empty() {
        return work;
    }
    edges.sort_by(|a, b| a.y0.total_cmp(&b.y0));

    let stride = w.saturating_add(2);
    // Every buffer starts as a fresh one would: zeroed, or empty.
    acc.clear();
    acc.resize(stride.saturating_mul(BAND), 0.0);
    cov.clear();
    cov.resize(w, 0);
    // Narrow fills (glyphs, small shapes) take the dense walk: noting
    // spans costs more than visiting their few cells.
    let sparse = w >= SPARSE_WIDTH;
    spans.resize_with(BAND, Vec::new);
    for sp in spans.iter_mut() {
        sp.clear();
    }
    let no_spans: &mut [Vec<u64>] = &mut [];
    let level = |sum: f64| -> u8 { coverage(rule, sum) };
    active.clear();
    let mut next = 0usize;
    // The first band that reaches the window: bands keep their place, so
    // the rows computed are the rows `fill` computes.
    let skip = usize::try_from(i64::from(window.y0).saturating_sub(i64::from(b.y0))).unwrap_or(0);
    let mut top = skip.saturating_sub(skip % BAND);
    let end = usize::try_from(i64::from(window.y1).saturating_sub(i64::from(b.y0))).unwrap_or(0);
    // A band is computed whole even where the window ends inside it, as
    // `fill` computes it.
    while top < h && top < end {
        let rows = BAND.min(h.saturating_sub(top));
        let (t, bot) = (top as f64, (top.saturating_add(rows)) as f64);
        active.retain(|e| e.y1 > t);
        while let Some(e) = edges.get(next) {
            if e.y0 >= bot {
                break;
            }
            if e.y1 > t {
                active.push(*e);
            }
            next = next.saturating_add(1);
        }
        if active.is_empty() {
            top = top.saturating_add(rows);
            continue;
        }
        for e in active.iter() {
            let sp = if sparse {
                spans.as_mut_slice()
            } else {
                &mut *no_spans
            };
            work = work.saturating_add(accumulate(acc, sp, stride, t, rows, e));
        }
        for (r, sp) in spans.iter_mut().enumerate().take(rows) {
            let start = r.saturating_mul(stride);
            let Some(row) = acc.get_mut(start..start.saturating_add(stride)) else {
                sp.clear();
                continue;
            };
            // Only columns an edge touched change the running sum; between
            // them the coverage is constant. Same values as summing every
            // cell (the others are 0), without visiting them: a page-sized
            // frame of two subpaths touches a few columns per row.
            let mut sum = 0.0f64;
            if !sparse || sp.len() > MAX_SPANS {
                // Many edges in this row: visit every cell, as before.
                work = work.saturating_add(w as u64);
                let any = dense_row(rule, row, cov);
                row.fill(0.0);
                sp.clear();
                if any {
                    let y = b
                        .y0
                        .saturating_add(i32::try_from(top.saturating_add(r)).unwrap_or(i32::MAX));
                    emit(y, b.x0, cov);
                }
                continue;
            }
            work = work.saturating_add((sp.len() as u64).saturating_mul(16));
            // Insertion sort: a row usually holds a handful of spans, and
            // a general sort here added ~5 KB of WASM.
            for k in 1..sp.len() {
                let mut j = k;
                while let Some(p) = j.checked_sub(1) {
                    let (Some(&a), Some(&b)) = (sp.get(p), sp.get(j)) else {
                        break;
                    };
                    if a <= b {
                        break;
                    }
                    sp.swap(p, j);
                    j = p;
                }
            }
            let split = |s: u64| ((s >> 32) as usize, (s & 0xFFFF_FFFF) as usize);
            let y =
                b.y0.saturating_add(i32::try_from(top.saturating_add(r)).unwrap_or(i32::MAX));
            // The row goes out in pieces split at zero runs of `GAP` pixels
            // or more, so the painter doesn't walk a frame's hole. Every
            // consumer treats zero coverage as nothing.
            let mut seg = 0usize;
            let mut seg_any = false;
            let x0 = b.x0;
            let flush = |emit: &mut dyn FnMut(i32, i32, &[u8]),
                         cov: &[u8],
                         from: usize,
                         to: usize,
                         any: bool| {
                if any && let Some(run) = cov.get(from..to.min(w)) {
                    emit(
                        y,
                        x0.saturating_add(i32::try_from(from).unwrap_or(i32::MAX)),
                        run,
                    );
                }
            };
            let mut pos = 0usize;
            let mut i = 0usize;
            while let Some((lo, hi)) = sp.get(i).copied().map(split) {
                let mut hi = hi;
                i = i.saturating_add(1);
                while let Some((l2, h2)) = sp.get(i).copied().map(split) {
                    if l2 > hi {
                        break;
                    }
                    hi = hi.max(h2);
                    i = i.saturating_add(1);
                }
                let lo = lo.max(pos);
                if lo > pos {
                    let v = level(sum);
                    if v == 0 && lo.saturating_sub(pos) >= GAP {
                        flush(emit, cov, seg, pos, seg_any);
                        (seg, seg_any) = (lo, false);
                    } else if let Some(run) = cov.get_mut(pos..lo.min(w)) {
                        seg_any |= v != 0 && !run.is_empty();
                        run.fill(v);
                    }
                }
                work = work.saturating_add(hi.saturating_sub(lo) as u64);
                for x in lo..hi {
                    if let Some(a) = row.get_mut(x) {
                        sum += *a;
                        *a = 0.0;
                    }
                    if let Some(c) = cov.get_mut(x) {
                        let v = level(sum);
                        seg_any |= v != 0;
                        *c = v;
                    }
                }
                pos = pos.max(hi);
            }
            if pos < w {
                let v = level(sum);
                if v == 0 {
                    flush(emit, cov, seg, pos, seg_any);
                } else {
                    if let Some(run) = cov.get_mut(pos..) {
                        run.fill(v);
                    }
                    flush(emit, cov, seg, w, true);
                }
            } else {
                flush(emit, cov, seg, w, seg_any);
            }
            sp.clear();
        }
        top = top.saturating_add(rows);
    }
    work
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::cast_possible_truncation,
    clippy::arithmetic_side_effects
)]
mod tests {
    use super::*;

    fn render(polys: &[Vec<P>], rule: FillRule, w: i32, h: i32) -> Vec<u8> {
        let mut out = vec![0u8; (w * h) as usize];
        fill(polys, rule, IRect::new(0, 0, w, h), &mut |y, x0, cov| {
            for (i, c) in cov.iter().enumerate() {
                out[(y * w + x0) as usize + i] = *c;
            }
        });
        out
    }

    fn square(x: f64, y: f64, s: f64) -> Vec<P> {
        vec![(x, y), (x + s, y), (x + s, y + s), (x, y + s)]
    }

    /// `dense_row` before D208: every cell added and worked out.
    fn dense_row_every_cell(rule: FillRule, row: &[f64], cov: &mut [u8]) -> bool {
        let (mut sum, mut any) = (0.0f64, false);
        for (c, a) in cov.iter_mut().zip(row) {
            sum += *a;
            let v = coverage(rule, sum);
            any |= v != 0;
            *c = v;
        }
        any
    }

    /// Working out only the cells an edge touches gives every cell's
    /// coverage, over rows of mostly empty cells, with negative zeros,
    /// sums that return to 0, past 1 and 2, and NaN and infinity (D208).
    #[test]
    fn dense_row_skips_empty_cells_exactly() {
        let mut x: u32 = 0x1357_9bdf;
        let mut next = move || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x
        };
        let specials = [
            0.0,
            -0.0,
            1.0,
            -1.0,
            0.5,
            -0.5,
            2.0,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            1e-300,
            -1e-300,
            0.3,
            0.7,
        ];
        for round in 0..400 {
            let n = (next() % 150) as usize + 1;
            let row: Vec<f64> = (0..n)
                .map(|_| match next() % 8 {
                    0 => specials[(next() as usize) % specials.len()],
                    1 => f64::from(next() % 2000) / 1000.0 - 1.0,
                    _ => 0.0,
                })
                .collect();
            for rule in [FillRule::NonZero, FillRule::EvenOdd] {
                let (mut got, mut want) = (vec![9u8; n], vec![7u8; n]);
                let a = dense_row(rule, &row, &mut got);
                let b = dense_row_every_cell(rule, &row, &mut want);
                assert_eq!((a, &got), (b, &want), "round {round} {row:?}");
            }
        }
    }

    /// Buffers kept from an earlier fill (wider, other rule, other
    /// shape) give exactly what fresh ones give (D172).
    #[test]
    fn reused_scratch_matches_fresh() {
        let mut inner = square(10.0, 10.0, 44.0);
        inner.reverse();
        let frame = vec![square(2.3, 2.7, 60.1), inner];
        let star: Vec<Vec<P>> = vec![vec![
            (5.5, 0.2),
            (9.1, 12.4),
            (0.3, 4.6),
            (12.7, 4.9),
            (2.2, 12.1),
        ]];
        let wide = vec![square(-3.0, 1.5, 300.0)];
        let fresh = |polys: &[Vec<P>], rule| {
            let mut out = Vec::new();
            fill_with(
                &mut Scratch::default(),
                polys,
                rule,
                IRect::new(0, 0, 200, 70),
                IRect::new(0, 0, 200, 70),
                &mut |y, x0, cov, _| {
                    out.push((y, x0, cov.to_vec()));
                },
            );
            out
        };
        let reused = |polys: &[Vec<P>], rule| {
            let mut out = Vec::new();
            fill(polys, rule, IRect::new(0, 0, 200, 70), &mut |y, x0, cov| {
                out.push((y, x0, cov.to_vec()));
            });
            out
        };
        for (polys, rule) in [
            (&wide, FillRule::NonZero),
            (&star, FillRule::EvenOdd),
            (&frame, FillRule::NonZero),
            (&star, FillRule::NonZero),
            (&frame, FillRule::EvenOdd),
            (&wide, FillRule::EvenOdd),
            (&star, FillRule::EvenOdd),
        ] {
            assert_eq!(reused(polys, rule), fresh(polys, rule));
        }
    }

    /// A frame (outer and inner outline) leaves its hole empty and its
    /// band full: the sparse row walk fills the runs between edges.
    #[test]
    fn frames_fill_only_their_band() {
        // Inner outline reversed, so the hole is empty under both rules.
        let mut inner = square(10.0, 10.0, 44.0);
        inner.reverse();
        let frame = [square(2.0, 2.0, 60.0), inner];
        for rule in [FillRule::NonZero, FillRule::EvenOdd] {
            let out = render(&frame, rule, 64, 64);
            let at = |x: usize, y: usize| out[y * 64 + x];
            assert_eq!((at(5, 30), at(30, 5), at(58, 30)), (255, 255, 255));
            assert_eq!((at(30, 30), at(1, 30), at(63, 30)), (0, 0, 0));
        }
    }

    /// Rows with more than `MAX_SPANS` edge spans take the dense walk; it
    /// gives what the sparse walk gives for the same shapes in batches.
    #[test]
    fn many_spans_match_few() {
        let squares: Vec<Vec<P>> = (0..40)
            .map(|i| square(1.3 + 4.0 * f64::from(i), 2.25, 2.5))
            .collect();
        assert!(squares.len() * 2 > MAX_SPANS);
        let all = render(&squares, FillRule::NonZero, 170, 8);
        let mut parts = vec![0u8; 170 * 8];
        for chunk in squares.chunks(10) {
            for (p, v) in parts
                .iter_mut()
                .zip(render(chunk, FillRule::NonZero, 170, 8))
            {
                *p = (*p).max(v);
            }
        }
        assert_eq!(all, parts);
        assert!(all.contains(&255));
    }

    fn sum(v: &[u8]) -> f64 {
        v.iter().map(|c| f64::from(*c) / 255.0).sum()
    }

    #[test]
    fn square_exact_area() {
        let sq = vec![(2.5, 2.5), (7.5, 2.5), (7.5, 7.5), (2.5, 7.5)];
        let img = render(std::slice::from_ref(&sq), FillRule::NonZero, 10, 10);
        assert!((sum(&img) - 25.0).abs() < 0.1, "{}", sum(&img));
        assert_eq!(img[5 * 10 + 5], 255);
        assert_eq!(img[2 * 10 + 2], 64); // quarter pixel
        assert_eq!(img[0], 0);
        // Reversed orientation fills the same.
        let mut rev = sq;
        rev.reverse();
        assert_eq!(render(&[rev], FillRule::NonZero, 10, 10), img);
    }

    #[test]
    fn triangle_and_clipping() {
        let tri = vec![(-10.0, 0.0), (20.0, 0.0), (5.0, 30.0)];
        let img = render(&[tri], FillRule::NonZero, 10, 10);
        // The visible part of the triangle (x in 0..10, y in 0..10).
        let expect = {
            // Integrate the width inside 0..10 for y in 0..10.
            let mut a = 0.0;
            for i in 0..10_000 {
                let y = (i as f64 + 0.5) / 1000.0;
                let (l, r) = (-10.0 + y * 0.5, 20.0 - y * 0.5);
                a += (r.min(10.0) - l.max(0.0)).max(0.0) / 1000.0;
            }
            a
        };
        assert!(
            (sum(&img) - expect).abs() < 0.2,
            "{} vs {expect}",
            sum(&img)
        );
    }

    #[test]
    fn even_odd_hole() {
        let outer = vec![(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)];
        let inner = vec![(3.0, 3.0), (7.0, 3.0), (7.0, 7.0), (3.0, 7.0)];
        let nz = render(&[outer.clone(), inner.clone()], FillRule::NonZero, 10, 10);
        let eo = render(&[outer, inner], FillRule::EvenOdd, 10, 10);
        assert_eq!(nz[5 * 10 + 5], 255);
        assert_eq!(eo[5 * 10 + 5], 0);
        assert!((sum(&eo) - 84.0).abs() < 0.1);
    }

    #[test]
    fn junk_is_harmless() {
        let bad = vec![
            (f64::NAN, 0.0),
            (1e300, -1e300),
            (5.0, f64::INFINITY),
            (3.0, 3.0),
        ];
        let _ = render(&[bad, vec![], vec![(1.0, 1.0)]], FillRule::NonZero, 10, 10);
        let huge = vec![(-1e12, -1e12), (1e12, -1e12), (1e12, 1e12), (-1e12, 1e12)];
        let img = render(&[huge], FillRule::NonZero, 10, 10);
        assert!(img.iter().all(|c| *c == 255));
    }

    /// A window's coverage is exactly the whole fill's there, whatever the
    /// window, for wide (sparse) and narrow (dense) shapes, and each piece
    /// knows where its uncut piece starts (plan 3.2).
    #[test]
    fn window_is_exactly_the_fill() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f64 / (1u64 << 53) as f64
        };
        let (w, h) = (300, 90);
        for case in 0..40 {
            let n = 3 + case % 9;
            let size = if case % 2 == 0 { 300.0 } else { 40.0 };
            let poly: Vec<P> = (0..n)
                .map(|_| (next() * size - 5.0, next() * 95.0 - 3.0))
                .collect();
            let polys = vec![poly, square(next() * 250.0, next() * 60.0, 33.3)];
            for rule in [FillRule::NonZero, FillRule::EvenOdd] {
                let whole = render(&polys, rule, w, h);
                for _ in 0..6 {
                    let (x0, y0) = ((next() * 280.0) as i32, (next() * 80.0) as i32);
                    let win = IRect::new(
                        x0,
                        y0,
                        x0 + 1 + (next() * 120.0) as i32,
                        y0 + 1 + (next() * 40.0) as i32,
                    );
                    let mut got = vec![0u8; (w * h) as usize];
                    let mut starts_ok = true;
                    fill_window(
                        &polys,
                        rule,
                        IRect::new(0, 0, w, h),
                        win,
                        &mut |y, x0, cov, start| {
                            assert!(y >= win.y0 && y < win.y1 && x0 >= win.x0);
                            assert!(x0 + cov.len() as i32 <= win.x1);
                            starts_ok &= start <= x0;
                            for (i, c) in cov.iter().enumerate() {
                                got[(y * w + x0) as usize + i] = *c;
                            }
                        },
                    );
                    assert!(starts_ok);
                    for y in 0..h {
                        for x in 0..w {
                            let i = (y * w + x) as usize;
                            let inside = x >= win.x0 && x < win.x1 && y >= win.y0 && y < win.y1;
                            assert_eq!(
                                got[i],
                                if inside { whole[i] } else { 0 },
                                "case {case} {win:?} ({x}, {y})"
                            );
                        }
                    }
                }
            }
        }
    }
}
