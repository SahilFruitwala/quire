//! Vector output devices (D152): SVG (#144) and PDF (#139). Both take the
//! interpreter's device calls and write them as drawing commands rather
//! than pixels, so they share what is here: the clip stack with its
//! bounds, the matrices from page space to the output, the parts that
//! must still be rasterised (shadings, tiling-pattern tiles, soft masks),
//! and the re-encoding of decoded images.
//!
//! Each format is a [`Backend`] that receives paths in its output space:
//! displayed-page points, y down for SVG and y up for PDF.

use std::rc::Rc;

use super::draw::{DrawDevice, STROKE_POINT_BYTES};
use super::path::{Seg, max_scale};
use super::stroke::stroke;
use super::{
    Blend, Device, FillRule, FontSet, GroupSpace, Mask, Paint, Path, Raster, Shading, StrokeStyle,
};
use crate::content::{Matrix, concat, transform};
use crate::error::{Error, ErrorKind, Result};

/// Tiling-pattern cells written one by one as vectors; a pattern needing
/// more is drawn into a tile at the raster resolution.
const MAX_REPLAYED_CELLS: f64 = 4096.0;

/// Default for [`VectorOptions::raster_dpi`].
pub const DEFAULT_RASTER_DPI: f64 = 150.0;

/// Options for [`crate::Document::render_page_svg`] and
/// [`crate::Document::pages_to_pdf`].
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct VectorOptions {
    /// Draw annotations' appearances; on by default.
    pub annotations: bool,
    /// Substitutes for fonts that aren't embedded, as for rendering.
    pub fonts: FontSet,
    /// Optional image decoders, as for rendering.
    pub codecs: crate::codecs::Codecs,
    /// Resolution, in dots per inch, of what can't be written as vectors:
    /// shadings, tiling patterns drawn as tiles, and soft masks. Images
    /// are written at their own resolution.
    pub raster_dpi: f64,
    /// Most bytes the output and its working buffers may use.
    pub max_bytes: usize,
    /// Layers shown or hidden for this output only, as
    /// [`super::RenderOptions::layers`].
    pub layers: Vec<(crate::object::ObjId, bool)>,
    /// Also write the page's text as invisible `<text>` over the drawing,
    /// so it can be selected, copied, searched and read by screen readers;
    /// off by default. The drawing doesn't change. SVG only:
    /// [`crate::Document::pages_to_pdf`] ignores it.
    pub selectable_text: bool,
}

impl Default for VectorOptions {
    fn default() -> Self {
        VectorOptions {
            annotations: true,
            fonts: FontSet::default(),
            codecs: crate::codecs::Codecs::default(),
            raster_dpi: DEFAULT_RASTER_DPI,
            max_bytes: super::DEFAULT_MAX_RENDER_BYTES,
            layers: Vec::new(),
            selectable_text: false,
        }
    }
}

pub(crate) fn too_big(max: usize) -> Error {
    Error::new(
        ErrorKind::InvalidArgument,
        format!("the output needs more than the {max}-byte limit"),
    )
}

/// One clip on the stack: its path in output space, and the bounds of
/// everything it and the clips below it leave, in displayed points.
#[derive(Debug)]
pub(crate) struct Clip {
    /// Unique within one output, so a backend can tell clips apart.
    pub id: u64,
    pub path: Path,
    pub rule: FillRule,
    bounds: [f64; 4],
}

/// What a backend needs besides the call itself.
pub(crate) struct State<'a> {
    /// Clips in force, outermost first.
    pub clips: &'a [Clip],
    /// The soft mask in force.
    pub soft: Option<&'a Rc<Mask>>,
    /// Mask pixels → output space.
    pub mask_matrix: Matrix,
    /// The displayed page's size in points.
    pub size: (f64, f64),
}

