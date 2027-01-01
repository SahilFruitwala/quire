//! The straight lines a page draws, for finding its tables (D296): a
//! vector [`Backend`] that keeps only segments close to an axis.
//!
//! The JavaScript binding reads them from the SVG of the page (`svgLines`
//! in `tables.js`), so this sees what that SVG holds: coordinates, matrices,
//! widths, opacities and colours as [`super::svg`] writes them, clips as the
//! bounds of the end points of their paths, and nothing of glyph outlines or
//! images.

use std::rc::Rc;

use super::path::Seg;
use super::vector::{Backend, State, VectorDevice, VectorOptions, decimals_for, matrix, num};
use super::{Blend, FillRule, Mask, Paint, Path, Raster, StrokeStyle};
use crate::content::Matrix;
use crate::document::Document;
use crate::error::{ErrorKind, Result};
use crate::tables::{MAX_SEGMENTS, Rule, Ruled};

/// A filled shape this thin is a line.
pub(crate) const THIN: f64 = 3.2;

/// `[x0 y0 x1 y1]`.
pub(crate) type Bounds = [f64; 4];

/// One subpath: its points, and which of them a straight line leads to.
#[derive(Default)]
pub(crate) struct Sub {
    pub(crate) points: Vec<(f64, f64)>,
    pub(crate) straight: Vec<bool>,
    pub(crate) closed: bool,
    pub(crate) curved: bool,
}

impl Sub {
    pub(crate) fn begin(&mut self, p: (f64, f64)) {
        self.points.clear();
        self.straight.clear();
        self.points.push(p);
        self.straight.push(false);
        self.closed = false;
        self.curved = false;
    }

    /// JavaScript's `Math.min` and `Math.max` over the points: a NaN stays.
    pub(crate) fn extent(&self) -> Bounds {
        let mut b = [
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ];
        let low = |a: f64, v: f64| if v.is_nan() || v < a { v } else { a };
        let high = |a: f64, v: f64| if v.is_nan() || v > a { v } else { a };
        for &(x, y) in &self.points {
            b = [low(b[0], x), low(b[1], y), high(b[2], x), high(b[3], y)];
        }
        b
    }
}

/// Writes and reads back numbers as the SVG holds them.
#[derive(Default)]
struct Written(String);

impl Written {
    fn number(&mut self, v: f64, decimals: u32) -> f64 {
        self.0.clear();
        num(&mut self.0, v, decimals);
        self.0.parse().unwrap_or(0.0)
    }

    fn point(&mut self, p: (f64, f64), decimals: u32) -> (f64, f64) {
        (self.number(p.0, decimals), self.number(p.1, decimals))
    }

    fn matrix(&mut self, m: &Matrix) -> Matrix {
        self.0.clear();
        matrix(&mut self.0, m, ' ');
        let mut values = self.0.split(' ').map(|v| v.parse().unwrap_or(0.0));
        std::array::from_fn(|_| values.next().unwrap_or(0.0))
    }

    /// Call `emit` with each subpath of `path`, as its path data reads with
    /// `decimals` places: a curve is only its end point.
    fn subpaths(
        &mut self,
        path: &Path,
        decimals: u32,
        sub: &mut Sub,
        mut emit: impl FnMut(&mut Sub),
    ) {
        let mut open = false;
        let mut start = (0.0, 0.0);
        for seg in &path.segs {
            let (end, straight) = match *seg {
                Seg::Move(p) => {
                    if open {
                        emit(sub);
                    }
                    start = self.point(p, decimals);
                    sub.begin(start);
                    open = true;
                    continue;
                }
                Seg::Line(p) => (p, true),
                Seg::Cubic(_, _, p) => (p, false),
                Seg::Close => {
                    if open {
                        sub.closed = true;
                        emit(sub);
                        open = false;
                    }
                    continue;
                }
            };
            if !open {
                sub.begin(start);
                open = true;
            }
            sub.points.push(self.point(end, decimals));
            sub.straight.push(straight);
            sub.curved |= !straight;
        }
        if open {
            emit(sub);
        }
    }
}

/// `#rrggbb` that shows on white paper: not every channel `fa` or more.
fn inked(p: &Paint) -> bool {
    p.colour
        .to_srgb()
        .iter()
        .any(|v| ((v * 255.0 + 0.5) as u8) < 0xfa)
}

/// The segments kept so far and the page they are cut to.
pub(crate) struct Segments {
    pub(crate) width: f64,
    pub(crate) height: f64,
    pub(crate) found: Ruled,
}

impl Segments {
    fn len(&self) -> usize {
        let f = &self.found;
        f.h.len()
            .saturating_add(f.v.len())
            .saturating_add(f.edges_h.len())
            .saturating_add(f.edges_v.len())
    }

    pub(crate) fn full(&self) -> bool {
        self.len() >= MAX_SEGMENTS
    }

