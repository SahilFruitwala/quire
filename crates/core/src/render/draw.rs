//! The raster device (D62): paths into a premultiplied RGBA canvas, with
//! clips.
//!
//! An axis-aligned rectangle clip (the common `x y w h re W n`) is kept as
//! its fractional edges, on top of whatever mask it narrows, so it costs
//! no allocation; only other shapes rasterise a mask, which later clips
//! share rather than copy.

use std::rc::Rc;

use super::blend::{Blend, Memo, composite, lerp, unit};
use super::gamut::GroupSpace;
use super::path::{P, Path, Poly, max_scale, mean_scale};
use super::raster::{FillRule, IRect, bounds, fill, fill_window};
use super::shading::{Kind, LUT_SIZE, Vertex};
use super::stroke::{StrokeStyle, stroke};
use super::{Device, Paint, Raster, Shading};
use crate::content::{Matrix, concat};
use crate::error::{Error, ErrorKind, Result};

/// Flattening tolerance in device pixels.
const TOL: f64 = 0.2;
/// Most triangles patch meshes are split into per shading draw.
const MAX_MESH_TRIANGLES: usize = 1 << 18;

/// A rasterised clip or soft mask: coverage over `rect`, 0 outside it.
#[derive(Debug, Clone)]
pub(crate) struct Mask {
    rect: IRect,
    data: Vec<u8>,
    /// The value everywhere outside `rect`: 0 for a clip, and for a soft
    /// mask what its backdrop gives (D89).
    outside: u8,
    /// The area the mask spans on the whole page, which bounds drawing
    /// through it. `rect` is the part of it inside the canvas's window
    /// (plan 3.2), where its values are kept; usually the two are equal.
    reach: IRect,
}

impl Mask {
    /// A mask over `width × height` pixels from `(x0, y0)`, row-major.
    pub(crate) fn new(x0: u32, y0: u32, width: u32, height: u32, data: Vec<u8>) -> Mask {
        let i = |v: u32| i32::try_from(v).unwrap_or(i32::MAX);
        let rect = IRect::new(
            i(x0),
            i(y0),
            i(x0).saturating_add(i(width)),
            i(y0).saturating_add(i(height)),
        );
        Mask {
            rect,
            data,
            outside: 0,
            reach: rect,
        }
    }

    /// The same mask spanning `width × height` pixels from `(x0, y0)` on
    /// the whole page, of which it keeps only `rect`.
    pub(crate) fn with_reach(mut self, x0: u32, y0: u32, width: u32, height: u32) -> Mask {
        self.reach = Mask::new(x0, y0, width, height, Vec::new()).rect;
        self
    }

    /// The pixels the mask covers, `[x0 y0 x1 y1]`, its row-major values
    /// over them, and its value everywhere else: for writing it out as
    /// an image (SVG and PDF output, D152).
    pub(crate) fn parts(&self) -> ([i32; 4], &[u8], u8) {
        let r = self.rect;
        ([r.x0, r.y0, r.x1, r.y1], &self.data, self.outside)
    }

    /// The same mask with `outside` everywhere beyond its rectangle.
    pub(crate) fn with_outside(mut self, outside: u8) -> Mask {
        self.outside = outside;
        self
    }
}

/// A transparency group being drawn (#121, D78): the canvas below it, put
/// aside, and the area the group can reach.
struct Layer {
    below: Vec<u8>,
    rect: IRect,
    isolated: bool,
    /// The colour space drawing into the layer blends in (D188): the
    /// group's own `/CS` when it is isolated and has one, else the space
    /// below.
    space: GroupSpace,
    /// Whether the layer is shown through `space` when it ends: it is an
    /// isolated group with a Gray or CMYK `/CS`.
    project: bool,
    /// A knockout group (§11.4.6.2, D196): what is painted in it, each
    /// object and each nested group, is composited with the group's
    /// initial backdrop, `below` for a non-isolated group and clear for an
    /// isolated one, and replaces what the group has so far by its shape.
    knockout: bool,
    /// Every pixel drawn into the layer so far: outside it, an isolated
    /// layer is still clear and a non-isolated one still the backdrop,
    /// and compositing either leaves the canvas as it is.
    dirty: Dirty,
}

/// A bounding box grown by the pixels drawn.
#[derive(Debug, Clone, Copy, Default)]
struct Dirty(Option<IRect>);

impl Dirty {
    fn add(&mut self, r: IRect) {
        if r.is_empty() {
            return;
        }
        self.0 = Some(match self.0 {
            None => r,
            Some(d) => IRect::new(
                d.x0.min(r.x0),
                d.y0.min(r.y0),
                d.x1.max(r.x1),
                d.y1.max(r.y1),
            ),
        });
    }

    /// Pixels `x0..x0 + len` of row `y`.
    fn row(&mut self, y: i32, x0: i32, len: usize) {
        let x1 = x0.saturating_add(i32::try_from(len).unwrap_or(i32::MAX));
        self.add(IRect::new(x0, y, x1, y.saturating_add(1)));
    }

    fn rect(self) -> IRect {
        self.0.unwrap_or_default()
    }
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
            Clip::Mask(m) => m.reach,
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
            Clip::Mask(m) => unit(m.at(x, y)),
        }
    }
}

/// A clip's coverage along one row (D75). A plain rectangle's share of the
/// row is worked out once, and whole pixels inside it need no lookup; a
/// mask's row is found once (D158). The values are exactly [`Clip::at`]'s.
enum RowClip<'a> {
    None,
    Rect {
        sy: f64,
        inside: (i32, i32),
        r: [f64; 4],
        base: Option<MaskRow<'a>>,
    },
    Mask(MaskRow<'a>),
}

/// One row of a [`Mask`].
#[derive(Clone, Copy)]
struct MaskRow<'a> {
    /// The mask's values from the row's start (empty if it has none).
    row: &'a [u8],
    x0: i32,
    /// Where the row ends: `x0` when the row is outside the mask.
    x1: i32,
    outside: u8,
}

impl<'a> MaskRow<'a> {
    fn new(m: &'a Mask, y: i32) -> MaskRow<'a> {
        let r = m.rect;
        let dy = usize::try_from(i64::from(y).saturating_sub(i64::from(r.y0))).unwrap_or(0);
        let in_rows = y >= r.y0 && y < r.y1;
        MaskRow {
            row: m
                .data
                .get(dy.saturating_mul(r.width())..)
                .unwrap_or_default(),
            x0: r.x0,
            x1: if in_rows { r.x1 } else { r.x0 },
            outside: m.outside,
        }
    }

    /// The row's values from pixel `x` to where it ends, when `x` is in it.
    fn from(&self, x: i32) -> Option<&'a [u8]> {
        if x < self.x0 || x >= self.x1 {
            return None;
        }
        let dx = usize::try_from(i64::from(x).saturating_sub(i64::from(self.x0))).ok()?;
        let len = usize::try_from(i64::from(self.x1).saturating_sub(i64::from(x))).ok()?;
        self.row.get(dx..dx.saturating_add(len))
    }

    /// [`Mask::at`] on this row.
    fn at(&self, x: i32) -> u8 {
        if x < self.x0 || x >= self.x1 {
            return self.outside;
        }
        let dx = usize::try_from(i64::from(x).saturating_sub(i64::from(self.x0))).unwrap_or(0);
        self.row.get(dx).copied().unwrap_or(0)
    }
}

