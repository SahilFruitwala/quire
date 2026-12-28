//! TrueType outlines (`glyf`, quadratic B-splines; OpenType spec, "glyf"),
//! simple and composite glyphs, as paths in 1000-unit glyph space.

use crate::codecs::PlacedGlyphs;
use crate::render::path::{P, Path};
use crate::ttf;
use std::sync::Arc;

/// Deepest composite nesting followed.
const MAX_DEPTH: usize = 8;
/// Most points in one glyph, and the budget for drawing it: each component
/// of a composite costs 1, and each simple part its points (or contours).
const MAX_POINTS: usize = 65_535;

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(
        b.get(at..at.checked_add(2)?)?.try_into().ok()?,
    ))
}

fn i16_at(b: &[u8], at: usize) -> Option<i16> {
    u16_at(b, at).map(|v| v as i16)
}

/// Glyphs as the font's instructions place them (D303).
#[derive(Clone)]
struct Placed(Arc<PlacedGlyphs>);

impl std::fmt::Debug for Placed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Placed")
    }
}

/// The outline data of a TrueType program, owned.
#[derive(Debug, Clone)]
pub(crate) struct TrueType {
    glyf: Vec<u8>,
    loca: Vec<u32>,
    /// Font units → 1000-unit glyph space.
    scale: f64,
    /// Asked for each glyph before `glyf` is.
    placed: Option<Placed>,
}

impl TrueType {
    pub(crate) fn new(f: &ttf::Font<'_>) -> TrueType {
        TrueType {
            glyf: f.table(b"glyf").unwrap_or_default().to_vec(),
            loca: f.loca().to_vec(),
            scale: 1000.0 / f.units_per_em(),
            placed: None,
        }
    }

    /// Draw the glyphs `placed` gives in place of the stored ones.
    pub(crate) fn with_placed(mut self, placed: Option<Arc<PlacedGlyphs>>) -> TrueType {
        self.placed = placed.map(Placed);
        self
    }

    pub(crate) fn num_glyphs(&self) -> usize {
        self.loca.len().saturating_sub(1)
    }

    fn glyph(&self, gid: u16) -> &[u8] {
        let g = usize::from(gid);
        let (Some(&a), Some(&b)) = (self.loca.get(g), self.loca.get(g.saturating_add(1))) else {
            return &[];
        };
        self.glyf.get(a as usize..b as usize).unwrap_or(&[])
    }

    /// Glyph `gid`'s outline, `None` when it is out of range or unreadable
    /// (an empty glyph, such as a space, is an empty path). Adds what it
    /// took to `cost` (`Limits::max_work`), whether or not it failed.
    pub(crate) fn outline(&self, gid: u16, cost: &mut u64) -> Option<Path> {
        if usize::from(gid) >= self.num_glyphs() {
            return None;
        }
        let mut path = Path::default();
        let s = self.scale;
        let mut left = MAX_POINTS;
        let done = self.add(gid, &[s, 0.0, 0.0, s, 0.0, 0.0], 0, &mut path, &mut left);
        *cost = cost.saturating_add((MAX_POINTS.saturating_sub(left) as u64).saturating_mul(32));
        done?;
        Some(path)
    }

    /// Append glyph `gid` under `m` (font units → glyph space).
    fn add(
        &self,
        gid: u16,
        m: &[f64; 6],
        depth: usize,
        path: &mut Path,
        left: &mut usize,
    ) -> Option<()> {
        // The instructions' glyph is drawn whole, in place of the stored one.
        let asked = self.placed.as_ref().filter(|_| depth == 0);
        let placed = asked.and_then(|p| (p.0)(gid));
        let g = placed.as_deref().unwrap_or_else(|| self.glyph(gid));
        if g.is_empty() {
            return Some(());
        }
        let contours = i16_at(g, 0)?;
        if contours >= 0 {
            simple(g, usize::try_from(contours).ok()?, m, path, left)
        } else if depth < MAX_DEPTH {
            self.composite(g, m, depth, path, left)
        } else {
            Some(())
        }
    }

