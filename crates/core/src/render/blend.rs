//! Blend modes and compositing for transparency (#121, D78), from
//! ISO 32000-2 §11.3.5 (blend functions) and §11.3.6 (the compositing
//! formula), on premultiplied 8-bit RGBA.

use super::gamut::GroupSpace;

/// `v / 255.0` for every byte `v`: the very values the division gives, from
/// a table (D203).
const UNIT: [f32; 256] = {
    let mut t = [0.0f32; 256];
    let mut i = 0;
    while i < 256 {
        #[allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)]
        {
            t[i] = i as f32 / 255.0;
        }
        i += 1;
    }
    t
};

/// `f32::from(v) / 255.0`.
#[allow(clippy::indexing_slicing)] // 256 entries, indexed by a byte
pub(crate) fn unit(v: u8) -> f32 {
    UNIT[usize::from(v)]
}

/// A blend mode (`/BM`, §11.3.5). `Compatible` reads as `Normal`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Blend {
    #[default]
    Normal,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    Hue,
    Saturation,
    Color,
    Luminosity,
}

impl Blend {
    /// The mode a `/BM` name gives; `None` for names not in §11.3.5.
    pub fn from_name(n: &[u8]) -> Option<Blend> {
        const NAMES: [(&[u8], Blend); 17] = [
            (b"Normal", Blend::Normal),
            (b"Compatible", Blend::Normal),
            (b"Multiply", Blend::Multiply),
            (b"Screen", Blend::Screen),
            (b"Overlay", Blend::Overlay),
            (b"Darken", Blend::Darken),
            (b"Lighten", Blend::Lighten),
            (b"ColorDodge", Blend::ColorDodge),
            (b"ColorBurn", Blend::ColorBurn),
            (b"HardLight", Blend::HardLight),
            (b"SoftLight", Blend::SoftLight),
            (b"Difference", Blend::Difference),
            (b"Exclusion", Blend::Exclusion),
            (b"Hue", Blend::Hue),
            (b"Saturation", Blend::Saturation),
            (b"Color", Blend::Color),
            (b"Luminosity", Blend::Luminosity),
        ];
        NAMES.iter().find(|(k, _)| *k == n).map(|(_, b)| *b)
    }

    /// The mode's `/BM` name (§11.3.5).
    pub fn name(self) -> &'static str {
        match self {
            Blend::Normal => "Normal",
            Blend::Multiply => "Multiply",
            Blend::Screen => "Screen",
            Blend::Overlay => "Overlay",
            Blend::Darken => "Darken",
            Blend::Lighten => "Lighten",
            Blend::ColorDodge => "ColorDodge",
            Blend::ColorBurn => "ColorBurn",
            Blend::HardLight => "HardLight",
            Blend::SoftLight => "SoftLight",
            Blend::Difference => "Difference",
            Blend::Exclusion => "Exclusion",
            Blend::Hue => "Hue",
            Blend::Saturation => "Saturation",
            Blend::Color => "Color",
            Blend::Luminosity => "Luminosity",
        }
    }

    /// `B(cb, cs)` on straight colours 0–1.
    pub fn apply(self, cb: [f32; 3], cs: [f32; 3]) -> [f32; 3] {
        let sep = |f: fn(f32, f32) -> f32| [f(cb[0], cs[0]), f(cb[1], cs[1]), f(cb[2], cs[2])];
        match self {
            Blend::Normal => cs,
            Blend::Multiply => sep(multiply),
            Blend::Screen => sep(screen),
            Blend::Overlay => sep(|b, s| hard_light(s, b)),
            Blend::Darken => sep(f32::min),
            Blend::Lighten => sep(f32::max),
            Blend::ColorDodge => sep(|b, s| {
                if b <= 0.0 {
                    0.0
                } else if s >= 1.0 {
                    1.0
                } else {
                    (b / (1.0 - s)).min(1.0)
                }
            }),
            Blend::ColorBurn => sep(|b, s| {
                if b >= 1.0 {
                    1.0
                } else if s <= 0.0 {
                    0.0
                } else {
                    1.0 - ((1.0 - b) / s).min(1.0)
                }
            }),
            Blend::HardLight => sep(hard_light),
            Blend::SoftLight => sep(|b, s| {
                if s <= 0.5 {
                    b - (1.0 - 2.0 * s) * b * (1.0 - b)
                } else {
                    let d = if b <= 0.25 {
                        ((16.0 * b - 12.0) * b + 4.0) * b
                    } else {
                        b.sqrt()
                    };
                    b + (2.0 * s - 1.0) * (d - b)
                }
            }),
            Blend::Difference => sep(|b, s| (b - s).abs()),
            Blend::Exclusion => sep(|b, s| b + s - 2.0 * b * s),
            Blend::Hue => set_lum(set_sat(cs, sat(cb)), lum(cb)),
            Blend::Saturation => set_lum(set_sat(cb, sat(cs)), lum(cb)),
            Blend::Color => set_lum(cs, lum(cb)),
            Blend::Luminosity => set_lum(cb, lum(cs)),
        }
    }
}