impl<'a> RowClip<'a> {
    fn new(clip: Option<&'a Clip>, y: i32) -> RowClip<'a> {
        match clip {
            None => RowClip::None,
            Some(Clip::Rect { r, base, .. }) => RowClip::Rect {
                sy: span(y, r[1], r[3]),
                inside: (r[0].ceil() as i32, r[2].floor() as i32),
                r: *r,
                base: base.as_deref().map(|m| MaskRow::new(m, y)),
            },
            Some(Clip::Mask(m)) => RowClip::Mask(MaskRow::new(m, y)),
        }
    }

    /// From and to where the clip surely leaves the row alone.
    fn solid(&self) -> (i32, i32) {
        match self {
            RowClip::None => (i32::MIN, i32::MAX),
            RowClip::Rect {
                sy,
                inside,
                base: None,
                ..
            } if *sy == 1.0 => *inside,
            _ => (0, 0),
        }
    }

    fn at(&self, x: i32) -> f32 {
        match self {
            RowClip::None => 1.0,
            RowClip::Rect {
                sy,
                inside,
                r,
                base,
            } => {
                let sx = if x >= inside.0 && x < inside.1 {
                    1.0
                } else {
                    span(x, r[0], r[2])
                };
                let c = (sx * sy) as f32;
                match base {
                    Some(m) if c > 0.0 => c * f32::from(m.at(x)) / 255.0,
                    _ => c,
                }
            }
            RowClip::Mask(m) => unit(m.at(x)),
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
    // Device pixels. Transformed rectangles carry float noise (~1e-5 px
    // seen on tier C); missing them rasterised a page-sized mask per clip.
    // A thousandth of a pixel moves coverage by at most 0.26 of a level.
    let eq = |u: f64, v: f64| (u - v).abs() < 1e-3;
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
            return self.outside;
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

/// How many bytes from the start of `s` are `v`, found eight at a time.
pub(super) fn run_of(s: &[u8], v: u8) -> usize {
    run_pairs(s, v, s, v)
}

/// How many bytes from the start of `a` are `x` while those of `b` are `y`
/// (as many as `a` has, `b` having at least as many).
fn run_pairs(a: &[u8], x: u8, b: &[u8], y: u8) -> usize {
    let (px, py) = (u64::from_ne_bytes([x; 8]), u64::from_ne_bytes([y; 8]));
    let mut n = 0usize;
    for (&ca, &cb) in a.as_chunks::<8>().0.iter().zip(b.as_chunks::<8>().0) {
        if u64::from_ne_bytes(ca) != px || u64::from_ne_bytes(cb) != py {
            break;
        }
        n = n.saturating_add(8);
    }
    let tail = a.get(n..).unwrap_or_default().iter();
    let tail = tail.zip(b.get(n..).unwrap_or_default());
    n.saturating_add(tail.take_while(|&(&p, &q)| p == x && q == y).count())
}

/// The shortest row whose runs of full coverage [`Ink::plain`] looks for.
const LONG_ROW: usize = 64;

/// A colour and constant alpha ready to blend coverage rows with.
struct Ink {
    src: [f32; 3],
    /// An opaque, fully covered pixel is just the colour.
    solid: [u8; 4],
    alpha: f32,
}

impl Ink {
    /// `None` when nothing would show.
    fn new(colour: [f64; 3], alpha: f64) -> Option<Ink> {
        let alpha = if alpha.is_finite() {
            alpha.clamp(0.0, 1.0)
        } else {
            1.0
        };
        if alpha <= 0.0 {
            return None;
        }
        let src = colour.map(|c| c as f32);
        let solid = [
            (src[0] * 255.0 + 0.5) as u8,
            (src[1] * 255.0 + 0.5) as u8,
            (src[2] * 255.0 + 0.5) as u8,
            255,
        ];
        Some(Ink {
            src,
            solid,
            alpha: alpha as f32,
        })
    }

    /// Blend one row of coverage, `cov[i]` at pixel `(x0 + i, y)`, onto a
    /// canvas `w` pixels wide whose top left is pixel `org`, through `clip`.
    #[allow(clippy::too_many_arguments)]
    fn row(
        &self,
        data: &mut [u8],
        w: usize,
        org: (i32, i32),
        clip: Option<&Clip>,
        y: i32,
        x0: i32,
        cov: &[u8],
    ) {
        let Some((xu, yu)) = local(org, x0, y) else {
            return;
        };
        // The row's pixels, taken once (D72): per-pixel index arithmetic
        // was a large part of filling.
        let start = yu.saturating_mul(w).saturating_add(xu).saturating_mul(4);
        let end = start
            .saturating_add(cov.len().saturating_mul(4))
            .min(data.len());
        let Some(dst) = data.get_mut(start..end) else {
            return;
        };
        let scale = self.alpha / 255.0;
        if clip.is_none() && self.alpha >= 1.0 {
            // Opaque ink, no clip (most text, D233).
            self.plain(dst.as_chunks_mut::<4>().0, cov);
            return;
        }
        // A plain rectangular clip covers its inside whole pixels fully: work
        // out the row's share once and skip the per-pixel lookup there.
        let rect = match clip {
            Some(Clip::Rect { r, base: None, .. }) => {
                let sy = span(y, r[1], r[3]) as f32;
                if sy <= 0.0 {
                    return;
                }
                let inside = |v: f64| (v - f64::from(x0)).clamp(0.0, cov.len() as f64) as usize;
                Some((sy, inside(r[0].ceil()), inside(r[2].floor()), r))
            }
            _ => None,
        };
        // Other clips (a mask, or a rectangle within one): their row once.
        let row_clip = match (clip, rect) {
            (Some(c), None) => Some(RowClip::new(Some(c), y)),
            _ => None,
        };
        // Under a plain rectangle that covers the row fully, the whole
        // pixels inside it are as with no clip: `a` below is exactly
        // `c · scale` there, so opaque ink takes the loop above.
        let (from, to) = match rect {
            Some((sy, i0, i1, _)) if sy >= 1.0 && self.alpha >= 1.0 => (i0, i1),
            _ => (0, 0),
        };
        let px_all = dst.as_chunks_mut::<4>().0;
        let n = px_all.len().min(cov.len());
        let mut last: Option<((u32, u32), [u8; 4])> = None;
        let mut i = 0usize;
        while i < n {
            let (Some(px), Some(&c)) = (px_all.get_mut(i), cov.get(i)) else {
                break;
            };
            if i == from && from < to {
                let end = to.min(n);
                if let (Some(px), Some(cov)) = (px_all.get_mut(from..end), cov.get(from..end)) {
                    self.plain(px, cov);
                }
                i = to;
                continue;
            }
            // Fully covered pixels under one value of a mask take one
            // blend factor: worked out once for the run (D203).
            if c == 255
                && let Some(RowClip::Mask(mr)) = &row_clip
                && let Some(under) =
                    mr.from(x0.saturating_add(i32::try_from(i).unwrap_or(i32::MAX)))
                && let Some(&m) = under.first()
            {
                let room = n.saturating_sub(i);
                let from = cov.get(i..).unwrap_or_default();
                let n = room.min(under.len()).min(from.len());
                let run = run_pairs(under.get(..n).unwrap_or_default(), m, from, 255);
                let j = i.saturating_add(run);
                let a = f32::from(c) * scale * unit(m);
                if a > 0.0
                    && let Some(px) = px_all.get_mut(i..j)
                {
                    if a >= 1.0 {
                        px.fill(self.solid);
                    } else {
                        let mut seen: Option<([u8; 4], [u8; 4])> = None;
                        for p in px {
                            match seen {
                                Some((from, to)) if from == *p => *p = to,
                                _ => {
                                    let from = *p;
                                    self.mix(p, a);
                                    seen = Some((from, *p));
                                }
                            }
                        }
                    }
                }
                i = j;
                continue;
            }
            let at = i;
            i = i.saturating_add(1);
            if c == 0 {
                continue;
            }
            let mut a = f32::from(c) * scale;
            if let Some((sy, i0, i1, r)) = rect {
                if at < i0 || at >= i1 {
                    let x = x0.saturating_add(i32::try_from(at).unwrap_or(i32::MAX));
                    a *= span(x, r[0], r[2]) as f32;
                }
                a *= sy;
                if a <= 0.0 {
                    continue;
                }
            } else if let Some(m) = &row_clip {
                let x = x0.saturating_add(i32::try_from(at).unwrap_or(i32::MAX));
                a *= m.at(x);
                if a <= 0.0 {
                    continue;
                }
            }
            if a >= 1.0 {
                px.copy_from_slice(&self.solid);
                continue;
            }
            // A run of the same backdrop under the same coverage (a flat
            // fill through a flat mask) blends to the same bytes (D203).
            let key = (u32::from_le_bytes(*px), a.to_bits());
            match last {
                Some((k, out)) if k == key => *px = out,
                _ => {
                    self.mix(px, a);
                    last = Some((key, *px));
                }
            }
        }
    }

    /// Opaque ink onto `px` under coverage `cov` alone: what the general
    /// loop in [`Self::row`] does with every per-pixel test that can't
    /// apply taken out. The same arithmetic, so the same bytes.
    fn plain(&self, px: &mut [[u8; 4]], cov: &[u8]) {
        let scale = self.alpha / 255.0;
        let n = px.len().min(cov.len());
        // A long row is mostly a large fill's full coverage, filled a run
        // at a time. Looking for runs would slow a short one (a glyph's).
        let long = n >= LONG_ROW;
        let mut last: Option<((u32, u32), [u8; 4])> = None;
        let mut i = 0;
        while i < n {
            let mut end = n;
            if long {
                let run = run_of(cov.get(i..n).unwrap_or_default(), 255);
                let j = i.saturating_add(run);
                if let Some(px) = px.get_mut(i..j) {
                    px.fill(self.solid);
                }
                i = j;
                let rest = cov.get(i..n).unwrap_or_default();
                let next = rest.iter().position(|&c| c == 255);
                end = next.map_or(n, |k| i.saturating_add(k));
            }
            let (Some(part), Some(under)) = (px.get_mut(i..end), cov.get(i..end)) else {
                return;
            };
            for (px, &c) in part.iter_mut().zip(under) {
                match c {
                    0 => {}
                    255 => *px = self.solid,
                    _ => {
                        let a = f32::from(c) * scale;
                        let key = (u32::from_le_bytes(*px), a.to_bits());
                        match last {
                            Some((k, out)) if k == key => *px = out,
                            _ => {
                                self.mix(px, a);
                                last = Some((key, *px));
                            }
                        }
                    }
                }
            }
            i = end;
        }
    }

    /// Blend the ink at coverage `a` (below 1) onto premultiplied `px`.
    /// The four channels at once: the same operations in the same order
    /// as the scalar one below, and the narrowing saturates as `as u8`
    /// does, so the same bytes.
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    #[inline]
    fn mix(&self, px: &mut [u8; 4], a: f32) {
        use core::arch::wasm32::{
            f32x4, f32x4_add, f32x4_convert_i32x4, f32x4_mul, f32x4_splat, i16x8_narrow_i32x4,
            i32x4_trunc_sat_f32x4, u8x16_narrow_i16x8, u16x8_extend_low_u8x16,
            u32x4_extend_low_u16x8, u32x4_extract_lane, u32x4_splat,
        };
        let inv = 1.0 - a;
        let [r, g, b] = self.src;
        let s = f32x4(r, g, b, 1.0);
        let d = u32x4_splat(u32::from_le_bytes(*px));
        let d = f32x4_convert_i32x4(u32x4_extend_low_u16x8(u16x8_extend_low_u8x16(d)));
        let v = f32x4_mul(f32x4_mul(s, f32x4_splat(a)), f32x4_splat(255.0));
        let v = f32x4_add(
            f32x4_add(v, f32x4_mul(d, f32x4_splat(inv))),
            f32x4_splat(0.5),
        );
        let v = i32x4_trunc_sat_f32x4(v);
        let v = i16x8_narrow_i32x4(v, v);
        *px = u32x4_extract_lane::<0>(u8x16_narrow_i16x8(v, v)).to_le_bytes();
    }

    /// Blend the ink at coverage `a` (below 1) onto premultiplied `px`.
    #[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
    #[inline]
    fn mix(&self, px: &mut [u8; 4], a: f32) {
        let inv = 1.0 - a;
        // `as u8` saturates, so no clamp is needed first.
        let one = |s: f32, d: u8| (s * a * 255.0 + f32::from(d) * inv + 0.5) as u8;
        let [r, g, b, al] = *px;
        *px = [
            one(self.src[0], r),
            one(self.src[1], g),
            one(self.src[2], b),
            one(1.0, al),
        ];
    }
}

/// A glyph's coverage at one size and rotation and one quarter-pixel
/// position: rows `(y, x0, coverage)` relative to the whole pixel of the
/// glyph origin (D72).
type GlyphRows = Vec<(i32, i32, Vec<u8>)>;

/// Glyph cache key: the outline (by address; the entry holds the `Rc`, so
/// the address can't be reused while cached), the device matrix's linear
/// part, and the origin's quarter-pixel offsets.
type GlyphKey = (usize, [u64; 4], u8, u8);

/// Rasterised glyphs (D72), kept between renders in a `RenderCache` (D74).
#[derive(Default)]
pub(crate) struct GlyphCache {
    map: super::FastMap<GlyphKey, (Rc<Path>, Rc<GlyphRows>)>,
    bytes: usize,
    /// Segments of the outlines held (an upper bound: one outline at
    /// several sizes counts each time).
    segs: usize,
}

impl GlyphCache {
    pub(crate) fn clear(&mut self) {
        self.map.clear();
        self.bytes = 0;
        self.segs = 0;
    }
}

/// Glyphs larger than this many device pixels to the em are filled as
/// paths: they repeat less and would take much memory (D72).
const MAX_CACHED_EM: f64 = 256.0;
/// Bytes of coverage the glyph cache may hold before it is emptied.
const GLYPH_CACHE_BYTES: usize = 8 << 20;
/// Outline segments the glyph cache may keep alive before it is emptied:
/// a hostile font's glyphs have tens of thousands each.
const GLYPH_CACHE_SEGS: usize = 2 << 20;

/// Memory a stroke outline's point takes, with its share of the polygon.
pub(crate) const STROKE_POINT_BYTES: usize = 24;

fn pixels(r: IRect) -> u64 {
    (r.width() as u64).saturating_mul(r.height() as u64)
}

/// Renders into a canvas of `width × height` premultiplied RGBA pixels.
pub struct DrawDevice {
    /// The canvas: the window's size.
    pub width: u32,
    pub height: u32,
    /// The whole page, `(0, 0)` to its size: what drawing is bounded by,
    /// so that a window draws what the whole page would (plan 3.2).
    page: IRect,
    /// The part of the page the canvas holds; pixel `(x, y)` of the page is
    /// canvas pixel `(x − win.x0, y − win.y0)`. The whole page by default.
    win: IRect,
    /// Premultiplied RGBA, row-major, no padding.
    pub data: Vec<u8>,
    /// Page default user space → pixels (y down).
    base: Matrix,
    /// Effective clips, innermost last; `None` is unclipped.
    clips: Vec<Option<Clip>>,
    /// The soft mask in force (#121), if any.
    soft: Option<Rc<Mask>>,
    /// What drawing is clipped by: the innermost clip times the soft mask.
    eff: Option<Clip>,
    /// Transparency groups being drawn, innermost last.
    layers: Vec<Layer>,
    /// A canvas-sized buffer from a finished group, kept for the next
    /// (its bytes stay counted): only a group's rectangle is ever cleared
    /// or read, so it needn't be zeroed whole.
    spare: Option<Vec<u8>>,
    /// Where [`DrawDevice::spare`] may not be clear.
    spare_dirty: IRect,
    /// The page group's colour space, where the page's content blends
    /// (D188); RGB when it has none.
    page_space: GroupSpace,
    /// The pixel the canvas started as, which isn't page content.
    backdrop: [u8; 4],
    /// The opaque pixel to put under the page's content once it is drawn,
    /// for a page drawn as an isolated group on a clear canvas (D266).
    paper: Option<[u8; 4]>,
    /// Remembered ink-space composites for [`DrawDevice::composite_layer`]
    /// (D189): a fixed 4096 slots (80 KiB), made on first use and not
    /// counted in `max_bytes`.
    memo: Memo,
    /// Work done since the last [`Device::take_work`], in the units of
    /// `Limits::max_work`, and what is left of that limit.
    work: u64,
    room: u64,
    /// Bytes held by clip masks.
    mask_bytes: usize,
    max_bytes: usize,
    /// Rasterised glyphs (D72): the caller's `RenderCache` lends them for
    /// the render (D74).
    pub(crate) glyphs: GlyphCache,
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
        DrawDevice::with_buffer(width, height, base, background, max_bytes, Vec::new())
    }

    /// [`DrawDevice::new`], drawing into `data`: its contents are replaced
    /// and its allocation reused when large enough, so a caller rendering
    /// page after page allocates the canvas once.
    pub fn with_buffer(
        width: u32,
        height: u32,
        base: Matrix,
        background: [f64; 4],
        max_bytes: usize,
        data: Vec<u8>,
    ) -> Result<DrawDevice> {
        let i = |v: u32| i32::try_from(v).unwrap_or(i32::MAX);
        let page = IRect::new(0, 0, i(width), i(height));
        DrawDevice::with_window(page, page, base, background, max_bytes, data)
    }

    /// [`DrawDevice::with_buffer`] for the part `win` of a page `page`
    /// (from `(0, 0)`): the canvas holds only `win`, and its pixels are
    /// exactly those of the whole page's canvas there (plan 3.2).
    pub fn with_window(
        page: IRect,
        win: IRect,
        base: Matrix,
        background: [f64; 4],
        max_bytes: usize,
        mut data: Vec<u8>,
    ) -> Result<DrawDevice> {
        let win = win.intersect(&page);
        let (width, height) = (
            u32::try_from(win.width()).unwrap_or(u32::MAX),
            u32::try_from(win.height()).unwrap_or(u32::MAX),
        );
        let px = (width as usize).saturating_mul(height as usize);
        let bytes = px.saturating_mul(4);
        if bytes > max_bytes || px == usize::MAX {
            return Err(too_big("the page image", max_bytes));
        }
        let px4 = DrawDevice::backdrop(background);
        data.clear();
        data.try_reserve_exact(bytes)
            .map_err(|_| too_big("the page image", max_bytes))?;
        if px4.iter().all(|b| *b == px4[0]) {
            // White or clear: one memset.
            data.resize(bytes, px4[0]);
        } else {
            // One row built, then repeated: no page-sized temporary.
            let row = px4.repeat(width as usize);
            for _ in 0..height {
                data.extend_from_slice(&row);
            }
        }
        Ok(DrawDevice {
            width,
            height,
            page,
            win,
            data,
            base,
            clips: Vec::new(),
            soft: None,
            eff: None,
            layers: Vec::new(),
            spare: None,
            spare_dirty: IRect::default(),
            page_space: GroupSpace::Rgb,
            backdrop: px4,
            paper: None,
            memo: Memo::default(),
            work: (px as u64).saturating_mul(2),
            room: u64::MAX,
            mask_bytes: 0,
            max_bytes: max_bytes.saturating_sub(bytes),
            glyphs: GlyphCache::default(),
        })
    }

    /// Draw the page as an isolated group (§11.4.7, D266): clear the
    /// canvas, keeping what it was filled with, which must be opaque, to
    /// put under the content once it is drawn.
    pub(crate) fn isolate_page(&mut self) {
        self.paper = Some(std::mem::take(&mut self.backdrop));
        self.data.fill(0);
    }

    /// The premultiplied pixel a canvas filled with `background` holds.
    pub(crate) fn backdrop(background: [f64; 4]) -> [u8; 4] {
        let a = background[3].clamp(0.0, 1.0);
        let pre = |v: f64| (v.clamp(0.0, 1.0) * a * 255.0 + 0.5) as u8;
        [
            pre(background[0]),
            pre(background[1]),
            pre(background[2]),
            (a * 255.0 + 0.5) as u8,
        ]
    }

    /// The whole page.
    fn full(&self) -> IRect {
        self.page
    }

    /// The page pixel at the canvas's top left.
    fn org(&self) -> (i32, i32) {
        (self.win.x0, self.win.y0)
    }

    /// `r` in canvas pixels.
    fn to_canvas(&self, r: IRect) -> IRect {
        let (x, y) = self.org();
        IRect::new(
            r.x0.saturating_sub(x),
            r.y0.saturating_sub(y),
            r.x1.saturating_sub(x),
            r.y1.saturating_sub(y),
        )
    }

    /// Note pixels drawn in `r` in the innermost group's layer, if any.
    fn touch(&mut self, r: Dirty) {
        if let (Some(l), Some(r)) = (self.layers.last_mut(), r.0) {
            l.dirty.add(r);
        }
    }

    /// The innermost clip, without the soft mask.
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

    /// The colour space in force: the innermost group's, else the page's.
    fn space(&self) -> &GroupSpace {
        self.layers.last().map_or(&self.page_space, |l| &l.space)
    }

    /// Composite a group's layer `group` over `rect` onto the canvas,
    /// blending in `space` where it isn't RGB (D188), and mixing a
    /// non-isolated group's layer with the backdrop there too (D196).
    #[allow(clippy::too_many_arguments)]
    fn composite_layer(
        &mut self,
        group: &[u8],
        rect: IRect,
        isolated: bool,
        blend: Blend,
        alpha: f32,
        mask: Option<&Rc<Mask>>,
        space: &GroupSpace,
    ) {
        let space = (!space.is_rgb()).then_some(space);
        self.memo.begin();
        let r = rect;
        let w = self.width as usize;
        let org = self.org();
        for y in r.y0..r.y1 {
            let (Some((x0, yu)), Some((x1, _))) = (local(org, r.x0, y), local(org, r.x1, y)) else {
                continue;
            };
            let span = yu.saturating_mul(w).saturating_add(x0).saturating_mul(4)
                ..yu.saturating_mul(w).saturating_add(x1).saturating_mul(4);
            let (Some(src), Some(dst)) = (group.get(span.clone()), self.data.get_mut(span)) else {
                continue;
            };
            let (dst, src) = (dst.as_chunks_mut::<4>().0, src.as_chunks::<4>().0);
            // A non-isolated layer started as the backdrop: at full
            // strength it is the result as it is.
            if !isolated && mask.is_none() && alpha >= 1.0 {
                dst.copy_from_slice(src);
                continue;
            }
            // The mask's row, found once: `Mask::at` for each pixel.
            let row = mask.map(|m| MaskRow::new(m, y));
            for (i, (d, s)) in dst.iter_mut().zip(src).enumerate() {
                // Some pixels stay as they are, whatever `k` is: in an
                // isolated layer those the group left clear, in another
                // those it left as the backdrop (a mix of equal pixels is
                // that pixel, in either space).
                let same = if isolated { s[3] == 0 } else { *d == *s };
                if same {
                    continue;
                }
                let k = match &row {
                    Some(m) => {
                        let x = r.x0.saturating_add(i32::try_from(i).unwrap_or(i32::MAX));
                        alpha * f32::from(m.at(x)) / 255.0
                    }
                    None => alpha,
                };
                if isolated {
                    match space {
                        Some(sp) => self.memo.composite_in(d, *s, k, blend, sp),
                        // An opaque pixel at full strength in Normal mode
                        // replaces what is there.
                        None if blend == Blend::Normal && s[3] == 255 && k == 1.0 => *d = *s,
                        None => self.memo.composite(d, *s, k, blend),
                    }
                } else if k >= 1.0 {
                    *d = *s;
                } else if let Some(sp) = space {
                    self.memo.lerp_in(d, *s, k, sp);
                } else {
                    lerp(d, *s, k);
                }
            }
        }
    }

    /// Composite what a knockout group's element left in `group` over `rect`
    /// into the group below (§11.4.6.2, D196): the element is composited
    /// with the group's initial backdrop, at opacity `alpha` times `mask`
    /// and in `blend`, and the result replaces what the group holds by the
    /// element's shape `f`: `(1 − f)·prev + f·result` on premultiplied
    /// pixels, which is the spec's `αg = (1 − f)·αg + f·α'` with the
    /// colour weighted the same way. An element drawn by the interpreter
    /// (`exact`) was painted at opacity 1, so its layer's alpha is its
    /// shape. A nested group's alpha is shape times opacity, which isn't
    /// told apart: its opacity is taken as the largest alpha it reached
    /// (1 for opaque content, 0.5 where everything inside is at 0.5) and
    /// its shape is alpha over that, so a uniformly translucent group
    /// knocks out whole and keeps its anti-aliased edge.
    #[allow(clippy::too_many_arguments)]
    fn knock_layer(
        &mut self,
        group: &[u8],
        rect: IRect,
        exact: bool,
        blend: Blend,
        alpha: f32,
        mask: Option<&Rc<Mask>>,
        space: &GroupSpace,
    ) {
        let space = (!space.is_rgb()).then_some(space);
        self.memo.begin();
        let w = self.width as usize;
        let org = self.org();
        let Some(top) = self.layers.last() else {
            return;
        };
        // The initial backdrop: the canvas under a non-isolated group,
        // else clear.
        let init = (!top.isolated).then_some(top.below.as_slice());
        let span = |y: i32| {
            let ((x0, yu), (x1, _)) = (local(org, rect.x0, y)?, local(org, rect.x1, y)?);
            let from = yu.saturating_mul(w).saturating_add(x0).saturating_mul(4);
            let to = yu.saturating_mul(w).saturating_add(x1).saturating_mul(4);
            Some(from..to)
        };
        let peak = if exact {
            255
        } else {
            (rect.y0..rect.y1)
                .filter_map(|y| group.get(span(y)?))
                .flat_map(|row| row.as_chunks::<4>().0.iter().map(|p| p[3]))
                .max()
                .unwrap_or(0)
        };
        if peak == 0 {
            return;
        }
        let (peak_f, opacity) = (f32::from(peak), alpha * f32::from(peak) / 255.0);
        let mut prev: Option<((u32, u32, u32), [u8; 4])> = None;
        for y in rect.y0..rect.y1 {
            let Some(span) = span(y) else {
                continue;
            };
            let (Some(src), Some(dst)) = (group.get(span.clone()), self.data.get_mut(span.clone()))
            else {
                continue;
            };
            let back = init.and_then(|b| b.get(span)).map(|r| r.as_chunks::<4>().0);
            let pairs = dst
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(src.as_chunks::<4>().0)
                .enumerate();
            for (i, (d, s)) in pairs {
                let a = s[3];
                if a == 0 {
                    continue;
                }
                let x = rect.x0.saturating_add(i32::try_from(i).unwrap_or(i32::MAX));
                let q = match mask {
                    Some(m) => opacity * f32::from(m.at(x, y)) / 255.0,
                    None => opacity,
                };
                let backdrop = back.and_then(|b| b.get(i)).copied().unwrap_or([0; 4]);
                // What the element makes of the backdrop is a function of
                // the two pixels and the opacity, and a run of one element
                // over one backdrop is most of a knockout layer (D203).
                let key = (
                    u32::from_le_bytes(*s),
                    u32::from_le_bytes(backdrop),
                    q.to_bits(),
                );
                let e = match prev {
                    Some((k, e)) if k == key => e,
                    _ => {
                        // The element's colour, opaque.
                        let un = |v: u8| {
                            let up = u32::from(v)
                                .saturating_mul(255)
                                .saturating_add(u32::from(a) / 2);
                            up.checked_div(u32::from(a)).unwrap_or(0).min(255) as u8
                        };
                        let px = [un(s[0]), un(s[1]), un(s[2]), 255];
                        let mut e = backdrop;
                        match space {
                            Some(sp) => self.memo.composite_in(&mut e, px, q, blend, sp),
                            None => composite(&mut e, px, q, blend),
                        }
                        prev = Some((key, e));
                        e
                    }
                };
                if a >= peak {
                    *d = e;
                } else {
                    lerp(d, e, f32::from(a) / peak_f);
                }
            }
        }
    }

    /// Work out [`DrawDevice::eff`] after the clip or soft mask changed.
    fn refresh_clip(&mut self) {
        let top = self.clip().cloned();
        self.eff = match (&self.soft, top) {
            (None, top) => top,
            (Some(s), None) => Some(Clip::Mask(Rc::clone(s))),
            // A rectangle narrows the soft mask for free.
            (Some(s), Some(Clip::Rect { r, pix, base: None })) => Some(Clip::Rect {
                r,
                pix,
                base: Some(Rc::clone(s)),
            }),
            (Some(s), Some(c)) => {
                // Anything else: their product, over the clip's area (and
                // only the mask's, when it is 0 beyond it).
                let reach = if s.outside == 0 {
                    c.rect().intersect(&s.reach)
                } else {
                    c.rect()
                };
                // Values are needed only in the window.
                let rect = reach.intersect(&self.win);
                let mut data = Vec::new();
                if data
                    .try_reserve_exact(rect.width().saturating_mul(rect.height()))
                    .is_err()
                {
                    self.eff = Some(c);
                    return;
                }
                self.work = self.work.saturating_add(pixels(rect).saturating_mul(6));
                for y in rect.y0..rect.y1 {
                    for x in rect.x0..rect.x1 {
                        data.push((c.at(x, y) * f32::from(s.at(x, y)) + 0.5) as u8);
                    }
                }
                Some(Clip::Mask(Rc::new(Mask {
                    rect,
                    data,
                    outside: 0,
                    reach,
                })))
            }
        };
    }

    /// Paint coverage polygons (device space) with `colour` at `alpha`.
    fn paint(&mut self, polys: &[Vec<P>], rule: FillRule, colour: [f64; 3], alpha: f64) {
        let Some(ink) = Ink::new(colour, alpha) else {
            return;
        };
        let area = self.area();
        if area.is_empty() {
            return;
        }
        let w = self.width as usize;
        let org = self.org();
        // Borrow the clip and the canvas separately: cloning a page-sized
        // mask per fill would cost more than the fill.
        let clip = self.eff.as_ref();
        let data = &mut self.data;
        let mut dirty = Dirty::default();
        let mut painted = 0u64;
        let scan = fill_window(polys, rule, area, self.win, &mut |y, x0, cov, _| {
            dirty.row(y, x0, cov.len());
            painted = painted.saturating_add(cov.len() as u64);
            ink.row(data, w, org, clip, y, x0, cov);
        });
        self.add_work(scan, 1);
        self.add_work(painted, self.paint_cost(&ink));
        self.touch(dirty);
    }

    /// Paint a cached glyph's coverage rows, offset by `(dx, dy)` whole
    /// pixels, inside the clip (D72).
    fn paint_rows(&mut self, rows: &[(i32, i32, Vec<u8>)], dx: i32, dy: i32, ink: &Ink) {
        let area = self.area().intersect(&self.win);
        if area.is_empty() {
            return;
        }
        let w = self.width as usize;
        let org = self.org();
        let clip = self.eff.as_ref();
        let mut dirty = Dirty::default();
        let mut painted = 0u64;
        for (ry, rx, cov) in rows {
            let y = ry.saturating_add(dy);
            if y < area.y0 || y >= area.y1 {
                continue;
            }
            let x0 = rx.saturating_add(dx);
            let len = i32::try_from(cov.len()).unwrap_or(i32::MAX);
            let (a, b) = (
                area.x0.saturating_sub(x0).clamp(0, len),
                area.x1.saturating_sub(x0).clamp(0, len),
            );
            if a >= b {
                continue;
            }
            let (Ok(au), Ok(bu)) = (usize::try_from(a), usize::try_from(b)) else {
                continue;
            };
            let part = cov.get(au..bu).unwrap_or_default();
            dirty.row(y, x0.saturating_add(a), part.len());
            painted = painted.saturating_add(part.len() as u64);
            ink.row(&mut self.data, w, org, clip, y, x0.saturating_add(a), part);
        }
        self.add_work(rows.len() as u64, 8);
        self.add_work(painted, self.paint_cost(ink));
        self.touch(dirty);
    }

    /// Draw `img` over the unit square `ctm` maps (#117). A stencil mask
    /// paints `colour` through its coverage. Axis-aligned images are
    /// snapped to whole pixels, so abutting strips leave no seams; other
    /// edges are anti-aliased by area. Each pixel samples the image at its
    /// centre: bilinearly when the image is reduced or only slightly
    /// enlarged (or asks for `/Interpolate`), else the nearest sample, so
    /// enlarged pixels stay sharp.
    fn draw_raster(
        &mut self,
        img: &Raster,
        ctm: &Matrix,
        colour: [f64; 3],
        alpha: f64,
        wrap: bool,
    ) {
        let alpha = if alpha.is_finite() {
            alpha.clamp(0.0, 1.0) as f32
        } else {
            1.0
        };
        if alpha <= 0.0 || img.w == 0 || img.h == 0 {
            return;
        }
        let m = if wrap {
            concat(ctm, &self.base)
        } else {
            gridfit(concat(ctm, &self.base))
        };
        let det = m[0] * m[3] - m[1] * m[2];
        if !(det.is_finite() && det.abs() > 1e-12) {
            return;
        }
        let area = self.area();
        if area.is_empty() {
            return;
        }
        // A tiling covers the whole clip; an image, its unit square.
        let polys = if wrap {
            let (x0, y0, x1, y1) = (
                f64::from(area.x0),
                f64::from(area.y0),
                f64::from(area.x1),
                f64::from(area.y1),
            );
            vec![vec![(x0, y0), (x1, y0), (x1, y1), (x0, y1)]]
        } else {
            let corners = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)]
                .map(|(u, v)| crate::content::transform(&m, u, v));
            vec![corners.to_vec()]
        };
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
        let (wf, hf) = img.extent;
        // Image x and y per device pixel step, and at the origin.
        let (ax, bx, cx) = (inv[0] * wf, inv[2] * wf, inv[4] * wf);
        let (ay, by, cy) = (-inv[1] * hf, -inv[3] * hf, (1.0 - inv[5]) * hf);
        // Device pixels per image pixel along each image axis.
        let sx = m[0].hypot(m[1]) / wf;
        let sy = m[2].hypot(m[3]) / hf;
        // Smooth unless enlarged more than 4/3 along either axis, as pdf.js
        // does (it smooths only when both scales are at most 4/3). Tiles
        // are drawn at device resolution: take their pixels as they are.
        let smooth = !wrap && (img.smooth || (sx <= 4.0 / 3.0 && sy <= 4.0 / 3.0));
        let src = colour.map(|c| c as f32);
        let (iw, ih) = (img.w, img.h);
        let chans = if img.stencil { 1 } else { 4 };
        let data = &img.data;
        // Premultiplied RGBA of image pixel (x, y), clamped to the edges.
        let (iwi, ihi) = (
            isize::try_from(iw).unwrap_or(isize::MAX).max(1),
            isize::try_from(ih).unwrap_or(isize::MAX).max(1),
        );
        let texel = |x: isize, y: isize| -> [f32; 4] {
            let (x, y) = if wrap {
                (x.rem_euclid(iwi) as usize, y.rem_euclid(ihi) as usize)
            } else {
                (
                    x.clamp(0, iwi.saturating_sub(1)) as usize,
                    y.clamp(0, ihi.saturating_sub(1)) as usize,
                )
            };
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
                    (x - TIE_EPS).floor().clamp(-1e9, 1e9) as isize,
                    (y - TIE_EPS).floor().clamp(-1e9, 1e9) as isize,
                )
            }
        };
        let w = self.width as usize;
        let clip = self.eff.as_ref();
        let spare = self.spare_bytes();
        let canvas = &mut self.data;
        // A stencil (image mask) is first made a premultiplied RGBA image
        // of its fill colour, one table lookup per mask sample, so it takes
        // the integer path too (#174, D154): the mask is already reduced
        // to about the drawn size, so this costs little next to drawing.
        let stencil_rgba: Option<Vec<u8>> = (!wrap && img.stencil).then(|| {
            let c = src.map(|v| f64::from(v.clamp(0.0, 1.0)) * 255.0);
            let table: Vec<[u8; 4]> = (0..=255u8)
                .map(|a| {
                    let k = f64::from(a) / 255.0;
                    let p = |v: f64| (v * k + 0.5) as u8;
                    [p(c[0]), p(c[1]), p(c[2]), a]
                })
                .collect();
            data.iter()
                .flat_map(|&a| table.get(usize::from(a)).copied().unwrap_or([0; 4]))
                .collect()
        });
        // Images and stencils (not tiles) take the integer path (D76). One
        // drawn a quarter turned is turned first, so that a row of the page
        // goes along a row of it, not down a column through all its memory
        // (D259). Not for a small part of a large one.
        let texels = stencil_rgba.as_deref().unwrap_or(data);
        let win_px = area.intersect(&self.win);
        let part = win_px.width().saturating_mul(win_px.height());
        let turned = (!wrap && fix(ax) == 0 && part >= iw.saturating_mul(ih) / 8)
            .then(|| turn(texels, iw, spare))
            .flatten();
        let (tw, th) = if turned.is_some() { (ih, iw) } else { (iw, ih) };
        let fixed_point = (!wrap).then(|| Texels {
            data: turned.as_deref().unwrap_or(texels),
            w: tw,
            xmax: i64::try_from(tw).unwrap_or(i64::MAX).saturating_sub(1),
            ymax: i64::try_from(th).unwrap_or(i64::MAX).saturating_sub(1),
        });
        let mut dirty = Dirty::default();
        // Scratch for `image_row`, kept across rows.
        let mut cols = Vec::new();
        let mut painted = 0u64;
        let converted = stencil_rgba.as_ref().map_or(0, Vec::len);
        let turned_px = turned.as_ref().map_or(0, Vec::len);
        let (org, win) = ((self.win.x0, self.win.y0), self.win);
        let scan = fill_window(
            &polys,
            FillRule::NonZero,
            area,
            win,
            &mut |y, x0, cov, piece| {
                dirty.row(y, x0, cov.len());
                painted = painted.saturating_add(cov.len() as u64);
                let Some((xu, yu)) = local(org, x0, y) else {
                    return;
                };
                let py = f64::from(y) + 0.5;
                let row_clip = RowClip::new(clip, y);
                // The row's pixels, taken once (D75).
                let start = yu.saturating_mul(w).saturating_add(xu).saturating_mul(4);
                let end = start
                    .saturating_add(cov.len().saturating_mul(4))
                    .min(canvas.len());
                let Some(row) = canvas.get_mut(start..end) else {
                    return;
                };
                if let Some(tex) = &fixed_point {
                    // The row steps from where the whole page's piece starts,
                    // so a window samples as the whole page does (plan 3.2).
                    let px = f64::from(piece) + 0.5;
                    let half = if smooth { 0.5 } else { 0.0 };
                    let step = Step {
                        x: fix(ax * px + bx * py + cx - half).saturating_add(TIE_BIAS),
                        y: fix(ay * px + by * py + cy - half).saturating_add(TIE_BIAS),
                        dx: fix(ax),
                        dy: fix(ay),
                    };
                    let step = if turned.is_some() {
                        Step {
                            x: step.y,
                            y: step.x,
                            dx: step.dy,
                            dy: step.dx,
                        }
                    } else {
                        step
                    };
                    let (sx, sy) = step.at(usize::try_from(x0.saturating_sub(piece)).unwrap_or(0));
                    let step = Step {
                        x: sx,
                        y: sy,
                        ..step
                    };
                    // Where full coverage of an opaque image weighs 256.
                    let clear = if alpha >= 1.0 {
                        let (a, b) = row_clip.solid();
                        let at = |x: i32| usize::try_from(x.saturating_sub(x0)).unwrap_or(0);
                        (at(a), at(b))
                    } else {
                        (0, 0)
                    };
                    if clip.is_none() && alpha >= 1.0 {
                        let weigh = |_, c| weight(c);
                        image_row(tex, row, cov, step, smooth, clear, weigh, &mut cols);
                        return;
                    }
                    let cover = |i: usize, c: u8| -> u32 {
                        let x = x0.saturating_add(i32::try_from(i).unwrap_or(i32::MAX));
                        let a = f32::from(c) / 255.0 * alpha * row_clip.at(x);
                        (a * 256.0 + 0.5).clamp(0.0, 256.0) as u32
                    };
                    image_row(tex, row, cov, step, smooth, clear, cover, &mut cols);
                    return;
                }
                for (i, (d, c)) in row.as_chunks_mut::<4>().0.iter_mut().zip(cov).enumerate() {
                    if *c == 0 {
                        continue;
                    }
                    let x = x0.saturating_add(i32::try_from(i).unwrap_or(i32::MAX));
                    let mut a = f32::from(*c) / 255.0 * alpha;
                    if clip.is_some() {
                        a *= row_clip.at(x);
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
                    let inv = 1.0 - sa;
                    for (d, s) in d.iter_mut().zip(s) {
                        let v = s * a * 255.0 + f32::from(*d) * inv;
                        *d = (v + 0.5).clamp(0.0, 255.0) as u8;
                    }
                }
            },
        );
        let each = if wrap {
            25
        } else if smooth {
            10
        } else {
            5
        };
        self.add_work(scan.saturating_add(500), 1);
        self.add_work(painted, each);
        self.add_work(converted.saturating_add(turned_px) as u64, 1);
        self.touch(dirty);
    }

