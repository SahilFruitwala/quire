//! The raster device (D62): paths into a premultiplied RGBA canvas, with
//! clips.
//!
//! An axis-aligned rectangle clip (the common `x y w h re W n`) is kept as
//! its fractional edges, on top of whatever mask it narrows, so it costs
//! no allocation; only other shapes rasterise a mask, which later clips
//! share rather than copy.

use std::rc::Rc;

use super::path::{P, Path, max_scale, mean_scale};
use super::raster::{FillRule, IRect, bounds, fill};
use super::stroke::{StrokeStyle, stroke};
use super::{Device, Paint, Raster};
use crate::content::{Matrix, concat};
use crate::error::{Error, ErrorKind, Result};

/// Flattening tolerance in device pixels.
const TOL: f64 = 0.2;

/// A rasterised clip: coverage over `rect`, 0 outside it.
#[derive(Debug, Clone)]
struct Mask {
    rect: IRect,
    data: Vec<u8>,
}

/// The current clip.
#[derive(Debug, Clone)]
enum Clip {
    /// An axis-aligned rectangle `[x0 y0 x1 y1]` in device pixels
    /// (fractional edges anti-aliased), within `base` when it narrows a
    /// mask.
    Rect {
        r: [f64; 4],
        pix: IRect,
        base: Option<Rc<Mask>>,
    },
    Mask(Rc<Mask>),
}

/// How much of `[i, i + 1)` lies in `[a, b)`.
fn span(i: i32, a: f64, b: f64) -> f64 {
    let x = f64::from(i);
    ((x + 1.0).min(b) - x.max(a)).clamp(0.0, 1.0)
}

impl Clip {
    fn rect(&self) -> IRect {
        match self {
            Clip::Rect { pix, .. } => *pix,
            Clip::Mask(m) => m.rect,
        }
    }

    /// Coverage at pixel `(x, y)`, 0–1.
    fn at(&self, x: i32, y: i32) -> f32 {
        match self {
            Clip::Rect { r, base, .. } => {
                let c = (span(x, r[0], r[2]) * span(y, r[1], r[3])) as f32;
                match base {
                    Some(m) if c > 0.0 => c * f32::from(m.at(x, y)) / 255.0,
                    _ => c,
                }
            }
            Clip::Mask(m) => f32::from(m.at(x, y)) / 255.0,
        }
    }
}

/// The rectangle `polys` outline, when it is one axis-aligned rectangle.
fn as_rect(polys: &[Vec<P>]) -> Option<[f64; 4]> {
    let [poly] = polys else { return None };
    let mut pts: Vec<P> = poly.clone();
    if pts.len() == 5 && pts.first() == pts.last() {
        pts.pop();
    }
    let [a, b, c, d] = pts.as_slice() else {
        return None;
    };
    let eq = |u: f64, v: f64| (u - v).abs() < 1e-9;
    let aligned = (eq(a.0, b.0) && eq(b.1, c.1) && eq(c.0, d.0) && eq(d.1, a.1))
        || (eq(a.1, b.1) && eq(b.0, c.0) && eq(c.1, d.1) && eq(d.0, a.0));
    if !aligned
        || ![a, b, c, d]
            .iter()
            .all(|p| p.0.is_finite() && p.1.is_finite())
    {
        return None;
    }
    Some([a.0.min(c.0), a.1.min(c.1), a.0.max(c.0), a.1.max(c.1)])
}

impl Mask {
    fn at(&self, x: i32, y: i32) -> u8 {
        if x < self.rect.x0 || x >= self.rect.x1 || y < self.rect.y0 || y >= self.rect.y1 {
            return 0;
        }
        let (dx, dy) = (
            usize::try_from(i64::from(x).saturating_sub(i64::from(self.rect.x0))).unwrap_or(0),
            usize::try_from(i64::from(y).saturating_sub(i64::from(self.rect.y0))).unwrap_or(0),
        );
        self.data
            .get(dy.saturating_mul(self.rect.width()).saturating_add(dx))
            .copied()
            .unwrap_or(0)
    }
}

/// Renders into a canvas of `width × height` premultiplied RGBA pixels.
pub struct DrawDevice {
    pub width: u32,
    pub height: u32,
    /// Premultiplied RGBA, row-major, no padding.
    pub data: Vec<u8>,
    /// Page default user space → pixels (y down).
    base: Matrix,
    /// Effective clips, innermost last; `None` is unclipped.
    clips: Vec<Option<Clip>>,
    /// Bytes held by clip masks.
    mask_bytes: usize,
    max_bytes: usize,
}