    /// Keep a segment at `at` across `[lo, hi]`, cut to `[start, end]`
    /// along; `across` for a horizontal one, `edge` for a shaded box's.
    #[allow(clippy::too_many_arguments)]
    fn push(
        &mut self,
        across: bool,
        edge: bool,
        at: f64,
        from: f64,
        to: f64,
        (lo, hi): (f64, f64),
        (start, end): (f64, f64),
    ) {
        if !(at >= lo - 0.5 && at <= hi + 0.5) {
            return;
        }
        let from = from.max(start);
        let to = to.min(end);
        if to - from >= 0.5 && !self.full() {
            let f = &mut self.found;
            let list = match (across, edge) {
                (true, false) => &mut f.h,
                (false, false) => &mut f.v,
                (true, true) => &mut f.edges_h,
                (false, true) => &mut f.edges_v,
            };
            list.push(Rule { at, from, to });
        }
    }

    /// A straight segment, kept when it is close to an axis.
    fn segment(&mut self, (x0, y0): (f64, f64), (x1, y1): (f64, f64), c: Bounds, edge: bool) {
        let (dx, dy) = ((x1 - x0).abs(), (y1 - y0).abs());
        let [left, top, right, bottom] = c;
        if dy <= f64::max(0.6, dx * 0.01) && dx > dy {
            self.push(
                true,
                edge,
                (y0 + y1) / 2.0,
                x0.min(x1),
                x0.max(x1),
                (top, bottom),
                (left, right),
            );
        } else if dx <= f64::max(0.6, dy * 0.01) && dy > dx {
            self.push(
                false,
                edge,
                (x0 + x1) / 2.0,
                y0.min(y1),
                y0.max(y1),
                (left, right),
                (top, bottom),
            );
        }
    }

    /// A frame or background about as large as the page.
    fn full_page(&self, w: f64, h: f64) -> bool {
        w >= 0.96 * self.width && h >= 0.96 * self.height
    }

    pub(crate) fn fill(&mut self, p: &Sub, clip: Bounds) {
        let [x0, y0, x1, y1] = p.extent();
        let (w, h) = (x1 - x0, y1 - y0);
        if !(w + h).is_finite() {
            return;
        }
        let [left, top, right, bottom] = clip;
        if w.min(h) <= THIN {
            if w.max(h) < 0.5 {
                return;
            }
            // A dot counts both ways, so dotted lines join in either direction.
            if w > h / 2.0 {
                self.push(
                    true,
                    false,
                    (y0 + y1) / 2.0,
                    x0,
                    x1,
                    (top, bottom),
                    (left, right),
                );
            }
            if h > w / 2.0 {
                self.push(
                    false,
                    false,
                    (x0 + x1) / 2.0,
                    y0,
                    y1,
                    (left, right),
                    (top, bottom),
                );
            }
            return;
        }
        // Smaller boxes are check boxes and marks, not cells.
        if p.curved || w < 6.0 || h < 6.0 || self.full_page(w, h) {
            return;
        }
        let sides = || p.points.iter().zip(p.points.iter().cycle().skip(1));
        if sides().any(|(a, b)| (b.0 - a.0).abs() > 0.6 && (b.1 - a.1).abs() > 0.6) {
            return;
        }
        for (a, b) in sides() {
            if self.full() {
                return;
            }
            self.segment(*a, *b, clip, true);
        }
    }

    pub(crate) fn stroke(&mut self, p: &mut Sub, m: &Matrix, clip: Bounds) {
        for point in &mut p.points {
            let (x, y) = *point;
            *point = (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]);
        }
        let [x0, y0, x1, y1] = p.extent();
        if p.closed && self.full_page(x1 - x0, y1 - y0) {
            return;
        }
        for (pair, straight) in p.points.windows(2).zip(p.straight.iter().skip(1)) {
            if let [a, b] = pair
                && *straight
                && !self.full()
            {
                self.segment(*a, *b, clip, false);
            }
        }
        if p.closed
            && p.points.len() > 2
            && let (Some(&last), Some(&first)) = (p.points.last(), p.points.first())
        {
            self.segment(last, first, clip, false);
        }
    }
}

/// The lines [`Backend`].
struct Lines {
    segments: Segments,
    /// How long each list was when each open group began.
    groups: Vec<[usize; 4]>,
    /// What each clip in force leaves of the page, with its id.
    clips: Vec<(u64, Bounds)>,
    written: Written,
    sub: Sub,
}

impl Lines {
    /// The bounds of the clips in force: each path's end points within
    /// those of the clips below it.
    fn clip(&mut self, st: &State) -> Bounds {
        // Ids are unique and a clip's parent never changes: keep what
        // matches, from the top down.
        let mut keep = self.clips.len().min(st.clips.len());
        while keep > 0 {
            let at = keep.saturating_sub(1);
            if self.clips.get(at).map(|c| c.0) == st.clips.get(at).map(|c| c.id) {
                break;
            }
            keep = at;
        }
        self.clips.truncate(keep);
        let page = [0.0, 0.0, self.segments.width, self.segments.height];
        for c in st.clips.iter().skip(keep) {
            let mut b = [
                f64::INFINITY,
                f64::INFINITY,
                f64::NEG_INFINITY,
                f64::NEG_INFINITY,
            ];
            self.written.subpaths(&c.path, 3, &mut self.sub, |p| {
                let e = p.extent();
                b = [
                    b[0].min(e[0]),
                    b[1].min(e[1]),
                    b[2].max(e[2]),
                    b[3].max(e[3]),
                ];
            });
            let parent = self.clips.last().map_or(page, |c| c.1);
            let bounds = [
                b[0].max(parent[0]),
                b[1].max(parent[1]),
                b[2].min(parent[2]),
                b[3].min(parent[3]),
            ];
            self.clips.push((c.id, bounds));
        }
        self.clips.last().map_or(page, |c| c.1)
    }