    fn device_polys(&self, path: &Path, ctm: &Matrix) -> Result<Vec<Vec<P>>> {
        let m = concat(ctm, &self.base);
        let max = self.spare_bytes() / STROKE_POINT_BYTES;
        let polys = path
            .transform(&m)
            .flatten_within(TOL, max)
            .ok_or_else(|| too_big("a path", self.max_bytes))?;
        Ok(polys.into_iter().map(|p| p.points).collect())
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
        let mut polys = self.device_polys(path, ctm)?;
        // As for clips: subpaths of under 3 points enclose nothing, and a
        // stray one would only widen the area scanned.
        polys.retain(|p| p.len() >= 3);
        self.paint(&polys, rule, paint.colour.to_srgb(), paint.alpha);
        Ok(())
    }

    fn take_work(&mut self) -> u64 {
        std::mem::take(&mut self.work)
    }

    fn work_room(&mut self, room: u64) {
        self.room = room;
    }

    fn fill_glyph(
        &mut self,
        outline: &Rc<Path>,
        gm: &Matrix,
        ctm: &Matrix,
        paint: &Paint,
    ) -> Result<()> {
        // Glyph space → device pixels; glyph space is 1000 units to the em.
        let m = concat(&concat(gm, ctm), &self.base);
        let [a, b, c, d, e, f] = m;
        if !m.iter().all(|v| v.is_finite())
            || max_scale(&m) * 1000.0 > MAX_CACHED_EM
            || e.abs() > 1e9
            || f.abs() > 1e9
        {
            return self.fill_path(&outline.transform(gm), FillRule::NonZero, ctm, paint);
        }
        let Some(ink) = Ink::new(paint.colour.to_srgb(), paint.alpha) else {
            return Ok(());
        };
        // The origin's whole pixel, and its offset in quarter pixels.
        let quarter = |v: f64| {
            let q = (v * 4.0).round();
            let whole = (q / 4.0).floor();
            (whole as i32, (q - whole * 4.0) as u8)
        };
        let ((ex, qx), (ey, qy)) = (quarter(e), quarter(f));
        let key = (
            Rc::as_ptr(outline) as usize,
            [a.to_bits(), b.to_bits(), c.to_bits(), d.to_bits()],
            qx,
            qy,
        );
        let rows = match self.glyphs.map.get(&key) {
            Some((_, rows)) => Rc::clone(rows),
            None => {
                let at = [a, b, c, d, f64::from(qx) / 4.0, f64::from(qy) / 4.0];
                let polys: Vec<Vec<P>> = outline
                    .transform(&at)
                    .flatten(TOL)
                    .into_iter()
                    .map(|p| p.points)
                    .collect();
                let mut rows = GlyphRows::new();
                let all = IRect::new(i32::MIN / 2, i32::MIN / 2, i32::MAX / 2, i32::MAX / 2);
                let scan = fill(&polys, FillRule::NonZero, all, &mut |y, x0, cov| {
                    rows.push((y, x0, cov.to_vec()));
                });
                // Transforming and flattening the outline, too.
                self.add_work(scan, 1);
                self.add_work(outline.segs.len() as u64, 120);
                let bytes = rows
                    .iter()
                    .map(|r| r.2.len().saturating_add(32))
                    .sum::<usize>();
                if self.glyphs.bytes.saturating_add(bytes) > GLYPH_CACHE_BYTES
                    || self.glyphs.segs.saturating_add(outline.segs.len()) > GLYPH_CACHE_SEGS
                {
                    self.glyphs.clear();
                }
                let rows = Rc::new(rows);
                self.glyphs.bytes = self.glyphs.bytes.saturating_add(bytes);
                self.glyphs.segs = self.glyphs.segs.saturating_add(outline.segs.len());
                self.glyphs
                    .map
                    .insert(key, (Rc::clone(outline), Rc::clone(&rows)));
                rows
            }
        };
        self.paint_rows(&rows, ex, ey, &ink);
        Ok(())
    }

    fn stroke_path(
        &mut self,
        path: &Path,
        style: &StrokeStyle,
        ctm: &Matrix,
        paint: &Paint,
    ) -> Result<()> {
        let polys = self.stroke_polys(path, style, ctm)?;
        self.paint(
            &polys,
            FillRule::NonZero,
            paint.colour.to_srgb(),
            paint.alpha,
        );
        Ok(())
    }

    fn clip_stroke(&mut self, path: &Path, style: &StrokeStyle, ctm: &Matrix) -> Result<()> {
        let polys = self.stroke_polys(path, style, ctm)?;
        self.clip_polys(polys, FillRule::NonZero)
    }

    fn fill_shading(&mut self, sh: &Shading, ctm: &Matrix, alpha: f64) -> Result<()> {
        // A shading can reach anywhere in the clip.
        let mut dirty = Dirty::default();
        dirty.add(self.area().intersect(&self.full()).intersect(&self.win));
        self.touch(dirty);
        self.draw_shading(sh, ctm, alpha);
        Ok(())
    }

    fn fill_tiles(&mut self, tile: &Raster, cell: &Matrix, alpha: f64) -> Result<()> {
        self.draw_raster(tile, cell, [0.0; 3], alpha, true);
        Ok(())
    }

    fn device_area(&self) -> Option<[f64; 4]> {
        let a = self.area();
        Some([
            f64::from(a.x0),
            f64::from(a.y0),
            f64::from(a.x1),
            f64::from(a.y1),
        ])
    }

    fn clip_path(&mut self, path: &Path, rule: FillRule, ctm: &Matrix) -> Result<()> {
        let polys = self.device_polys(path, ctm)?;
        self.clip_polys(polys, rule)
    }

    fn pop_clip(&mut self) {
        if let Some(Some(Clip::Mask(m))) = self.clips.pop() {
            self.mask_bytes = self.mask_bytes.saturating_sub(m.data.len());
        }
        self.refresh_clip();
    }

    fn fill_image(&mut self, image: &Raster, ctm: &Matrix, alpha: f64) -> Result<()> {
        self.draw_raster(image, ctm, [0.0; 3], alpha, false);
        Ok(())
    }

    fn fill_image_mask(&mut self, mask: &Raster, ctm: &Matrix, paint: &Paint) -> Result<()> {
        self.draw_raster(mask, ctm, paint.colour.to_srgb(), paint.alpha, false);
        Ok(())
    }

    fn pixel_matrix(&self) -> Option<Matrix> {
        Some(self.base)
    }

    fn spare_bytes(&self) -> usize {
        self.max_bytes.saturating_sub(self.mask_bytes)
    }

    fn canvas_size(&self) -> Option<(u32, u32)> {
        let p = self.full();
        Some((
            u32::try_from(p.width()).unwrap_or(u32::MAX),
            u32::try_from(p.height()).unwrap_or(u32::MAX),
        ))
    }

    fn window(&self) -> Option<[i32; 4]> {
        let w = self.win;
        Some([w.x0, w.y0, w.x1, w.y1])
    }

