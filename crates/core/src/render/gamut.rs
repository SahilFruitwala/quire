//! Group colour spaces, stage 1 (#121, D188), from ISO 32000-2 §11.3.4
//! (blending colour space), §11.3.5 (blend modes), §11.3.6 (compositing),
//! §11.4.7 (the page group) and §11.6.6 (the group's `/CS`).
//!
//! The canvas is sRGB, so a group in DeviceGray or a CMYK space is drawn
//! through two things:
//!
//! - **Gamut.** What the group's space cannot show, it shows as the nearest
//!   colour it can. Gray keeps the luminosity (0.3 R + 0.59 G + 0.11 B).
//!   For CMYK the projection `R` is `F(x*)`, where `F` is the space's
//!   CMYK → sRGB map (the DeviceCMYK polynomial, or an ICC profile) and `x*`
//!   the inks that minimise `|F(x) − rgb|²`. Inside the gamut `R` is the
//!   identity, so grays, and colours that were CMYK to begin with, don't
//!   move. A naive `C = 1 − R, …` would turn gray 51 into 76.
//! - **Blending.** A colour is taken to the space's components through
//!   `G⁻¹(rgb) = x*`, blended and composited there, and brought back by `F`.
//!
//! Four inks reach every colour of a three-component map by a 1-D family
//! of solutions, so a soft term pulls `K` towards the grey-component-
//! replacement value `min(1 − R, 1 − G, 1 − B)`, which makes `G⁻¹` a single,
//! deterministic answer. Both maps are tabulated once on a lattice over
//! sRGB and interpolated: once per process for the polynomial, once per
//! profile for an ICC one.

use std::sync::{Arc, OnceLock};

use super::blend::Blend;
use super::colour::{self, ColourSpace, Intent};
use super::icc::Profile;
use crate::document::Document;
use crate::object::Dict;

/// Where each 8-bit level falls on a lattice axis: the cell and the
/// fraction into it.
#[allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)] // v < 256, compile time
static AXIS: [(u8, f32); 256] = {
    let mut t = [(0u8, 0.0f32); 256];
    let mut v = 0;
    while v < 256 {
        let p = v * (N - 1);
        let mut i = p / 255;
        if i > N - 2 {
            i = N - 2;
        }
        t[v] = (i as u8, (p - i * 255) as f32 / 255.0);
        v += 1;
    }
    t
};

/// Lattice points per axis of the tables over sRGB.
const N: usize = 17;
/// How much the `K` pull weighs against colour error (sRGB 0–1 units,
/// squared). Small enough to move colours by under a hundredth of a level.
const K_WEIGHT: f64 = 1e-5;

/// The CMYK → sRGB map a group space shows its colours through.
#[derive(Debug, Clone)]
pub(crate) enum Forward {
    /// DeviceCMYK as the renderer draws it (D71).
    Poly,
    /// An ICC CMYK profile under a rendering intent, with its paper white
    /// and darkest ink combination taken to white and black (black-point
    /// compensation, see [`Compensation`]).
    Icc(Arc<Profile>, Intent, Compensation),
}

impl Forward {
    /// sRGB (0–1, encoded) of inks `x` (0–1).
    fn eval(&self, x: [f64; 4]) -> [f64; 3] {
        match self {
            Forward::Poly => colour::cmyk_to_srgb(x[0], x[1], x[2], x[3]),
            Forward::Icc(p, i, c) => c.apply(p.to_linear_srgb(&x, *i)).map(colour::encode),
        }
    }
}

/// A CMYK profile's white and black in linear sRGB. Its paper isn't quite
/// white and its darkest black is a dark gray (a coated-paper black is
/// about 30), where the gamut a renderer that compensates for the black
/// point shows reaches 0 (found by comparing renders of pages with a CMYK
/// page group, D188). Linear light is scaled so that the luminance of the
/// darkest ink combination is 0 and the paper 1, as [`colour::compensate`]
/// does for gray. The black is the same for the three channels: that
/// combination is tinted (FOGRA39's is green), and taking its channels
/// apart tinted the whole dark end of the gray axis.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Compensation {
    black: [f64; 3],
    white: [f64; 3],
}

impl Compensation {
    const NONE: Compensation = Compensation {
        black: [0.0; 3],
        white: [1.0; 3],
    };

    /// The compensation for `profile`'s relative-colorimetric map: its
    /// paper (no ink) and the darkest point of a coarse grid of inks.
    fn of(profile: &Profile, intent: Intent) -> Compensation {
        let lum = |c: [f64; 3]| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
        let white = profile.to_linear_srgb(&[0.0; 4], intent);
        let mut black = white;
        let at = |i: usize| i as f64 / (COARSE - 1) as f64;
        for c in 0..COARSE {
            for m in 0..COARSE {
                for y in 0..COARSE {
                    for k in 0..COARSE {
                        let v = profile.to_linear_srgb(&[at(c), at(m), at(y), at(k)], intent);
                        if lum(v) < lum(black) {
                            black = v;
                        }
                    }
                }
            }
        }
        // A profile that isn't darker at its darkest than at its paper, or
        // that has no white to speak of, is left as it is.
        if white
            .iter()
            .zip(black)
            .any(|(w, b)| w.is_nan() || *w <= b + 0.05)
        {
            return Compensation::NONE;
        }
        let l = lum(black);
        Compensation {
            black: [l; 3],
            white,
        }
    }