fn too_big(what: &str, max: usize) -> Error {
    Error::new(
        ErrorKind::InvalidArgument,
        format!("{what} needs more than the {max}-byte render limit"),
    )
}

impl DrawDevice {
    /// A canvas filled with `background` (straight RGBA, 0–1).
    pub fn new(
        width: u32,
        height: u32,
        base: Matrix,
        background: [f64; 4],
        max_bytes: usize,
    ) -> Result<DrawDevice> {
        let px = (width as usize).saturating_mul(height as usize);
        let bytes = px.saturating_mul(4);
        if bytes > max_bytes || px == usize::MAX {
            return Err(too_big("the page image", max_bytes));
        }
        let a = background[3].clamp(0.0, 1.0);
        let pre = |v: f64| (v.clamp(0.0, 1.0) * a * 255.0 + 0.5) as u8;
        let px4 = [
            pre(background[0]),
            pre(background[1]),
            pre(background[2]),
            (a * 255.0 + 0.5) as u8,
        ];
        let mut data = Vec::new();
        data.try_reserve_exact(bytes)
            .map_err(|_| too_big("the page image", max_bytes))?;
        if px4.iter().all(|b| *b == px4[0]) {
            // White or clear: one memset.
            data.resize(bytes, px4[0]);
        } else {
            data.extend_from_slice(&px4.repeat(px));
        }
        Ok(DrawDevice {
            width,
            height,
            data,
            base,
            clips: Vec::new(),
            mask_bytes: 0,
            max_bytes: max_bytes.saturating_sub(bytes),
        })
    }

    fn full(&self) -> IRect {
        IRect::new(
            0,
            0,
            i32::try_from(self.width).unwrap_or(i32::MAX),
            i32::try_from(self.height).unwrap_or(i32::MAX),
        )
    }

    fn clip(&self) -> Option<&Clip> {
        self.clips.last().and_then(Option::as_ref)
    }

    /// The area drawing can reach.
    fn area(&self) -> IRect {
        match self.clip() {
            Some(c) => c.rect(),
            None => self.full(),
        }
    }

    /// Paint coverage polygons (device space) with `colour` at `alpha`.
    fn paint(&mut self, polys: &[Vec<P>], rule: FillRule, colour: [f64; 3], alpha: f64) {
        let alpha = if alpha.is_finite() {
            alpha.clamp(0.0, 1.0)
        } else {
            1.0
        };
        if alpha <= 0.0 {
            return;
        }
        let area = self.area();
        if area.is_empty() {
            return;
        }
        let w = self.width as usize;
        let src = colour.map(|c| c as f32);
        // An opaque, fully covered pixel is just the colour.
        let solid = [
            (src[0] * 255.0 + 0.5) as u8,
            (src[1] * 255.0 + 0.5) as u8,
            (src[2] * 255.0 + 0.5) as u8,
            255,
        ];
        let alpha = alpha as f32;
        // Borrow the clip and the canvas separately: cloning a page-sized
        // mask per fill would cost more than the fill.
        let clip = self.clips.last().and_then(Option::as_ref);
        let data = &mut self.data;
        fill(polys, rule, area, &mut |y, x0, cov| {
            let Ok(yu) = usize::try_from(y) else { return };
            for (i, c) in cov.iter().enumerate() {
                if *c == 0 {
                    continue;
                }
                let x = x0.saturating_add(i32::try_from(i).unwrap_or(i32::MAX));
                let mut a = f32::from(*c) / 255.0 * alpha;
                if let Some(m) = &clip {
                    a *= m.at(x, y);
                    if a <= 0.0 {
                        continue;
                    }
                }
                let Ok(xu) = usize::try_from(x) else { continue };
                let at = yu.saturating_mul(w).saturating_add(xu).saturating_mul(4);
                let Some(px) = data.get_mut(at..at.saturating_add(4)) else {
                    continue;
                };
                if a >= 1.0 {
                    px.copy_from_slice(&solid);
                    continue;
                }
                let inv = 1.0 - a;
                for (d, s) in px
                    .iter_mut()
                    .zip(src.iter().chain(std::iter::once(&1.0f32)))
                {
                    let v = s * a * 255.0 + f32::from(*d) * inv;
                    *d = (v + 0.5).clamp(0.0, 255.0) as u8;
                }
            }
        });
    }