    fn begin_group(&mut self, isolated: bool, space: Option<&GroupSpace>) -> bool {
        let rect = self.area().intersect(&self.full()).intersect(&self.win);
        let len = self.data.len();
        if rect.is_empty() {
            return false;
        }
        let spare_dirty = std::mem::take(&mut self.spare_dirty);
        self.add_work(pixels(spare_dirty), 2);
        let layer = match self.spare.take() {
            Some(mut buf) if buf.len() == len => {
                // Clear what the last group left; the rest is clear.
                for row in rect_rows(&mut buf, self.to_canvas(spare_dirty), self.width) {
                    row.fill(0);
                }
                Some(buf)
            }
            _ => None,
        };
        let mut layer = match layer {
            Some(buf) => buf,
            None => {
                let mut buf = Vec::new();
                if len > self.spare_bytes() || buf.try_reserve_exact(len).is_err() {
                    return false;
                }
                buf.resize(len, 0);
                self.add_work(len as u64 / 4, 1);
                self.max_bytes = self.max_bytes.saturating_sub(len);
                buf
            }
        };
        if !isolated {
            self.add_work(pixels(rect), 2);
            // The backdrop, where the group can draw.
            for (from, to) in rows(&self.data, &mut layer, self.to_canvas(rect), self.width) {
                to.copy_from_slice(from);
            }
        }
        let below = std::mem::replace(&mut self.data, layer);
        let project = isolated && space.is_some_and(|s| !s.is_rgb());
        let space = space.unwrap_or_else(|| self.space()).clone();
        self.layers.push(Layer {
            below,
            rect,
            isolated,
            space,
            project,
            knockout: false,
            dirty: Dirty::default(),
        });
        true
    }

    fn knockout_group(&mut self) {
        if let Some(l) = self.layers.last_mut() {
            l.knockout = true;
        }
    }

    fn in_knockout(&self) -> bool {
        self.layers.last().is_some_and(|l| l.knockout)
    }

    fn page_group(&mut self, space: &GroupSpace) {
        self.page_space = space.clone();
    }

    fn end_page_group(&mut self) {
        if !self.page_space.is_rgb() {
            self.add_work(pixels(self.win), 12);
            let (width, backdrop) = (self.width, self.backdrop);
            let space = self.page_space.clone();
            for row in rect_rows(&mut self.data, IRect::new(0, 0, i32::MAX, i32::MAX), width) {
                space.project(row, backdrop);
            }
        }
        if let Some(paper) = self.paper.take() {
            put_on_paper(&mut self.data, paper);
        }
    }

    fn flattens_plain_groups(&self) -> bool {
        true
    }

    fn end_group(&mut self, blend: Blend, alpha: f64, mask: Option<&Rc<Mask>>) {
        self.finish_group(blend, alpha, mask, false);
    }

    fn end_element(&mut self, blend: Blend, alpha: f64) {
        self.finish_group(blend, alpha, None, true);
    }

    fn lazy_soft_masks(&self) -> bool {
        true
    }

    fn set_soft_mask(&mut self, mask: Option<Rc<Mask>>) {
        let same = match (&self.soft, &mask) {
            (Some(a), Some(b)) => Rc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.soft = mask;
            self.refresh_clip();
        }
    }
}

impl DrawDevice {
    /// [`Device::end_group`], and [`Device::end_element`] when `exact`.
    fn finish_group(&mut self, blend: Blend, alpha: f64, mask: Option<&Rc<Mask>>, exact: bool) {
        let Some(layer) = self.layers.pop() else {
            return;
        };
        let mut group = std::mem::replace(&mut self.data, layer.below);
        let alpha = if alpha.is_finite() {
            alpha.clamp(0.0, 1.0) as f32
        } else {
            1.0
        };
        // Outside what was drawn the layer composites to the canvas as it
        // is: skip it.
        let drawn = layer.rect.intersect(&layer.dirty.rect());
        if alpha > 0.0 && !drawn.is_empty() {
            self.add_work(pixels(drawn), if layer.project { 24 } else { 12 });
            // An isolated group with its own Gray or CMYK space shows what
            // it drew as that space can (D188), then composites into the
            // space below.
            if layer.project {
                let to = self.to_canvas(drawn);
                for row in rect_rows(&mut group, to, self.width) {
                    layer.space.project(row, [0; 4]);
                }
            }
            let below = self.space().clone();
            if self.in_knockout() {
                self.knock_layer(&group, drawn, exact, blend, alpha, mask, &below);
            } else {
                self.composite_layer(&group, drawn, layer.isolated, blend, alpha, mask, &below);
            }
            let mut d = Dirty::default();
            d.add(drawn);
            self.touch(d);
        }
        // Keep the buffer for the next group, or give its bytes back.
        if self.spare.is_none() {
            self.spare = Some(group);
            let mut left = layer.dirty;
            if !layer.isolated {
                left.add(layer.rect);
            }
            self.spare_dirty = left.rect();
        } else {
            self.max_bytes = self.max_bytes.saturating_add(group.len());
        }
    }
}

/// Page pixel `(x, y)` as `(column, row)` of a canvas whose top left is
/// page pixel `org`; `None` above or left of it.
fn local(org: (i32, i32), x: i32, y: i32) -> Option<(usize, usize)> {
    let c = usize::try_from(i64::from(x).saturating_sub(i64::from(org.0))).ok()?;
    let r = usize::try_from(i64::from(y).saturating_sub(i64::from(org.1))).ok()?;
    Some((c, r))
}

/// The rows of `rect` in a canvas `width` pixels wide (cut to it).
fn rect_rows(buf: &mut [u8], rect: IRect, width: u32) -> impl Iterator<Item = &mut [u8]> {
    let rect = rect.intersect(&IRect::new(
        0,
        0,
        i32::try_from(width).unwrap_or(i32::MAX),
        i32::MAX,
    ));
    let stride = (width as usize).saturating_mul(4);
    let (x0, x1) = (
        usize::try_from(rect.x0).unwrap_or(0).saturating_mul(4),
        usize::try_from(rect.x1).unwrap_or(0).saturating_mul(4),
    );
    let (y0, y1) = (
        usize::try_from(rect.y0).unwrap_or(0),
        usize::try_from(rect.y1).unwrap_or(0),
    );
    buf.chunks_mut(stride.max(1))
        .take(y1)
        .skip(y0)
        .filter_map(move |r| r.get_mut(x0..x1))
}

/// The rows of `rect` in two canvases `width` pixels wide (cut to them),
/// as matching byte slices.
fn rows<'a>(
    from: &'a [u8],
    to: &'a mut [u8],
    rect: IRect,
    width: u32,
) -> impl Iterator<Item = (&'a [u8], &'a mut [u8])> {
    let rect = rect.intersect(&IRect::new(
        0,
        0,
        i32::try_from(width).unwrap_or(i32::MAX),
        i32::MAX,
    ));
    let stride = (width as usize).saturating_mul(4);
    let (x0, x1) = (
        usize::try_from(rect.x0).unwrap_or(0).saturating_mul(4),
        usize::try_from(rect.x1).unwrap_or(0).saturating_mul(4),
    );
    let (y0, y1) = (
        usize::try_from(rect.y0).unwrap_or(0),
        usize::try_from(rect.y1).unwrap_or(0),
    );
    from.chunks(stride.max(1))
        .zip(to.chunks_mut(stride.max(1)))
        .take(y1)
        .skip(y0)
        .filter_map(move |(f, t)| Some((f.get(x0..x1)?, t.get_mut(x0..x1)?)))
}

/// One in image coordinates fixed at 32.32 (D76).
const FIX_ONE: f64 = 4_294_967_296.0;

/// `v` in 32.32 fixed point, rounded to nearest. Coordinates are clamped as
/// the floating-point path clamps them; far outside the image, every value
/// samples its edge.
fn fix(v: f64) -> i64 {
    if v.is_finite() {
        (v.clamp(-1e9, 1e9) * FIX_ONE).round_ties_even() as i64
    } else {
        0
    }
}

/// Added to a row's start (−2⁻¹² pixel). Where a sample falls exactly on a
/// pixel boundary (an image enlarged 1.5 or 2.5 times, say: every third or
/// fifth device pixel), it takes the pixel before, as pdf.js does along
/// both axes and in every orientation; the floating-point path does the
/// same with [`TIE_EPS`]. A fixed-point step is off by at most 2⁻³³ pixel,
/// which adds up to well under this along any row, so a tie can't land on
/// the pixel after.
const TIE_BIAS: i64 = -(1 << 20);

/// [`TIE_BIAS`] for the floating-point path: the nearest pixel to `x` is
/// `⌊x − TIE_EPS⌋`.
const TIE_EPS: f64 = 1.0 / 4096.0;

/// Coverage 0–255 as a weight 0–256.
// At most 255 · 257 + 128.
#[allow(clippy::arithmetic_side_effects)]
fn weight(c: u8) -> u32 {
    (u32::from(c) * 257 + 128) >> 8
}

/// Where a row of pixels starts in the image, and how far each pixel
/// steps, in 32.32 fixed point.
#[derive(Clone, Copy)]
struct Step {
    x: i64,
    y: i64,
    dx: i64,
    dy: i64,
}

/// A premultiplied RGBA image, sampled with integer arithmetic (D76).
struct Texels<'a> {
    data: &'a [u8],
    w: usize,
    xmax: i64,
    ymax: i64,
}

// Every product below is of a byte and weights of at most 256, bounded in
// the comments; none can overflow `u32`.
#[allow(clippy::arithmetic_side_effects)]
impl Texels<'_> {
    /// Pixel `(x, y)`, clamped to the edges.
    fn px(&self, x: i64, y: i64) -> [u32; 4] {
        let (x, y) = (
            x.clamp(0, self.xmax) as usize,
            y.clamp(0, self.ymax) as usize,
        );
        let at = y.saturating_mul(self.w).saturating_add(x).saturating_mul(4);
        match self.data.get(at..at.saturating_add(4)) {
            Some(&[r, g, b, a]) => [r, g, b, a].map(u32::from),
            _ => [0; 4],
        }
    }

    /// The pixel `(x, y)` (32.32) falls in, with 8 fractional bits.
    fn nearest(&self, x: i64, y: i64) -> [u32; 4] {
        self.px(x >> 32, y >> 32).map(|v| v << 8)
    }

    /// Bilinear between the four pixels around `(x, y)` (32.32, already
    /// moved half a pixel back to pixel centres), with 8 fractional bits.
    fn bilinear(&self, x: i64, y: i64) -> [u32; 4] {
        let (xi, yi) = (x >> 32, y >> 32);
        let inside = xi >= 0 && xi < self.xmax && yi >= 0 && yi < self.ymax;
        let [a, b, c, d] = if inside {
            // Both rows directly, without clamping each pixel.
            let at = (yi as usize)
                .saturating_mul(self.w)
                .saturating_add(xi as usize)
                * 4;
            let below = at.saturating_add(self.w.saturating_mul(4));
            let rgba = |at: usize| match self.data.get(at..at.saturating_add(4)) {
                Some(&[r, g, b, a]) => [r, g, b, a].map(u32::from),
                _ => [0; 4],
            };
            [rgba(at), rgba(at + 4), rgba(below), rgba(below + 4)]
        } else {
            let (x1, y1) = (xi.saturating_add(1), yi.saturating_add(1));
            [
                self.px(xi, yi),
                self.px(x1, yi),
                self.px(xi, y1),
                self.px(x1, y1),
            ]
        };
        lerp4(a, b, c, d, x, y)
    }

    /// [`Self::bilinear`] where all four pixels are inside the image:
    /// both rows read directly, two pixels at a time.
    #[inline(always)]
    fn bilinear_inside(&self, x: i64, y: i64) -> [u32; 4] {
        let (xi, yi) = ((x >> 32) as usize, (y >> 32) as usize);
        let at = (yi * self.w + xi) * 4;
        let below = at + self.w * 4;
        let two = |at: usize| self.data.get(at..).and_then(<[u8]>::first_chunk::<8>);
        let (Some(t), Some(u)) = (two(at), two(below)) else {
            return [0; 4];
        };
        let px = |p: &[u8; 8], k: usize| {
            let [r, g, b, a, ..] = p
                .get(k..)
                .and_then(<[u8]>::first_chunk::<4>)
                .copied()
                .unwrap_or([0; 4]);
            [r, g, b, a].map(u32::from)
        };
        lerp4(px(t, 0), px(t, 4), px(u, 0), px(u, 4), x, y)
    }

    /// Columns `c0..=c1` of the two image rows around `y` (32.32), each
    /// blended at `y`'s fraction, into `out`. Every pixel read must be
    /// inside the image (see [`Self::inside_run`]).
    // Each value ≤ 255 · 256.
    #[allow(clippy::arithmetic_side_effects)]
    fn columns(&self, y: i64, c0: i64, c1: i64, out: &mut Vec<[u32; 4]>) {
        out.clear();
        let ty = ((y >> 24) & 0xff) as u32;
        let (Ok(yi), Ok(c0), Ok(c1)) = (
            usize::try_from(y >> 32),
            usize::try_from(c0),
            usize::try_from(c1),
        ) else {
            return;
        };
        let at = (yi * self.w + c0) * 4;
        let len = (c1 + 1).saturating_sub(c0) * 4;
        let (Some(top), Some(bot)) = (
            self.data.get(at..at + len),
            self.data.get(at + self.w * 4..at + self.w * 4 + len),
        ) else {
            return;
        };
        out.extend(
            top.as_chunks::<4>()
                .0
                .iter()
                .zip(bot.as_chunks::<4>().0)
                .map(|(t, b)| {
                    let mut o = [0u32; 4];
                    for ((o, &t), &b) in o.iter_mut().zip(t).zip(b) {
                        *o = u32::from(t) * (256 - ty) + u32::from(b) * ty;
                    }
                    o
                }),
        );
    }

    /// [`Self::nearest`] where the pixel is inside the image.
    #[inline(always)]
    fn nearest_inside(&self, x: i64, y: i64) -> [u32; 4] {
        let (xi, yi) = ((x >> 32) as usize, (y >> 32) as usize);
        let at = (yi * self.w + xi) * 4;
        match self.data.get(at..).and_then(<[u8]>::first_chunk::<4>) {
            Some(&[r, g, b, a]) => [r, g, b, a].map(|v| u32::from(v) << 8),
            None => [0; 4],
        }
    }

    /// The pixels `lo..hi` of a row of `n`, sampled from `step`, whose
    /// pixel `(x >> 32, y >> 32)` and the `next` pixels after it along
    /// each axis are all inside the image. Samples move linearly along a
    /// row, so these are one run; a row whose coordinates could wrap
    /// around (far outside any real image) has none.
    fn inside_run(&self, step: Step, n: usize, next: i64) -> (usize, usize) {
        let (xlim, ylim) = (
            self.xmax.saturating_sub(next),
            self.ymax.saturating_sub(next),
        );
        let Ok(n64) = i64::try_from(n) else {
            return (0, 0);
        };
        let end = |v: i64, d: i64| d.checked_mul(n64).and_then(|t| v.checked_add(t));
        // Every row read must be in the data.
        let rows = usize::try_from(self.ymax.saturating_add(1)).unwrap_or(0);
        if end(step.x, step.dx).is_none()
            || end(step.y, step.dy).is_none()
            || rows.saturating_mul(self.w).saturating_mul(4) > self.data.len()
        {
            return (0, 0);
        }
        let ok = |i: usize| {
            let (x, y) = step.at(i);
            let (x, y) = (x >> 32, y >> 32);
            x >= 0 && x <= xlim && y >= 0 && y <= ylim
        };
        let lo = (0..n).find(|&i| ok(i)).unwrap_or(n);
        let hi = (lo..n).rev().find(|&i| ok(i)).map_or(lo, |i| i + 1);
        (lo, hi)
    }
}

/// Between two columns of [`Texels::columns`] at the fraction of `x`
/// (32.32), with 8 fractional bits: [`lerp4`] blending the other way round.
// a, b ≤ 255 · 256; v ≤ 255 · 65536.
#[allow(clippy::arithmetic_side_effects)]
#[inline(always)]
fn lerp2(a: [u32; 4], b: [u32; 4], x: i64) -> [u32; 4] {
    let tx = ((x >> 24) & 0xff) as u32;
    let mut o = [0u32; 4];
    for ((o, a), b) in o.iter_mut().zip(a).zip(b) {
        *o = (a * (256 - tx) + b * tx + 128) >> 8;
    }
    o
}

/// Bilinear between pixels `a` `b` (top) and `c` `d` (below) at the
/// fractions of `(x, y)` (32.32), with 8 fractional bits.
// top, bot ≤ 255 · 256; v ≤ 255 · 65536.
#[allow(clippy::arithmetic_side_effects)]
#[inline(always)]
fn lerp4(a: [u32; 4], b: [u32; 4], c: [u32; 4], d: [u32; 4], x: i64, y: i64) -> [u32; 4] {
    // Weights 0–255 from the top byte of the fraction.
    let (tx, ty) = (((x >> 24) & 0xff) as u32, ((y >> 24) & 0xff) as u32);
    let mut o = [0u32; 4];
    for ((((o, a), b), c), d) in o.iter_mut().zip(a).zip(b).zip(c).zip(d) {
        let top = a * (256 - tx) + b * tx;
        let bot = c * (256 - tx) + d * tx;
        let v = top * (256 - ty) + bot * ty;
        *o = (v + 128) >> 8;
    }
    o
}

impl Step {
    /// The sample for pixel `i` of the row: `i` steps on, wrapping as
    /// stepping one at a time would.
    #[allow(clippy::cast_possible_wrap)]
    fn at(self, i: usize) -> (i64, i64) {
        let i = i as i64;
        (
            self.x.wrapping_add(self.dx.wrapping_mul(i)),
            self.y.wrapping_add(self.dy.wrapping_mul(i)),
        )
    }
}

/// The RGBA image `data`, `w` wide, with its rows as columns: pixel
/// `(x, y)` goes to `(y, x)`. `None` when that takes more than `spare`
/// bytes.
#[allow(clippy::arithmetic_side_effects)] // offsets within `data`
fn turn(data: &[u8], w: usize, spare: usize) -> Option<Vec<u8>> {
    // Squares small enough for their rows to stay in the cache together.
    const SIDE: usize = 16;
    let from = data.as_chunks::<4>().0;
    let h = from.len().checked_div(w)?;
    let mut out = Vec::new();
    if data.len() > spare || out.try_reserve_exact(w * h * 4).is_err() {
        return None;
    }
    out.resize(w * h * 4, 0);
    let to = out.as_chunks_mut::<4>().0;
    // `SIDE` image columns make `SIDE` rows of the result.
    for (x0, band) in (0..w).step_by(SIDE).zip(to.chunks_mut((SIDE * h).max(1))) {
        turn_band::<SIDE>(from, (w, h), x0, band);
    }
    Some(out)
}