    fn apply(&self, lin: [f64; 3]) -> [f64; 3] {
        let mut out = [0.0; 3];
        for (o, ((v, b), w)) in out
            .iter_mut()
            .zip(lin.iter().zip(self.black).zip(self.white))
        {
            *o = ((v - b) / (w - b)).clamp(0.0, 1.0);
        }
        out
    }
}

/// One lattice point over sRGB: the projection `R` and the inks `G⁻¹`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Node {
    proj: [f32; 3],
    ink: [f32; 4],
}

/// The projection and inverse of a [`Forward`] map, tabulated over sRGB.
/// Each lattice point is solved the first time a colour needs it, from
/// nothing but its own coordinates, so the table is the same whatever the
/// order of use, and a page with a few colours solves a few points.
#[derive(Debug)]
pub(crate) struct Gamut {
    comp: Compensation,
    nodes: Vec<OnceLock<Node>>,
    /// `F` over a coarse grid of inks, which start the solves.
    coarse: OnceLock<Vec<([f64; 4], [f64; 3])>>,
}

/// A profile's [`Gamut`], kept with it. Always equal to another, so that
/// comparing profiles compares what they hold.
#[derive(Debug, Clone, Default)]
pub(crate) struct GamutCell(OnceLock<Arc<Gamut>>);

impl PartialEq for GamutCell {
    fn eq(&self, _: &GamutCell) -> bool {
        true
    }
}

/// The space a transparency group blends in (§11.3.4).
#[derive(Debug, Clone, Default)]
pub(crate) enum GroupSpace {
    /// The canvas's own: nothing changes.
    #[default]
    Rgb,
    Gray,
    Cmyk(Arc<Cmyk>),
}

/// A CMYK group space: its map and the tables made from it.
#[derive(Debug)]
pub(crate) struct Cmyk {
    fwd: Forward,
    gamut: Arc<Gamut>,
}

impl GroupSpace {
    /// The space a group dictionary's `/CS` names: `None` when it has
    /// none (the group inherits, §11.6.6), else Gray, CMYK, or RGB for
    /// anything else (unreadable, RGB, and Lab, Indexed, Pattern,
    /// Separation and DeviceN, which §11.3.4 doesn't allow).
    pub(crate) fn of_group(doc: &Document, group: &Dict, res: Option<&Dict>) -> Option<GroupSpace> {
        let cs = group.get(b"CS")?;
        Some(
            ColourSpace::try_resolve(doc, cs, res)
                .map_or(GroupSpace::Rgb, |c| GroupSpace::of_space(&c)),
        )
    }

    /// The group space for colour space `cs`.
    pub(crate) fn of_space(cs: &ColourSpace) -> GroupSpace {
        match cs {
            ColourSpace::Gray | ColourSpace::CalGray { .. } => GroupSpace::Gray,
            ColourSpace::Cmyk => GroupSpace::Cmyk(Arc::new(Cmyk {
                fwd: Forward::Poly,
                gamut: poly_gamut(),
            })),
            ColourSpace::Icc {
                profile,
                alt,
                intent: _,
            } => match alt.components() {
                1 => GroupSpace::Gray,
                4 => {
                    let gamut = profile.gamut();
                    let fwd = Forward::Icc(Arc::clone(profile), Intent::default(), gamut.comp);
                    GroupSpace::Cmyk(Arc::new(Cmyk { fwd, gamut }))
                }
                _ => GroupSpace::Rgb,
            },
            _ => GroupSpace::Rgb,
        }
    }

    /// Whether this is the canvas's own space, where nothing changes.
    pub(crate) fn is_rgb(&self) -> bool {
        matches!(self, GroupSpace::Rgb)
    }

    /// Project the premultiplied RGBA pixels `px` in place, except those
    /// equal to `skip` (the page's backdrop, which isn't group content).
    /// Fully transparent pixels stay.
    pub(crate) fn project(&self, px: &mut [u8], skip: [u8; 4]) {
        match self {
            GroupSpace::Rgb => {}
            GroupSpace::Gray => {
                for p in px.as_chunks_mut::<4>().0 {
                    if *p == skip || p[3] == 0 {
                        continue;
                    }
                    // Linear, so premultiplied values go straight through.
                    let g = (0.3 * f32::from(p[0])
                        + 0.59 * f32::from(p[1])
                        + 0.11 * f32::from(p[2])
                        + 0.5) as u8;
                    let g = g.min(p[3]);
                    p[0] = g;
                    p[1] = g;
                    p[2] = g;
                }
            }
            GroupSpace::Cmyk(c) => c.project(px, skip),
        }
    }