fn multiply(b: f32, s: f32) -> f32 {
    b * s
}

fn screen(b: f32, s: f32) -> f32 {
    b + s - b * s
}

fn hard_light(b: f32, s: f32) -> f32 {
    if s <= 0.5 {
        multiply(b, 2.0 * s)
    } else {
        screen(b, 2.0 * s - 1.0)
    }
}

fn lum(c: [f32; 3]) -> f32 {
    0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2]
}

fn clip_color(c: [f32; 3]) -> [f32; 3] {
    let l = lum(c);
    let n = c[0].min(c[1]).min(c[2]);
    let x = c[0].max(c[1]).max(c[2]);
    c.map(|v| {
        let mut v = v;
        if n < 0.0 && l - n > 0.0 {
            v = l + (v - l) * l / (l - n);
        }
        if x > 1.0 && x - l > 0.0 {
            v = l + (v - l) * (1.0 - l) / (x - l);
        }
        v
    })
}

fn set_lum(c: [f32; 3], l: f32) -> [f32; 3] {
    let d = l - lum(c);
    clip_color(c.map(|v| v + d))
}

fn sat(c: [f32; 3]) -> f32 {
    c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])
}

/// §11.3.5.3 SetSat: the largest component becomes `s`, the smallest 0,
/// the middle one scaled between.
fn set_sat(c: [f32; 3], s: f32) -> [f32; 3] {
    let (lo, hi) = (c[0].min(c[1]).min(c[2]), c[0].max(c[1]).max(c[2]));
    if hi <= lo {
        return [0.0; 3];
    }
    c.map(|v| (v - lo) * s / (hi - lo))
}

/// Composite premultiplied `src`, at opacity `k`, onto premultiplied `dst`
/// with blend mode `bm` (§11.3.6):
/// `αo = αs + αb − αs·αb`,
/// `co = (1 − αb)·cs + (1 − αs)·cb + αs·αb·B(Cb, Cs)` (premultiplied `c`).
pub(crate) fn composite(dst: &mut [u8; 4], src: [u8; 4], k: f32, bm: Blend) {
    // `unit(v)` is `f32::from(v) / 255.0`, and `as u8` saturates, so the
    // arithmetic is what it was with a division and a clamp, without them
    // (D203).
    let a_s = unit(src[3]) * k;
    if a_s <= 0.0 {
        return;
    }
    let a_b = unit(dst[3]);
    let pre_s = [src[0], src[1], src[2]].map(|v| unit(v) * k);
    let pre_b = [dst[0], dst[1], dst[2]].map(unit);
    let mixed = if bm == Blend::Normal || a_b <= 0.0 {
        pre_s.map(|v| v * a_b)
    } else {
        // Straight colours for the blend function.
        let cs = pre_s.map(|v| (v / a_s).clamp(0.0, 1.0));
        let cb = pre_b.map(|v| (v / a_b).clamp(0.0, 1.0));
        bm.apply(cb, cs).map(|v| v.clamp(0.0, 1.0) * a_s * a_b)
    };
    let a_o = a_s + a_b - a_s * a_b;
    let one = |s: f32, b: f32, m: f32| ((1.0 - a_b) * s + (1.0 - a_s) * b + m) * 255.0 + 0.5;
    *dst = [
        one(pre_s[0], pre_b[0], mixed[0]) as u8,
        one(pre_s[1], pre_b[1], mixed[1]) as u8,
        one(pre_s[2], pre_b[2], mixed[2]) as u8,
        (a_o * 255.0 + 0.5) as u8,
    ];
}

/// The last source and backdrop pixels taken to a group's space, and their
/// colours there: mostly one of the two stays the same from pixel to pixel,
/// as a shadow over a photo does (D258).
#[derive(Default)]
struct Known {
    src: Option<([u8; 4], [f32; 4])>,
    dst: Option<([u8; 4], [f32; 4])>,
}