/// An output format.
pub(crate) trait Backend {
    /// Fill `path`, in output space.
    fn fill(&mut self, st: &State, path: &Path, rule: FillRule, paint: &Paint) -> Result<()>;
    /// Stroke `path`, which `m` maps to output space with its line style.
    fn stroke(
        &mut self,
        st: &State,
        path: &Path,
        m: &Matrix,
        style: &StrokeStyle,
        paint: &Paint,
    ) -> Result<()>;
    /// Fill a glyph outline, which `m` maps to output space. The outline
    /// is the font's shared copy, so a backend may write it once. Returns
    /// the outline segments written out now (`Limits::max_work`).
    fn glyph(&mut self, st: &State, outline: &Rc<Path>, m: &Matrix, paint: &Paint)
    -> Result<usize>;
    /// Draw a raster whose pixels (x right, y down, one unit each) `m`
    /// maps to output space; a stencil is painted with `stencil`.
    fn image(
        &mut self,
        st: &State,
        img: &Raster,
        m: &Matrix,
        alpha: f64,
        stencil: Option<&Paint>,
    ) -> Result<()>;
    /// Start a transparency group.
    fn begin_group(&mut self, st: &State, isolated: bool);
    /// The group just begun is a knockout group (`/K true`, D196): a
    /// backend that can say so writes it out, so the objects in it, drawn
    /// as they are, knock each other out where the page is read again.
    fn knockout_group(&mut self) {}
    /// Finish the innermost group and draw it.
    fn end_group(
        &mut self,
        st: &State,
        blend: Blend,
        alpha: f64,
        mask: Option<&Rc<Mask>>,
    ) -> Result<()>;
}

/// A [`Device`] that hands drawing to a [`Backend`].
pub(crate) struct VectorDevice<B> {
    pub b: B,
    /// Page default user space → output space.
    to_out: Matrix,
    /// Page default user space → displayed points, y down.
    to_disp: Matrix,
    /// Displayed points, y down → output space.
    flip: Matrix,
    size: (f64, f64),
    /// Raster pixels per point.
    res: f64,
    clips: Vec<Clip>,
    next_id: u64,
    soft: Option<Rc<Mask>>,
    max_bytes: usize,
    /// Work done since the last [`Device::take_work`] (`Limits::max_work`).
    work: u64,
    /// The first error from a call that can't return one.
    pub err: Option<Error>,
}

impl<B: Backend> VectorDevice<B> {
    /// `to_disp` and `size` from the page's display frame; `y_up` turns
    /// the output upside down, as PDF's y axis is. Clip ids start from
    /// `next_id`, so they stay unique over several pages.
    pub fn new(
        b: B,
        to_disp: Matrix,
        size: (f64, f64),
        y_up: bool,
        dpi: f64,
        max_bytes: usize,
        next_id: u64,
    ) -> VectorDevice<B> {
        let flip = if y_up {
            [1.0, 0.0, 0.0, -1.0, 0.0, size.1]
        } else {
            crate::content::IDENTITY
        };
        VectorDevice {
            b,
            to_out: concat(&to_disp, &flip),
            to_disp,
            flip,
            size,
            res: dpi / 72.0,
            clips: Vec::new(),
            next_id,
            soft: None,
            max_bytes,
            work: 0,
            err: None,
        }
    }

    /// The next free clip id.
    pub fn next_id(&self) -> u64 {
        self.next_id
    }

    /// The backend, and the state it draws in.
    fn split(&mut self) -> (&mut B, State<'_>) {
        let s = 1.0 / self.res;
        let st = State {
            clips: &self.clips,
            soft: self.soft.as_ref(),
            mask_matrix: concat(&[s, 0.0, 0.0, s, 0.0, 0.0], &self.flip),
            size: self.size,
        };
        (&mut self.b, st)
    }

    /// What the clips leave of the page, in displayed points.
    fn bounds(&self) -> [f64; 4] {
        let (w, h) = self.size;
        self.clips.last().map_or([0.0, 0.0, w, h], |c| c.bounds)
    }

    fn hidden(&self) -> bool {
        let [x0, y0, x1, y1] = self.bounds();
        !(x1 > x0 && y1 > y0)
    }

    /// Count a path of `segs` segments written out.
    fn add_path(&mut self, segs: usize) {
        let w = (segs as u64).saturating_mul(100).saturating_add(200);
        self.work = self.work.saturating_add(w);
    }

    fn push_clip(&mut self, path: Path, rule: FillRule, b: [f64; 4]) {
        let [x0, y0, x1, y1] = self.bounds();
        let bounds = [x0.max(b[0]), y0.max(b[1]), x1.min(b[2]), y1.min(b[3])];
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        self.clips.push(Clip {
            id,
            path,
            rule,
            bounds,
        });
    }