    /// Straight sRGB `rgb` as the space's components: gray in the first
    /// of them, or the inks.
    pub(crate) fn to_group(&self, rgb: [f32; 3]) -> [f32; 4] {
        match self {
            GroupSpace::Rgb => [rgb[0], rgb[1], rgb[2], 0.0],
            GroupSpace::Gray => [gray(rgb), 0.0, 0.0, 0.0],
            GroupSpace::Cmyk(c) => c.gamut.ink(&c.fwd, rgb),
        }
    }

    /// The sRGB the space's components `c` look like.
    pub(crate) fn show(&self, c: [f32; 4]) -> [f32; 3] {
        match self {
            GroupSpace::Rgb => [c[0], c[1], c[2]],
            GroupSpace::Gray => [c[0].clamp(0.0, 1.0); 3],
            GroupSpace::Cmyk(k) => {
                let x = c.map(|v| f64::from(v.clamp(0.0, 1.0)));
                k.fwd.eval(x).map(|v| v as f32)
            }
        }
    }

    /// `B(Cb, Cs)` in the space's components (§11.3.5). In CMYK the
    /// separable modes act on the complements `1 − c` of all four inks and
    /// give the complement back; the non-separable ones act on the
    /// complements of C, M, Y as an RGB triple. K is then the backdrop's
    /// for Hue, Saturation and Color and the source's for Luminosity
    /// (§11.3.5.3; checked in D196).
    pub(crate) fn blend(&self, bm: Blend, cb: [f32; 4], cs: [f32; 4]) -> [f32; 4] {
        match self {
            GroupSpace::Rgb => {
                let r = bm.apply([cb[0], cb[1], cb[2]], [cs[0], cs[1], cs[2]]);
                [r[0], r[1], r[2], 0.0]
            }
            GroupSpace::Gray => [bm.apply([cb[0]; 3], [cs[0]; 3])[0], 0.0, 0.0, 0.0],
            GroupSpace::Cmyk(_) => {
                let comp = |c: [f32; 4]| [1.0 - c[0], 1.0 - c[1], 1.0 - c[2]];
                let r = bm.apply(comp(cb), comp(cs));
                let k = match bm {
                    Blend::Luminosity => cs[3],
                    Blend::Hue | Blend::Saturation | Blend::Color => cb[3],
                    _ => 1.0 - bm.apply([1.0 - cb[3]; 3], [1.0 - cs[3]; 3])[0],
                };
                [1.0 - r[0], 1.0 - r[1], 1.0 - r[2], k]
            }
        }
    }
}

impl Cmyk {
    /// [`GroupSpace::project`] for CMYK.
    #[allow(clippy::arithmetic_side_effects)] // byte maths widened to u32; the hash shifts are on u32 keys
    fn project(&self, px: &mut [u8], skip: [u8; 4]) {
        // Runs of one colour, and the few colours most pages use, cost one
        // table lookup: a small direct-mapped cache of straight colours.
        const SLOTS: usize = 1024;
        let mut cache = [(u32::MAX, [0u8; 3]); SLOTS];
        // The previous pixel's input and result (D189): a run of one
        // pixel, which is most of a page, skips the hash. Skipped pixels
        // (including alpha 0) never reach it, so the start can be anything.
        let mut prev = ([0u8; 4], [0u8; 4]);
        for p in px.as_chunks_mut::<4>().0 {
            let a = p[3];
            if *p == skip || a == 0 {
                continue;
            }
            if *p == prev.0 {
                *p = prev.1;
                continue;
            }
            let input = *p;
            let straight = if a == 255 {
                [p[0], p[1], p[2]]
            } else {
                let un =
                    |v: u8| ((u32::from(v) * 255 + u32::from(a) / 2) / u32::from(a)).min(255) as u8;
                [un(p[0]), un(p[1]), un(p[2])]
            };
            let key =
                u32::from(straight[0]) << 16 | u32::from(straight[1]) << 8 | u32::from(straight[2]);
            let slot = (key.wrapping_mul(0x9E37_79B1) >> 22) as usize % SLOTS;
            let out = match cache.get_mut(slot) {
                Some(e) if e.0 == key => e.1,
                entry => {
                    let out = self.gamut.proj_u8(&self.fwd, straight);
                    if let Some(e) = entry {
                        *e = (key, out);
                    }
                    out
                }
            };
            if a == 255 {
                p[0] = out[0];
                p[1] = out[1];
                p[2] = out[2];
            } else {
                let pre = |v: u8| ((u32::from(v) * u32::from(a) + 127) / 255) as u8;
                p[0] = pre(out[0]);
                p[1] = pre(out[1]);
                p[2] = pre(out[2]);
            }
            prev = (input, *p);
        }
    }
}

/// Luminosity of straight sRGB, as soft masks take it (§11.6.5.2).
fn gray([r, g, b]: [f32; 3]) -> f32 {
    0.3 * r + 0.59 * g + 0.11 * b
}

/// The tables for DeviceCMYK as drawn: one per process.
fn poly_gamut() -> Arc<Gamut> {
    static POLY: OnceLock<Arc<Gamut>> = OnceLock::new();
    Arc::clone(POLY.get_or_init(|| Arc::new(Gamut::new(Compensation::NONE))))
}