    fn composite(
        &self,
        g: &[u8],
        m: &[f64; 6],
        depth: usize,
        path: &mut Path,
        left: &mut usize,
    ) -> Option<()> {
        let mut at = 10usize;
        loop {
            *left = left.checked_sub(1)?;
            let flags = u16_at(g, at)?;
            let index = u16_at(g, at.checked_add(2)?)?;
            at = at.checked_add(4)?;
            let (dx, dy) = if flags & 0x0001 != 0 {
                let v = (i16_at(g, at)?, i16_at(g, at.checked_add(2)?)?);
                at = at.checked_add(4)?;
                (f64::from(v.0), f64::from(v.1))
            } else {
                let v = (*g.get(at)? as i8, *g.get(at.checked_add(1)?)? as i8);
                at = at.checked_add(2)?;
                (f64::from(v.0), f64::from(v.1))
            };
            let f2dot14 = |at: usize| i16_at(g, at).map(|v| f64::from(v) / 16384.0);
            let (a, b, c, d) = if flags & 0x0008 != 0 {
                let v = f2dot14(at)?;
                at = at.checked_add(2)?;
                (v, 0.0, 0.0, v)
            } else if flags & 0x0040 != 0 {
                let (x, y) = (f2dot14(at)?, f2dot14(at.checked_add(2)?)?);
                at = at.checked_add(4)?;
                (x, 0.0, 0.0, y)
            } else if flags & 0x0080 != 0 {
                let v = (
                    f2dot14(at)?,
                    f2dot14(at.checked_add(2)?)?,
                    f2dot14(at.checked_add(4)?)?,
                    f2dot14(at.checked_add(6)?)?,
                );
                at = at.checked_add(8)?;
                v
            } else {
                (1.0, 0.0, 0.0, 1.0)
            };
            // Offsets that match points (ARGS_ARE_XY_VALUES clear) are rare;
            // they are placed without offset.
            let (dx, dy) = if flags & 0x0002 != 0 {
                (dx, dy)
            } else {
                (0.0, 0.0)
            };
            let local = [a, b, c, d, dx, dy];
            let full = crate::content::concat(&local, m);
            self.add(index, &full, depth.saturating_add(1), path, left)?;
            if flags & 0x0020 == 0 {
                return Some(());
            }
        }
    }
}

/// Append a simple glyph's contours.
fn simple(
    g: &[u8],
    contours: usize,
    m: &[f64; 6],
    path: &mut Path,
    left: &mut usize,
) -> Option<()> {
    let mut ends = Vec::with_capacity(contours);
    for i in 0..contours {
        ends.push(usize::from(u16_at(
            g,
            10usize.checked_add(i.checked_mul(2)?)?,
        )?));
    }
    let n = match ends.last() {
        Some(e) => e.checked_add(1)?,
        None => return Some(()),
    };
    // Contours too: `ends` is read in full even when `n` is small.
    *left = left.checked_sub(n.max(contours))?;
    let ins_at = 10usize.checked_add(contours.checked_mul(2)?)?;
    let ins_len = usize::from(u16_at(g, ins_at)?);
    let mut at = ins_at.checked_add(2)?.checked_add(ins_len)?;
    // Flags, with repeats.
    let mut flags = Vec::with_capacity(n);
    while flags.len() < n {
        let f = *g.get(at)?;
        at = at.checked_add(1)?;
        flags.push(f);
        if f & 0x08 != 0 {
            let r = *g.get(at)?;
            at = at.checked_add(1)?;
            for _ in 0..r {
                if flags.len() < n {
                    flags.push(f);
                }
            }
        }
    }
    // Coordinates: short (1 byte with a sign flag) or long (i16 delta),
    // or the same as the previous one.
    let mut coords = |short: u8, same: u8| -> Option<Vec<f64>> {
        let mut v = 0i32;
        let mut out = Vec::with_capacity(n);
        for f in &flags {
            if f & short != 0 {
                let d = i32::from(*g.get(at)?);
                at = at.checked_add(1)?;
                v = if f & same != 0 {
                    v.checked_add(d)?
                } else {
                    v.checked_sub(d)?
                };
            } else if f & same == 0 {
                v = v.checked_add(i32::from(i16_at(g, at)?))?;
                at = at.checked_add(2)?;
            }
            out.push(f64::from(v));
        }
        Some(out)
    };
    let xs = coords(0x02, 0x10)?;
    let ys = coords(0x04, 0x20)?;
    let mut start = 0usize;
    for end in ends {
        if end < start || end >= n {
            break;
        }
        let pts: Vec<(P, bool)> = (start..=end)
            .map(|i| {
                let x = xs.get(i).copied().unwrap_or(0.0);
                let y = ys.get(i).copied().unwrap_or(0.0);
                let on = flags.get(i).is_some_and(|f| f & 0x01 != 0);
                (crate::content::transform(m, x, y), on)
            })
            .collect();
        contour(&pts, path);
        start = end.saturating_add(1);
    }
    Some(())
}