    /// Draw what `f` paints onto a transparent raster over the area the
    /// clips leave, at the raster resolution, as an image.
    fn rasterise(&mut self, f: impl FnOnce(&mut DrawDevice) -> Result<()>) -> Result<()> {
        let [x0, y0, x1, y1] = self.bounds();
        let r = self.res;
        let (px0, py0) = ((x0 * r).floor(), (y0 * r).floor());
        let (px1, py1) = ((x1 * r).ceil(), (y1 * r).ceil());
        let (w, h) = (px1 - px0, py1 - py0);
        if !(w >= 1.0 && h >= 1.0 && w <= 65_535.0 && h <= 65_535.0) {
            return Ok(());
        }
        let base = concat(&self.to_disp, &[r, 0.0, 0.0, r, -px0, -py0]);
        let mut dev = DrawDevice::new(w as u32, h as u32, base, [0.0; 4], self.max_bytes)?;
        let r2 = f(&mut dev);
        self.work = self.work.saturating_add(dev.take_work());
        r2?;
        let data = std::mem::take(&mut dev.data);
        if data.as_chunks::<4>().0.iter().all(|p| p[3] == 0) {
            return Ok(());
        }
        let raster = Raster {
            w: w as usize,
            h: h as usize,
            data,
            stencil: false,
            smooth: true,
            extent: (w, h),
        };
        let m = concat(&[1.0 / r, 0.0, 0.0, 1.0 / r, px0 / r, py0 / r], &self.flip);
        let (b, st) = self.split();
        b.image(&st, &raster, &m, 1.0, None)
    }

    /// Raster pixels → output space for an image drawn over the unit
    /// square `ctm` maps (§8.9.4).
    fn image_matrix_of(&self, img: &Raster, ctm: &Matrix) -> Matrix {
        let (ex, ey) = img.extent;
        let (ex, ey) = (
            if ex > 0.0 { ex } else { img.w.max(1) as f64 },
            if ey > 0.0 { ey } else { img.h.max(1) as f64 },
        );
        let unit = [1.0 / ex, 0.0, 0.0, -1.0 / ey, 0.0, 1.0];
        concat(&concat(&unit, ctm), &self.to_out)
    }
}

/// Bounds of `path`'s points through `m`, `[x0 y0 x1 y1]`.
fn path_bounds(path: &Path, m: &Matrix) -> [f64; 4] {
    let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    let mut add = |p: (f64, f64)| {
        let (x, y) = transform(m, p.0, p.1);
        if x.is_finite() && y.is_finite() {
            b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
        }
    };
    for s in &path.segs {
        match *s {
            Seg::Move(p) | Seg::Line(p) => add(p),
            Seg::Cubic(a, c, d) => {
                add(a);
                add(c);
                add(d);
            }
            Seg::Close => {}
        }
    }
    b
}

impl<B: Backend> Device for VectorDevice<B> {
    fn take_work(&mut self) -> u64 {
        std::mem::take(&mut self.work)
    }

    fn fill_path(
        &mut self,
        path: &Path,
        rule: FillRule,
        ctm: &Matrix,
        paint: &Paint,
    ) -> Result<()> {
        if path.is_empty() || self.hidden() {
            return Ok(());
        }
        self.add_path(path.segs.len());
        let out = path.transform(&concat(ctm, &self.to_out));
        let (b, st) = self.split();
        b.fill(&st, &out, rule, paint)
    }

    fn stroke_path(
        &mut self,
        path: &Path,
        style: &StrokeStyle,
        ctm: &Matrix,
        paint: &Paint,
    ) -> Result<()> {
        if path.is_empty() || self.hidden() {
            return Ok(());
        }
        self.add_path(path.segs.len().saturating_add(style.dash.len()));
        let m = concat(ctm, &self.to_out);
        let (b, st) = self.split();
        b.stroke(&st, path, &m, style, paint)
    }

    fn fill_glyph(
        &mut self,
        outline: &Rc<Path>,
        gm: &Matrix,
        ctm: &Matrix,
        paint: &Paint,
    ) -> Result<()> {
        if outline.is_empty() || self.hidden() {
            return Ok(());
        }
        let m = concat(&concat(gm, ctm), &self.to_out);
        let (b, st) = self.split();
        let written = b.glyph(&st, outline, &m, paint)?;
        // Formatting an outline costs far more than using it again.
        let w = (written as u64).saturating_mul(1_000).saturating_add(200);
        self.work = self.work.saturating_add(w);
        Ok(())
    }

    fn clip_path(&mut self, path: &Path, rule: FillRule, ctm: &Matrix) -> Result<()> {
        let b = path_bounds(path, &concat(ctm, &self.to_disp));
        let out = path.transform(&concat(ctm, &self.to_out));
        self.add_path(path.segs.len());
        self.push_clip(out, rule, b);
        Ok(())
    }

    fn pop_clip(&mut self) {
        self.clips.pop();
    }