    /// Draw `img` over the unit square `ctm` maps (#117). A stencil mask
    /// paints `colour` through its coverage. Axis-aligned images are
    /// snapped to whole pixels, so abutting strips leave no seams; other
    /// edges are anti-aliased by area. Each pixel samples the image at its
    /// centre: bilinearly when the image is reduced or only slightly
    /// enlarged (or asks for `/Interpolate`), else the nearest sample, so
    /// enlarged pixels stay sharp.
    fn draw_raster(&mut self, img: &Raster, ctm: &Matrix, colour: [f64; 3], alpha: f64) {
        let alpha = if alpha.is_finite() {
            alpha.clamp(0.0, 1.0) as f32
        } else {
            1.0
        };
        if alpha <= 0.0 || img.w == 0 || img.h == 0 {
            return;
        }
        let m = gridfit(concat(ctm, &self.base));
        let det = m[0] * m[3] - m[1] * m[2];
        if !(det.is_finite() && det.abs() > 1e-12) {
            return;
        }
        let corners = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)]
            .map(|(u, v)| crate::content::transform(&m, u, v));
        let polys = vec![corners.to_vec()];
        let area = self.area();
        if area.is_empty() {
            return;
        }
        // Device → image pixels: (u, v) in the unit square, then x = u·w,
        // y = (1 − v)·h with row 0 at the top (v = 1).
        let inv = [
            m[3] / det,
            -m[1] / det,
            -m[2] / det,
            m[0] / det,
            (m[2] * m[5] - m[3] * m[4]) / det,
            (m[1] * m[4] - m[0] * m[5]) / det,
        ];
        let (wf, hf) = (img.w as f64, img.h as f64);
        // Image x and y per device pixel step, and at the origin.
        let (ax, bx, cx) = (inv[0] * wf, inv[2] * wf, inv[4] * wf);
        let (ay, by, cy) = (-inv[1] * hf, -inv[3] * hf, (1.0 - inv[5]) * hf);
        // Device pixels per image pixel along each image axis.
        let sx = m[0].hypot(m[1]) / wf;
        let sy = m[2].hypot(m[3]) / hf;
        let smooth = img.smooth || sx <= 4.0 / 3.0 || sy <= 4.0 / 3.0;
        let src = colour.map(|c| c as f32);
        let (iw, ih) = (img.w, img.h);
        let chans = if img.stencil { 1 } else { 4 };
        let data = &img.data;
        // Premultiplied RGBA of image pixel (x, y), clamped to the edges.
        let texel = |x: isize, y: isize| -> [f32; 4] {
            let x = x.clamp(0, iw.saturating_sub(1).try_into().unwrap_or(0)) as usize;
            let y = y.clamp(0, ih.saturating_sub(1).try_into().unwrap_or(0)) as usize;
            let at = y.saturating_mul(iw).saturating_add(x).saturating_mul(chans);
            if chans == 1 {
                let a = f32::from(data.get(at).copied().unwrap_or(0)) / 255.0;
                [src[0] * a, src[1] * a, src[2] * a, a]
            } else {
                let p = |k: usize| {
                    f32::from(data.get(at.saturating_add(k)).copied().unwrap_or(0)) / 255.0
                };
                [p(0), p(1), p(2), p(3)]
            }
        };
        let sample = |x: f64, y: f64| -> [f32; 4] {
            if smooth {
                let (x, y) = (x - 0.5, y - 0.5);
                let (x0, y0) = (x.floor(), y.floor());
                let (tx, ty) = ((x - x0) as f32, (y - y0) as f32);
                let (xi, yi) = (x0.clamp(-1e9, 1e9) as isize, y0.clamp(-1e9, 1e9) as isize);
                let (a, b) = (texel(xi, yi), texel(xi.saturating_add(1), yi));
                let (c, d) = (
                    texel(xi, yi.saturating_add(1)),
                    texel(xi.saturating_add(1), yi.saturating_add(1)),
                );
                let mut o = [0.0f32; 4];
                for (k, o) in o.iter_mut().enumerate() {
                    let at = |p: &[f32; 4]| p.get(k).copied().unwrap_or(0.0);
                    let top = at(&a) + (at(&b) - at(&a)) * tx;
                    let bot = at(&c) + (at(&d) - at(&c)) * tx;
                    *o = top + (bot - top) * ty;
                }
                o
            } else {
                texel(
                    x.floor().clamp(-1e9, 1e9) as isize,
                    y.floor().clamp(-1e9, 1e9) as isize,
                )
            }
        };
        let w = self.width as usize;
        let clip = self.clips.last().and_then(Option::as_ref);
        let canvas = &mut self.data;
        fill(&polys, FillRule::NonZero, area, &mut |y, x0, cov| {
            let Ok(yu) = usize::try_from(y) else { return };
            let py = f64::from(y) + 0.5;
            for (i, c) in cov.iter().enumerate() {
                if *c == 0 {
                    continue;
                }
                let x = x0.saturating_add(i32::try_from(i).unwrap_or(i32::MAX));
                let mut a = f32::from(*c) / 255.0 * alpha;
                if let Some(m) = &clip {
                    a *= m.at(x, y);
                    if a <= 0.0 {
                        continue;
                    }
                }
                let px = f64::from(x) + 0.5;
                let s = sample(ax * px + bx * py + cx, ay * px + by * py + cy);
                let sa = s[3] * a;
                if sa <= 0.0 {
                    continue;
                }
                let Ok(xu) = usize::try_from(x) else { continue };
                let at = yu.saturating_mul(w).saturating_add(xu).saturating_mul(4);
                let Some(d) = canvas.get_mut(at..at.saturating_add(4)) else {
                    continue;
                };
                let inv = 1.0 - sa;
                for (d, s) in d.iter_mut().zip(s) {
                    let v = s * a * 255.0 + f32::from(*d) * inv;
                    *d = (v + 0.5).clamp(0.0, 255.0) as u8;
                }
            }
        });
    }

    fn device_polys(&self, path: &Path, ctm: &Matrix) -> Vec<Vec<P>> {
        let m = concat(ctm, &self.base);
        path.transform(&m)
            .flatten(TOL)
            .into_iter()
            .map(|p| p.points)
            .collect()
    }
}

