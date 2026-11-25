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
    let ts = cuts.get(..=n).unwrap_or(&[]);
    let mut ts: Vec<f64> = ts.to_vec();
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
/// (`rows` rows of `stride` cells).
fn accumulate(acc: &mut [f64], stride: usize, top: f64, rows: usize, e: &Edge) {
    let bottom = top + rows as f64;
    let ys = e.y0.max(top);
    let ye = e.y1.min(bottom);
    if ys >= ye {
        return;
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
}

/// Scan-convert closed polygons (device pixels, y down) inside `area`.
/// `emit(y, x0, coverage)` is called for each row with any coverage;
/// `coverage[i]` is the pixel at `x0 + i`, 0–255.
pub fn fill(polys: &[Vec<P>], rule: FillRule, area: IRect, emit: &mut dyn FnMut(i32, i32, &[u8])) {
    let b = bounds(polys, area);
    if b.is_empty() {
        return;
    }
    let (w, h) = (b.width(), b.height());
    let (ox, oy) = (f64::from(b.x0), f64::from(b.y0));
    let wf = w as f64;
    let mut edges: Vec<Edge> = Vec::new();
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
                push_edge(&mut edges, (a.0 - ox, a.1 - oy), (q.0 - ox, q.1 - oy), wf);
            }
        }
    }
    if edges.is_empty() {
        return;
    }
    edges.sort_by(|a, b| a.y0.total_cmp(&b.y0));

    let stride = w.saturating_add(2);
    let mut acc = vec![0.0f64; stride.saturating_mul(BAND)];
    let mut cov = vec![0u8; w];
    let mut active: Vec<Edge> = Vec::new();
    let mut next = 0usize;
    let mut top = 0usize;
    while top < h {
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
        for e in &active {
            accumulate(&mut acc, stride, t, rows, e);
        }
        for r in 0..rows {
            let start = r.saturating_mul(stride);
            let Some(row) = acc.get_mut(start..start.saturating_add(stride)) else {
                continue;
            };
            let mut sum = 0.0f64;
            let mut any = false;
            for (c, a) in cov.iter_mut().zip(row.iter()) {
                sum += *a;
                let v = match rule {
                    FillRule::NonZero => sum.abs().min(1.0),
                    FillRule::EvenOdd => {
                        // `a % 2.0` without `fmod`, a software routine that
                        // was ~13% of preview time on tier-C image pages.
                        // Exact: halving, `floor` and doubling are exact,
                        // and the subtraction is exact by Sterbenz's lemma.
                        let a = sum.abs();
                        let m = a - 2.0 * (a * 0.5).floor();
                        if m > 1.0 { 2.0 - m } else { m }
                    }
                };
                let v = (v * 255.0 + 0.5) as u8;
                any |= v != 0;
                *c = v;
            }
            row.iter_mut().for_each(|v| *v = 0.0);
            if any {
                let y =
                    b.y0.saturating_add(i32::try_from(top.saturating_add(r)).unwrap_or(i32::MAX));
                emit(y, b.x0, &cov);
            }
        }
        top = top.saturating_add(rows);
    }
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
}