    fn clip_stroke(&mut self, path: &Path, style: &StrokeStyle, ctm: &Matrix) -> Result<()> {
        // The stroke's outline, flattened in user space finely enough for
        // a tenth of a point on the page.
        let s = max_scale(&concat(ctm, &self.to_disp));
        let tol = if s > 0.0 && s.is_finite() {
            0.1 / s
        } else {
            0.1
        };
        let max = self.max_bytes / STROKE_POINT_BYTES;
        let polys = path.flatten_within(tol, max);
        let Some(polys) = polys.and_then(|p| stroke(&p, style, tol, max)) else {
            return Err(Error::new(
                ErrorKind::InvalidArgument,
                format!(
                    "a stroke needs more than the {}-byte render limit",
                    self.max_bytes
                ),
            ));
        };
        let mut outline = Path::default();
        for poly in &polys {
            let mut pts = poly.iter();
            if let Some(p) = pts.next() {
                outline.move_to(*p);
                for q in pts {
                    outline.line_to(*q);
                }
                outline.close();
            }
        }
        self.add_path(outline.segs.len());
        let b = path_bounds(&outline, &concat(ctm, &self.to_disp));
        let out = outline.transform(&concat(ctm, &self.to_out));
        self.push_clip(out, FillRule::NonZero, b);
        Ok(())
    }

    fn fill_shading(&mut self, shading: &Shading, ctm: &Matrix, alpha: f64) -> Result<()> {
        if self.hidden() {
            return Ok(());
        }
        self.rasterise(|d| d.fill_shading(shading, ctm, alpha))
    }

    fn fill_tiles(&mut self, tile: &Raster, cell: &Matrix, alpha: f64) -> Result<()> {
        if self.hidden() {
            return Ok(());
        }
        self.rasterise(|d| d.fill_tiles(tile, cell, alpha))
    }

    fn device_area(&self) -> Option<[f64; 4]> {
        let [x0, y0, x1, y1] = self.bounds();
        let r = self.res;
        Some([x0 * r, y0 * r, x1.max(x0) * r, y1.max(y0) * r])
    }

    fn fill_image(&mut self, image: &Raster, ctm: &Matrix, alpha: f64) -> Result<()> {
        if self.hidden() || image.w == 0 || image.h == 0 {
            return Ok(());
        }
        // Its samples are hashed, and written the first time.
        let w = (image.data.len() as u64)
            .saturating_mul(2)
            .saturating_add(500);
        self.work = self.work.saturating_add(w);
        let m = self.image_matrix_of(image, ctm);
        let (b, st) = self.split();
        b.image(&st, image, &m, alpha, None)
    }

    fn fill_image_mask(&mut self, mask: &Raster, ctm: &Matrix, paint: &Paint) -> Result<()> {
        if self.hidden() || mask.w == 0 || mask.h == 0 {
            return Ok(());
        }
        let w = (mask.data.len() as u64)
            .saturating_mul(2)
            .saturating_add(500);
        self.work = self.work.saturating_add(w);
        let m = self.image_matrix_of(mask, ctm);
        let (b, st) = self.split();
        b.image(&st, mask, &m, paint.alpha, Some(paint))
    }

    fn pixel_matrix(&self) -> Option<Matrix> {
        let r = self.res;
        Some(concat(&self.to_disp, &[r, 0.0, 0.0, r, 0.0, 0.0]))
    }

    fn image_matrix(&self) -> Option<Matrix> {
        None
    }

    fn replayed_cells(&self) -> Option<f64> {
        Some(MAX_REPLAYED_CELLS)
    }

    fn spare_bytes(&self) -> usize {
        self.max_bytes
    }

    fn canvas_size(&self) -> Option<(u32, u32)> {
        let side = |v: f64| (v * self.res).ceil().clamp(1.0, 65_535.0) as u32;
        Some((side(self.size.0), side(self.size.1)))
    }

    fn begin_group(&mut self, isolated: bool, _space: Option<&GroupSpace>) -> bool {
        let (b, st) = self.split();
        b.begin_group(&st, isolated);
        true
    }

    fn knockout_group(&mut self) {
        self.b.knockout_group();
    }

    fn end_group(&mut self, blend: Blend, alpha: f64, mask: Option<&Rc<Mask>>) {
        let (b, st) = self.split();
        if let Err(e) = b.end_group(&st, blend, alpha, mask)
            && self.err.is_none()
        {
            self.err = Some(e);
        }
    }

    fn set_soft_mask(&mut self, mask: Option<Rc<Mask>>) {
        self.soft = mask;
    }
}

