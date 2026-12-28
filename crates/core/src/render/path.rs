//! Paths: building, transforming and flattening into polylines (D62).

use crate::content::{Matrix, transform};

/// A point.
pub type P = (f64, f64);

/// Most line segments one cubic Bézier is split into.
const MAX_CURVE_SEGMENTS: usize = 256;

/// One path segment, in PDF construction terms (§8.5.2).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Seg {
    Move(P),
    Line(P),
    Cubic(P, P, P),
    Close,
}

/// A path: subpaths of lines and cubic Béziers.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Path {
    pub segs: Vec<Seg>,
}

/// A flattened subpath.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Poly {
    pub points: Vec<P>,
    pub closed: bool,
}

impl Path {
    pub fn is_empty(&self) -> bool {
        self.segs.is_empty()
    }

    pub fn move_to(&mut self, p: P) {
        self.segs.push(Seg::Move(p));
    }

    pub fn line_to(&mut self, p: P) {
        self.segs.push(Seg::Line(p));
    }

    pub fn curve_to(&mut self, a: P, b: P, c: P) {
        self.segs.push(Seg::Cubic(a, b, c));
    }

    pub fn close(&mut self) {
        self.segs.push(Seg::Close);
    }

    /// `x y w h re`: a closed rectangle (§8.5.2.1).
    pub fn rect(&mut self, x: f64, y: f64, w: f64, h: f64) {
        self.move_to((x, y));
        self.line_to((x + w, y));
        self.line_to((x + w, y + h));
        self.line_to((x, y + h));
        self.close();
    }

    /// The path with every point mapped through `m`.
    pub fn transform(&self, m: &Matrix) -> Path {
        let t = |p: P| transform(m, p.0, p.1);
        Path {
            segs: self
                .segs
                .iter()
                .map(|s| match *s {
                    Seg::Move(p) => Seg::Move(t(p)),
                    Seg::Line(p) => Seg::Line(t(p)),
                    Seg::Cubic(a, b, c) => Seg::Cubic(t(a), t(b), t(c)),
                    Seg::Close => Seg::Close,
                })
                .collect(),
        }
    }

    /// Subpaths as polylines, curves split so no point strays more than
    /// about `tol` from the curve. A segment before any `m` starts a
    /// subpath at its own point, as viewers do.
    pub fn flatten(&self, tol: f64) -> Vec<Poly> {
        self.flatten_within(tol, usize::MAX).unwrap_or_default()
    }

    /// [`Path::flatten`], `None` once the polylines would hold more than
    /// about `max` points.
    pub fn flatten_within(&self, tol: f64, max: usize) -> Option<Vec<Poly>> {
        let tol = if tol.is_finite() && tol > 1e-6 {
            tol
        } else {
            0.25
        };
        let mut out: Vec<Poly> = Vec::new();
        let mut cur = Poly::default();
        let mut start: Option<P> = None;
        // Points in `out`.
        let mut points = 0usize;
        let finish = |out: &mut Vec<Poly>, cur: &mut Poly, points: &mut usize| {
            if !cur.points.is_empty() {
                *points = points.saturating_add(cur.points.len());
                out.push(std::mem::take(cur));
            }
        };
        for s in &self.segs {
            if points.saturating_add(cur.points.len()) > max {
                return None;
            }
            match *s {
                Seg::Move(p) => {
                    finish(&mut out, &mut cur, &mut points);
                    cur.points.push(p);
                    start = Some(p);
                }
                Seg::Line(p) => {
                    if cur.points.is_empty() {
                        cur.points.push(start.unwrap_or(p));
                    }
                    cur.points.push(p);
                }
                Seg::Cubic(a, b, c) => {
                    let p0 = match cur.points.last() {
                        Some(p) => *p,
                        None => {
                            let p = start.unwrap_or(a);
                            cur.points.push(p);
                            p
                        }
                    };
                    cubic(&mut cur.points, p0, a, b, c, tol);
                }
                Seg::Close => {
                    if !cur.points.is_empty() {
                        cur.closed = true;
                        let first = cur.points.first().copied();
                        finish(&mut out, &mut cur, &mut points);
                        // A segment after `h` starts at the subpath's start.
                        start = first.or(start);
                    }
                }
            }
        }
        finish(&mut out, &mut cur, &mut points);
        (points <= max).then_some(out)
    }
}

/// Append the points of a cubic from `p0` (excluded) to `p3`.
fn cubic(out: &mut Vec<P>, p0: P, p1: P, p2: P, p3: P, tol: f64) {
    // The second differences bound the distance between the curve and its
    // chords: n segments keep it under 3/4 · dd / n² (Wang's formula).
    let dd = |a: P, b: P, c: P| {
        let (x, y) = (a.0 - 2.0 * b.0 + c.0, a.1 - 2.0 * b.1 + c.1);
        (x * x + y * y).sqrt()
    };
    let d = dd(p0, p1, p2).max(dd(p1, p2, p3));
    let n = (0.75 * d / tol).sqrt().ceil();
    let n = if n.is_finite() && n >= 1.0 {
        (n as usize).min(MAX_CURVE_SEGMENTS)
    } else {
        1
    };
    let inv = 1.0 / n as f64;
    for i in 1..n {
        let t = i as f64 * inv;
        let u = 1.0 - t;
        let (a, b, c, e) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
        out.push((
            a * p0.0 + b * p1.0 + c * p2.0 + e * p3.0,
            a * p0.1 + b * p1.1 + c * p2.1 + e * p3.1,
        ));
    }
    out.push(p3);
}

/// The largest factor by which `m` stretches a length.
pub fn max_scale(m: &Matrix) -> f64 {
    let [a, b, c, d, _, _] = *m;
    // Largest singular value of [[a c] [b d]].
    let s1 = a * a + b * b + c * c + d * d;
    let det = a * d - b * c;
    let disc = (s1 * s1 - 4.0 * det * det).max(0.0).sqrt();
    ((s1 + disc) / 2.0).sqrt()
}

/// The factor by which `m` scales areas, as a length (√|det|).
pub fn mean_scale(m: &Matrix) -> f64 {
    let [a, b, c, d, _, _] = *m;
    (a * d - b * c).abs().sqrt()
}

#[cfg(test)]
#[allow(clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn flatten_lines_and_curves() {
        let mut p = Path::default();
        p.rect(0.0, 0.0, 10.0, 5.0);
        p.move_to((0.0, 0.0));
        p.curve_to((0.0, 100.0), (100.0, 100.0), (100.0, 0.0));
        let polys = p.flatten(0.25);
        assert_eq!(polys.len(), 2);
        assert!(polys[0].closed);
        assert_eq!(polys[0].points.len(), 4);
        let c = &polys[1];
        assert!(!c.closed && c.points.len() > 10);
        assert_eq!(*c.points.last().unwrap(), (100.0, 0.0));
        // The curve's top is at y = 75.
        let top = c.points.iter().map(|p| p.1).fold(0.0, f64::max);
        assert!((top - 75.0).abs() < 0.3, "{top}");
    }

    #[test]
    fn scales() {
        let m = [2.0, 0.0, 0.0, 3.0, 5.0, 5.0];
        assert!((max_scale(&m) - 3.0).abs() < 1e-9);
        assert!((mean_scale(&m) - 6f64.sqrt()).abs() < 1e-9);
    }
}