/// `SIDE` columns of the image `from`, or what is left of them, from `x0`
/// on, as rows.
#[inline(never)]
#[allow(clippy::arithmetic_side_effects)] // `w · h · 4` was allocated
fn turn_band<const SIDE: usize>(
    from: &[[u8; 4]],
    (w, h): (usize, usize),
    x0: usize,
    band: &mut [[u8; 4]],
) {
    for (y0, rows) in (0..h).step_by(SIDE).zip(from.chunks(SIDE * w)) {
        for (x, line) in (x0..w).zip(band.chunks_exact_mut(h)) {
            let column = rows.iter().skip(x).step_by(w);
            for (d, s) in line.iter_mut().skip(y0).zip(column) {
                *d = *s;
            }
        }
    }
}

/// Composite the premultiplied pixels of `data` over the opaque pixel
/// `paper` (§11.4.7, D266).
fn put_on_paper(data: &mut [u8], paper: [u8; 4]) {
    for px in data.as_chunks_mut::<4>().0 {
        match px[3] {
            0 => *px = paper,
            255 => {}
            a => {
                let left = 255u32.saturating_sub(u32::from(a));
                for (c, p) in px.iter_mut().zip(paper) {
                    let under = div255(u32::from(p).saturating_mul(left).saturating_add(127));
                    *c = c.saturating_add(under as u8);
                }
            }
        }
    }
}

/// `x / 255` for any `x`, as a multiply and shift (exact for all `u32`).
#[allow(clippy::arithmetic_side_effects)]
#[inline(always)]
fn div255(x: u32) -> u32 {
    ((u64::from(x) * 0x8080_8081) >> 39) as u32
}

/// Draw one row of an image (D76): pixel `i` covers `cov[i]`, weighed by
/// `cover` (0–256, with alpha and clip), and samples the image at `step`
/// advanced `i` times. Integer throughout; within one level of the
/// floating-point path. The row is drawn in three runs (D158): pixels whose
/// samples need clamping to the image's edges, those that don't, and the
/// rest, each with the sampling and the coverage chosen once. In `clear`,
/// `cover` is 256 wherever `cov` is 255.
#[allow(clippy::too_many_arguments)]
fn image_row(
    tex: &Texels<'_>,
    row: &mut [u8],
    cov: &[u8],
    step: Step,
    smooth: bool,
    clear: (usize, usize),
    cover: impl Fn(usize, u8) -> u32,
    cols: &mut Vec<[u32; 4]>,
) {
    let px = row.as_chunks_mut::<4>().0;
    let n = px.len().min(cov.len());
    let (px, cov) = (
        px.get_mut(..n).unwrap_or_default(),
        cov.get(..n).unwrap_or_default(),
    );
    let (lo, hi) = tex.inside_run(step, n, i64::from(smooth));
    let (px, inner) = px.split_at_mut(lo);
    let (inner, after) = inner.split_at_mut(hi.saturating_sub(lo));
    let (cov, cin) = cov.split_at(lo);
    let (cin, cafter) = cin.split_at(hi.saturating_sub(lo));
    if smooth {
        image_run(px, cov, 0, step, &cover, |x, y| tex.bilinear(x, y));
        // Along an unrotated row every sample is between the same two image
        // rows, at the same fraction: blend those rows once per column, and
        // each pixel between two columns. Bilinear is the same either way
        // round, exactly, as nothing is rounded until the end. Not where
        // the image is reduced by more than two, which would blend columns
        // no pixel uses.
        if step.dy == 0 && hi > lo && step.dx.unsigned_abs() <= 2 << 32 {
            let (xa, y) = step.at(lo);
            let xb = step.at(hi.saturating_sub(1)).0;
            let (c0, c1) = ((xa.min(xb) >> 32), (xa.max(xb) >> 32).saturating_add(1));
            tex.columns(y, c0, c1, cols);
            // The first stretch of full coverage where nothing else
            // weighs on it (most of most images): no coverage to work out.
            let to = clear.1.saturating_sub(lo).min(cin.len());
            let from = clear.0.saturating_sub(lo).min(to);
            let part = cin.get(from..to).unwrap_or_default();
            let skip = part.iter().position(|&c| c == 255).unwrap_or(part.len());
            let run = run_of(part.get(skip..).unwrap_or_default(), 255);
            let from = from.saturating_add(skip);
            let to = from.saturating_add(run);
            let (before, rest) = inner.split_at_mut(from);
            let (full, rest) = rest.split_at_mut(run);
            lerp_part(before, cin, lo, step, &cover, cols, c0);
            let x = step.at(lo.saturating_add(from)).0;
            lerp_run(full, cols, c0, x, step.dx);
            let cin = cin.get(to..).unwrap_or_default();
            let first = lo.saturating_add(to);
            lerp_part(rest, cin, first, step, &cover, cols, c0);
        } else {
            image_run(inner, cin, lo, step, &cover, |x, y| {
                tex.bilinear_inside(x, y)
            });
        }
        image_run(after, cafter, hi, step, &cover, |x, y| tex.bilinear(x, y));
    } else {
        image_run(px, cov, 0, step, &cover, |x, y| tex.nearest(x, y));
        image_run(inner, cin, lo, step, &cover, |x, y| {
            tex.nearest_inside(x, y)
        });
        image_run(after, cafter, hi, step, &cover, |x, y| tex.nearest(x, y));
    }
}

/// Draw pixels `first..` of a row from `sample` (see [`image_row`]).
// `first + i` is a place in the row.
#[allow(clippy::arithmetic_side_effects)]
#[inline(always)]
fn image_run(
    px: &mut [[u8; 4]],
    cov: &[u8],
    first: usize,
    step: Step,
    cover: &impl Fn(usize, u8) -> u32,
    sample: impl Fn(i64, i64) -> [u32; 4],
) {
    let (mut x, mut y) = step.at(first);
    for (i, (d, &c)) in px.iter_mut().zip(cov).enumerate() {
        let (sx, sy) = (x, y);
        x = x.wrapping_add(step.dx);
        y = y.wrapping_add(step.dy);
        if c == 0 {
            continue;
        }
        let ka = cover(first + i, c);
        if ka == 0 {
            continue;
        }
        over(d, sample(sx, sy), ka);
    }
}

/// Composite the sample `s` at weight `ka` (1–256) over `d`.
// Bounds as in `Texels`: s ≤ 255 · 256, ka ≤ 256, so src ≤ 255 · 65536 and
// d · inv ≤ 255 · 255 · 65536 < 2³², all in `u32`.
#[allow(clippy::arithmetic_side_effects)]
#[inline(always)]
fn over(d: &mut [u8; 4], s: [u32; 4], ka: u32) {
    const OPAQUE: u32 = 255 << 8;
    if ka == 256 && s[3] == OPAQUE {
        *d = s.map(|s| ((s + 128) >> 8) as u8);
        return;
    }
    // Source and what's left of the destination, in 65536ths of a level.
    let src = s.map(|s| s * ka);
    if src[3] == 0 {
        return;
    }
    let inv = (255 << 16) - src[3].min(255 << 16);
    for (d, src) in d.iter_mut().zip(src) {
        let v = (src + div255(u32::from(*d) * inv) + 32768) >> 16;
        *d = v.min(255) as u8;
    }
}

/// The sample at `x` (32.32) between two of [`Texels::columns`], the first
/// of them column `c0`.
#[inline(always)]
fn lerp2_at(cols: &[[u32; 4]], c0: i64, x: i64) -> [u32; 4] {
    let at = usize::try_from((x >> 32).saturating_sub(c0)).unwrap_or(usize::MAX);
    match cols.get(at..).and_then(<[[u32; 4]]>::first_chunk::<2>) {
        Some(&[a, b]) => lerp2(a, b, x),
        None => [0; 4],
    }
}

/// [`image_run`] along an unrotated row, between two of `cols`: out of line,
/// as a row has two stretches of it.
#[inline(never)]
fn lerp_part(
    px: &mut [[u8; 4]],
    cov: &[u8],
    first: usize,
    step: Step,
    cover: &impl Fn(usize, u8) -> u32,
    cols: &[[u32; 4]],
    c0: i64,
) {
    image_run(px, cov, first, step, cover, |x, _| lerp2_at(cols, c0, x));
}

/// [`lerp_run`] with the four channels in lanes.
#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
#[allow(clippy::arithmetic_side_effects)]
fn lerp_run(px: &mut [[u8; 4]], cols: &[[u32; 4]], c0: i64, mut x: i64, dx: i64) {
    use core::arch::wasm32::{
        u8x16_narrow_i16x8, u16x8_narrow_i32x4, u32x4, u32x4_add, u32x4_extract_lane, u32x4_mul,
        u32x4_shr, u32x4_splat,
    };
    for d in px {
        let at = usize::try_from((x >> 32).saturating_sub(c0)).unwrap_or(usize::MAX);
        let tx = ((x >> 24) & 0xff) as u32;
        x = x.wrapping_add(dx);
        let Some(&[a, b]) = cols.get(at..).and_then(<[[u32; 4]]>::first_chunk::<2>) else {
            continue;
        };
        let [a0, a1, a2, a3] = a;
        let [b0, b1, b2, b3] = b;
        let half = u32x4_splat(128);
        let v = u32x4_add(
            u32x4_mul(u32x4(a0, a1, a2, a3), u32x4_splat(256 - tx)),
            u32x4_mul(u32x4(b0, b1, b2, b3), u32x4_splat(tx)),
        );
        let v = u32x4_shr(u32x4_add(v, half), 8);
        if u32x4_extract_lane::<3>(v) == 255 << 8 {
            let w = u32x4_shr(u32x4_add(v, half), 8);
            let w = u16x8_narrow_i32x4(w, w);
            *d = u32x4_extract_lane::<0>(u8x16_narrow_i16x8(w, w)).to_le_bytes();
        } else {
            let s = [
                u32x4_extract_lane::<0>(v),
                u32x4_extract_lane::<1>(v),
                u32x4_extract_lane::<2>(v),
                u32x4_extract_lane::<3>(v),
            ];
            over(d, s, 256);
        }
    }
}

/// [`image_run`] at weight 256, along an unrotated row from `x`.
#[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
fn lerp_run(px: &mut [[u8; 4]], cols: &[[u32; 4]], c0: i64, mut x: i64, dx: i64) {
    for d in px {
        over(d, lerp2_at(cols, c0, x), 256);
        x = x.wrapping_add(dx);
    }
}

/// Blend straight `rgb` at coverage `a` over premultiplied pixel `d`.
fn blend(d: &mut [u8], rgb: [f32; 3], a: f32) {
    let inv = 1.0 - a;
    for (d, s) in d.iter_mut().zip(rgb.iter().chain(std::iter::once(&1.0f32))) {
        let v = s * a * 255.0 + f32::from(*d) * inv;
        *d = (v + 0.5).clamp(0.0, 255.0) as u8;
    }
}

/// Where a point lies along an axial shading (0 to 1 between its ends).
fn axial_s(coords: &[f64; 4], x: f64, y: f64) -> f64 {
    let [x0, y0, x1, y1] = *coords;
    let (dx, dy) = (x1 - x0, y1 - y0);
    let d = dx * dx + dy * dy;
    if d == 0.0 {
        return 0.0;
    }
    ((x - x0) * dx + (y - y0) * dy) / d
}

/// The largest `s` whose circle passes through (x, y) with a radius of
/// at least 0, preferring `s` in 0–1 or on an extended side (§8.7.4.5.4).
fn radial_s(c: &[f64; 6], ext: (bool, bool), x: f64, y: f64) -> Option<f64> {
    let [x0, y0, r0, x1, y1, r1] = *c;
    let (cdx, cdy, dr) = (x1 - x0, y1 - y0, r1 - r0);
    let (px, py) = (x - x0, y - y0);
    let a = cdx * cdx + cdy * cdy - dr * dr;
    let b = px * cdx + py * cdy + r0 * dr;
    let cc = px * px + py * py - r0 * r0;
    let ok = |s: f64| {
        r0 + s * dr >= 0.0 && (0.0..=1.0).contains(&s) || (s < 0.0 && ext.0) || (s > 1.0 && ext.1)
    };
    let ok = |s: f64| s.is_finite() && ok(s) && r0 + s * dr >= 0.0;
    if a.abs() < 1e-12 {
        if b == 0.0 {
            return None;
        }
        let s = cc / (2.0 * b);
        return ok(s).then_some(s);
    }
    let disc = b * b - a * cc;
    if disc < 0.0 {
        return None;
    }
    let sq = disc.sqrt();
    let (s1, s2) = ((b + sq) / a, (b - sq) / a);
    let (hi, lo) = if s1 >= s2 { (s1, s2) } else { (s2, s1) };
    if ok(hi) {
        Some(hi)
    } else if ok(lo) {
        Some(lo)
    } else {
        None
    }
}

/// A shortcut's answer for one pixel: the table entry (or none drawn),
/// or unsure, when the exact path must decide.
#[derive(Debug, Clone, Copy)]
enum Quick {
    Sure(Option<usize>),
    Unsure,
}

/// An axial shading's `s` as one affine function of the device pixel
/// centre, `s = a·x + b·y + c`, for the pixels of `area`: two products
/// instead of mapping to shading space and dividing (render-speed plan
/// 1.5). It rounds differently from [`axial_s`], by at most `err`, a
/// bound with a wide margin from the magnitudes of the terms both sum.
#[derive(Debug, Clone, Copy)]
struct AxialAffine {
    a: f64,
    b: f64,
    c: f64,
    err: f64,
}

impl AxialAffine {
    fn new(coords: &[f64; 4], inv: &Matrix, area: IRect) -> Option<AxialAffine> {
        let [x0, y0, x1, y1] = *coords;
        let (dx, dy) = (x1 - x0, y1 - y0);
        let d = dx * dx + dy * dy;
        if d == 0.0 || !d.is_finite() {
            return None;
        }
        let a = (inv[0] * dx + inv[1] * dy) / d;
        let b = (inv[2] * dx + inv[3] * dy) / d;
        let c = ((inv[4] - x0) * dx + (inv[5] - y0) * dy) / d;
        // The largest term either sum adds, over the area's corners (each
        // is an absolute affine value, largest at a corner).
        let mut mag: f64 = 0.0;
        for px in [f64::from(area.x0), f64::from(area.x1)] {
            for py in [f64::from(area.y0), f64::from(area.y1)] {
                let pu = (inv[0] * px).abs() + (inv[2] * py).abs() + inv[4].abs() + x0.abs();
                let pv = (inv[1] * px).abs() + (inv[3] * py).abs() + inv[5].abs() + y0.abs();
                let exact = (pu * dx.abs() + pv * dy.abs()) / d;
                let affine = (a * px).abs() + (b * py).abs() + c.abs();
                mag = mag.max(exact + affine);
            }
        }
        // Each side is a few roundings of terms up to `mag`: 1e-12 is
        // thousands of times their error.
        let err = mag * 1e-12 + 1e-300;
        [a, b, c, err]
            .iter()
            .all(|v| v.is_finite())
            .then_some(AxialAffine { a, b, c, err })
    }

    #[inline(always)]
    fn along(&self, px: f64, py: f64) -> f64 {
        self.a * px + self.b * py + self.c
    }
}

/// What an axial or radial shading is drawn with a row at a time (D79):
/// the canvas, the clip, and the colour table both as colours and as
/// opaque pixels.
struct ShadeRows<'a> {
    area: IRect,
    /// The page pixel at the canvas's top left.
    org: (i32, i32),
    /// Device pixels → shading space.
    inv: Matrix,
    alpha: f32,
    clip: Option<&'a Clip>,
    width: usize,
    lut: &'a Lut<'a>,
    data: Vec<u8>,
}

/// A shading's colour table, as colours and as opaque pixels, filled as
/// entries are first used (D79): building all [`LUT_SIZE`] entries for
/// every small shading drawn (with a tint transform each) was a seventh
/// of drawing some pages. Entries are computed exactly as before.
struct Lut<'a> {
    sh: &'a Shading,
    t: (f64, f64),
    /// Whether the shading has a table at all.
    on: bool,
    cells: std::cell::RefCell<(Vec<Option<LutEntry>>, Vec<f64>)>,
}

type LutEntry = (Option<[f32; 3]>, Option<[u8; 3]>);

impl Lut<'_> {
    fn get(&self, i: usize) -> LutEntry {
        if !self.on || i >= LUT_SIZE {
            return (None, None);
        }
        let mut cells = self.cells.borrow_mut();
        let (table, buf) = &mut *cells;
        if table.is_empty() {
            table.resize(LUT_SIZE, None);
        }
        if let Some(Some(e)) = table.get(i) {
            return *e;
        }
        let c = self.sh.lut_entry(self.t.0, self.t.1, i, buf);
        let e = (
            c,
            c.map(|c| c.map(|v| (v * 255.0 + 0.5).clamp(0.0, 255.0) as u8)),
        );
        if let Some(slot) = table.get_mut(i) {
            *slot = Some(e);
        }
        e
    }
}

/// The table entry for `t` of the range `t0` to `t1`.
fn table_index(t: f64, (t0, t1): (f64, f64)) -> usize {
    let span = t1 - t0;
    let f = if span == 0.0 { 0.0 } else { (t - t0) / span };
    (f.clamp(0.0, 1.0) * (LUT_SIZE - 1) as f64 + 0.5) as usize
}

/// From how far along an axial or radial shading a pixel is, `s`, to its
/// table entry.
struct Steps {
    /// What `s` of 0 and 1 stand for.
    t: (f64, f64),
    extend: (bool, bool),
    /// The table's range.
    range: (f64, f64),
    /// The entries below 0 and above 1.
    ends: (Option<usize>, Option<usize>),
    /// Entries per unit of `t`, and how far off a position may be for an
    /// exact `s`.
    scale: f64,
    slack: f64,
}

impl Steps {
    fn new(t: (f64, f64), extend: (bool, bool), range: (f64, f64)) -> Steps {
        let span = range.1 - range.0;
        let scale = if span == 0.0 {
            0.0
        } else {
            (LUT_SIZE - 1) as f64 / span
        };
        let dt = t.1 - t.0;
        let mut steps = Steps {
            t,
            extend,
            range,
            ends: (None, None),
            scale,
            slack: 1e-12 * (t.0.abs() + dt.abs() + range.0.abs()) * scale.abs() + 1e-9,
        };
        steps.ends = (steps.entry(-1.0), steps.entry(2.0));
        steps
    }