    /// Whether paint of this opacity, as the SVG writes it, shows.
    fn shows(&mut self, alpha: f64) -> bool {
        // Written only when below 1.
        !(alpha < 1.0 && self.written.number(alpha.max(0.0), 3) < 0.02)
    }
}

impl Backend for Lines {
    fn fill(&mut self, st: &State, path: &Path, _rule: FillRule, paint: &Paint) -> Result<()> {
        if self.segments.full() || !inked(paint) || !self.shows(paint.alpha) {
            return Ok(());
        }
        let clip = self.clip(st);
        let segments = &mut self.segments;
        self.written
            .subpaths(path, 3, &mut self.sub, |p| segments.fill(p, clip));
        Ok(())
    }

    fn stroke(
        &mut self,
        st: &State,
        path: &Path,
        m: &Matrix,
        style: &StrokeStyle,
        paint: &Paint,
    ) -> Result<()> {
        if self.segments.full() || !inked(paint) || !self.shows(paint.alpha) {
            return Ok(());
        }
        let decimals = decimals_for(m);
        let w = style.width.abs();
        let width = if w > 0.0 && w.is_finite() {
            self.written.number(w, decimals.saturating_add(1))
        } else {
            1.0
        };
        let written = self.written.matrix(m);
        let wide = width
            * (written[0] * written[3] - written[1] * written[2])
                .abs()
                .sqrt();
        // A very thick stroke is a shape, not a rule.
        if wide > 8.0 {
            return Ok(());
        }
        let clip = self.clip(st);
        let segments = &mut self.segments;
        self.written.subpaths(path, decimals, &mut self.sub, |p| {
            segments.stroke(p, &written, clip);
        });
        Ok(())
    }

    fn glyph(&mut self, _: &State, _: &Rc<Path>, _: &Matrix, _: &Paint) -> Result<usize> {
        Ok(0)
    }

    fn image(
        &mut self,
        _: &State,
        _: &Raster,
        _: &Matrix,
        _: f64,
        _: Option<&Paint>,
    ) -> Result<()> {
        Ok(())
    }

    fn begin_group(&mut self, _: &State, _: bool) {
        let f = &self.segments.found;
        self.groups
            .push([f.h.len(), f.v.len(), f.edges_h.len(), f.edges_v.len()]);
    }

    fn end_group(&mut self, _: &State, _: Blend, alpha: f64, _: Option<&Rc<Mask>>) -> Result<()> {
        // A group's opacity is known only now: drop what a hidden one drew.
        let Some([h, v, edges_h, edges_v]) = self.groups.pop() else {
            return Ok(());
        };
        if !self.shows(alpha) {
            let f = &mut self.segments.found;
            f.h.truncate(h);
            f.v.truncate(v);
            f.edges_h.truncate(edges_h);
            f.edges_v.truncate(edges_v);
        }
        Ok(())
    }
}

impl Document {
    /// The ruled lines of page `index` (0-based), without annotations, in
    /// displayed-page points.
    pub(crate) fn ruled_lines(&self, index: usize) -> Result<Ruled> {
        let _op = self.operation();
        let opts = VectorOptions {
            annotations: false,
            raster_dpi: 1.0,
            ..VectorOptions::default()
        };
        let (page, to_disp, (w, h)) = super::vector_page(self, index, &opts)?;
        let mut written = Written::default();
        let lines = Lines {
            segments: Segments {
                width: written.number(w, 3),
                height: written.number(h, 3),
                found: Ruled::default(),
            },
            groups: Vec::new(),
            clips: Vec::new(),
            written,
            sub: Sub::default(),
        };
        let mut dev = VectorDevice::new(
            lines,
            to_disp,
            (w, h),
            false,
            opts.raster_dpi,
            opts.max_bytes,
            1,
        );
        let mut fonts = super::interp::FontCache::default();
        let run = super::interp::run_page(
            self,
            &page,
            &mut dev,
            &opts.fonts,
            &mut fonts,
            opts.annotations,
            &opts.codecs,
            &opts.layers,
            true,
        )
        .and_then(|_| dev.err.take().map_or(Ok(()), Err));
        match run {
            Ok(()) => Ok(dev.b.segments.found),
            // As the JavaScript: a drawing over the size limit has no lines.
            Err(e)
                if e.kind == ErrorKind::InvalidArgument && e.message().contains("byte limit") =>
            {
                Ok(Ruled::default())
            }
            Err(e) => Err(e),
        }
    }
}