impl Device for DrawDevice {
    fn fill_path(
        &mut self,
        path: &Path,
        rule: FillRule,
        ctm: &Matrix,
        paint: &Paint,
    ) -> Result<()> {
        let polys = self.device_polys(path, ctm);
        self.paint(&polys, rule, paint.colour.to_srgb(), paint.alpha);
        Ok(())
    }

    fn stroke_path(
        &mut self,
        path: &Path,
        style: &StrokeStyle,
        ctm: &Matrix,
        paint: &Paint,
    ) -> Result<()> {
        let m = concat(ctm, &self.base);
        let scale = mean_scale(&m);
        let polys = if style.width * scale < 1.0 {
            // Thin lines and hairlines (width 0) are one pixel wide, as in
            // viewers (§10.6.5 leaves the minimum to the device).
            let s = StrokeStyle {
                width: 1.0,
                dash: style.dash.iter().map(|d| d * scale).collect(),
                phase: style.phase * scale,
                ..style.clone()
            };
            let polys = path.transform(&m).flatten(TOL);
            stroke(&polys, &s, TOL)
        } else {
            // Stroke in user space so non-uniform scaling shapes the pen.
            let tol = TOL / max_scale(&m).max(1e-9);
            let polys = path.flatten(tol);
            stroke(&polys, style, tol)
                .into_iter()
                .map(|poly| {
                    poly.into_iter()
                        .map(|(x, y)| crate::content::transform(&m, x, y))
                        .collect()
                })
                .collect()
        };
        self.paint(
            &polys,
            FillRule::NonZero,
            paint.colour.to_srgb(),
            paint.alpha,
        );
        Ok(())
    }