    fn index(&self, t: f64) -> usize {
        table_index(t, self.range)
    }

    /// The entry of `s`.
    fn entry(&self, s: f64) -> Option<usize> {
        if (s < 0.0 && !self.extend.0) || (s > 1.0 && !self.extend.1) {
            return None;
        }
        Some(self.index(self.t.0 + s.clamp(0.0, 1.0) * (self.t.1 - self.t.0)))
    }

    /// The entry of an `s` that may be off by `err`. Below 0 and above 1 it
    /// is constant. Between, the table position `t` reaches is worked out
    /// with a product for the division, and trusted only when it is further
    /// from a step than the roundings of `s` and of the product could move
    /// it.
    #[inline]
    fn quick(&self, s: f64, err: f64) -> Quick {
        if s + err < 0.0 {
            return Quick::Sure(self.ends.0);
        }
        if s - err > 1.0 {
            return Quick::Sure(self.ends.1);
        }
        if s - err < 0.0 || s + err > 1.0 || !self.scale.is_finite() {
            return Quick::Unsure;
        }
        let dt = self.t.1 - self.t.0;
        let slack = err * (dt * self.scale).abs() + self.slack;
        let pos = (self.t.0 + s * dt - self.range.0) * self.scale + 0.5;
        // Truncation is the floor here: below 0 is unsure.
        let k = pos.min((LUT_SIZE - 1) as f64) as usize;
        let frac = pos - k as f64;
        if !(pos >= 0.0 && frac > slack && frac < 1.0 - slack) {
            return Quick::Unsure;
        }
        Quick::Sure(Some(k))
    }
}

/// A radial shading whose circles share a centre, as most do. The circle
/// through a point has its distance from the centre as radius, so
/// `s = (d − r0) / (r1 − r0)`: a root, where [`radial_s`] solves for two and
/// divides (D258).
struct Concentric {
    centre: (f64, f64),
    r0: f64,
    /// `1 / (r1 − r0)`.
    per: f64,
    inv: Matrix,
    /// How far `along` may be from `radial_s` over the area.
    err: f64,
}

impl Concentric {
    fn new(&[x0, y0, r0, x1, y1, r1]: &[f64; 6], inv: &Matrix, area: IRect) -> Option<Concentric> {
        let dr = r1 - r0;
        // `radial_s` takes another way for circles of nearly one size.
        let usual = x0 == x1 && y0 == y1 && dr * dr >= 1e-12 && r0 >= 0.0 && r1 >= 0.0;
        // The longest distance is at a corner, and at most this.
        let far = |a: f64, b: f64, c: f64, from: f64| {
            let x = f64::from(area.x0).abs().max(f64::from(area.x1).abs());
            let y = f64::from(area.y0).abs().max(f64::from(area.y1).abs());
            (a * x).abs() + (b * y).abs() + (c - from).abs()
        };
        let most = far(inv[0], inv[2], inv[4], x0) + far(inv[1], inv[3], inv[5], y0);
        // `radial_s` takes the root of `dr² · (r0² + (d² − r0²))`, whose
        // roundings are of `r0²` and `d²`: over `d`, they are small unless
        // the point is close to the centre next to `r0`, where `along`
        // gives no answer.
        let c = Concentric {
            centre: (x0, y0),
            r0,
            per: 1.0 / dr,
            inv: *inv,
            err: (most + r0 * 1e3) / dr.abs() * 1e-12,
        };
        (usual && (most * most).is_finite() && c.err.is_finite()).then_some(c)
    }

    /// `radial_s` at the pixel centre `(px, py)`, off by at most `err`, or
    /// NaN.
    #[inline(always)]
    fn along(&self, px: f64, py: f64) -> f64 {
        let inv = &self.inv;
        let x = inv[0] * px + inv[2] * py + inv[4] - self.centre.0;
        let y = inv[1] * px + inv[3] * py + inv[5] - self.centre.1;
        let d = (x * x + y * y).sqrt();
        if d >= self.r0 * 1e-3 {
            (d - self.r0) * self.per
        } else {
            f64::NAN
        }
    }
}

/// The short way to how far along a shading a pixel is, off by at most
/// `err`.
enum Along {
    Line(AxialAffine),
    Round(Concentric),
    /// None: every pixel goes the long way.
    Unknown,
}

impl Along {
    fn err(&self) -> f64 {
        match self {
            Along::Line(l) => l.err,
            Along::Round(c) => c.err,
            Along::Unknown => 0.0,
        }
    }
}

/// Paint each pixel of `r.area` with the table entry `index` gives at its
/// centre (in shading space), or leave it. The same arithmetic as the
/// per-pixel path, so the output is the same; each row's pixels and clip
/// are worked out once, and opaque pixels come straight from the table.
///
/// `steps` takes the entry from `along` when it is sure to be the one
/// `index` gives. `along` is worked out for many pixels at a time, which
/// vectorizes (D258).
fn shade_rows(
    r: &mut ShadeRows<'_>,
    steps: &Steps,
    index: &dyn Fn(f64, f64) -> Option<usize>,
    along: &Along,
) {
    let ShadeRows {
        area,
        org,
        inv,
        alpha,
        clip,
        width,
        lut,
        data,
    } = r;
    let mut last: Option<(usize, LutEntry)> = None;
    // Pixels at a time: their places along the shading.
    const BLOCK: usize = 64;
    let nth: [f64; BLOCK] = std::array::from_fn(|i| i as f64);
    let mut places = [f64::NAN; BLOCK];
    for y in area.y0..area.y1 {
        let (Some((x0, yu)), Some((x1, _))) = (local(*org, area.x0, y), local(*org, area.x1, y))
        else {
            continue;
        };
        let row_clip = RowClip::new(*clip, y);
        let solid = row_clip.solid();
        let start = yu.saturating_mul(*width);
        let span =
            start.saturating_add(x0).saturating_mul(4)..start.saturating_add(x1).saturating_mul(4);
        let Some(row) = data.get_mut(span) else {
            continue;
        };
        let py = f64::from(y) + 0.5;
        let mut from = area.x0;
        for px in row.as_chunks_mut::<4>().0.chunks_mut(places.len()) {
            let first = f64::from(from) + 0.5;
            let to = places.iter_mut().zip(&nth).take(px.len());
            match along {
                Along::Line(l) => to.for_each(|(s, i)| *s = l.along(first + i, py)),
                Along::Round(c) => to.for_each(|(s, i)| *s = c.along(first + i, py)),
                Along::Unknown => {}
            }
            let here = (from..).zip(px).zip(&places);
            for ((x, d), s) in here {
                let mut a = *alpha;
                if x < solid.0 || x >= solid.1 {
                    a *= row_clip.at(x);
                    if a <= 0.0 {
                        continue;
                    }
                }
                let k = match steps.quick(*s, along.err()) {
                    Quick::Sure(k) => k,
                    Quick::Unsure => {
                        let px = f64::from(x) + 0.5;
                        let u = inv[0] * px + inv[2] * py + inv[4];
                        let v = inv[1] * px + inv[3] * py + inv[5];
                        index(u, v)
                    }
                };
                let Some(k) = k else {
                    continue;
                };
                // Neighbouring pixels mostly share an entry.
                let (rgb, opaque) = match last {
                    Some((lk, e)) if lk == k => e,
                    _ => {
                        let e = lut.get(k);
                        last = Some((k, e));
                        e
                    }
                };
                if a >= 1.0 {
                    if let Some([r, g, b]) = opaque {
                        *d = [r, g, b, 255];
                    }
                } else if let Some(rgb) = rgb {
                    blend(d, rgb, a);
                }
            }
            from = from.saturating_add(BLOCK as i32);
        }
    }
}

impl DrawDevice {
    /// Paint a shading over the clip (#120). Parametric shadings evaluate
    /// each pixel centre; meshes and patches fill colour triangles by
    /// pixel centre, without anti-aliasing, so shared edges leave no seams.
    #[allow(clippy::too_many_lines)]
    fn draw_shading(&mut self, sh: &Shading, ctm: &Matrix, alpha: f64) {
        let alpha = if alpha.is_finite() {
            alpha.clamp(0.0, 1.0) as f32
        } else {
            1.0
        };
        // Each pixel is worked out on its own, so the window's pixels are
        // the only ones needed.
        let area = self.area().intersect(&self.win);
        if alpha <= 0.0 || area.is_empty() {
            return;
        }
        let m = concat(ctm, &self.base);
        let det = m[0] * m[3] - m[1] * m[2];
        if !(det.is_finite() && det.abs() > 1e-12) {
            return;
        }
        let inv = [
            m[3] / det,
            -m[1] / det,
            -m[2] / det,
            m[0] / det,
            (m[2] * m[5] - m[3] * m[4]) / det,
            (m[1] * m[4] - m[0] * m[5]) / det,
        ];
        let (t0, t1) = sh.t_range;
        // Working out one colour from the shading's inputs.
        let colour_cost = sh
            .function
            .as_ref()
            .map_or(0, |f| f.cost())
            .saturating_add(sh.cs.cost());
        // Table entries are worked out as pixels need them.
        self.add_work(
            (LUT_SIZE as u64)
                .min(pixels(area))
                .saturating_mul(colour_cost),
            1,
        );
        // Meshes count as they go, and stop once over (their caller's next
        // `spend` fails).
        let room = self.room.saturating_sub(self.work);
        let mut spent = 0u64;
        let lut = Lut {
            sh,
            t: (t0, t1),
            on: sh.function.is_some() && !matches!(sh.kind, Kind::Function { .. }),
            cells: std::cell::RefCell::new((Vec::new(), Vec::new())),
        };
        let look = |t: f64| -> Option<[f32; 3]> { lut.get(table_index(t, (t0, t1))).0 };
        let w = self.width as usize;
        let org = self.org();
        let clip = self.eff.as_ref();
        // Axial and radial shadings go a row at a time (D79).
        let mut rows = ShadeRows {
            area,
            org,
            inv,
            alpha,
            clip,
            width: w,
            lut: &lut,
            data: Vec::new(),
        };
        if matches!(sh.kind, Kind::Axial { .. } | Kind::Radial { .. }) {
            rows.data = std::mem::take(&mut self.data);
        }
        let data = &mut self.data;
        let mut put = |x: i32, y: i32, rgb: [f32; 3]| {
            let mut a = alpha;
            if let Some(c) = &clip {
                a *= c.at(x, y);
                if a <= 0.0 {
                    return;
                }
            }
            let Some((xu, yu)) = local(org, x, y) else {
                return;
            };
            let at = yu.saturating_mul(w).saturating_add(xu).saturating_mul(4);
            if let Some(d) = data.get_mut(at..at.saturating_add(4)) {
                if a >= 1.0 {
                    // Opaque: the colour itself, as `blend` would round it.
                    let [r, g, b] = rgb.map(|v| (v * 255.0 + 0.5).clamp(0.0, 255.0) as u8);
                    d.copy_from_slice(&[r, g, b, 255]);
                } else {
                    blend(d, rgb, a);
                }
            }
        };
        // Generic rather than `dyn`, so each kind's loop inlines (#121: soft
        // masks are often a page-sized shading).
        fn per_pixel(
            area: IRect,
            inv: &Matrix,
            put: &mut impl FnMut(i32, i32, [f32; 3]),
            f: &mut impl FnMut(f64, f64) -> Option<[f32; 3]>,
        ) {
            for y in area.y0..area.y1 {
                for x in area.x0..area.x1 {
                    let (px, py) = (f64::from(x) + 0.5, f64::from(y) + 0.5);
                    let u = inv[0] * px + inv[2] * py + inv[4];
                    let v = inv[1] * px + inv[3] * py + inv[5];
                    if let Some(c) = f(u, v) {
                        put(x, y, c);
                    }
                }
            }
        }
        match &sh.kind {
            Kind::Function { domain, matrix } => {
                let md = matrix[0] * matrix[3] - matrix[1] * matrix[2];
                if !(md.is_finite() && md.abs() > 1e-12) {
                    return;
                }
                let mi = [
                    matrix[3] / md,
                    -matrix[1] / md,
                    -matrix[2] / md,
                    matrix[0] / md,
                    (matrix[2] * matrix[5] - matrix[3] * matrix[4]) / md,
                    (matrix[1] * matrix[4] - matrix[0] * matrix[5]) / md,
                ];
                let [x0, x1, y0, y1] = *domain;
                let mut buf = Vec::new();
                // The function runs at every pixel: draw only the rows the
                // work limit has room for.
                let row = (area.width() as u64).saturating_mul(colour_cost.saturating_add(40));
                let rows = room.checked_div(row).unwrap_or(room);
                let rows = i32::try_from(rows.saturating_add(1)).unwrap_or(i32::MAX);
                let area = IRect {
                    y1: area.y1.min(area.y0.saturating_add(rows)),
                    ..area
                };
                spent = (area.height() as u64).saturating_mul(row);
                per_pixel(area, &inv, &mut put, &mut |u, v| {
                    let (a, b) = crate::content::transform(&mi, u, v);
                    if a < x0.min(x1) || a > x0.max(x1) || b < y0.min(y1) || b > y0.max(y1) {
                        return None;
                    }
                    sh.rgb(&[a, b], &mut buf).map(|c| c.map(|v| v as f32))
                });
            }
            Kind::Axial { coords, t, extend } => {
                spent = pixels(area).saturating_mul(10);
                let steps = Steps::new(*t, *extend, (t0, t1));
                let exact = |u: f64, v: f64| steps.entry(axial_s(coords, u, v));
                let along =
                    AxialAffine::new(coords, &inv, area).map_or(Along::Unknown, Along::Line);
                shade_rows(&mut rows, &steps, &exact, &along);
            }
            Kind::Radial { coords, t, extend } => {
                spent = pixels(area).saturating_mul(20);
                let steps = Steps::new(*t, *extend, (t0, t1));
                let exact = |u: f64, v: f64| {
                    let s = radial_s(coords, *extend, u, v)?;
                    Some(steps.index(t.0 + s.clamp(0.0, 1.0) * (t.1 - t.0)))
                };
                let along =
                    Concentric::new(coords, &inv, area).map_or(Along::Unknown, Along::Round);
                shade_rows(&mut rows, &steps, &exact, &along);
            }
            Kind::Triangles(tris) => {
                let mut buf = Vec::new();
                // Without a function the corners' colours are converted.
                let each = if sh.function.is_some() {
                    100
                } else {
                    colour_cost.saturating_mul(3).saturating_add(100)
                };
                for tri in tris {
                    if spent > room {
                        break;
                    }
                    let dev = tri.map(|v| Vertex {
                        p: crate::content::transform(&m, v.p.0, v.p.1),
                        c: v.c,
                    });
                    let drawn = triangle(&dev, area, sh, &look, &mut buf, &mut put);
                    spent = spent.saturating_add(drawn).saturating_add(each);
                }
            }
            Kind::Patches(patches) => {
                let mut buf = Vec::new();
                let mut tris = Vec::new();
                let (ax0, ay0, ax1, ay1) = (
                    f64::from(area.x0),
                    f64::from(area.y0),
                    f64::from(area.x1),
                    f64::from(area.y1),
                );
                // At most MAX_MESH_TRIANGLES per draw: many patches get
                // coarser grids.
                let corner = if sh.function.is_some() {
                    100
                } else {
                    colour_cost.saturating_mul(3).saturating_add(100)
                };
                let per = MAX_MESH_TRIANGLES as f64 / (2.0 * patches.len().max(1) as f64);
                let n_max = per.sqrt().floor().clamp(1.0, 64.0);
                for p in patches {
                    if spent > room {
                        break;
                    }
                    spent = spent.saturating_add(200);
                    // Skip patches off the area (meshes can hold many);
                    // split the rest about every 4 device pixels.
                    let [x0, y0, x1, y1] = p.bounds(&m);
                    if !(x1 >= ax0 && x0 <= ax1 && y1 >= ay0 && y0 <= ay1) {
                        continue;
                    }
                    let n = ((x1 - x0).max(y1 - y0) / 4.0).ceil();
                    let n = if n.is_finite() {
                        n.clamp(1.0, n_max) as usize
                    } else {
                        1
                    };
                    tris.clear();
                    p.triangles(&m, n, &mut tris);
                    for t in &tris {
                        let drawn = triangle(t, area, sh, &look, &mut buf, &mut put);
                        spent = spent.saturating_add(drawn).saturating_add(corner);
                    }
                }
            }
        }
        if !rows.data.is_empty() {
            self.data = std::mem::take(&mut rows.data);
        }
        self.add_work(spent, 1);
    }

    /// A stroke's outline in device space, as fill polygons; refused when
    /// it would take more than the render limit allows.
    fn stroke_polys(
        &mut self,
        path: &Path,
        style: &StrokeStyle,
        ctm: &Matrix,
    ) -> Result<Vec<Vec<P>>> {
        let m = concat(ctm, &self.base);
        let scale = mean_scale(&m);
        let max = self.spare_bytes() / STROKE_POINT_BYTES;
        let over = || too_big("a stroke", self.max_bytes);
        let outline = |polys: &[Poly], style: &StrokeStyle, tol: f64| {
            stroke(polys, style, tol, max).ok_or_else(over)
        };
        let flat = |path: &Path, tol: f64| path.flatten_within(tol, max).ok_or_else(over);
        let input: u64;
        let polys: Vec<Vec<P>> = if style.width * scale < 1.0 && (style.width <= 0.0 || !style.text)
        {
            // Thin lines and hairlines (width 0) are one pixel wide, as in
            // viewers (§10.6.5 leaves the minimum to the device); thin
            // strokes of glyphs keep their width.
            let s = StrokeStyle {
                width: 1.0,
                dash: style.dash.iter().map(|d| d * scale).collect(),
                phase: style.phase * scale,
                ..style.clone()
            };
            let polys = flat(&path.transform(&m), TOL)?;
            input = polys.iter().map(|p| p.points.len() as u64).sum();
            outline(&polys, &s, TOL)?
        } else {
            // Stroke in user space so non-uniform scaling shapes the pen.
            let tol = TOL / max_scale(&m).max(1e-9);
            let polys = flat(path, tol)?;
            input = polys.iter().map(|p| p.points.len() as u64).sum();
            outline(&polys, style, tol)?
                .into_iter()
                .map(|poly| {
                    poly.into_iter()
                        .map(|(x, y)| crate::content::transform(&m, x, y))
                        .collect()
                })
                .collect()
        };
        self.add_work(input, 30);
        // Each piece is a polygon of its own, then an edge per point.
        self.add_work(polys.iter().map(|p| p.len() as u64).sum(), 120);
        Ok(polys)
    }

