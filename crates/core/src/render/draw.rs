//! The raster device (D62): paths into a premultiplied RGBA canvas, with
//! clip masks.

use super::path::{P, Path, max_scale, mean_scale};
use super::raster::{FillRule, IRect, bounds, fill};
use super::stroke::{StrokeStyle, stroke};
use super::{Device, Paint};
use crate::content::{Matrix, concat};
use crate::error::{Error, ErrorKind, Result};

/// Flattening tolerance in device pixels.
const TOL: f64 = 0.2;

/// A clip: coverage over `rect`, 0 outside it.
#[derive(Debug, Clone)]
struct Mask {
    rect: IRect,
    data: Vec<u8>,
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
    clips: Vec<Option<Mask>>,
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
        for _ in 0..px {
            data.extend_from_slice(&px4);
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

    fn clip(&self) -> Option<&Mask> {
        self.clips.last().and_then(Option::as_ref)
    }

    /// The area drawing can reach.
    fn area(&self) -> IRect {
        match self.clip() {
            Some(m) => m.rect,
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
        let alpha = alpha as f32;
        let clip = self.clips.last().cloned().flatten();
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
                    a *= f32::from(m.at(x, y)) / 255.0;
                    if a <= 0.0 {
                        continue;
                    }
                }
                let Ok(xu) = usize::try_from(x) else { continue };
                let at = yu.saturating_mul(w).saturating_add(xu).saturating_mul(4);
                let Some(px) = data.get_mut(at..at.saturating_add(4)) else {
                    continue;
                };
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
        let rect = bounds(&polys, self.area());
        let size = rect.width().saturating_mul(rect.height());
        if self.mask_bytes.saturating_add(size) > self.max_bytes {
            return Err(too_big("clipping", self.max_bytes));
        }
        let mut data = vec![0u8; size];
        let prev = self.clip().cloned();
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
                    Some(m) => (f32::from(*c) * f32::from(m.at(x, y)) / 255.0 + 0.5) as u8,
                    None => *c,
                };
            }
        });
        self.mask_bytes = self.mask_bytes.saturating_add(size);
        self.clips.push(Some(Mask { rect, data }));
        Ok(())
    }

    fn pop_clip(&mut self) {
        if let Some(Some(m)) = self.clips.pop() {
            self.mask_bytes = self.mask_bytes.saturating_sub(m.data.len());
        }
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