    fn clip_path(&mut self, path: &Path, rule: FillRule, ctm: &Matrix) -> Result<()> {
        let polys = self.device_polys(path, ctm);
        if let Some(r) = as_rect(&polys) {
            // Narrow the current clip without rasterising anything.
            let (r, base) = match self.clip() {
                None => (r, None),
                Some(Clip::Rect { r: p, base, .. }) => (
                    [
                        r[0].max(p[0]),
                        r[1].max(p[1]),
                        r[2].min(p[2]),
                        r[3].min(p[3]),
                    ],
                    base.clone(),
                ),
                Some(Clip::Mask(m)) => (r, Some(Rc::clone(m))),
            };
            let pix = bounds(&[vec![(r[0], r[1]), (r[2], r[3])]], self.area());
            let pix = if r[2] > r[0] && r[3] > r[1] {
                pix
            } else {
                IRect::default()
            };
            self.clips.push(Some(Clip::Rect { r, pix, base }));
            return Ok(());
        }
        let rect = bounds(&polys, self.area());
        let size = rect.width().saturating_mul(rect.height());
        if self.mask_bytes.saturating_add(size) > self.max_bytes {
            return Err(too_big("clipping", self.max_bytes));
        }
        let mut data = vec![0u8; size];
        let prev = self.clips.last().and_then(Option::as_ref);
        let w = rect.width();
        fill(&polys, rule, rect, &mut |y, x0, cov| {
            let row = usize::try_from(i64::from(y).saturating_sub(i64::from(rect.y0))).unwrap_or(0);
            let col =
                usize::try_from(i64::from(x0).saturating_sub(i64::from(rect.x0))).unwrap_or(0);
            let start = row.saturating_mul(w).saturating_add(col);
            let Some(dst) = data.get_mut(start..start.saturating_add(cov.len())) else {
                return;
            };
            for (i, (d, c)) in dst.iter_mut().zip(cov).enumerate() {
                let x = x0.saturating_add(i32::try_from(i).unwrap_or(i32::MAX));
                *d = match &prev {
                    Some(m) => (f32::from(*c) * m.at(x, y) + 0.5) as u8,
                    None => *c,
                };
            }
        });
        self.mask_bytes = self.mask_bytes.saturating_add(size);
        self.clips
            .push(Some(Clip::Mask(Rc::new(Mask { rect, data }))));
        Ok(())
    }

    fn pop_clip(&mut self) {
        if let Some(Some(Clip::Mask(m))) = self.clips.pop() {
            self.mask_bytes = self.mask_bytes.saturating_sub(m.data.len());
        }
    }

    fn fill_image(&mut self, image: &Raster, ctm: &Matrix, alpha: f64) -> Result<()> {
        self.draw_raster(image, ctm, [0.0; 3], alpha);
        Ok(())
    }

    fn fill_image_mask(&mut self, mask: &Raster, ctm: &Matrix, paint: &Paint) -> Result<()> {
        self.draw_raster(mask, ctm, paint.colour.to_srgb(), paint.alpha);
        Ok(())
    }

    fn pixel_matrix(&self) -> Option<Matrix> {
        Some(self.base)
    }

    fn spare_bytes(&self) -> usize {
        self.max_bytes.saturating_sub(self.mask_bytes)
    }
}

/// Snap an axis-aligned (or quarter-turned) image's device rectangle to
/// whole pixels, at least one pixel each way (as MuPDF does). Other
/// matrices are returned as they are.
fn gridfit(m: Matrix) -> Matrix {
    let [a, b, c, d, e, f] = m;
    let small = |v: f64| v.abs() < 1e-6;
    // Snap the edges `o` and `o + len` of one device axis.
    let snap = |o: f64, len: f64| -> (f64, f64) {
        let (mut lo, mut hi) = (o.round(), (o + len).round());
        if lo == hi {
            // Keep at least one pixel, on the side the image lies.
            if len < 0.0 {
                lo = (o + len).floor();
                hi = lo + 1.0;
                return (hi, lo - hi);
            }
            lo = o.floor();
            hi = lo + 1.0;
        }
        (lo, hi - lo)
    };
    if !m.iter().all(|v| v.is_finite()) || m.iter().any(|v| v.abs() > 1e9) {
        return m;
    }
    if small(b) && small(c) {
        let (e2, a2) = snap(e, a);
        let (f2, d2) = snap(f, d);
        [a2, 0.0, 0.0, d2, e2, f2]
    } else if small(a) && small(d) {
        // u runs along device y, v along device x.
        let (f2, b2) = snap(f, b);
        let (e2, c2) = snap(e, c);
        [0.0, b2, c2, 0.0, e2, f2]
    } else {
        m
    }
}

/// Unpremultiply in place.
pub fn unpremultiply(data: &mut [u8]) {
    for px in data.as_chunks_mut::<4>().0 {
        let a = px.get(3).copied().unwrap_or(255);
        if a == 0 || a == 255 {
            continue;
        }
        let af = f32::from(a);
        for c in px.iter_mut().take(3) {
            *c = (f32::from(*c) * 255.0 / af + 0.5).min(255.0) as u8;
        }
    }
}