    /// Work per pixel painted with `ink`: copying a solid colour is far
    /// cheaper than blending it.
    fn paint_cost(&self, ink: &Ink) -> u64 {
        if self.eff.is_none() && ink.alpha >= 1.0 {
            1
        } else {
            5
        }
    }

    /// Count `count` items of work at `each` units (`Limits::max_work`).
    fn add_work(&mut self, count: u64, each: u64) {
        self.work = self.work.saturating_add(count.saturating_mul(each));
    }

    /// Intersect the clip with device-space polygons.
    /// A clip that is one axis-aligned rectangle with other subpaths well
    /// inside it (a hole punched in a rectangle, Skia's link clips): the
    /// rectangle stays a rectangle and only a small window around the
    /// holes becomes a mask, whose value beyond it is 1. Only when the
    /// clip below is nothing or a plain rectangle. Returns whether it
    /// pushed the clip.
    fn clip_rect_with_holes(&mut self, polys: &[Vec<P>], rule: FillRule) -> bool {
        if polys.len() < 2 {
            return false;
        }
        let area = self.area();
        for (i, poly) in polys.iter().enumerate() {
            let Some(outer) = as_rect(std::slice::from_ref(poly)) else {
                continue;
            };
            let others: Vec<Vec<P>> = polys
                .iter()
                .enumerate()
                .filter(|(j, _)| *j != i)
                .map(|(_, p)| p.clone())
                .collect();
            // The new rectangle: this one within the clip below.
            let r = match self.clip() {
                None => outer,
                Some(Clip::Rect {
                    r: p, base: None, ..
                }) => [
                    outer[0].max(p[0]),
                    outer[1].max(p[1]),
                    outer[2].min(p[2]),
                    outer[3].min(p[3]),
                ],
                Some(_) => return false,
            };
            if !(r[2] > r[0] && r[3] > r[1]) {
                return false;
            }
            // The pixels the holes touch, and one more for anti-aliasing.
            let hb = bounds(&others, area);
            let w = IRect::new(
                hb.x0.saturating_sub(1),
                hb.y0.saturating_sub(1),
                hb.x1.saturating_add(1),
                hb.y1.saturating_add(1),
            )
            .intersect(&self.win);
            // Every pixel of the window must lie wholly inside the
            // rectangle, where its coverage is 1 and the mask is the
            // whole story.
            let inside = |a: i32, lo: f64, hi: f64, b: i32| {
                f64::from(a) >= lo.ceil() && f64::from(b) <= hi.floor()
            };
            if hb.is_empty()
                || w.is_empty()
                || !inside(w.x0, r[0], r[2], w.x1)
                || !inside(w.y0, r[1], r[3], w.y1)
            {
                continue;
            }
            let reach = bounds(polys, area);
            // Worth it only when the window is a good deal smaller.
            if w.width().saturating_mul(w.height()).saturating_mul(2)
                > reach.width().saturating_mul(reach.height())
            {
                continue;
            }
            let mut data = vec![0u8; w.width().saturating_mul(w.height())];
            let ww = w.width();
            let scan = fill_window(polys, rule, reach, w, &mut |y, x0, cov, _| {
                let row =
                    usize::try_from(i64::from(y).saturating_sub(i64::from(w.y0))).unwrap_or(0);
                let col =
                    usize::try_from(i64::from(x0).saturating_sub(i64::from(w.x0))).unwrap_or(0);
                let start = row.saturating_mul(ww).saturating_add(col);
                if let Some(dst) = data.get_mut(start..start.saturating_add(cov.len())) {
                    dst.copy_from_slice(cov);
                }
            });
            self.add_work(scan, 1);
            self.add_work(data.len() as u64, 2);
            let pix = bounds(&[vec![(r[0], r[1]), (r[2], r[3])]], area);
            self.clips.push(Some(Clip::Rect {
                r,
                pix,
                base: Some(Rc::new(Mask {
                    rect: w,
                    data,
                    outside: 255,
                    reach: w,
                })),
            }));
            self.refresh_clip();
            return true;
        }
        false
    }

    fn clip_polys(&mut self, mut polys: Vec<Vec<P>>, rule: FillRule) -> Result<()> {
        // A subpath of one or two points encloses nothing (its edges, if
        // any, cancel). Dropped, a rectangle followed by a stray `m` still
        // takes the rectangle path (780 masks on one tier-C page).
        polys.retain(|p| p.len() >= 3);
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
            self.refresh_clip();
            return Ok(());
        }
        if self.clip_rect_with_holes(&polys, rule) {
            return Ok(());
        }
        let reach = bounds(&polys, self.area());
        // Values are kept only in the window.
        let rect = reach.intersect(&self.win);
        let size = rect.width().saturating_mul(rect.height());
        if self.mask_bytes.saturating_add(size) > self.max_bytes {
            return Err(too_big("clipping", self.max_bytes));
        }
        let mut data = vec![0u8; size];
        let prev = self.clips.last().and_then(Option::as_ref);
        let w = rect.width();
        let each = if prev.is_some() { 8 } else { 2 };
        let scan = fill_window(&polys, rule, reach, rect, &mut |y, x0, cov, _| {
            let row = usize::try_from(i64::from(y).saturating_sub(i64::from(rect.y0))).unwrap_or(0);
            let col =
                usize::try_from(i64::from(x0).saturating_sub(i64::from(rect.x0))).unwrap_or(0);
            let start = row.saturating_mul(w).saturating_add(col);
            let Some(dst) = data.get_mut(start..start.saturating_add(cov.len())) else {
                return;
            };
            // The clip below, along this row: worked out once, so a plain
            // rectangle costs nothing for the pixels well inside it.
            if prev.is_none() {
                dst.copy_from_slice(cov);
                return;
            }
            let below = RowClip::new(prev, y);
            for (i, (d, c)) in dst.iter_mut().zip(cov).enumerate() {
                let x = x0.saturating_add(i32::try_from(i).unwrap_or(i32::MAX));
                *d = (f32::from(*c) * below.at(x) + 0.5) as u8;
            }
        });
        self.add_work(scan, 1);
        self.add_work(size as u64, each);
        self.mask_bytes = self.mask_bytes.saturating_add(size);
        self.clips.push(Some(Clip::Mask(Rc::new(Mask {
            rect,
            data,
            outside: 0,
            reach,
        }))));
        self.refresh_clip();
        Ok(())
    }
}

