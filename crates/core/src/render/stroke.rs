//! Stroking (§8.5.3.2, D62): turn flattened subpaths into polygons whose
//! nonzero union is the stroke.
//!
//! Every piece (one quadrilateral per segment, a join at each corner, a cap
//! at each open end) is emitted as its own positively oriented polygon, so
//! overlaps only add winding and the nonzero fill is their union. Dashes
//! are cut first, along the flattened subpaths.

use super::path::{P, Poly};

/// Most points in one round join or cap.
const MAX_ARC_POINTS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cap {
    Butt,
    Round,
    Square,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Join {
    Miter,
    Round,
    Bevel,
}

/// Line style for [`stroke`], in the space the subpaths are in.
#[derive(Debug, Clone, PartialEq)]
pub struct StrokeStyle {
    pub width: f64,
    pub cap: Cap,
    pub join: Join,
    pub miter_limit: f64,
    /// On/off lengths; empty for a solid line.
    pub dash: Vec<f64>,
    pub phase: f64,
    /// Glyph outlines (text render modes 1, 2, 5, 6): a stroke thinner
    /// than a device pixel keeps its width, as pdf.js and MuPDF draw text,
    /// rather than widening to one pixel as a path's does. Faux-bold text
    /// (fill and stroke at 0.2) would otherwise come out heavy.
    pub text: bool,
}

impl Default for StrokeStyle {
    fn default() -> Self {
        StrokeStyle {
            width: 1.0,
            cap: Cap::Butt,
            join: Join::Miter,
            miter_limit: 10.0,
            dash: Vec::new(),
            phase: 0.0,
            text: false,
        }
    }
}

impl Cap {
    pub fn from_pdf(v: i64) -> Cap {
        match v {
            1 => Cap::Round,
            2 => Cap::Square,
            _ => Cap::Butt,
        }
    }
}

impl Join {
    pub fn from_pdf(v: i64) -> Join {
        match v {
            1 => Join::Round,
            2 => Join::Bevel,
            _ => Join::Miter,
        }
    }
}

fn sub(a: P, b: P) -> P {
    (a.0 - b.0, a.1 - b.1)
}

fn add(a: P, b: P) -> P {
    (a.0 + b.0, a.1 + b.1)
}

fn mul(a: P, s: f64) -> P {
    (a.0 * s, a.1 * s)
}

fn len(a: P) -> f64 {
    (a.0 * a.0 + a.1 * a.1).sqrt()
}

fn unit(a: P) -> Option<P> {
    let l = len(a);
    (l > 1e-12 && l.is_finite()).then(|| (a.0 / l, a.1 / l))
}

/// Left normal.
fn left(d: P) -> P {
    (-d.1, d.0)
}

fn area(poly: &[P]) -> f64 {
    let n = poly.len();
    let mut a = 0.0;
    for (i, p) in poly.iter().enumerate() {
        let q = poly
            .get(if i.saturating_add(1) == n {
                0
            } else {
                i.saturating_add(1)
            })
            .copied()
            .unwrap_or(*p);
        a += p.0 * q.1 - q.0 * p.1;
    }
    a / 2.0
}

/// The outline's pieces, and how many points they hold.
#[derive(Default)]
struct Out {
    polys: Vec<Vec<P>>,
    points: usize,
}

/// Push `poly` positively oriented; zero-area pieces are dropped.
fn emit(out: &mut Out, mut poly: Vec<P>) {
    let a = area(&poly);
    if !a.is_finite() || a.abs() < 1e-12 {
        return;
    }
    if a < 0.0 {
        poly.reverse();
    }
    out.points = out.points.saturating_add(poly.len());
    out.polys.push(poly);
}

fn circle(out: &mut Out, c: P, r: f64, tol: f64) {
    if r <= 0.0 {
        return;
    }
    let step = if tol < r {
        2.0 * (1.0 - tol / r).acos()
    } else {
        std::f64::consts::PI / 4.0
    };
    let n = (std::f64::consts::TAU / step).ceil();
    let n = if n.is_finite() {
        (n as usize).clamp(8, MAX_ARC_POINTS)
    } else {
        8
    };
    // Vertices at the radius that gives the polygon the circle's area.
    let k = std::f64::consts::TAU / n as f64;
    let r = r * (k / k.sin()).sqrt();
    let pts = (0..n)
        .map(|i| {
            let t = k * i as f64;
            (c.0 + r * t.cos(), c.1 + r * t.sin())
        })
        .collect();
    emit(out, pts);
}

/// Cut `polys` into dashes. Returns them unchanged for a solid pattern
/// (empty, negative, non-finite or all-zero lengths). `None` when the
/// dashes would hold more than `max` points.
pub fn dash(polys: &[Poly], pattern: &[f64], phase: f64, max: usize) -> Option<Vec<Poly>> {
    let total: f64 = pattern.iter().sum();
    if pattern.is_empty()
        || pattern.iter().any(|v| !v.is_finite() || *v < 0.0)
        || !(total > 1e-9 && total.is_finite())
    {
        return Some(polys.to_vec());
    }
    // An odd-length pattern repeats with on and off swapped.
    let pat: Vec<f64> = if pattern.len() % 2 == 1 {
        pattern.iter().chain(pattern.iter()).copied().collect()
    } else {
        pattern.to_vec()
    };
    let period: f64 = pat.iter().sum();
    let n = pat.len();
    let mut out = Vec::new();
    let mut points = 0usize;
    for poly in polys {
        if points > max {
            return None;
        }
        // The starting state, from the phase.
        let mut idx = 0usize;
        let mut on = true;
        let mut left_len = pat.first().copied().unwrap_or(0.0);
        let mut ph = if phase.is_finite() {
            phase.rem_euclid(period)
        } else {
            0.0
        };
        while ph > 0.0 {
            if ph >= left_len {
                ph -= left_len;
                idx = idx.saturating_add(1).checked_rem(n).unwrap_or(0);
                on = !on;
                left_len = pat.get(idx).copied().unwrap_or(0.0);
            } else {
                left_len -= ph;
                ph = 0.0;
            }
        }
        let mut pts = poly.points.clone();
        if poly.closed
            && let Some(f) = pts.first().copied()
        {
            pts.push(f);
        }
        let mut cur: Vec<P> = Vec::new();
        if on && let Some(f) = pts.first() {
            cur.push(*f);
        }
        // Guard against pathological tiny patterns on long paths.
        let mut budget: usize = 1_000_000;
        for w in pts.windows(2) {
            let (Some(&a), Some(&b)) = (w.first(), w.get(1)) else {
                continue;
            };
            let seg = len(sub(b, a));
            let Some(d) = unit(sub(b, a)) else {
                continue;
            };
            let mut pos = 0.0;
            while seg - pos > left_len {
                budget = budget.saturating_sub(1);
                if budget == 0 {
                    return Some(polys.to_vec());
                }
                points = points.saturating_add(2);
                if points > max {
                    return None;
                }
                pos += left_len;
                let p = add(a, mul(d, pos));
                if on {
                    cur.push(p);
                    if cur.len() == 1 {
                        // A zero-length dash keeps its direction for caps.
                        cur.push(add(p, mul(d, 1e-9)));
                    }
                    out.push(Poly {
                        points: std::mem::take(&mut cur),
                        closed: false,
                    });
                } else {
                    cur.push(p);
                }
                on = !on;
                idx = idx.saturating_add(1).checked_rem(n).unwrap_or(0);
                left_len = pat.get(idx).copied().unwrap_or(0.0);
            }
            left_len -= seg - pos;
            if on {
                cur.push(b);
                points = points.saturating_add(1);
            }
        }
        if on && cur.len() >= 2 {
            out.push(Poly {
                points: cur,
                closed: false,
            });
        }
    }
    (points <= max).then_some(out)
}

/// The stroke of `polys` as positively oriented polygons; `None` when the
/// dashes or the outline would hold more than `max` points.
pub fn stroke(polys: &[Poly], style: &StrokeStyle, tol: f64, max: usize) -> Option<Vec<Vec<P>>> {
    let hw = style.width.abs() / 2.0;
    let mut out = Out::default();
    if !(hw > 0.0 && hw.is_finite()) {
        return Some(out.polys);
    }
    let tol = if tol > 0.0 && tol.is_finite() {
        tol
    } else {
        0.25
    };
    let polys = dash(polys, &style.dash, style.phase, max)?;
    for poly in &polys {
        if out.points > max {
            return None;
        }
        let mut pts: Vec<P> = Vec::with_capacity(poly.points.len());
        for p in &poly.points {
            if !(p.0.is_finite() && p.1.is_finite()) {
                continue;
            }
            if pts.last().is_none_or(|q| len(sub(*p, *q)) > 1e-12) {
                pts.push(*p);
            }
        }
        let closed = poly.closed;
        if closed
            && pts.len() > 1
            && pts
                .first()
                .zip(pts.last())
                .is_some_and(|(a, b)| len(sub(*a, *b)) <= 1e-12)
        {
            pts.pop();
        }
        match pts.as_slice() {
            [] => continue,
            [p] => {
                // A degenerate subpath: round and square caps draw a dot.
                match style.cap {
                    Cap::Round => circle(&mut out, *p, hw, tol),
                    Cap::Square => emit(
                        &mut out,
                        vec![
                            (p.0 - hw, p.1 - hw),
                            (p.0 + hw, p.1 - hw),
                            (p.0 + hw, p.1 + hw),
                            (p.0 - hw, p.1 + hw),
                        ],
                    ),
                    Cap::Butt => {}
                }
                continue;
            }
            _ => {}
        }
        let n = pts.len();
        let seg_count = if closed { n } else { n.saturating_sub(1) };
        let at = |i: usize| {
            pts.get(i.checked_rem(n).unwrap_or(0))
                .copied()
                .unwrap_or((0.0, 0.0))
        };
        let dirs: Vec<Option<P>> = (0..seg_count)
            .map(|i| unit(sub(at(i.saturating_add(1)), at(i))))
            .collect();
        for (i, d) in dirs.iter().enumerate() {
            let Some(d) = d else { continue };
            let (a, b) = (at(i), at(i.saturating_add(1)));
            let l = mul(left(*d), hw);
            emit(&mut out, vec![add(a, l), add(b, l), sub(b, l), sub(a, l)]);
        }
        if out.points > max {
            return None;
        }
        // Joins.
        let corners: Vec<usize> = if closed {
            (0..n).collect()
        } else {
            (1..n.saturating_sub(1)).collect()
        };
        for v in corners {
            let prev = if v == 0 {
                seg_count.saturating_sub(1)
            } else {
                v.saturating_sub(1)
            };
            let (Some(Some(d0)), Some(Some(d1))) = (
                dirs.get(prev),
                dirs.get(v.checked_rem(seg_count).unwrap_or(0)),
            ) else {
                continue;
            };
            join(&mut out, at(v), *d0, *d1, hw, style, tol);
            if out.points > max {
                return None;
            }
        }
        // Caps.
        if !closed {
            let first = dirs.iter().flatten().next().copied();
            let last = dirs.iter().rev().flatten().next().copied();
            if let Some(d) = first {
                cap(&mut out, at(0), mul(d, -1.0), hw, style.cap, tol);
            }
            if let Some(d) = last {
                cap(&mut out, at(n.saturating_sub(1)), d, hw, style.cap, tol);
            }
        }
    }
    (out.points <= max).then_some(out.polys)
}

/// The join at `v` between directions `d0` (in) and `d1` (out).
fn join(out: &mut Out, v: P, d0: P, d1: P, hw: f64, style: &StrokeStyle, tol: f64) {
    let cross = d0.0 * d1.1 - d0.1 * d1.0;
    let dot = d0.0 * d1.0 + d0.1 * d1.1;
    // The gap a missing join would leave is about hw·angle wide.
    if dot > 0.0 && (cross.abs() * hw) < tol * 0.25 {
        return;
    }
    if style.join == Join::Round {
        circle(out, v, hw, tol);
        return;
    }
    // The outer side is to the right of a left turn.
    let s = if cross > 0.0 { -1.0 } else { 1.0 };
    let (l0, l1) = (mul(left(d0), s * hw), mul(left(d1), s * hw));
    let (a, b) = (add(v, l0), add(v, l1));
    if style.join == Join::Miter {
        let c = ((1.0 + dot) / 2.0).max(0.0).sqrt();
        if c > 1e-9 {
            let ratio = 1.0 / c;
            if ratio <= style.miter_limit
                && let Some(m) = unit(add(l0, l1))
            {
                let tip = add(v, mul(m, hw * ratio));
                emit(out, vec![v, a, tip, b]);
                return;
            }
        }
    }
    emit(out, vec![v, a, b]);
}

/// The cap at end `p`, with `d` pointing out of the line.
fn cap(out: &mut Out, p: P, d: P, hw: f64, cap: Cap, tol: f64) {
    match cap {
        Cap::Butt => {}
        Cap::Round => circle(out, p, hw, tol),
        Cap::Square => {
            let l = mul(left(d), hw);
            let e = mul(d, hw);
            emit(
                out,
                vec![add(p, l), add(add(p, l), e), add(sub(p, l), e), sub(p, l)],
            );
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::cast_possible_truncation,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]
mod tests {
    use super::super::raster::{FillRule, IRect, fill};
    use super::*;

    fn stroke(polys: &[Poly], style: &StrokeStyle, tol: f64) -> Vec<Vec<P>> {
        super::stroke(polys, style, tol, usize::MAX).unwrap()
    }

    fn dash(polys: &[Poly], pattern: &[f64], phase: f64) -> Vec<Poly> {
        super::dash(polys, pattern, phase, usize::MAX).unwrap()
    }

    fn coverage(polys: &[Vec<P>], w: i32, h: i32) -> f64 {
        let mut total = 0.0;
        fill(
            polys,
            FillRule::NonZero,
            IRect::new(0, 0, w, h),
            &mut |_, _, cov| {
                total += cov.iter().map(|c| f64::from(*c) / 255.0).sum::<f64>();
            },
        );
        total
    }

    fn line(pts: &[P], closed: bool) -> Vec<Poly> {
        vec![Poly {
            points: pts.to_vec(),
            closed,
        }]
    }

    #[test]
    fn butt_line_area() {
        let s = StrokeStyle {
            width: 4.0,
            ..StrokeStyle::default()
        };
        let p = stroke(&line(&[(10.0, 50.0), (90.0, 50.0)], false), &s, 0.1);
        assert!((coverage(&p, 100, 100) - 320.0).abs() < 0.5);
        let sq = StrokeStyle {
            cap: Cap::Square,
            ..s.clone()
        };
        let p = stroke(&line(&[(10.0, 50.0), (90.0, 50.0)], false), &sq, 0.1);
        assert!((coverage(&p, 100, 100) - 336.0).abs() < 0.5);
        let rd = StrokeStyle {
            cap: Cap::Round,
            ..s
        };
        let p = stroke(&line(&[(10.0, 50.0), (90.0, 50.0)], false), &rd, 0.05);
        let expect = 320.0 + std::f64::consts::PI * 4.0;
        assert!((coverage(&p, 100, 100) - expect).abs() < 0.5);
    }

    #[test]
    fn closed_square_has_no_corner_gaps() {
        let s = StrokeStyle {
            width: 10.0,
            ..StrokeStyle::default()
        };
        let sq = [(20.0, 20.0), (80.0, 20.0), (80.0, 80.0), (20.0, 80.0)];
        let p = stroke(&line(&sq, true), &s, 0.1);
        // Outer 70×70 minus inner 50×50 with miter joins.
        assert!((coverage(&p, 100, 100) - (4900.0 - 2500.0)).abs() < 1.0);
        let b = StrokeStyle {
            join: Join::Bevel,
            ..s
        };
        let p = stroke(&line(&sq, true), &b, 0.1);
        // Each bevel cuts a 5×5 right triangle off a corner.
        assert!((coverage(&p, 100, 100) - (2400.0 - 4.0 * 12.5)).abs() < 1.0);
    }

    #[test]
    fn dashes() {
        let polys = line(&[(0.0, 0.0), (10.0, 0.0)], false);
        let d = dash(&polys, &[2.0, 3.0], 0.0);
        let starts: Vec<f64> = d.iter().map(|p| p.points[0].0).collect();
        assert_eq!(starts, [0.0, 5.0]);
        let d = dash(&polys, &[2.0, 3.0], 1.0);
        let starts: Vec<f64> = d.iter().map(|p| p.points[0].0).collect();
        assert_eq!(starts, [0.0, 4.0, 9.0]);
        assert!((d[0].points.last().unwrap().0 - 1.0).abs() < 1e-9);
        // Odd patterns repeat: [3] is 3 on, 3 off.
        assert_eq!(dash(&polys, &[3.0], 0.0).len(), 2);
        // Junk patterns draw solid.
        assert_eq!(dash(&polys, &[0.0, 0.0], 0.0), polys);
        assert_eq!(dash(&polys, &[-1.0, 2.0], 0.0), polys);
        // Zero-length dashes with round caps make dots.
        let s = StrokeStyle {
            width: 2.0,
            cap: Cap::Round,
            dash: vec![0.0, 5.0],
            ..StrokeStyle::default()
        };
        // Dots at 10, 15, 20 and 25; the one due at the very end is not
        // drawn, as in canvas renderers.
        let p = stroke(&line(&[(10.0, 10.0), (30.0, 10.0)], false), &s, 0.05);
        let dot = std::f64::consts::PI;
        assert!(
            (coverage(&p, 40, 20) - 4.0 * dot).abs() < 0.2,
            "{}",
            coverage(&p, 40, 20)
        );
    }

    #[test]
    fn degenerate() {
        let s = StrokeStyle {
            width: 4.0,
            cap: Cap::Round,
            ..StrokeStyle::default()
        };
        let p = stroke(&line(&[(5.0, 5.0)], false), &s, 0.05);
        assert!((coverage(&p, 10, 10) - std::f64::consts::PI * 4.0).abs() < 0.3);
        let butt = StrokeStyle {
            width: 4.0,
            ..StrokeStyle::default()
        };
        assert!(stroke(&line(&[(5.0, 5.0)], false), &butt, 0.1).is_empty());
        assert!(stroke(&line(&[(f64::NAN, 1.0), (2.0, 2.0)], false), &butt, 0.1).is_empty());
    }
}