impl Profile {
    /// The gamut tables of this CMYK profile, made on first use and kept
    /// with the profile (so with the document's profiles, D184, D188).
    pub(crate) fn gamut(&self) -> Arc<Gamut> {
        Arc::clone(
            self.gamut
                .0
                .get_or_init(|| Arc::new(Gamut::new(Compensation::of(self, Intent::default())))),
        )
    }
}

impl Gamut {
    fn new(comp: Compensation) -> Gamut {
        Gamut {
            comp,
            nodes: (0..N * N * N).map(|_| OnceLock::new()).collect(),
            coarse: OnceLock::new(),
        }
    }

    /// The lattice point `(r, g, b)` of `fwd`'s tables.
    #[allow(clippy::arithmetic_side_effects)] // lattice indices < N
    fn node(&self, fwd: &Forward, r: usize, g: usize, b: usize) -> &Node {
        const ZERO: Node = Node {
            proj: [0.0; 3],
            ink: [0.0; 4],
        };
        let Some(cell) = self.nodes.get((r * N + g) * N + b) else {
            return &ZERO;
        };
        cell.get_or_init(|| {
            if r == N - 1 && g == N - 1 && b == N - 1 {
                // Paper stays white, whatever the profile calls it.
                return Node {
                    proj: [1.0; 3],
                    ink: [0.0; 4],
                };
            }
            let step = 1.0 / (N - 1) as f64;
            let t = [r, g, b].map(|i| i as f64 * step);
            let coarse = self.coarse.get_or_init(|| coarse_grid(fwd));
            let x = solve(fwd, coarse, t);
            let shown = fwd.eval(x);
            Node {
                proj: shown.map(|v| v as f32),
                ink: x.map(|v| v as f32),
            }
        })
    }

    /// Tetrahedral interpolation of the lattice at straight sRGB `rgb`: the
    /// four lattice points around it, along the path that takes the axes in
    /// decreasing order of their fraction.
    fn lookup<const M: usize>(
        &self,
        fwd: &Forward,
        rgb: [f32; 3],
        pick: impl Fn(&Node) -> [f32; M],
    ) -> [f32; M] {
        let axis = |v: f32| {
            let v = if v.is_finite() {
                v.clamp(0.0, 1.0)
            } else {
                0.0
            };
            let p = v * (N - 1) as f32;
            let i = (p as usize).min(N - 2);
            (i, p - i as f32)
        };
        let [(ri, rf), (gi, gf), (bi, bf)] = rgb.map(axis);
        let mut order = [(rf, 0usize), (gf, 1), (bf, 2)];
        if order[0].0 < order[1].0 {
            order.swap(0, 1);
        }
        if order[1].0 < order[2].0 {
            order.swap(1, 2);
        }
        if order[0].0 < order[1].0 {
            order.swap(0, 1);
        }
        let mut at = [ri, gi, bi];
        let mut out = [0.0f32; M];
        let mut prev = 1.0f32;
        for step in 0..4 {
            let f = order.get(step).map_or(0.0, |o| o.0);
            let w = prev - f;
            let n = self.node(fwd, at[0], at[1], at[2]);
            if w != 0.0 {
                for (o, v) in out.iter_mut().zip(pick(n)) {
                    *o += w * v;
                }
            }
            prev = f;
            if let Some(&(_, axis)) = order.get(step)
                && let Some(a) = at.get_mut(axis)
            {
                *a = a.saturating_add(1);
            }
        }
        out
    }

    /// `R` of an 8-bit sRGB colour as an 8-bit one: [`Gamut::lookup`] with
    /// integer axis positions, for the page pass.
    fn proj_u8(&self, fwd: &Forward, rgb: [u8; 3]) -> [u8; 3] {
        let [(ri, rf), (gi, gf), (bi, bf)] = rgb.map(|v| {
            let (i, f) = AXIS.get(usize::from(v)).copied().unwrap_or((0, 0.0));
            (usize::from(i), f)
        });
        // The three fractions in decreasing order, with their axes.
        let mut o = [(rf, 0usize), (gf, 1), (bf, 2)];
        if o[0].0 < o[1].0 {
            o.swap(0, 1);
        }
        if o[1].0 < o[2].0 {
            o.swap(1, 2);
        }
        if o[0].0 < o[1].0 {
            o.swap(0, 1);
        }
        let mut at = [ri, gi, bi];
        let mut out = [0.0f32; 3];
        let mut prev = 1.0f32;
        for step in 0..4 {
            let (f, axis) = o.get(step).copied().unwrap_or((0.0, 0));
            let w = prev - f;
            if w != 0.0 {
                let n = self.node(fwd, at[0], at[1], at[2]);
                out[0] += w * n.proj[0];
                out[1] += w * n.proj[1];
                out[2] += w * n.proj[2];
            }
            prev = f;
            if let Some(a) = at.get_mut(axis) {
                *a = a.saturating_add(1);
            }
        }
        out.map(|v| (v * 255.0 + 0.5).clamp(0.0, 255.0) as u8)
    }