/// Write `v` rounded to `decimals` places, without trailing zeros.
pub(crate) fn num(out: &mut String, v: f64, decimals: u32) {
    use std::fmt::Write;
    let v = if v.is_finite() { v } else { 0.0 };
    let d = decimals.min(12) as usize;
    let start = out.len();
    let _ = write!(out, "{v:.d$}");
    if out.get(start..).is_some_and(|t| t.contains('.')) {
        while out.ends_with('0') {
            out.pop();
        }
        if out.ends_with('.') {
            out.pop();
        }
    }
    if out.get(start..) == Some("-0") {
        out.truncate(start);
        out.push('0');
    }
}

/// Decimal places for coordinates that `m` maps to output space, so
/// they keep about a thousandth of a point there.
pub(crate) fn decimals_for(m: &Matrix) -> u32 {
    let s = max_scale(m);
    if !(s > 0.0 && s.is_finite()) {
        return 3;
    }
    (3.0 + s.log10()).ceil().clamp(0.0, 10.0) as u32
}

/// Write a matrix's six numbers separated by `sep`: the linear part to
/// six significant digits, the translation to a thousandth.
pub(crate) fn matrix(out: &mut String, m: &Matrix, sep: char) {
    for (i, v) in m.iter().enumerate() {
        if i > 0 {
            out.push(sep);
        }
        let d = if i < 4 && *v != 0.0 && v.is_finite() {
            (5.0 - v.abs().log10().floor()).clamp(0.0, 12.0) as u32
        } else {
            3
        };
        num(out, *v, d);
    }
}

/// Decimal places for a glyph outline, about a thousandth of its size.
pub(crate) fn glyph_decimals(p: &Path) -> u32 {
    let mut big = 0.0f64;
    for s in &p.segs {
        if let Seg::Move(q) | Seg::Line(q) | Seg::Cubic(_, _, q) = *s {
            big = big.max(q.0.abs()).max(q.1.abs());
        }
    }
    if !(big > 0.0 && big.is_finite()) {
        return 3;
    }
    (3.0 - big.log10()).ceil().clamp(0.0, 8.0) as u32
}

/// A raster's colour re-encoded for writing: straight (not premultiplied)
/// 8-bit samples, gray when every pixel is, and alpha only when some pixel
/// isn't opaque.
pub(crate) struct Samples {
    /// 1 (gray) or 3 (RGB).
    pub channels: u8,
    pub colour: Vec<u8>,
    pub alpha: Option<Vec<u8>>,
}

#[allow(clippy::arithmetic_side_effects)] // byte products in u32
pub(crate) fn samples(r: &Raster) -> Samples {
    let px = r.data.as_chunks::<4>().0;
    let opaque = px.iter().all(|p| p[3] == 255);
    let gray = px.iter().all(|p| p[0] == p[1] && p[1] == p[2]);
    let channels = if gray { 1 } else { 3 };
    let mut colour = Vec::with_capacity(px.len().saturating_mul(channels));
    let mut alpha = (!opaque).then(|| Vec::with_capacity(px.len()));
    for p in px {
        let a = u32::from(p[3]);
        let un = |v: u8| {
            if a == 0 {
                0
            } else if a == 255 {
                v
            } else {
                ((u32::from(v) * 255 + a / 2) / a).min(255) as u8
            }
        };
        if gray {
            colour.push(un(p[0]));
        } else {
            colour.extend_from_slice(&[un(p[0]), un(p[1]), un(p[2])]);
        }
        if let Some(al) = alpha.as_mut() {
            al.push(p[3]);
        }
    }
    Samples {
        channels: channels as u8,
        colour,
        alpha,
    }
}

/// A key identifying a raster's content, for writing each image once.
pub(crate) fn raster_key(r: &Raster) -> ([u8; 16], usize, usize, bool) {
    (crate::idhash::digest(&r.data), r.w, r.h, r.stencil)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers() {
        let f = |v: f64, d: u32| {
            let mut s = String::new();
            num(&mut s, v, d);
            s
        };
        assert_eq!(f(1.0, 3), "1");
        assert_eq!(f(1.25, 3), "1.25");
        assert_eq!(f(-0.0001, 3), "0");
        assert_eq!(f(2.0004, 3), "2");
        assert_eq!(f(12.5, 0), "12");
        assert_eq!(f(f64::NAN, 3), "0");
        let mut s = String::new();
        matrix(&mut s, &[0.012, 0.0, 0.0, 1.0, 10.12345, -3.0], ' ');
        assert_eq!(s, "0.012 0 0 1 10.123 -3");
        assert_eq!(decimals_for(&[0.01, 0.0, 0.0, 0.01, 0.0, 0.0]), 1);
        assert_eq!(decimals_for(&crate::content::IDENTITY), 3);
    }
}