/// The straight colour of `px` in `space`, or `last`'s for the same pixel.
fn straight_in(
    px: [u8; 4],
    space: &GroupSpace,
    last: &mut Option<([u8; 4], [f32; 4])>,
) -> [f32; 4] {
    if let Some((of, c)) = last
        && *of == px
    {
        return *c;
    }
    let alpha = f32::from(px[3]);
    let c = space.to_group(if alpha <= 0.0 {
        [0.0f32; 3]
    } else {
        [px[0], px[1], px[2]].map(|v| (f32::from(v) / alpha).clamp(0.0, 1.0))
    });
    *last = Some((px, c));
    c
}

/// [`composite`] in the colour space `space` of the group below (§11.3.4,
/// D188): the colours are taken to its components, blended and composited
/// there, in straight form (§11.3.6, with the complement terms folded in):
/// `Cr = (1 − αs/αr)·Cb + (αs/αr)·((1 − αb)·Cs + αb·B(Cb, Cs))`, and then
/// shown in sRGB again. Where the space makes no difference, that is for a
/// Normal source that is opaque or a backdrop that is clear, the result is
/// the source's own colour, which the page's projection then takes to the
/// space, so it is [`composite`]'s.
///
/// `known` holds what the last call with this `space` left.
fn composite_in(
    dst: &mut [u8; 4],
    src: [u8; 4],
    k: f32,
    bm: Blend,
    space: &GroupSpace,
    known: &mut Known,
) {
    let a_s = f32::from(src[3]) / 255.0 * k;
    if a_s <= 0.0 {
        return;
    }
    let a_b = f32::from(dst[3]) / 255.0;
    if a_b <= 0.0 || (bm == Blend::Normal && a_s >= 1.0) {
        return composite(dst, src, k, bm);
    }
    let cs = straight_in(src, space, &mut known.src);
    let cb = straight_in(*dst, space, &mut known.dst);
    let a_r = a_s + a_b - a_s * a_b;
    let ratio = a_s / a_r;
    let blended = if bm == Blend::Normal {
        cs
    } else {
        space.blend(bm, cb, cs)
    };
    let mut cr = [0.0f32; 4];
    for (((r, b), s), m) in cr.iter_mut().zip(cb).zip(cs).zip(blended) {
        *r = (1.0 - ratio) * b + ratio * ((1.0 - a_b) * s + a_b * m);
    }
    let rgb = space.show(cr);
    for (d, v) in dst.iter_mut().zip(rgb) {
        *d = (v.clamp(0.0, 1.0) * a_r * 255.0 + 0.5) as u8;
    }
    dst[3] = (a_r * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
}

/// [`lerp`] in the colour space `space` of the group below (§11.3.4, D196):
/// a non-isolated group's layer holds the backdrop with the group drawn
/// on it, and compositing it at opacity `k` is the premultiplied mix
/// `(1 − k)·αb·Cb + k·αl·Cl` of the two, in the space's components, shown
/// in sRGB again. Equal pixels (most of the layer) and `k` of 0 or 1 need
/// no space: they are [`lerp`]'s.
fn lerp_in(dst: &mut [u8; 4], src: [u8; 4], k: f32, space: &GroupSpace, known: &mut Known) {
    if *dst == src || k <= 0.0 {
        return;
    }
    if k >= 1.0 {
        *dst = src;
        return;
    }
    let a_b = f32::from(dst[3]) / 255.0;
    let a_l = f32::from(src[3]) / 255.0;
    let a_r = a_b + (a_l - a_b) * k;
    if a_r <= 0.0 {
        *dst = [0; 4];
        return;
    }
    let cb = straight_in(*dst, space, &mut known.dst);
    let cl = straight_in(src, space, &mut known.src);
    let (wb, wl) = ((1.0 - k) * a_b / a_r, k * a_l / a_r);
    let mut cr = [0.0f32; 4];
    for ((r, b), l) in cr.iter_mut().zip(cb).zip(cl) {
        *r = wb * b + wl * l;
    }
    let rgb = space.show(cr);
    for (d, v) in dst.iter_mut().zip(rgb) {
        *d = (v.clamp(0.0, 1.0) * a_r * 255.0 + 0.5) as u8;
    }
    dst[3] = (a_r * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
}

/// One slot of [`Memo`]: the call `(dst, src, k bits)` and its result,
/// valid when `epoch` is the memo's own.
#[derive(Clone, Copy, Default)]
struct Slot {
    key: [u32; 3],
    out: [u8; 4],
    epoch: u32,
}

/// Remembers [`composite_in`]'s (and [`lerp_in`]'s, D196) results over one
/// composite pass (D189).
/// The call is a pure function of the backdrop pixel, the source pixel and
/// `k` once the blend mode and space are fixed, and a layer is mostly runs
/// and a few repeated colours, so two levels catch nearly every pixel: the
/// previous call, and a direct-mapped table of the last call per slot. A
/// hit gives the very bytes a call would, so output is unchanged.
#[derive(Default)]
pub(crate) struct Memo {
    /// The table, made on the first call that misses `last`.
    slots: Vec<Slot>,
    /// Marks which slots belong to the current pass; 0 is never current,
    /// so a fresh slot can't hit.
    epoch: u32,
    /// The previous call's key and result.
    last: Option<([u32; 3], [u8; 4])>,
    /// The previous [`Memo::composite`] call's key and result.
    plain: Option<([u32; 3], [u8; 4])>,
    /// Colours of the last pixels, in the pass's space.
    known: Known,
}

impl Memo {
    const SLOTS: usize = 4096;

    /// Start a pass: the blend mode or space may differ from the last, so
    /// everything held goes. Bumping the epoch drops the table in O(1).
    pub(crate) fn begin(&mut self) {
        self.last = None;
        self.plain = None;
        self.known = Known::default();
        self.epoch = self.epoch.wrapping_add(1);
        if self.epoch == 0 {
            // Wrapped after 2³² passes: old slots would match again.
            self.slots.clear();
            self.epoch = 1;
        }
    }

    /// [`composite`] with the same arguments, remembered between calls
    /// within a pass: a run of one backdrop under one source gives one
    /// result (D203).
    pub(crate) fn composite(&mut self, dst: &mut [u8; 4], src: [u8; 4], k: f32, bm: Blend) {
        let key = [
            u32::from_le_bytes(*dst),
            u32::from_le_bytes(src),
            k.to_bits(),
        ];
        match &self.plain {
            Some((last, out)) if *last == key => *dst = *out,
            _ => {
                composite(dst, src, k, bm);
                self.plain = Some((key, *dst));
            }
        }
    }

    /// [`composite_in`] with the same arguments, remembered.
    pub(crate) fn composite_in(
        &mut self,
        dst: &mut [u8; 4],
        src: [u8; 4],
        k: f32,
        bm: Blend,
        space: &GroupSpace,
    ) {
        self.call(dst, src, k, space, Some(bm));
    }

    /// [`lerp_in`] with the same arguments, remembered (D196). One pass
    /// uses either this or [`Memo::composite_in`], not both.
    pub(crate) fn lerp_in(&mut self, dst: &mut [u8; 4], src: [u8; 4], k: f32, space: &GroupSpace) {
        self.call(dst, src, k, space, None);
    }

    /// [`composite_in`] with `bm`, or [`lerp_in`] without, on `dst`, or
    /// the remembered result for the same `(dst, src, k)`: a pure function
    /// of those within a pass.
    fn call(
        &mut self,
        dst: &mut [u8; 4],
        src: [u8; 4],
        k: f32,
        space: &GroupSpace,
        bm: Option<Blend>,
    ) {
        // Nothing to add: `dst` stays as it is, without a look.
        if k <= 0.0 || (bm.is_some() && src[3] == 0) || (bm.is_none() && *dst == src) {
            return;
        }
        let key = [
            u32::from_le_bytes(*dst),
            u32::from_le_bytes(src),
            k.to_bits(),
        ];
        if let Some((last, out)) = &self.last
            && *last == key
        {
            *dst = *out;
            return;
        }
        let h = key[0]
            .wrapping_mul(0x9E37_79B1)
            .rotate_left(11)
            .wrapping_add(key[1])
            .wrapping_mul(0x85EB_CA6B)
            .rotate_left(13)
            .wrapping_add(key[2])
            .wrapping_mul(0xC2B2_AE35);
        let i = (h >> 20) as usize % Self::SLOTS;
        if self.slots.is_empty() {
            self.slots.resize(Self::SLOTS, Slot::default());
        }
        let out = match self.slots.get_mut(i) {
            Some(s) if s.epoch == self.epoch && s.key == key => s.out,
            slot => {
                match bm {
                    Some(bm) => composite_in(dst, src, k, bm, space, &mut self.known),
                    None => lerp_in(dst, src, k, space, &mut self.known),
                }
                if let Some(s) = slot {
                    *s = Slot {
                        key,
                        out: *dst,
                        epoch: self.epoch,
                    };
                }
                self.last = Some((key, *dst));
                return;
            }
        };
        *dst = out;
        self.last = Some((key, out));
    }
}

/// `dst` moved towards `src` by `k` (0–1), channel by channel: a
/// non-isolated group's result, whose layer started as the backdrop, at
/// group opacity `k` (D78).
#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
pub(crate) fn lerp(dst: &mut [u8; 4], src: [u8; 4], k: f32) {
    use core::arch::wasm32::{
        f32x4_add, f32x4_convert_i32x4, f32x4_mul, f32x4_splat, f32x4_sub, i16x8_narrow_i32x4,
        i32x4_trunc_sat_f32x4, u8x16_narrow_i16x8, u16x8_extend_low_u8x16, u32x4_extend_low_u16x8,
        u32x4_extract_lane, u32x4_splat,
    };
    let wide = |px: [u8; 4]| {
        let px = u32x4_splat(u32::from_le_bytes(px));
        f32x4_convert_i32x4(u32x4_extend_low_u16x8(u16x8_extend_low_u8x16(px)))
    };
    let (d, s) = (wide(*dst), wide(src));
    // The scalar version's operations on the four channels at once; the
    // conversion and the narrowing saturate as its clamp and `as u8` do.
    let v = f32x4_add(d, f32x4_mul(f32x4_sub(s, d), f32x4_splat(k)));
    let v = i32x4_trunc_sat_f32x4(f32x4_add(v, f32x4_splat(0.5)));
    let v = i16x8_narrow_i32x4(v, v);
    *dst = u32x4_extract_lane::<0>(u8x16_narrow_i16x8(v, v)).to_le_bytes();
}

/// `dst` moved towards `src` by `k` (0–1), channel by channel (the SIMD
/// version above says for what).
#[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
pub(crate) fn lerp(dst: &mut [u8; 4], src: [u8; 4], k: f32) {
    for (d, s) in dst.iter_mut().zip(src) {
        let (dv, sv) = (f32::from(*d), f32::from(s));
        *d = (dv + (sv - dv) * k + 0.5).clamp(0.0, 255.0) as u8;
    }
}

#[cfg(test)]
#[allow(clippy::arithmetic_side_effects, clippy::indexing_slicing)]
mod tests {
    use super::*;

    /// Without a [`Memo`]: nothing known from a pixel before.
    fn composite_in(dst: &mut [u8; 4], src: [u8; 4], k: f32, bm: Blend, space: &GroupSpace) {
        super::composite_in(dst, src, k, bm, space, &mut Known::default());
    }

    fn lerp_in(dst: &mut [u8; 4], src: [u8; 4], k: f32, space: &GroupSpace) {
        super::lerp_in(dst, src, k, space, &mut Known::default());
    }

    #[test]
    fn names() {
        assert_eq!(Blend::from_name(b"Compatible"), Some(Blend::Normal));
        assert_eq!(Blend::from_name(b"SoftLight"), Some(Blend::SoftLight));
        assert_eq!(Blend::from_name(b"Nope"), None);
    }

    #[test]
    fn separable_modes() {
        let (b, s) = ([0.2, 0.5, 1.0], [0.5, 0.5, 0.0]);
        let close = |x: [f32; 3], y: [f32; 3]| x.iter().zip(y).all(|(a, b)| (a - b).abs() < 1e-5);
        assert!(close(Blend::Multiply.apply(b, s), [0.1, 0.25, 0.0]));
        assert!(close(Blend::Screen.apply(b, s), [0.6, 0.75, 1.0]));
        assert!(close(Blend::Darken.apply(b, s), [0.2, 0.5, 0.0]));
        assert!(close(Blend::Lighten.apply(b, s), [0.5, 0.5, 1.0]));
        assert!(close(Blend::Difference.apply(b, s), [0.3, 0.0, 1.0]));
        assert!(close(Blend::Exclusion.apply(b, s), [0.5, 0.5, 1.0]));
        // Overlay is HardLight with the layers swapped.
        assert!(close(
            Blend::Overlay.apply(b, s),
            Blend::HardLight.apply(s, b)
        ));
        // Dodge and burn at their limits.
        assert_eq!(Blend::ColorDodge.apply([0.0; 3], [1.0; 3]), [0.0; 3]);
        assert_eq!(Blend::ColorBurn.apply([1.0; 3], [0.0; 3]), [1.0; 3]);
    }

    #[test]
    fn non_separable_modes_keep_luminosity() {
        let (b, s) = ([0.8, 0.2, 0.1], [0.1, 0.3, 0.9]);
        // Color and Hue keep the backdrop's luminosity, Luminosity the
        // source's.
        for (m, want) in [
            (Blend::Color, lum(b)),
            (Blend::Hue, lum(b)),
            (Blend::Saturation, lum(b)),
            (Blend::Luminosity, lum(s)),
        ] {
            let r = m.apply(b, s);
            assert!((lum(r) - want).abs() < 1e-4, "{m:?} {r:?}");
            assert!(r.iter().all(|v| (0.0..=1.0).contains(v)), "{m:?} {r:?}");
        }
        // Gray has no hue or saturation to give.
        assert_eq!(set_sat([0.5; 3], 0.7), [0.0; 3]);
    }

    #[test]
    fn compositing() {
        // Normal, opaque source: replaces.
        let mut d = [10, 20, 30, 255];
        composite(&mut d, [200, 100, 50, 255], 1.0, Blend::Normal);
        assert_eq!(d, [200, 100, 50, 255]);
        // Normal at half opacity over opaque white.
        let mut d = [255; 4];
        composite(&mut d, [0, 0, 0, 255], 0.5, Blend::Normal);
        assert_eq!(d, [128, 128, 128, 255]);
        // Multiply over white leaves the source; over a transparent
        // backdrop it's Normal.
        let mut d = [255; 4];
        composite(&mut d, [255, 0, 128, 255], 1.0, Blend::Multiply);
        assert_eq!(d, [255, 0, 128, 255]);
        let mut d = [0; 4];
        composite(&mut d, [255, 0, 128, 255], 1.0, Blend::Multiply);
        assert_eq!(d, [255, 0, 128, 255]);
        // Multiply mid gray over mid gray: a quarter.
        let mut d = [128, 128, 128, 255];
        composite(&mut d, [128, 128, 128, 255], 1.0, Blend::Multiply);
        assert!(d[0].abs_diff(64) <= 1 && d[3] == 255, "{d:?}");
        // Transparent source: nothing.
        let mut d = [1, 2, 3, 4];
        composite(&mut d, [0; 4], 1.0, Blend::Screen);
        assert_eq!(d, [1, 2, 3, 4]);
    }

    #[test]
    fn lerps() {
        let mut d = [0, 100, 200, 255];
        lerp(&mut d, [100, 100, 0, 255], 0.5);
        assert_eq!(d, [50, 100, 100, 255]);
    }

    #[test]
    fn lerping_in_a_space() {
        let cmyk = GroupSpace::of_space(&crate::render::colour::ColourSpace::Cmyk);
        let (back, layer) = ([40, 200, 230, 255], [250, 240, 10, 255]);
        // k of 0 and 1, and equal pixels, are the plain cases.
        let mut d = back;
        lerp_in(&mut d, layer, 0.0, &cmyk);
        assert_eq!(d, back);
        lerp_in(&mut d, layer, 1.0, &cmyk);
        assert_eq!(d, layer);
        let mut d = back;
        lerp_in(&mut d, back, 0.5, &cmyk);
        assert_eq!(d, back);
        // The Gray space is linear: the same as lerping in sRGB, up to
        // rounding, and lerp's alpha.
        for k in [0.25, 0.5, 0.8] {
            let (mut a, mut b) = ([100, 100, 100, 200], [100, 100, 100, 200]);
            let src = [40, 40, 40, 255];
            lerp(&mut a, src, k);
            lerp_in(&mut b, src, k, &GroupSpace::Gray);
            assert!(
                a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 1),
                "{a:?} {b:?}"
            );
        }
        // In CMYK it is the mix of the inks: half way between a cyan ink
        // and a yellow one is (0.5, 0, 0.5, 0), as the forward map shows
        // it, to within the accuracy of the inverse table (D188).
        let (cyan, yellow) = ([0, 174, 239, 255], [255, 242, 0, 255]);
        let mut d = cyan;
        lerp_in(&mut d, yellow, 0.5, &cmyk);
        let want = cmyk.show([0.5, 0.0, 0.5, 0.0]);
        let want = want.map(|v| (v * 255.0 + 0.5) as u8);
        assert!(
            d[..3].iter().zip(want).all(|(x, y)| x.abs_diff(y) <= 12) && d[3] == 255,
            "{d:?} {want:?}"
        );
        // Over a clear backdrop the layer's own colour comes back, at
        // k of its alpha.
        let mut d = [0, 0, 0, 0];
        lerp_in(&mut d, [100, 0, 0, 255], 0.5, &cmyk);
        assert_eq!(d[3], 128);
        assert!(d[0] > 40 && d[1] < 10, "{d:?}");
    }

    /// A rough generator for pixels: runs, repeats and a spread of values
    /// (enough keys that slots collide).
    fn pixels(n: usize, seed: u32) -> Vec<([u8; 4], [u8; 4], f32)> {
        let mut x = seed;
        let mut next = move || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x
        };
        let mut out: Vec<([u8; 4], [u8; 4], f32)> = Vec::new();
        while out.len() < n {
            let a = next().to_le_bytes();
            // Premultiplied: colour at most alpha.
            let d = [a[0] % 200, a[1] % 200, a[2] % 200, 200 + a[3] % 56];
            let s = next().to_le_bytes();
            let s = [s[0] % 100, s[1] % 100, s[2] % 100, s[3]];
            let k = [1.0, 0.5, 0.25, 0.0][(next() % 4) as usize];
            for _ in 0..1 + next() % 5 {
                out.push((d, s, k));
            }
            // Sometimes back to an earlier pixel.
            if let Some(&e) = out.get((next() as usize) % out.len()) {
                out.push(e);
            }
        }
        out
    }

    #[test]
    fn the_memo_gives_what_composite_in_gives() {
        let cmyk = GroupSpace::of_space(&crate::render::colour::ColourSpace::Cmyk);
        let mut memo = Memo::default();
        // Several passes on one memo, with the mode changing between
        // them, and the space: nothing may carry over.
        for (pass, bm) in [Blend::Normal, Blend::Multiply, Blend::Normal, Blend::Screen]
            .into_iter()
            .enumerate()
        {
            memo.begin();
            let space = if pass == 1 { &GroupSpace::Gray } else { &cmyk };
            // The same pixels every pass, so that a pass starts on the last's.
            for (d, s, k) in pixels(6000, 7).into_iter().take(6000 - pass) {
                let (mut want, mut got) = (d, d);
                composite_in(&mut want, s, k, bm, space);
                memo.composite_in(&mut got, s, k, bm, space);
                assert_eq!(got, want, "{bm:?} {d:?} {s:?} {k}");
            }
        }
    }

    /// What the memo knows of the last pixels is of their colour, alpha
    /// and space together; a pixel over itself still blends (D258).
    #[test]
    fn the_memo_knows_pixels_apart() {
        let cmyk = GroupSpace::of_space(&crate::render::colour::ColourSpace::Cmyk);
        let mut memo = Memo::default();
        let shades = [
            ([90, 40, 10, 255], [20, 60, 80, 200]),
            ([90, 40, 10, 120], [20, 60, 80, 90]),
            ([20, 60, 80, 90], [20, 60, 80, 90]),
        ];
        for bm in [None, Some(Blend::Multiply)] {
            memo.begin();
            for (d, s) in shades {
                let (mut want, mut got) = (d, d);
                if let Some(bm) = bm {
                    composite_in(&mut want, s, 0.5, bm, &cmyk);
                    memo.composite_in(&mut got, s, 0.5, bm, &cmyk);
                } else {
                    lerp_in(&mut want, s, 0.5, &cmyk);
                    memo.lerp_in(&mut got, s, 0.5, &cmyk);
                }
                assert_eq!(got, want, "{bm:?} {d:?} {s:?}");
            }
        }
        // The same pixels in another space, one pass after the other.
        for (d, s) in shades {
            for space in [&cmyk, &GroupSpace::Gray, &cmyk] {
                memo.begin();
                let (mut want, mut got) = (d, d);
                composite_in(&mut want, s, 0.5, Blend::Multiply, space);
                memo.composite_in(&mut got, s, 0.5, Blend::Multiply, space);
                assert_eq!(got, want, "{d:?} {s:?}");
            }
        }
    }

    #[test]
    fn the_memo_gives_what_lerp_in_gives() {
        let space = GroupSpace::of_space(&crate::render::colour::ColourSpace::Cmyk);
        let mut memo = Memo::default();
        for pass in 0..3 {
            memo.begin();
            for (d, s, k) in pixels(3000, 11 + pass) {
                let (mut want, mut got) = (d, d);
                lerp_in(&mut want, s, k, &space);
                memo.lerp_in(&mut got, s, k, &space);
                assert_eq!(got, want, "{d:?} {s:?} {k}");
            }
        }
    }

    #[test]
    fn a_fresh_memo_never_hits() {
        // An all-zero key is a real call (clear over clear), and a slot
        // nobody wrote holds an all-zero key.
        let space = GroupSpace::of_space(&crate::render::colour::ColourSpace::Cmyk);
        let mut memo = Memo::default();
        memo.begin();
        let mut d = [0; 4];
        memo.composite_in(&mut d, [0; 4], 0.0, Blend::Multiply, &space);
        assert_eq!(d, [0; 4]);
        let mut d = [10, 20, 30, 255];
        memo.composite_in(&mut d, [0, 0, 0, 255], 1.0, Blend::Multiply, &space);
        let mut want = [10, 20, 30, 255];
        composite_in(&mut want, [0, 0, 0, 255], 1.0, Blend::Multiply, &space);
        assert_eq!(d, want);
    }

    /// [`composite`] as it was before D203: a division per channel and a
    /// clamp before each cast.
    fn composite_reference(dst: &mut [u8; 4], src: [u8; 4], k: f32, bm: Blend) {
        let a_s = f32::from(src[3]) / 255.0 * k;
        if a_s <= 0.0 {
            return;
        }
        let a_b = f32::from(dst[3]) / 255.0;
        let pre_s = [src[0], src[1], src[2]].map(|v| f32::from(v) / 255.0 * k);
        let pre_b = [dst[0], dst[1], dst[2]].map(|v| f32::from(v) / 255.0);
        let mixed = if bm == Blend::Normal || a_b <= 0.0 {
            pre_s.map(|v| v * a_b)
        } else {
            let cs = pre_s.map(|v| (v / a_s).clamp(0.0, 1.0));
            let cb = pre_b.map(|v| (v / a_b).clamp(0.0, 1.0));
            bm.apply(cb, cs).map(|v| v.clamp(0.0, 1.0) * a_s * a_b)
        };
        let a_o = a_s + a_b - a_s * a_b;
        for i in 0..3 {
            let v = (1.0 - a_b) * pre_s[i] + (1.0 - a_s) * pre_b[i] + mixed[i];
            dst[i] = (v * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        }
        dst[3] = (a_o * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
    }

    #[test]
    fn unit_is_the_division() {
        for v in 0..=255u8 {
            assert_eq!(unit(v).to_bits(), (f32::from(v) / 255.0).to_bits());
        }
    }

    #[test]
    fn composite_matches_the_division_and_clamp_version() {
        let modes = [
            Blend::Normal,
            Blend::Multiply,
            Blend::Screen,
            Blend::Overlay,
            Blend::Darken,
            Blend::Lighten,
            Blend::ColorDodge,
            Blend::ColorBurn,
            Blend::HardLight,
            Blend::SoftLight,
            Blend::Difference,
            Blend::Exclusion,
            Blend::Hue,
            Blend::Saturation,
            Blend::Color,
            Blend::Luminosity,
        ];
        // A small deterministic generator; the pixels mix extremes with
        // arbitrary bytes, and `k` runs over 0, 1, the edges and noise.
        let mut x = 0x2545_F491_4F6C_DD1Du64;
        let mut next = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        let byte = |r: u64| match r % 5 {
            0 => 0,
            1 => 255,
            _ => (r >> 8) as u8,
        };
        let mut memo = Memo::default();
        for round in 0..60_000u32 {
            let r = next();
            let bm = modes[(r >> 40) as usize % modes.len()];
            let (a_s, a_b) = (byte(next()), byte(next()));
            // Premultiplied: a colour never exceeds its alpha.
            let src = [
                byte(next()).min(a_s),
                byte(next()).min(a_s),
                byte(next()).min(a_s),
                a_s,
            ];
            let dst = [
                byte(next()).min(a_b),
                byte(next()).min(a_b),
                byte(next()).min(a_b),
                a_b,
            ];
            let k = match next() % 6 {
                0 => 0.0,
                1 => 1.0,
                2 => 0.5,
                3 => f32::from(byte(next())) / 255.0,
                _ => (next() >> 11) as f32 / (1u64 << 53) as f32,
            };
            let (mut want, mut got, mut memoed) = (dst, dst, dst);
            composite_reference(&mut want, src, k, bm);
            composite(&mut got, src, k, bm);
            assert_eq!(got, want, "{bm:?} {dst:?} {src:?} {k}");
            // The memoed call, with repeats so that runs hit.
            if round % 16 == 0 {
                memo.begin();
            }
            memo.composite(&mut memoed, src, k, bm);
            assert_eq!(memoed, want);
            let mut again = dst;
            memo.composite(&mut again, src, k, bm);
            assert_eq!(again, want);
        }
    }

    /// What lets `composite_layer` copy a pixel: an opaque source at full
    /// strength in Normal mode is the result, whatever is below. The
    /// channels are separate, so each call takes three source bytes; the
    /// backdrop's alphas are shared between threads to keep it short.
    #[test]
    fn an_opaque_normal_source_at_full_strength_replaces() {
        let check = |alpha: u8| {
            for s in 0..=85u8 {
                let src = [s, s + 85, s + 170, 255];
                for b in 0..=255u8 {
                    let mut dst = [b, b, b, alpha];
                    composite(&mut dst, src, 1.0, Blend::Normal);
                    assert_eq!(dst, src, "{b} {alpha}");
                }
            }
        };
        std::thread::scope(|threads| {
            for first in 0..4u8 {
                threads.spawn(move || (first..=255).step_by(4).for_each(check));
            }
        });
    }
}