    /// `R(rgb)`: the colour the space shows for straight sRGB `rgb`.
    #[cfg(test)]
    pub(crate) fn proj(&self, fwd: &Forward, rgb: [f32; 3]) -> [f32; 3] {
        self.lookup(fwd, rgb, |n| n.proj)
    }

    /// `G⁻¹(rgb)`: inks that show `rgb`, interpolated: exact at lattice
    /// points, but across the gamut's edge, and where an ink runs into 0 or
    /// 1, they bend, and the colours the inks show can be several levels
    /// off `R(rgb)` there (a worst case of 12 in 300 random colours).
    pub(crate) fn ink(&self, fwd: &Forward, rgb: [f32; 3]) -> [f32; 4] {
        self.lookup(fwd, rgb, |n| n.ink)
    }
}

/// Lattice points per ink of the coarse grid that picks starting points.
const COARSE: usize = 7;

/// `F` at every point of a coarse grid of inks, for starting points: the
/// cost has local minima where `F` is clamped (dark colours), so one start
/// isn't enough.
fn coarse_grid(fwd: &Forward) -> Vec<([f64; 4], [f64; 3])> {
    let at = |i: usize| i as f64 / (COARSE - 1) as f64;
    let mut v = Vec::with_capacity(COARSE.pow(4));
    for c in 0..COARSE {
        for m in 0..COARSE {
            for y in 0..COARSE {
                for k in 0..COARSE {
                    let x = [at(c), at(m), at(y), at(k)];
                    v.push((x, fwd.eval(x)));
                }
            }
        }
    }
    v
}

/// The inks `x*` minimising `|F(x) − t|² + K_WEIGHT·(K − K₀)²` over
/// `[0, 1]⁴`, with `K₀ = min(1 − t)`: Levenberg–Marquardt with the box
/// handled by freezing variables that sit on a bound and push outwards.
/// Starts from the coarse grid's two nearest points and keeps the better.
fn solve(fwd: &Forward, coarse: &[([f64; 4], [f64; 3])], t: [f64; 3]) -> [f64; 4] {
    let k0 = (1.0 - t[0].max(t[1]).max(t[2])).clamp(0.0, 1.0);
    let mut near = [([0.0, 0.0, 0.0, k0], f64::MAX); 2];
    for (x, y) in coarse {
        let d = dist2(*y, t);
        if d < near[0].1 {
            near[1] = near[0];
            near[0] = (*x, d);
        } else if d < near[1].1 {
            near[1] = (*x, d);
        }
    }
    let mut best: Option<([f64; 4], f64)> = None;
    for (start, _) in near {
        let (x, c) = refine(fwd, t, k0, start);
        if best.is_none_or(|(_, bc)| c < bc - 1e-12) {
            best = Some((x, c));
        }
        // A start that reaches the colour (to a hundredth of a level)
        // needs no second opinion: the rest is the choice of K.
        if data_error(fwd, t, x) < 1.5e-9 {
            break;
        }
    }
    best.map_or(near[0].0, |(x, _)| x)
}

fn dist2(a: [f64; 3], b: [f64; 3]) -> f64 {
    a.iter().zip(b).map(|(x, y)| (x - y).powi(2)).sum()
}

/// `|F(x) − t|²`.
fn data_error(fwd: &Forward, t: [f64; 3], x: [f64; 4]) -> f64 {
    dist2(fwd.eval(x), t)
}

/// One local minimisation from `x`: the point and its cost.
#[allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)] // fixed 4-arrays, loop bounds ≤ 4
fn refine(fwd: &Forward, t: [f64; 3], k0: f64, mut x: [f64; 4]) -> ([f64; 4], f64) {
    const H: f64 = 2e-3;
    let rk = K_WEIGHT.sqrt();
    let cost = |x: [f64; 4]| data_error(fwd, t, x) + K_WEIGHT * (x[3] - k0).powi(2);
    let mut cur = cost(x);
    let mut mu = 1e-3;
    for _ in 0..60 {
        let y0 = fwd.eval(x);
        let r = [y0[0] - t[0], y0[1] - t[1], y0[2] - t[2], rk * (x[3] - k0)];
        // Jacobian by forward differences, stepping inwards at a bound.
        let mut j = [[0.0f64; 4]; 4];
        for v in 0..4 {
            let h = if x[v] + H <= 1.0 { H } else { -H };
            let mut xv = x;
            xv[v] += h;
            let y = fwd.eval(xv);
            for i in 0..3 {
                j[i][v] = (y[i] - y0[i]) / h;
            }
        }
        j[3][3] = rk;
        let mut g = [0.0f64; 4];
        let mut a = [[0.0f64; 4]; 4];
        for u in 0..4 {
            for v in 0..4 {
                for row in &j {
                    a[u][v] += row[u] * row[v];
                }
            }
            for (row, ri) in j.iter().zip(r) {
                g[u] += row[u] * ri;
            }
        }
        // Variables on a bound that the gradient pushes outwards stay put.
        let frozen: [bool; 4] =
            std::array::from_fn(|v| (x[v] <= 0.0 && g[v] > 0.0) || (x[v] >= 1.0 && g[v] < 0.0));
        let mut improved = false;
        for _ in 0..10 {
            let mut m = a;
            let mut rhs = [0.0f64; 4];
            for u in 0..4 {
                if frozen[u] {
                    m[u] = [0.0; 4];
                    for row in m.iter_mut() {
                        row[u] = 0.0;
                    }
                    m[u][u] = 1.0;
                } else {
                    m[u][u] += mu * a[u][u].max(1e-6) + 1e-9;
                    rhs[u] = -g[u];
                }
            }
            let Some(d) = solve4(m, rhs) else {
                mu *= 10.0;
                continue;
            };
            let mut nx = x;
            for v in 0..4 {
                nx[v] = (x[v] + d[v]).clamp(0.0, 1.0);
            }
            let c = cost(nx);
            if c < cur {
                let step = (0..4).map(|v| (nx[v] - x[v]).abs()).fold(0.0, f64::max);
                let gain = cur - c;
                x = nx;
                cur = c;
                mu = (mu * 0.3).max(1e-9);
                improved = step > 1e-5 && gain > 1e-9;
                break;
            }
            mu *= 5.0;
        }
        if !improved {
            break;
        }
    }
    (x, cur)
}