/// One closed quadratic contour as lines and cubics.
fn contour(pts: &[(P, bool)], path: &mut Path) {
    let n = pts.len();
    if n == 0 {
        return;
    }
    let at = |i: usize| {
        pts.get(i.checked_rem(n).unwrap_or(0))
            .copied()
            .unwrap_or(((0.0, 0.0), true))
    };
    let mid = |a: P, b: P| ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
    // Start on an on-curve point: the first one, or the midpoint of two
    // off-curve points.
    let first_on = (0..n).find(|&i| at(i).1);
    let (start, begin) = match first_on {
        Some(i) => (at(i).0, i),
        None => (mid(at(0).0, at(1).0), 0),
    };
    path.move_to(start);
    let mut cur = start;
    let mut ctrl: Option<P> = None;
    let quad = |path: &mut Path, p0: P, q: P, p2: P| {
        let c1 = (
            p0.0 + 2.0 / 3.0 * (q.0 - p0.0),
            p0.1 + 2.0 / 3.0 * (q.1 - p0.1),
        );
        let c2 = (
            p2.0 + 2.0 / 3.0 * (q.0 - p2.0),
            p2.1 + 2.0 / 3.0 * (q.1 - p2.1),
        );
        path.curve_to(c1, c2, p2);
    };
    for k in 1..=n {
        let (p, on) = at(begin.saturating_add(k));
        match (on, ctrl) {
            (true, None) => {
                path.line_to(p);
                cur = p;
            }
            (true, Some(q)) => {
                quad(path, cur, q, p);
                cur = p;
                ctrl = None;
            }
            (false, None) => ctrl = Some(p),
            (false, Some(q)) => {
                let m = mid(q, p);
                quad(path, cur, q, m);
                cur = m;
                ctrl = Some(p);
            }
        }
    }
    if let Some(q) = ctrl {
        quad(path, cur, q, start);
    }
    path.close();
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)]
mod tests {
    use super::*;
    use crate::render::path::Seg;

    #[test]
    fn contour_with_off_points() {
        // A square with one off-curve corner; and an all-off-curve circle.
        let mut p = Path::default();
        contour(
            &[
                ((0.0, 0.0), true),
                ((10.0, 0.0), false),
                ((10.0, 10.0), true),
                ((0.0, 10.0), true),
            ],
            &mut p,
        );
        assert!(matches!(p.segs[0], Seg::Move((0.0, 0.0))));
        assert!(matches!(p.segs[1], Seg::Cubic(_, _, (10.0, 10.0))));
        let mut c = Path::default();
        contour(
            &[
                ((1.0, 0.0), false),
                ((0.0, 1.0), false),
                ((-1.0, 0.0), false),
                ((0.0, -1.0), false),
            ],
            &mut c,
        );
        assert_eq!(
            c.segs
                .iter()
                .filter(|s| matches!(s, Seg::Cubic(..)))
                .count(),
            4
        );
        assert!(matches!(c.segs.last(), Some(Seg::Close)));
    }

    /// Glyph 0 is a square; glyph k up to `levels` is `parts` copies of
    /// glyph k - 1.
    fn nested(levels: u16, parts: usize) -> TrueType {
        // One contour, no box, ends at point 3, no instructions, 4 on-curve
        // points: x deltas, then y deltas.
        let mut glyf = vec![0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 1, 1, 1, 1];
        for d in [0i16, 100, 0, -100, 0, 0, 100, 0] {
            glyf.extend_from_slice(&d.to_be_bytes());
        }
        let mut loca = vec![0, glyf.len() as u32];
        for k in 1..=levels {
            glyf.extend_from_slice(&[0xff, 0xff, 0, 0, 0, 0, 0, 0, 0, 0]);
            for p in 1..=parts {
                // Byte x/y offsets; MORE_COMPONENTS on all but the last.
                let flags: u16 = if p < parts { 0x0022 } else { 0x0002 };
                glyf.extend_from_slice(&flags.to_be_bytes());
                glyf.extend_from_slice(&(k - 1).to_be_bytes());
                glyf.extend_from_slice(&[0, 0]);
            }
            loca.push(glyf.len() as u32);
        }
        TrueType {
            glyf,
            loca,
            scale: 1.0,
            placed: None,
        }
    }

    #[test]
    fn composite_work_is_bounded() {
        let contours = |levels, parts| {
            let p = nested(levels, parts).outline(levels, &mut 0)?;
            Some(p.segs.iter().filter(|s| matches!(s, Seg::Close)).count())
        };
        assert_eq!(contours(2, 2), Some(4));
        assert_eq!(contours(1, 1000), Some(1000));
        // 5^8 squares.
        assert_eq!(contours(8, 5), None);
    }
}