/// Fill a device-space triangle by pixel centre, interpolating its
/// vertices' colour inputs (`t` through the table, or components).
fn triangle(
    v: &[Vertex; 3],
    area: IRect,
    sh: &Shading,
    look: &dyn Fn(f64) -> Option<[f32; 3]>,
    buf: &mut Vec<f64>,
    put: &mut dyn FnMut(i32, i32, [f32; 3]),
) -> u64 {
    let [a, b, c] = v;
    if ![a, b, c]
        .iter()
        .all(|v| v.p.0.is_finite() && v.p.1.is_finite())
    {
        return 0;
    }
    let area2 = (b.p.0 - a.p.0) * (c.p.1 - a.p.1) - (b.p.1 - a.p.1) * (c.p.0 - a.p.0);
    if area2.abs() < 1e-12 {
        return 0;
    }
    let lo = |f: f64| (f - 0.5).ceil().clamp(-1e9, 1e9) as i32;
    let hi = |f: f64| ((f - 0.5).floor() + 1.0).clamp(-1e9, 1e9) as i32;
    let x0 = lo(a.p.0.min(b.p.0).min(c.p.0)).max(area.x0);
    let x1 = hi(a.p.0.max(b.p.0).max(c.p.0)).min(area.x1);
    let y0 = lo(a.p.1.min(b.p.1).min(c.p.1)).max(area.y0);
    let y1 = hi(a.p.1.max(b.p.1).max(c.p.1)).min(area.y1);
    if x0 >= x1 || y0 >= y1 {
        return 0;
    }
    let mut work = 0u64;
    let with_fn = sh.function.is_some();
    let n = sh.comps;
    // Without a function, interpolate sRGB from the vertices' colours.
    let rgb_of = |v: &Vertex, buf: &mut Vec<f64>| -> Option<[f32; 3]> {
        let comps: Vec<f64> = v.c.iter().take(n).map(|c| f64::from(*c)).collect();
        sh.rgb(&comps, buf).map(|c| c.map(|x| x as f32))
    };
    let corner = if with_fn {
        None
    } else {
        match (rgb_of(a, buf), rgb_of(b, buf), rgb_of(c, buf)) {
            (Some(x), Some(y), Some(z)) => Some([x, y, z]),
            _ => return 0,
        }
    };
    let edge = |p: &Vertex, q: &Vertex, x: f64, y: f64| {
        (q.p.0 - p.p.0) * (y - p.p.1) - (q.p.1 - p.p.1) * (x - p.p.0)
    };
    for y in y0..y1 {
        work = work.saturating_add(40);
        let py = f64::from(y) + 0.5;
        // The row's span inside all three edges: each weight is linear in
        // x along the row, so only pixels between the roots are visited
        // (slivers cost their area, not their bounding box).
        let (mut lo, mut hi) = (f64::from(x0), f64::from(x1));
        for (p, q) in [(b, c), (c, a), (a, b)] {
            let k = -(q.p.1 - p.p.1) / area2;
            let w0 = edge(p, q, 0.0, py) / area2;
            if k.abs() < 1e-15 {
                if w0 < -1e-9 {
                    hi = lo;
                }
                continue;
            }
            let root = (-1e-9 - w0) / k;
            if k > 0.0 {
                lo = lo.max(root);
            } else {
                hi = hi.min(root);
            }
        }
        if !(lo.is_finite() && hi.is_finite()) || hi <= lo {
            continue;
        }
        let xs = ((lo - 0.5).ceil().max(f64::from(x0))) as i32;
        let xe = (((hi - 0.5).floor() + 1.0).min(f64::from(x1))) as i32;
        work = work.saturating_add(
            u64::try_from(xe.saturating_sub(xs))
                .unwrap_or(0)
                .saturating_mul(10),
        );
        for x in xs..xe {
            let px = f64::from(x) + 0.5;
            let wa = edge(b, c, px, py) / area2;
            let wb = edge(c, a, px, py) / area2;
            let wc = 1.0 - wa - wb;
            if wa < -1e-9 || wb < -1e-9 || wc < -1e-9 {
                continue;
            }
            let rgb = match &corner {
                Some([ca, cb, cc]) => {
                    let (wa, wb, wc) = (wa as f32, wb as f32, wc as f32);
                    [0, 1, 2].map(|k| {
                        let g = |c: &[f32; 3]| c.get(k).copied().unwrap_or(0.0);
                        g(ca) * wa + g(cb) * wb + g(cc) * wc
                    })
                }
                None => {
                    let t =
                        f64::from(a.c[0]) * wa + f64::from(b.c[0]) * wb + f64::from(c.c[0]) * wc;
                    match look(t) {
                        Some(c) => c,
                        None => continue,
                    }
                }
            };
            put(x, y, rgb);
        }
    }
    work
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

#[cfg(test)]
#[allow(clippy::arithmetic_side_effects)]
mod tests {
    use super::*;

    /// `run_of` and `run_pairs` count what a byte-by-byte scan counts, for
    /// every length, every place the run can end and unequal lengths (D207).
    #[test]
    fn runs_are_counted_as_a_scan_counts_them() {
        let scan = |a: &[u8], x: u8, b: &[u8], y: u8| {
            a.iter()
                .zip(b)
                .position(|(&p, &q)| p != x || q != y)
                .unwrap_or(a.len().min(b.len()))
        };
        for len in 0..40usize {
            for end in 0..=len {
                let mut a = vec![7u8; len];
                let mut b = vec![255u8; len + 3];
                if end < len {
                    a[end] = 8;
                }
                assert_eq!(run_of(&a, 7), scan(&a, 7, &a, 7), "{len} {end}");
                assert_eq!(run_pairs(&a, 7, &b, 255), scan(&a, 7, &b, 255));
                if end < len {
                    a[end] = 7;
                    b[end] = 0;
                    assert_eq!(run_pairs(&a, 7, &b, 255), end, "{len} {end}");
                }
                assert_eq!(run_pairs(&a, 7, &b[..len], 254), 0, "{len}");
            }
        }
    }

    /// An ink's blend of one pixel is what it was before D203, with the
    /// clamp, over every backdrop byte and many coverages.
    #[test]
    fn ink_mixes_as_it_did() {
        for colour in [[1.0, 0.0, 0.5], [0.2, 0.9, 0.0], [0.0; 3]] {
            let ink = Ink::new(colour, 0.7).unwrap();
            for d in 0..=255u8 {
                for a in [0.001f32, 0.1, 0.3333, 0.5, 0.7, 0.9, 0.99999994] {
                    let mut px = [d, 255 - d, d / 2, d];
                    let want: Vec<u8> = px
                        .iter()
                        .zip(ink.src.iter().chain(std::iter::once(&1.0f32)))
                        .map(|(d, s)| {
                            let v = s * a * 255.0 + f32::from(*d) * (1.0 - a);
                            (v + 0.5).clamp(0.0, 255.0) as u8
                        })
                        .collect();
                    ink.mix(&mut px, a);
                    assert_eq!(px.to_vec(), want, "{colour:?} {d} {a}");
                }
            }
        }
    }

    /// The general loop of [`Ink::row`] at its plainest, under a plain
    /// rectangle or nothing: each pixel by itself.
    fn reference_row(
        ink: &Ink,
        px: &mut [u8],
        cov: &[u8],
        (x0, y): (i32, i32),
        r: Option<[f64; 4]>,
    ) {
        for ((x, px), &c) in (x0..).zip(px.as_chunks_mut::<4>().0).zip(cov) {
            let mut a = f32::from(c) * (ink.alpha / 255.0);
            if let Some(r) = r {
                a *= span(x, r[0], r[2]) as f32;
                a *= span(y, r[1], r[3]) as f32;
            }
            if a >= 1.0 {
                *px = ink.solid;
            } else if a > 0.0 {
                ink.mix(px, a);
            }
        }
    }

    /// D233: ink rows with no clip and under plain rectangles (the tight
    /// loop, the runs filled in long rows and the fringes left to the
    /// general loop) come out as the general loop alone draws them.
    #[test]
    fn plain_ink_rows_match_the_general_loop() {
        let mut seed = 0x1234_5678_9abc_def1u64;
        for case in 0..600 {
            let n = 1 + rng(&mut seed) as usize % 300;
            let mut cov = Vec::new();
            while cov.len() < n {
                let (kind, len) = (rng(&mut seed) % 4, 1 + rng(&mut seed) as usize % 90);
                for _ in 0..len {
                    cov.push(match kind {
                        0 => 0,
                        1 => 255,
                        _ => rng(&mut seed) as u8,
                    });
                }
            }
            cov.truncate(n);
            let (x0, w, f) = (3, n + 6, f64::from(case % 7 + 1) / 8.0);
            let end = f64::from(x0) + n as f64;
            let rect = [
                None,
                Some([-10.0, -10.0, 1e6, 1e6]),
                Some([10.0 + f, -1.0, 1e6, 9.0]),
                Some([0.0, -1.0, end / 2.0 + f, 9.0]),
                Some([8.0 + f, 0.0, end - 4.0 - f, 1.0]),
                Some([end + 2.0, 0.0, end + 9.0, 1.0]),
                Some([4.0, f, end - 1.0, 9.0]),
                Some([5.0 + f / 2.0, -1.0, 5.0 + f, 9.0]),
            ][case as usize / 7 % 8];
            let alpha = [1.0, 1.0, 0.5, 0.999][case as usize % 4];
            let ink = Ink::new([0.9, f, 0.2], alpha).unwrap();
            let clip = rect.map(|r| Clip::Rect {
                r,
                pix: IRect::new(0, 0, 1000, 1),
                base: None,
            });
            let mut got: Vec<u8> = (0..w * 4).map(|_| rng(&mut seed) as u8).collect();
            let mut want = got.clone();
            ink.row(&mut got, w, (0, 0), clip.as_ref(), 0, x0, &cov);
            let row = &mut want[x0 as usize * 4..];
            reference_row(&ink, row, &cov, (x0, 0), rect);
            assert_eq!(got, want, "case {case} {n} pixels {rect:?} {alpha}");
        }
    }

    /// Images under a plain rectangular clip, where stretches of full
    /// coverage skip it, come out as under the same rectangle with a mask
    /// of nothing but 255, which takes the general path.
    #[test]
    fn image_rows_under_a_rectangle_match_the_general_path() {
        let mut seed = 0x6a09_e667_f3bc_c908u64;
        let id = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
        let full = Rc::new(Mask::new(0, 0, 96, 24, vec![255; 96 * 24]));
        for case in 0..240 {
            let (w, h) = (
                1 + rng(&mut seed) as usize % 60,
                1 + rng(&mut seed) as usize % 12,
            );
            // Premultiplied, in stretches of opaque, clear and translucent.
            let mut data = Vec::new();
            for i in 0..w * h {
                let a = match (i / 7 + case) % 5 {
                    0 => 0,
                    1 => rng(&mut seed) as u8,
                    _ => 255,
                };
                for _ in 0..3 {
                    data.push((rng(&mut seed) % (u64::from(a) + 1)) as u8);
                }
                data.push(a);
            }
            let img = Raster {
                w,
                h,
                data,
                stencil: false,
                smooth: case % 3 != 0,
                extent: (w as f64, h as f64),
            };
            let q = f64::from(rng(&mut seed) as u8 % 16) / 4.0;
            let dw = [40.0 + q, 90.0, w as f64, 3.0 * w as f64][case % 4];
            // Every third flipped, every eleventh slanted (partial edges).
            let (e, dw) = if case % 3 == 1 {
                (3.0 + q + dw, -dw)
            } else {
                (3.0 + q, dw)
            };
            let slant = if case % 11 == 0 { 2.5 } else { 0.0 };
            let ctm = [dw, slant, 0.0, 18.0, e, 2.0];
            let r = [
                [0.0, 0.0, 96.0, 24.0],
                [20.25 + q, 0.0, 96.0, 24.0],
                [0.0, 0.0, 30.5 + q, 24.0],
                [7.75, 3.0 + q, 70.25, 20.0],
                [80.0, 0.0, 96.0, 24.0],
            ][case / 4 % 5];
            let alpha = if case % 7 == 0 { 0.5 } else { 1.0 };
            let backdrop: Vec<u8> = (0..96 * 24 * 4).map(|_| rng(&mut seed) as u8).collect();
            let draw = |base: Option<Rc<Mask>>| {
                let mut d = DrawDevice::new(96, 24, id, [1.0; 4], usize::MAX).unwrap();
                d.data.copy_from_slice(&backdrop);
                let pix = IRect::new(0, 0, 96, 24);
                d.eff = Some(Clip::Rect { r, pix, base });
                d.draw_raster(&img, &ctm, [0.0; 3], alpha, false);
                d.data
            };
            assert_eq!(draw(None), draw(Some(full.clone())), "case {case}");
        }
    }

    /// Rectangles with float noise from a transform still take the
    /// rectangle path; real quadrilaterals don't (#174 profiling).
    #[test]
    #[allow(clippy::unreadable_literal)]
    fn near_rectangles_are_rectangles() {
        let noisy = vec![vec![
            (134.965944236, 1066.169925838),
            (754.622269787, 1066.169925838),
            (754.622259652, 480.322453557),
            (134.965934101, 480.322453557),
        ]];
        let r = as_rect(&noisy).unwrap();
        let want = [134.96594, 480.32245, 754.62226, 1066.16993];
        assert!(
            r.iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-4),
            "{r:?}"
        );
        let skewed = vec![vec![(0.0, 0.0), (10.0, 0.0), (10.01, 10.0), (0.0, 10.0)]];
        assert!(as_rect(&skewed).is_none());
    }

    /// A clip of a rectangle plus a stray point is a rectangle clip: no
    /// mask is allocated.
    #[test]
    fn stray_points_dont_force_a_mask() {
        let id = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
        let mut d = DrawDevice::new(100, 100, id, [1.0; 4], usize::MAX).unwrap();
        let rect = vec![(10.0, 10.0), (90.0, 10.0), (90.0, 90.0), (10.0, 90.0)];
        d.clip_polys(
            vec![rect, vec![(50.0, 50.0)], vec![(0.0, 0.0), (99.0, 99.0)]],
            FillRule::NonZero,
        )
        .unwrap();
        assert!(matches!(d.clip(), Some(Clip::Rect { base: None, .. })));
        assert_eq!(d.mask_bytes, 0);
    }

    /// A rectangle with a small hole in it (Skia's link clips) stays a
    /// rectangle with a small mask around the hole, and gives the coverage
    /// of the whole shape: 0 in the hole, a part where its edge cuts a
    /// pixel, 1 elsewhere in the rectangle, 0 outside it.
    #[test]
    fn a_rectangle_with_a_hole_gets_a_small_mask() {
        let id = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
        let mut d = DrawDevice::new(100, 100, id, [1.0; 4], usize::MAX).unwrap();
        let outer = |x0: f64, y0: f64, x1: f64, y1: f64| {
            vec![(x1, y0), (x0, y0), (x0, y1), (x1, y1), (x1, y0)]
        };
        // The clip below: a plain rectangle.
        d.clip_polys(vec![outer(5.0, 5.0, 95.0, 95.0)], FillRule::EvenOdd)
            .unwrap();
        d.clip_polys(
            vec![outer(5.0, 5.0, 95.0, 95.0), outer(40.5, 40.0, 50.0, 50.0)],
            FillRule::EvenOdd,
        )
        .unwrap();
        let Some(Clip::Rect { base: Some(m), .. }) = d.clip() else {
            panic!("not a rectangle with a mask: {:?}", d.clip());
        };
        assert!(m.data.len() < 400, "{} bytes", m.data.len());
        assert_eq!(d.mask_bytes, 0);
        let c = d.clip().unwrap();
        assert!(c.at(45, 45) < 0.01);
        assert!((c.at(40, 45) - 0.5).abs() < 0.01, "{}", c.at(40, 45));
        assert!(c.at(39, 45) > 0.99 && c.at(10, 10) > 0.99 && c.at(90, 90) > 0.99);
        assert!(c.at(2, 2) < 0.01 && c.at(97, 50) < 0.01);
    }

    /// A small deterministic generator.
    fn rng(seed: &mut u64) -> u64 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        *seed
    }

    /// The floating-point sampling and blend D76 replaced for images.
    fn reference(
        data: &[u8],
        (w, h): (usize, usize),
        (x, y): (f64, f64),
        smooth: bool,
        a: f32,
        d: &mut [u8; 4],
    ) {
        let texel = |x: isize, y: isize| -> [f32; 4] {
            let x = x.clamp(0, w as isize - 1) as usize;
            let y = y.clamp(0, h as isize - 1) as usize;
            let at = (y * w + x) * 4;
            [0, 1, 2, 3].map(|k| f32::from(data[at + k]) / 255.0)
        };
        let s = if smooth {
            let (x, y) = (x - 0.5, y - 0.5);
            let (x0, y0) = (x.floor(), y.floor());
            let (tx, ty) = ((x - x0) as f32, (y - y0) as f32);
            let (xi, yi) = (x0 as isize, y0 as isize);
            let (p, q, r, t) = (
                texel(xi, yi),
                texel(xi + 1, yi),
                texel(xi, yi + 1),
                texel(xi + 1, yi + 1),
            );
            [0, 1, 2, 3].map(|k| {
                let top = p[k] + (q[k] - p[k]) * tx;
                let bot = r[k] + (t[k] - r[k]) * tx;
                top + (bot - top) * ty
            })
        } else {
            texel(
                (x - TIE_EPS).floor() as isize,
                (y - TIE_EPS).floor() as isize,
            )
        };
        let sa = s[3] * a;
        if sa <= 0.0 {
            return;
        }
        let inv = 1.0 - sa;
        for (d, s) in d.iter_mut().zip(s) {
            let v = s * a * 255.0 + f32::from(*d) * inv;
            *d = (v + 0.5).clamp(0.0, 255.0) as u8;
        }
    }

    /// The integer path stays within one level of the floating-point one,
    /// at the edges, under partial coverage and over translucent pixels.
    #[test]
    fn fixed_point_matches_float() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut worst = 0i32;
        for case in 0..200 {
            let (w, h) = (
                1 + rng(&mut seed) as usize % 9,
                1 + rng(&mut seed) as usize % 9,
            );
            let mut data = vec![0u8; w * h * 4];
            for px in data.chunks_mut(4) {
                // Premultiplied: colour at most alpha; every third opaque.
                let a = if case % 3 == 0 {
                    255
                } else {
                    rng(&mut seed) as u8
                };
                px[3] = a;
                for c in &mut px[..3] {
                    *c = (rng(&mut seed) % (u64::from(a) + 1)) as u8;
                }
            }
            let tex = Texels {
                data: &data,
                w,
                xmax: w as i64 - 1,
                ymax: h as i64 - 1,
            };
            let n = 24;
            let smooth = case % 2 == 0;
            let unit = |s: &mut u64| (rng(s) % 10_000) as f64 / 10_000.0;
            let (x, y) = (unit(&mut seed) * 12.0 - 2.0, unit(&mut seed) * 12.0 - 2.0);
            let (dx, dy) = (unit(&mut seed) - 0.5, unit(&mut seed) - 0.5);
            let cov: Vec<u8> = (0..n)
                .map(|i| {
                    if i % 4 == 0 {
                        255
                    } else {
                        rng(&mut seed) as u8
                    }
                })
                .collect();
            let base: Vec<u8> = (0..n * 4).map(|_| rng(&mut seed) as u8).collect();
            let mut got = base.clone();
            let half = if smooth { 0.5 } else { 0.0 };
            let step = Step {
                x: fix(x - half) + TIE_BIAS,
                y: fix(y - half) + TIE_BIAS,
                dx: fix(dx),
                dy: fix(dy),
            };
            image_row(
                &tex,
                &mut got,
                &cov,
                step,
                smooth,
                (0, 0),
                |_, c| weight(c),
                &mut Vec::new(),
            );
            for i in 0..n {
                let mut want: [u8; 4] = base[i * 4..i * 4 + 4].try_into().unwrap();
                let (px, py) = (x + dx * i as f64, y + dy * i as f64);
                let a = f32::from(cov[i]) / 255.0;
                reference(&data, (w, h), (px, py), smooth, a, &mut want);
                for k in 0..4 {
                    let diff = (i32::from(got[i * 4 + k]) - i32::from(want[k])).abs();
                    worst = worst.max(diff);
                    assert!(
                        diff <= 1,
                        "case {case} pixel {i} channel {k}: {} vs {}",
                        got[i * 4 + k],
                        want[k]
                    );
                }
            }
        }
        // Not trivially equal: the paths do round differently.
        assert!(worst <= 1);
    }

    /// An image enlarged a whole number of times, or by a ratio like 1.5,
    /// puts samples exactly on pixel boundaries; along a long row the
    /// fixed-point steps must still pick the same pixel as the float path.
    #[test]
    fn fixed_point_boundaries_match_float() {
        // Alternating black and white columns: one wrong pixel is 255 off.
        let w = 4096;
        let data: Vec<u8> = (0..w)
            .flat_map(|i| if i % 2 == 0 { [0, 0, 0, 255] } else { [255; 4] })
            .collect();
        let tex = Texels {
            data: &data,
            w,
            xmax: w as i64 - 1,
            ymax: 0,
        };
        let n = 6000;
        for (num, den) in [
            (2.0, 3.0),
            (1.0, 3.0),
            (1.0, 2.0),
            (3.0, 4.0),
            (4.0, 3.0),
            (1.0, 7.0),
        ] {
            // Image pixels per device pixel, as `draw_raster` gets it.
            let ax = num / den;
            let cx = 0.0;
            let px = 0.5;
            let mut got = vec![0u8; n * 4];
            let step = Step {
                x: fix(ax * px + cx) + TIE_BIAS,
                y: fix(0.5) + TIE_BIAS,
                dx: fix(ax),
                dy: 0,
            };
            image_row(
                &tex,
                &mut got,
                &vec![255; n],
                step,
                false,
                (0, 0),
                |_, c| weight(c),
                &mut Vec::new(),
            );
            for i in 0..n {
                let x = ax * (i as f64 + 0.5) + cx;
                let want = data[((x - TIE_EPS).floor() as usize).min(w - 1) * 4];
                assert_eq!(got[i * 4], want, "{num}/{den} pixel {i} at {x}");
            }
        }
    }

    /// Opaque, fully covered pixels are copied exactly.
    #[test]
    fn fixed_point_opaque_is_exact() {
        let data: Vec<u8> = (0..16u8)
            .flat_map(|i| [i * 15, 255 - i * 15, i, 255])
            .collect();
        let tex = Texels {
            data: &data,
            w: 4,
            xmax: 3,
            ymax: 3,
        };
        let mut row = vec![7u8; 16];
        let step = Step {
            x: fix(0.5),
            y: fix(2.5),
            dx: fix(1.0),
            dy: 0,
        };
        image_row(
            &tex,
            &mut row,
            &[255; 4],
            step,
            false,
            (0, 0),
            |_, c| weight(c),
            &mut Vec::new(),
        );
        assert_eq!(row, data[32..48]);
    }

    #[test]
    fn turning_swaps_rows_and_columns() {
        for (w, h) in [(1, 1), (16, 16), (17, 40), (50, 3), (33, 32)] {
            let at = |x: usize, y: usize| [x as u8, y as u8, (x * y) as u8, 9];
            let image: Vec<u8> = (0..w * h).flat_map(|i| at(i % w, i / w)).collect();
            let want: Vec<u8> = (0..w * h).flat_map(|i| at(i / h, i % h)).collect();
            assert_eq!(turn(&image, w, w * h * 4).unwrap(), want, "{w}x{h}");
            assert!(turn(&image, w, w * h * 4 - 1).is_none());
        }
        assert!(turn(&[], 0, 9).is_none());
    }

    /// The short way to a table entry agrees with the exact one wherever it
    /// answers, which is nearly everywhere (D258).
    #[test]
    fn concentric_shadings_take_the_same_entries() {
        let mut x = 0x9E37_79B9_7F4A_7C15u64;
        let mut unit = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 11) as f64 / (1u64 << 53) as f64
        };
        let (mut sure, mut all) = (0, 0);
        for round in 0..400 {
            let size = [1.0, 300.0, 1e-3, 5e4][round % 4];
            let pick = (unit() * 4.0) as usize;
            let r0 = [0.0, unit(), 1.0, 0.0][pick] * size;
            let r1 = if round % 50 == 0 {
                r0 + 1e-7
            } else {
                [1.0, unit(), 0.0, unit()][pick] * size
            };
            let (cx, cy) = (unit() * size * 3.0, -unit() * size);
            let coords = [cx, cy, r0, cx, cy, r1];
            // Shading space moved and turned under the pixels.
            let turn = unit() * 6.3;
            let (co, si) = (turn.cos() * size / 50.0, turn.sin() * size / 50.0);
            let inv = [
                co,
                si,
                -si,
                co,
                cx - 40.0 * (co - si),
                cy - 40.0 * (si + co),
            ];
            let area = IRect::new(-100, -100, 200, 200);
            let Some(c) = Concentric::new(&coords, &inv, area) else {
                continue;
            };
            let extend = (unit() < 0.6, unit() < 0.6);
            let t: (f64, f64) =
                [(0.0, 1.0), (1.0, 0.0), (-2.0, 5.5), (0.25, 0.25)][(unit() * 4.0) as usize];
            let range = (t.0.min(t.1), t.0.max(t.1) + [0.0, 0.3][round % 2]);
            let steps = Steps::new(t, extend, range);
            for i in 0..3000 {
                // Pixel centres, points on a step of the table or at either
                // end of the shading, and points close to the centre.
                let (px, py) = match i % 4 {
                    0 => (
                        (unit() * 300.0).floor() - 99.5,
                        (unit() * 300.0).floor() - 99.5,
                    ),
                    3 => (40.0 + 0.1f64.powf(unit() * 14.0), 40.0),
                    k => {
                        let step = (unit() * 1200.0).floor() - 50.5;
                        let s = if k == 1 {
                            step / 1023.0
                        } else {
                            (unit() * 2.0).floor()
                        };
                        let d = (r0 + s * (r1 - r0)) / (size / 50.0);
                        let a = unit() * 6.3;
                        (40.0 + d * a.cos(), 40.0 + d * a.sin())
                    }
                };
                let u = inv[0] * px + inv[2] * py + inv[4];
                let v = inv[1] * px + inv[3] * py + inv[5];
                let want = radial_s(&coords, extend, u, v)
                    .map(|s| steps.index(t.0 + s.clamp(0.0, 1.0) * (t.1 - t.0)));
                all += 1;
                if let Quick::Sure(k) = steps.quick(c.along(px, py), c.err) {
                    sure += 1;
                    assert_eq!(k, want, "{coords:?} {extend:?} {t:?} at {px}, {py}");
                }
            }
        }
        for (dx, dy) in [(1.0, 0.0), (0.0, 1.0)] {
            let apart = [0.0, 0.0, 0.0, dx, dy, 5.0];
            let area = IRect::new(0, 0, 9, 9);
            assert!(Concentric::new(&apart, &[1.0, 0.0, 0.0, 1.0, 0.0, 0.0], area).is_none());
        }
        assert!(sure * 2 > all && all > 500_000, "{sure} of {all}");
    }

    /// Compositing a layer with its shortcuts gives what each pixel gives on
    /// its own: isolated or not, masked or not, over runs of clear,
    /// unchanged, opaque and other pixels.
    #[test]
    fn layers_composite_as_pixel_by_pixel() {
        const W: u32 = 40;
        const H: u32 = 6;
        let mut seed = 7u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let id = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
        let rect = IRect::new(1, 1, 39, 5);
        for case in 0..192u32 {
            let isolated = case & 1 != 0;
            let blend = [Blend::Normal, Blend::Multiply][(case >> 1 & 1) as usize];
            let space = [GroupSpace::Rgb, GroupSpace::Gray][(case >> 2 & 1) as usize].clone();
            let alpha = [0.0, 0.5, 1.0][(case / 8 % 3) as usize];
            // Runs of one pixel up to many.
            let longest = [1, 12][(case / 24 % 2) as usize];
            let mask = (case / 48 % 2 != 0).then(|| {
                let data = (0..30 * 4)
                    .map(|_| [0, 255, 255, next() as u8][(next() % 4) as usize])
                    .collect();
                let outside = [0, 255, 90][(case / 96) as usize % 3];
                Rc::new(Mask::new(4, 2, 30, 4, data).with_outside(outside))
            });
            let backdrop: Vec<u8> = (0..W * H * 4).map(|_| next() as u8).collect();
            let mut group = Vec::new();
            while group.len() < backdrop.len() {
                let kind = next() % 4;
                let mut colour = (next() as u32).to_le_bytes();
                for _ in 0..1 + next() % longest {
                    let at = group.len();
                    let Some(below) = backdrop.get(at..at + 4) else {
                        break;
                    };
                    match kind {
                        0 => group.extend_from_slice(&[0; 4]),
                        1 => group.extend_from_slice(below),
                        2 => {
                            colour[3] = 255;
                            group.extend_from_slice(&colour);
                        }
                        _ => group.extend_from_slice(&colour),
                    }
                }
            }
            let mut want = backdrop.clone();
            for y in rect.y0..rect.y1 {
                for x in rect.x0..rect.x1 {
                    let at = (y as usize * W as usize + x as usize) * 4;
                    let s: [u8; 4] = group[at..at + 4].try_into().unwrap();
                    let d: &mut [u8; 4] = (&mut want[at..at + 4]).try_into().unwrap();
                    let k = match &mask {
                        Some(m) => alpha * f32::from(m.at(x, y)) / 255.0,
                        None => alpha,
                    };
                    let mut memo = Memo::default();
                    memo.begin();
                    match (isolated, space.is_rgb()) {
                        (true, true) => composite(d, s, k, blend),
                        (true, false) => memo.composite_in(d, s, k, blend, &space),
                        _ if k >= 1.0 => *d = s,
                        (false, false) => memo.lerp_in(d, s, k, &space),
                        (false, true) => {
                            for (d, s) in d.iter_mut().zip(s) {
                                let v = f32::from(*d) + (f32::from(s) - f32::from(*d)) * k + 0.5;
                                *d = v.clamp(0.0, 255.0) as u8;
                            }
                        }
                    }
                }
            }
            let mut dev = DrawDevice::new(W, H, id, [1.0; 4], usize::MAX).unwrap();
            dev.data.copy_from_slice(&backdrop);
            dev.composite_layer(&group, rect, isolated, blend, alpha, mask.as_ref(), &space);
            assert_eq!(dev.data, want, "case {case}");
        }
    }
}