/// Solve the 4 × 4 system `m·d = rhs` by Gaussian elimination with pivoting.
#[allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)] // fixed 4-arrays, loop bounds ≤ 4
fn solve4(mut m: [[f64; 4]; 4], mut rhs: [f64; 4]) -> Option<[f64; 4]> {
    for c in 0..4 {
        let p = (c..4).max_by(|&a, &b| m[a][c].abs().total_cmp(&m[b][c].abs()))?;
        if m[p][c].abs().is_nan() || m[p][c].abs() <= 1e-14 {
            return None;
        }
        m.swap(c, p);
        rhs.swap(c, p);
        for r in c + 1..4 {
            let f = m[r][c] / m[c][c];
            let pivot = m[c];
            for (x, pv) in m[r].iter_mut().zip(pivot).skip(c) {
                *x -= f * pv;
            }
            rhs[r] -= f * rhs[c];
        }
    }
    let mut d = [0.0f64; 4];
    for r in (0..4).rev() {
        let mut s = rhs[r];
        for k in r + 1..4 {
            s -= m[r][k] * d[k];
        }
        d[r] = s / m[r][r];
    }
    d.iter().all(|v| v.is_finite()).then_some(d)
}

#[cfg(test)]
#[allow(clippy::arithmetic_side_effects, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn poly() -> GroupSpace {
        GroupSpace::of_space(&ColourSpace::Cmyk)
    }

    /// The DeviceCMYK tables.
    struct Tab(Arc<Gamut>);

    impl Tab {
        fn at(&self, rgb: [f32; 3]) -> ([f32; 3], [f32; 4]) {
            (
                self.0.proj(&Forward::Poly, rgb),
                self.0.ink(&Forward::Poly, rgb),
            )
        }
    }

    fn gamut() -> Tab {
        Tab(poly_gamut())
    }

    /// Small seeded generator (xorshift), 0–1.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> f64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 11) as f64 / (1u64 << 53) as f64
        }
    }

    fn levels(a: [f32; 3], b: [f32; 3]) -> f32 {
        (0..3)
            .map(|i| (a[i] - b[i]).abs() * 255.0)
            .fold(0.0, f32::max)
    }

    fn f(x: [f64; 4]) -> [f32; 3] {
        colour::cmyk_to_srgb(x[0], x[1], x[2], x[3]).map(|v| v as f32)
    }

    fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
        (0..3)
            .map(|i| ((a[i] - b[i]) * 255.0).powi(2))
            .sum::<f32>()
            .sqrt()
    }

    #[test]
    fn colours_in_gamut_do_not_move() {
        let g = gamut();
        let mut rng = Rng(0x1234_5678_9abc_def1);
        let mut worst = 0.0f32;
        for _ in 0..1000 {
            let x = [rng.next(), rng.next(), rng.next(), rng.next()];
            let c = f(x);
            let (r, _) = g.at(c);
            worst = worst.max(levels(r, c));
        }
        assert!(worst <= 2.0, "worst {worst}");
    }

    #[test]
    fn projection_is_a_nearest_point() {
        let g = gamut();
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        // Brute force over an 11⁴ grid of inks.
        let grid: Vec<[f32; 3]> = (0..11usize.pow(4))
            .map(|i| {
                let d = |k: u32| (i / 11usize.pow(k) % 11) as f64 / 10.0;
                f([d(0), d(1), d(2), d(3)])
            })
            .collect();
        for _ in 0..200 {
            let c = [rng.next() as f32, rng.next() as f32, rng.next() as f32];
            let (r, _) = g.at(c);
            let brute = grid.iter().map(|p| dist(*p, c)).fold(f32::MAX, f32::min);
            assert!(
                dist(r, c) <= brute + 2.0,
                "{c:?}: {} vs brute force {brute}",
                dist(r, c)
            );
        }
    }

    #[test]
    fn gray_axis_is_kept() {
        let g = gamut();
        // Where some inks reach the gray (a 21⁴ grid of inks comes within a
        // level of it), the projection leaves it.
        let mut grid = Vec::new();
        for c in 0..=20 {
            for m in 0..=20 {
                for y in 0..=20 {
                    for k in 0..=20 {
                        grid.push(f([c, m, y, k].map(|v| f64::from(v) / 20.0)));
                    }
                }
            }
        }
        let mut checked = 0;
        for v in 0..=255u32 {
            let c = [v as f32 / 255.0; 3];
            if grid.iter().all(|p| dist(*p, c) > 1.0) {
                continue;
            }
            checked += 1;
            let (r, _) = g.at(c);
            assert!(levels(r, c) <= 2.0, "gray {v}: {r:?}");
        }
        assert!(checked > 40, "{checked} grays are reachable");
    }

    #[test]
    fn a_pantone_red_moves_to_what_cmyk_prints() {
        // The Lab-alternate red of tier-C 0000825 (234, 12, 51) is outside
        // the gamut. The nearest colour the polynomial prints, by search,
        // is (228, 39, 51), 27.4 levels away. Near it the gamut's edge is
        // a long flat valley: (236, 41, 51), which an earlier prototype
        // gave, is 29.1 levels away and on it too.
        let c = [234.0 / 255.0, 12.0 / 255.0, 51.0 / 255.0];
        let (r, _) = gamut().at(c);
        let want = [228.0, 39.0, 51.0];
        for (v, w) in r.iter().zip(want) {
            assert!((v * 255.0 - w).abs() <= 3.0, "{r:?}");
        }
        assert!(dist(r, c) <= 28.0, "{r:?}");
        assert!(dist(r, c) <= dist([236.0 / 255.0, 41.0 / 255.0, 51.0 / 255.0], c));
    }

    #[test]
    fn white_is_white_and_projecting_twice_changes_nothing() {
        let g = gamut();
        assert_eq!(g.at([1.0; 3]).0, [1.0; 3]);
        let mut px = [255u8, 255, 255, 255];
        poly().project(&mut px, [0; 4]);
        assert_eq!(px, [255; 4]);
        let mut rng = Rng(77);
        let (mut worst, mut over) = (0.0f32, 0);
        for _ in 0..300 {
            let c = [rng.next() as f32, rng.next() as f32, rng.next() as f32];
            let once = g.at(c).0;
            let twice = g.at(once).0;
            worst = worst.max(levels(once, twice));
            over += usize::from(levels(once, twice) > 1.0);
        }
        // The table's chords cut the gamut's curved edge, so a second pass
        // moves colours near it by a level or two (most random colours are
        // outside the gamut: 156 of 300 move over a level, 4.1 at most).
        assert!(
            over <= 200 && worst <= 5.0,
            "{over} over a level, worst {worst}"
        );
    }

    #[test]
    fn the_inverse_shows_the_projection() {
        let g = gamut();
        let mut rng = Rng(4242);
        let (mut worst, mut over) = (0.0f32, 0);
        for _ in 0..300 {
            let c = [rng.next() as f32, rng.next() as f32, rng.next() as f32];
            let (r, ink) = g.at(c);
            let back = f(ink.map(f64::from));
            worst = worst.max(levels(back, r));
            over += usize::from(levels(back, r) > 0.75);
        }
        // Inks bend across the gamut's edge and where one runs into 0 or 1,
        // so the table's interpolated inks show a colour a few levels off
        // `R` there (17 of 300 colours here are over 0.75 level, and 11.5
        // is the worst), and `R`, a chord of the curved edge, may not be
        // printable at all.
        assert!(
            over <= 30 && worst <= 12.5,
            "{over} over 0.75 level, worst {worst}"
        );
    }

    #[test]
    fn gray_group_keeps_luminosity() {
        let g = GroupSpace::Gray;
        let mut px = [255u8, 0, 0, 255, 100, 0, 0, 100, 5, 6, 7, 0];
        g.project(&mut px, [0; 4]);
        assert_eq!(&px[..4], &[77, 77, 77, 255]);
        // Premultiplied: luminosity of the premultiplied colour.
        assert_eq!(&px[4..8], &[30, 30, 30, 100]);
        // Fully transparent pixels stay.
        assert_eq!(&px[8..], &[5, 6, 7, 0]);
    }

    #[test]
    fn cmyk_blends_act_on_the_complements() {
        let s = poly();
        let (cb, cs) = ([0.2, 0.5, 0.0, 0.1], [0.5, 0.5, 1.0, 0.3]);
        let r = s.blend(Blend::Multiply, cb, cs);
        for i in 0..4 {
            let want = 1.0 - (1.0 - cb[i]) * (1.0 - cs[i]);
            assert!((r[i] - want).abs() < 1e-6, "{i}: {r:?}");
        }
        // The pixel is F of that.
        let shown = s.show(r);
        let want = f(r.map(f64::from));
        assert!(levels(shown, want) < 0.01);
        // Screen: complements multiply of complements.
        let r = s.blend(Blend::Screen, cb, cs);
        for i in 0..4 {
            assert!((r[i] - cb[i] * cs[i]).abs() < 1e-6, "{i}: {r:?}");
        }
        // Luminosity takes the source's K, Hue the backdrop's.
        assert_eq!(s.blend(Blend::Luminosity, cb, cs)[3], 0.3);
        assert_eq!(s.blend(Blend::Hue, cb, cs)[3], 0.1);
        assert_eq!(s.blend(Blend::Color, cb, cs)[3], 0.1);
        assert_eq!(s.blend(Blend::Saturation, cb, cs)[3], 0.1);
    }

    /// §11.3.5.3 in a CMYK space (D196): the non-separable modes work on the
    /// complements of C, M, Y as RGB, and K is the backdrop's for Hue,
    /// Saturation and Color and the source's for Luminosity. The expected
    /// inks are worked out by hand from the formulas: for the backdrop
    /// (0.2, 0.4, 0, 0.3) and source (0.5, 0, 0.8, 0.6) the complements are
    /// Cb = (0.8, 0.6, 1) with Lum 0.704 and Cs = (0.5, 1, 0.2) with Lum
    /// 0.762. A CMYK pixmap from MuPDF 1.28.6, used as a black box, shows
    /// the same inks to three decimals.
    #[test]
    fn cmyk_non_separable_modes_keep_the_right_k() {
        let s = poly();
        let (cb, cs) = ([0.2, 0.4, 0.0, 0.3], [0.5, 0.0, 0.8, 0.6]);
        let near = |a: [f32; 4], b: [f32; 4]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-3);
        // Hue: SetLum(SetSat(Cs, Sat(Cb)), Lum(Cb)) = (0.573, 0.823, 0.423).
        let r = s.blend(Blend::Hue, cb, cs);
        assert!(near(r, [0.427, 0.177, 0.577, 0.3]), "{r:?}");
        // Saturation: SetSat(Cb, 0.8) = (0.4, 0, 0.8), then SetLum to 0.704
        // overshoots and clips back to Cb itself.
        let r = s.blend(Blend::Saturation, cb, cs);
        assert!(near(r, [0.2, 0.4, 0.0, 0.3]), "{r:?}");
        // Color: SetLum(Cs, Lum(Cb)) moves Cs by 0.704 − 0.762 = −0.058.
        let r = s.blend(Blend::Color, cb, cs);
        assert!(near(r, [0.558, 0.058, 0.858, 0.3]), "{r:?}");
        // Luminosity: SetLum(Cb, Lum(Cs)) = (0.839, 0.678, 1) after clipping.
        let r = s.blend(Blend::Luminosity, cb, cs);
        assert!(near(r, [0.161, 0.322, 0.0, 0.6]), "{r:?}");
    }

    /// At a lattice point nothing is interpolated: the inks show exactly
    /// the projection.
    #[test]
    fn inverse_is_exact_at_lattice_points() {
        let g = gamut();
        for (r, gr, b) in [(3, 20, 7), (32, 5, 9), (16, 16, 16), (0, 0, 0), (30, 2, 1)] {
            let c = [r, gr, b].map(|i| i as f32 / (N - 1) as f32);
            let (p, ink) = g.at(c);
            assert!(levels(f(ink.map(f64::from)), p) <= 0.5, "{c:?}");
        }
    }

    #[test]
    fn the_page_pass_reads_the_table_as_the_float_path_does() {
        let g = poly_gamut();
        let mut rng = Rng(99);
        for _ in 0..500 {
            let c = [rng.next(), rng.next(), rng.next()].map(|v| (v * 255.0) as u8);
            let a = g.proj_u8(&Forward::Poly, c);
            let b = g.proj(&Forward::Poly, c.map(|v| f32::from(v) / 255.0));
            for i in 0..3 {
                assert!(
                    (f32::from(a[i]) - b[i] * 255.0).abs() <= 0.51,
                    "{c:?}: {a:?} vs {b:?}"
                );
            }
        }
    }

    #[test]
    fn runs_project_as_single_pixels_do() {
        let g = poly();
        let skip = [255, 255, 255, 255];
        let mut rng = Rng(5);
        let mut px = Vec::new();
        for _ in 0..400 {
            let a = [rng.next(), rng.next(), rng.next(), rng.next()].map(|v| (v * 255.0) as u8);
            // Premultiplied, and sometimes opaque, clear or the backdrop.
            let a = match a[3] % 5 {
                0 => [a[0], a[1], a[2], 255],
                1 => [0; 4],
                2 => skip,
                _ => [a[0].min(a[3]), a[1].min(a[3]), a[2].min(a[3]), a[3]],
            };
            for _ in 0..1 + a[0] % 4 {
                px.extend_from_slice(&a);
            }
        }
        let mut one = px.clone();
        for p in one.as_chunks_mut::<4>().0 {
            g.project(p, skip);
        }
        let mut run = px;
        g.project(&mut run, skip);
        assert_eq!(run, one);
    }
}
