//! ICC profiles for `ICCBased` colour spaces (#119, D71), written from
//! ICC.1:2010 (profile version 4.3) and ICC.1:2001-04 (version 2).
//!
//! A profile converts its colours to the profile connection space (PCS,
//! CIE XYZ or L*a*b* under D50), which is then taken to sRGB. Supported:
//! gray and RGB matrix/TRC profiles, and `AToB` lookup tables (`mft1`,
//! `mft2`, `mAB `) for gray, RGB and CMYK. Gray and RGB use their
//! matrix/TRC model when they have one; CMYK and table-only profiles use
//! the `AToB` table of the rendering intent (D184): `A2B0` perceptual,
//! `A2B1` relative colorimetric (and absolute, scaled by the media white
//! point), `A2B2` saturation, each falling back to the others in the order
//! the ICC specification gives (ICC.1:2010 §9.2.1–9.2.3). Anything else
//! is `None`, and the caller uses the colour space's alternate.
//!
//! Lenient (D10, D14): offsets and counts are checked against the data,
//! and tables are capped, so a corrupt profile is refused, never trusted.

/// Most CLUT entries (grid points ^ inputs × outputs) a table may hold.
const MAX_CLUT: usize = 1 << 22;
/// Most entries in one curve table.
const MAX_CURVE: usize = 1 << 16;

/// A rendering intent (ISO 32000-1 §8.6.5.8, Table 70; ICC.1:2010 §7.2.15).
/// The initial intent is relative colorimetric.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Intent {
    Perceptual,
    #[default]
    RelativeColorimetric,
    Saturation,
    AbsoluteColorimetric,
}

impl Intent {
    /// The intent a name gives; `None` for an unknown name.
    pub(crate) fn from_name(name: &[u8]) -> Option<Intent> {
        Some(match name {
            b"Perceptual" => Intent::Perceptual,
            b"RelativeColorimetric" => Intent::RelativeColorimetric,
            b"Saturation" => Intent::Saturation,
            b"AbsoluteColorimetric" => Intent::AbsoluteColorimetric,
            _ => return None,
        })
    }

    /// The `AToB` tables to try, in order (A2B0, A2B1, A2B2 are 0, 1, 2).
    fn tables(self) -> [usize; 3] {
        match self {
            Intent::Perceptual => [0, 1, 2],
            Intent::RelativeColorimetric | Intent::AbsoluteColorimetric => [1, 0, 2],
            Intent::Saturation => [2, 0, 1],
        }
    }
}

/// A parsed profile: its input components and how they become sRGB.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Profile {
    n: usize,
    model: Model,
    /// The media white point (`wtpt`), which absolute colorimetric scales
    /// the PCS by; `None` when the profile has none.
    white: Option<[f64; 3]>,
    /// The tables a CMYK group colour space made from this profile
    /// (`render::gamut`, D188), on first use.
    pub(super) gamut: super::gamut::GamutCell,
}

#[derive(Debug, Clone, PartialEq)]
enum Model {
    /// Gray TRC: the curve gives the achromatic channel of the PCS,
    /// luminance Y, or where `lab` is set (PCS L*a*b*) L*, 0–1 for 0–100.
    Gray { trc: Curve, lab: bool },
    /// RGB matrix/TRC: curves to linear, then columns rXYZ, gXYZ, bXYZ.
    Matrix([Curve; 3], [[f64; 3]; 3]),
    /// `AToB` tables, one per intent family, each read on first use.
    Tables(Box<Tables>),
}

/// The profile's bytes and the `AToB0`–`AToB2` tables read from them so
/// far (profiles with CMYK tables run to megabytes; most pages use one
/// intent).
#[derive(Debug, Clone, PartialEq)]
struct Tables {
    data: Vec<u8>,
    n: usize,
    pcs_lab: bool,
    luts: [std::sync::OnceLock<Option<Lut>>; 3],
}

impl Tables {
    /// The table for `intent`, with the fallbacks of [`Intent::tables`].
    fn pick(&self, intent: Intent) -> Option<&Lut> {
        intent.tables().into_iter().find_map(|i| {
            self.luts
                .get(i)?
                .get_or_init(|| {
                    let sig = [b"A2B0", b"A2B1", b"A2B2"].get(i)?;
                    find_tag(&self.data, sig).and_then(|t| lut(t, self.n, self.pcs_lab))
                })
                .as_ref()
        })
    }
}

/// The data of tag `sig`.
fn find_tag<'a>(data: &'a [u8], sig: &[u8; 4]) -> Option<&'a [u8]> {
    let r = Reader(data);
    let count = usize::try_from(r.u32(128)?).ok()?.min(1024);
    (0..count).find_map(|i| {
        let at = i.checked_mul(12)?.checked_add(132)?;
        if r.tag_sig(at)? != *sig {
            return None;
        }
        let off = usize::try_from(r.u32(at.checked_add(4)?)?).ok()?;
        let len = usize::try_from(r.u32(at.checked_add(8)?)?).ok()?;
        data.get(off..off.checked_add(len)?)
    })
}

/// A one-dimensional curve on 0–1.
#[derive(Debug, Clone, PartialEq)]
enum Curve {
    Identity,
    Gamma(f64),
    /// Evenly spaced samples, linearly interpolated.
    Table(Vec<f32>),
    /// `parametricCurveType` function `kind` (0–4) with its parameters.
    Para(u16, [f64; 7]),
}

impl Curve {
    fn eval(&self, x: f64) -> f64 {
        let x = if x.is_finite() {
            x.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let y = match self {
            Curve::Identity => x,
            Curve::Gamma(g) => x.powf(*g),
            Curve::Table(t) => {
                let last = t.len().saturating_sub(1);
                let p = x * last as f64;
                let i = (p.floor() as usize).min(last);
                let f = p - i as f64;
                let a = f64::from(t.get(i).copied().unwrap_or(0.0));
                let b = f64::from(t.get(i.saturating_add(1)).copied().unwrap_or(a as f32));
                a + (b - a) * f
            }
            Curve::Para(kind, [g, a, b, c, d, e, f]) => {
                let pow = |v: f64| if v > 0.0 { v.powf(*g) } else { 0.0 };
                match kind {
                    0 => pow(x),
                    1 => {
                        if x >= -b / a {
                            pow(a * x + b)
                        } else {
                            0.0
                        }
                    }
                    2 => {
                        if x >= -b / a {
                            pow(a * x + b) + c
                        } else {
                            *c
                        }
                    }
                    3 => {
                        if x >= *d {
                            pow(a * x + b)
                        } else {
                            c * x
                        }
                    }
                    _ => {
                        if x >= *d {
                            pow(a * x + b) + e
                        } else {
                            c * x + f
                        }
                    }
                }
            }
        };
        if y.is_finite() {
            y.clamp(0.0, 1.0)
        } else {
            0.0
        }
    }
}

/// How a table's output encodes the PCS.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Pcs {
    Xyz,
    /// L*a*b*, v4 encoding (`mAB `, and `mft1`): 0–1 is L* 0–100 and
    /// a*, b* −128–127.
    Lab,
    /// L*a*b*, the 16-bit legacy encoding of `mft2` (0xFF00 is L* 100).
    LabLegacy,
}

/// `AToB` processing: A curves, CLUT, M curves, matrix, B curves (an
/// `mft1`/`mft2` table fills A, CLUT and B).
#[derive(Debug, Clone, PartialEq)]
struct Lut {
    a: Vec<Curve>,
    clut: Option<Clut>,
    m: Vec<Curve>,
    matrix: Option<[f64; 12]>,
    b: Vec<Curve>,
    pcs: Pcs,
}

/// A colour lookup table: `grid[i]` points per input, first input
/// slowest, outputs innermost, values 0–1.
#[derive(Debug, Clone, PartialEq)]
struct Clut {
    grid: Vec<usize>,
    outputs: usize,
    data: Vec<f32>,
}

/// What [`Profile::cmyk8`] works out: for each component's samples, the
/// offset of the grid cell and the way into it; and the grid's strides.
#[derive(Debug, Clone)]
pub(super) struct Cmyk8 {
    at: Box<[[(u32, f64); 256]; 4]>,
    strides: [usize; 4],
}

impl Clut {
    /// The cell of a `g`-point axis that `x` is in, and how far into it.
    fn cell(x: f64, g: usize) -> (usize, f64) {
        let p = x.clamp(0.0, 1.0) * g.saturating_sub(1) as f64;
        let f = p.floor().min(g.saturating_sub(2) as f64).max(0.0);
        // A one-point grid has no neighbour to step to.
        (f as usize, if g > 1 { p - f } else { 0.0 })
    }

    /// [`Clut::eval`]'s walk for four inputs and three outputs, from the
    /// corner at `idx`: the same sums. Inputs with equal fractions may go in
    /// any order, as the corner between them has no weight.
    fn walk4(&self, mut idx: usize, mut f: [(f64, usize); 4]) -> [f64; 3] {
        for (i, j) in [(0, 1), (2, 3), (0, 2), (1, 3), (1, 2)] {
            if let Ok([a, b]) = f.get_disjoint_mut([i, j])
                && a.0 < b.0
            {
                std::mem::swap(a, b);
            }
        }
        let mut out = [0.0f64; 3];
        let mut w_prev = 1.0;
        for (f, stride) in f.into_iter().chain([(0.0, 0)]) {
            let w = w_prev - f;
            if w != 0.0
                && let Some(c) = self.data.get(idx..).and_then(<[f32]>::first_chunk::<3>)
            {
                for (o, c) in out.iter_mut().zip(c) {
                    *o += w * f64::from(*c);
                }
            }
            w_prev = f;
            idx = idx.saturating_add(stride);
        }
        out
    }

    /// Simplex (tetrahedral for 3 inputs) interpolation in the cell around
    /// `x`: n + 1 corners, along the path that takes the inputs in
    /// decreasing order of their fraction, instead of multilinear's 2ⁿ
    /// (D71: 5 rather than 16 reads for CMYK).
    fn eval(&self, x: &[f64], out: &mut [f64; 3]) {
        let n = self.grid.len().min(15);
        let mut frac = [(0.0f64, 0usize); 15];
        let mut idx = 0usize;
        let mut s = self.outputs;
        for i in (0..n).rev() {
            let g = self.grid.get(i).copied().unwrap_or(1);
            let (cell, f) = Clut::cell(x.get(i).copied().unwrap_or(0.0), g);
            idx = idx.saturating_add(cell.saturating_mul(s));
            if let Some(fr) = frac.get_mut(i) {
                *fr = (f, s);
            }
            s = s.saturating_mul(g);
        }
        let order = frac.get_mut(..n).unwrap_or_default();
        order.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
        let at = |idx: usize, j: usize| {
            f64::from(self.data.get(idx.saturating_add(j)).copied().unwrap_or(0.0))
        };
        let mut w_prev = 1.0;
        let add = |out: &mut [f64; 3], idx: usize, w: f64| {
            if w != 0.0 {
                for (j, o) in out.iter_mut().enumerate().take(self.outputs) {
                    *o += w * at(idx, j);
                }
            }
        };
        *out = [0.0; 3];
        for &(f, stride) in order.iter() {
            add(out, idx, w_prev - f);
            w_prev = f;
            idx = idx.saturating_add(stride);
        }
        add(out, idx, w_prev);
    }
}

/// D50, the PCS white (ICC.1:2010 §7.2.16).
const D50: [f64; 3] = [0.9642, 1.0, 0.8249];
/// XYZ (D50) to linear sRGB, with Bradford adaptation to D65.
const XYZ_D50_TO_SRGB: [[f64; 3]; 3] = [
    [3.133_856_1, -1.616_866_7, -0.490_614_6],
    [-0.978_768_4, 1.916_141_5, 0.033_454_0],
    [0.071_945_3, -0.228_991_4, 1.405_242_7],
];

impl Profile {
    /// Parse `data` as a profile for colours of its own colour space.
    pub(crate) fn parse(data: &[u8]) -> Option<Profile> {
        let r = Reader(data);
        let class = r.tag_sig(12)?;
        if !matches!(&class, b"mntr" | b"prtr" | b"scnr" | b"spac") {
            return None;
        }
        let n = match &r.tag_sig(16)? {
            b"GRAY" => 1,
            b"RGB " => 3,
            b"CMYK" => 4,
            _ => return None,
        };
        let pcs_lab = match &r.tag_sig(20)? {
            b"XYZ " => false,
            b"Lab " => true,
            _ => return None,
        };
        let tag = |sig: &[u8; 4]| find_tag(data, sig);
        let model = match n {
            1 => tag(b"kTRC")
                .and_then(curve)
                .map(|trc| Model::Gray { trc, lab: pcs_lab }),
            3 => (|| {
                let xyz = |s| tag(s).and_then(xyz_tag);
                let [rx, gx, bx] = [xyz(b"rXYZ")?, xyz(b"gXYZ")?, xyz(b"bXYZ")?];
                let trc = [
                    tag(b"rTRC").and_then(curve)?,
                    tag(b"gTRC").and_then(curve)?,
                    tag(b"bTRC").and_then(curve)?,
                ];
                let m = [
                    [rx[0], gx[0], bx[0]],
                    [rx[1], gx[1], bx[1]],
                    [rx[2], gx[2], bx[2]],
                ];
                Some(Model::Matrix(trc, m))
            })(),
            _ => None,
        };
        let model = match model {
            Some(m) => m,
            None => {
                let tables = Tables {
                    data: data.to_vec(),
                    n,
                    pcs_lab,
                    luts: Default::default(),
                };
                // At least one table must read, or the profile is no use.
                tables.pick(Intent::Perceptual)?;
                Model::Tables(Box::new(tables))
            }
        };
        let white = tag(b"wtpt").and_then(xyz_tag);
        Some(Profile {
            n,
            model,
            white,
            gamut: super::gamut::GamutCell::default(),
        })
    }

    /// Whether this is an sRGB profile: an RGB matrix/TRC model whose
    /// colours come out unchanged (within half a level), so the caller can
    /// treat its colours as device RGB and skip the transform (D71). Most
    /// ICC-tagged photos carry one.
    pub(crate) fn is_srgb(&self) -> bool {
        let Model::Matrix(trc, m) = &self.model else {
            return false;
        };
        // Each primary's column, taken to sRGB, should be that primary.
        let [[a, b, c], [d, e, f], [g, h, k]] = *m;
        let identity = [[a, d, g], [b, e, h], [c, f, k]]
            .into_iter()
            .zip([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]])
            .all(|(col, unit)| {
                mul(&XYZ_D50_TO_SRGB, col)
                    .iter()
                    .zip(unit)
                    .all(|(v, u)| (v - u).abs() < 0.003)
            });
        let decode = |v: f64| {
            if v <= 0.040_45 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        identity
            && trc.iter().all(|t| {
                (0..=64).all(|i| {
                    let v = f64::from(i) / 64.0;
                    (t.eval(v) - decode(v)).abs() < 0.002
                })
            })
    }

    /// Number of input components.
    pub(crate) fn components(&self) -> usize {
        self.n
    }

    /// Linear sRGB (clipped to 0–1) of `c`, components 0–1, under
    /// `intent`. Gray and matrix/TRC profiles have one rendering for the
    /// perceptual, relative colorimetric and saturation intents; absolute
    /// colorimetric also scales the PCS by the media white point
    /// (ICC.1:2010 §6.3.2), so paper white keeps its tint.
    pub(crate) fn to_linear_srgb(&self, c: &[f64], intent: Intent) -> [f64; 3] {
        let at = |i: usize| c.get(i).copied().unwrap_or(0.0);
        let xyz = match &self.model {
            Model::Gray { trc, lab } => {
                // Neutral at every intent, so only luminance matters.
                let v = trc.eval(at(0));
                let y = if *lab {
                    lab_to_xyz(100.0 * v, 0.0, 0.0)[1]
                } else {
                    v
                };
                return [y; 3];
            }
            Model::Matrix(trc, m) => {
                let lin = [trc[0].eval(at(0)), trc[1].eval(at(1)), trc[2].eval(at(2))];
                mul(m, lin)
            }
            Model::Tables(t) => match t.pick(intent) {
                Some(l) => l.eval(c),
                None => return [0.0; 3],
            },
        };
        self.pcs_to_linear_srgb(xyz, intent)
    }

    /// Of an RGB profile of three curves and a matrix: component `k`'s curve
    /// at `x`. `None` for other profiles.
    pub(super) fn channel(&self, k: usize, x: f64) -> Option<f64> {
        match &self.model {
            Model::Matrix(trc, _) => trc.get(k).map(|t| t.eval(x)),
            _ => None,
        }
    }

    /// [`Profile::to_linear_srgb`] of components whose curves
    /// ([`Profile::channel`]) give `lin`.
    pub(super) fn channels_to_linear_srgb(&self, lin: [f64; 3], intent: Intent) -> [f64; 3] {
        match &self.model {
            Model::Matrix(_, m) => self.pcs_to_linear_srgb(mul(m, lin), intent),
            _ => [0.0; 3],
        }
    }

    /// For a CMYK profile with a colour table: its first steps worked out
    /// for every 8-bit sample, sample `v` of component `k` being
    /// `component(k, v)`. `None` for other profiles.
    pub(super) fn cmyk8(
        &self,
        intent: Intent,
        component: impl Fn(usize, u8) -> f64,
    ) -> Option<Cmyk8> {
        let Model::Tables(t) = &self.model else {
            return None;
        };
        let lut = t.pick(intent)?;
        let clut = lut.clut.as_ref()?;
        let grid: [usize; 4] = clut.grid.as_slice().try_into().ok()?;
        if self.n != 4 || clut.outputs != 3 {
            return None;
        }
        let mut at = Box::new([[(0u32, 0.0); 256]; 4]);
        let mut strides = [0usize; 4];
        let mut stride = 3usize;
        for k in (0..4).rev() {
            let g = grid.get(k).copied()?;
            for v in 0..=255u8 {
                let c = component(k, v);
                let x = lut.a.get(k).map_or(c, |curve| curve.eval(c));
                let (i, f) = Clut::cell(x, g);
                *at.get_mut(k)?.get_mut(usize::from(v))? =
                    (u32::try_from(i.checked_mul(stride)?).ok()?, f);
            }
            *strides.get_mut(k)? = stride;
            stride = stride.checked_mul(g)?;
        }
        Some(Cmyk8 { at, strides })
    }

    /// [`Profile::to_linear_srgb`] of the 8-bit samples `px`, with `t` made
    /// by [`Profile::cmyk8`] for the same intent.
    pub(super) fn cmyk8_to_linear_srgb(&self, t: &Cmyk8, px: [u8; 4], intent: Intent) -> [f64; 3] {
        let Model::Tables(m) = &self.model else {
            return [0.0; 3];
        };
        let Some((lut, clut)) = m.pick(intent).and_then(|l| Some((l, l.clut.as_ref()?))) else {
            return [0.0; 3];
        };
        let mut idx = 0usize;
        let mut frac = [(0.0f64, 0usize); 4];
        for (((o, v), row), stride) in frac.iter_mut().zip(px).zip(t.at.iter()).zip(t.strides) {
            let (i, f) = row.get(usize::from(v)).copied().unwrap_or_default();
            idx = idx.saturating_add(i as usize);
            *o = (f, stride);
        }
        self.pcs_to_linear_srgb(lut.finish(clut.walk4(idx, frac)), intent)
    }

    fn pcs_to_linear_srgb(&self, mut xyz: [f64; 3], intent: Intent) -> [f64; 3] {
        if intent == Intent::AbsoluteColorimetric
            && let Some(w) = self.white
        {
            for ((v, w), d) in xyz.iter_mut().zip(w).zip(D50) {
                *v *= w / d;
            }
        }
        mul(&XYZ_D50_TO_SRGB, xyz).map(|v| {
            if v.is_finite() {
                v.clamp(0.0, 1.0)
            } else {
                0.0
            }
        })
    }
}

impl Lut {
    /// PCS XYZ (D50) of input `c`.
    fn eval(&self, c: &[f64]) -> [f64; 3] {
        let mut x = [0.0f64; 4];
        for (i, v) in x.iter_mut().enumerate() {
            let c = c.get(i).copied().unwrap_or(0.0);
            *v = self.a.get(i).map_or(c, |k| k.eval(c));
        }
        let mut v = [x[0], x[1], x[2]];
        if let Some(clut) = &self.clut {
            clut.eval(&x, &mut v);
        }
        self.finish(v)
    }

    /// The steps after the colour table.
    fn finish(&self, mut v: [f64; 3]) -> [f64; 3] {
        for (o, k) in v.iter_mut().zip(&self.m) {
            *o = k.eval(*o);
        }
        if let Some(m) = &self.matrix {
            let [a, b, c] = v;
            v = [
                m[0] * a + m[1] * b + m[2] * c + m[9],
                m[3] * a + m[4] * b + m[5] * c + m[10],
                m[6] * a + m[7] * b + m[8] * c + m[11],
            ];
        }
        for (o, k) in v.iter_mut().zip(&self.b) {
            *o = k.eval(*o);
        }
        match self.pcs {
            // u1Fixed15: 1.0 is 0x8000 of 0xFFFF.
            Pcs::Xyz => v.map(|t| t * 65535.0 / 32768.0),
            Pcs::Lab => lab_to_xyz(100.0 * v[0], 255.0 * v[1] - 128.0, 255.0 * v[2] - 128.0),
            Pcs::LabLegacy => {
                let s = 65535.0 / 65280.0;
                lab_to_xyz(
                    100.0 * v[0] * s,
                    255.0 * v[1] * s - 128.0,
                    255.0 * v[2] * s - 128.0,
                )
            }
        }
    }
}

fn mul(m: &[[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
    m.map(|r| r[0] * v[0] + r[1] * v[1] + r[2] * v[2])
}

/// CIE L*a*b* to XYZ, both under D50.
fn lab_to_xyz(l: f64, a: f64, b: f64) -> [f64; 3] {
    let finv = |t: f64| {
        if t > 6.0 / 29.0 {
            t * t * t
        } else {
            3.0 * (6.0f64 / 29.0).powi(2) * (t - 4.0 / 29.0)
        }
    };
    let fy = (l + 16.0) / 116.0;
    [
        finv(fy + a / 500.0) * D50[0],
        finv(fy) * D50[1],
        finv(fy - b / 200.0) * D50[2],
    ]
}

/// Big-endian reads that fail past the end.
#[derive(Clone, Copy)]
struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn bytes<const N: usize>(&self, at: usize) -> Option<[u8; N]> {
        self.0.get(at..at.checked_add(N)?)?.try_into().ok()
    }
    fn tag_sig(&self, at: usize) -> Option<[u8; 4]> {
        self.bytes(at)
    }
    fn u8(&self, at: usize) -> Option<u8> {
        self.0.get(at).copied()
    }
    fn u16(&self, at: usize) -> Option<u16> {
        self.bytes(at).map(u16::from_be_bytes)
    }
    fn u32(&self, at: usize) -> Option<u32> {
        self.bytes(at).map(u32::from_be_bytes)
    }
    /// s15Fixed16Number.
    fn fixed(&self, at: usize) -> Option<f64> {
        self.bytes(at)
            .map(|b| f64::from(i32::from_be_bytes(b)) / 65536.0)
    }
}

/// An `XYZType` tag's first value.
fn xyz_tag(t: &[u8]) -> Option<[f64; 3]> {
    let r = Reader(t);
    (r.tag_sig(0)? == *b"XYZ ").then_some(())?;
    Some([r.fixed(8)?, r.fixed(12)?, r.fixed(16)?])
}

/// A `curv` or `para` element; with its size in bytes (4-byte aligned, as
/// curves follow one another in `mAB `).
fn curve_at(t: &[u8]) -> Option<(Curve, usize)> {
    let r = Reader(t);
    match &r.tag_sig(0)? {
        b"curv" => {
            let n = usize::try_from(r.u32(8)?).ok()?;
            let size = n.checked_mul(2)?.checked_add(12)?;
            let c = match n {
                0 => Curve::Identity,
                1 => Curve::Gamma(f64::from(r.u16(12)?) / 256.0),
                _ if n <= MAX_CURVE => Curve::Table(
                    (0..n)
                        .map(|i| {
                            let v = r.u16(12usize.checked_add(i.checked_mul(2)?)?)?;
                            Some(f32::from(v) / 65535.0)
                        })
                        .collect::<Option<_>>()?,
                ),
                _ => return None,
            };
            Some((c.tabulated(), size.next_multiple_of(4)))
        }
        b"para" => {
            let kind = r.u16(8)?;
            let count = [1, 3, 4, 5, 7].get(usize::from(kind)).copied()?;
            let mut p = [1.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0];
            for (i, v) in p.iter_mut().enumerate().take(count) {
                *v = r.fixed(12usize.checked_add(i.checked_mul(4)?)?)?;
            }
            let size = 12usize.checked_add(count.checked_mul(4)?)?;
            Some((Curve::Para(kind, p).tabulated(), size.next_multiple_of(4)))
        }
        _ => None,
    }
}

fn curve(t: &[u8]) -> Option<Curve> {
    curve_at(t).map(|(c, _)| c)
}

/// Gamma and parametric curves are sampled into tables of this many steps
/// when the profile is read: `powf` per pixel was slow on photos (D71).
const CURVE_STEPS: usize = 1024;

impl Curve {
    /// The curve as a table when evaluating it costs a `powf`.
    fn tabulated(self) -> Curve {
        match self {
            Curve::Gamma(_) | Curve::Para(..) => Curve::Table(
                (0..=CURVE_STEPS)
                    .map(|i| self.eval(i as f64 / CURVE_STEPS as f64) as f32)
                    .collect(),
            ),
            c => c,
        }
    }
}

/// `n` curves one after another from `at`.
fn curves(t: &[u8], at: usize, n: usize) -> Option<Vec<Curve>> {
    let mut out = Vec::with_capacity(n);
    let mut pos = at;
    for _ in 0..n {
        let (c, size) = curve_at(t.get(pos..)?)?;
        out.push(c);
        pos = pos.checked_add(size)?;
    }
    Some(out)
}

/// An `AToB` table with `n` inputs and 3 outputs.
fn lut(t: &[u8], n: usize, pcs_lab: bool) -> Option<Lut> {
    let r = Reader(t);
    let sig = r.tag_sig(0)?;
    let (inputs, outputs) = (usize::from(r.u8(8)?), usize::from(r.u8(9)?));
    if inputs != n || outputs != 3 {
        return None;
    }
    match &sig {
        b"mft1" | b"mft2" => {
            let wide = sig == *b"mft2";
            let g = usize::from(r.u8(10)?);
            let (in_n, out_n, mut pos) = if wide {
                (usize::from(r.u16(48)?), usize::from(r.u16(50)?), 52usize)
            } else {
                (256, 256, 48usize)
            };
            let width = if wide { 2 } else { 1 };
            let max = if wide { 65535.0 } else { 255.0 };
            let mut table = |len: usize| -> Option<Vec<f32>> {
                if !(2..=MAX_CLUT).contains(&len) {
                    return None;
                }
                let v = (0..len)
                    .map(|i| {
                        let at = pos.checked_add(i.checked_mul(width)?)?;
                        let raw = if wide {
                            r.u16(at)?
                        } else {
                            u16::from(r.u8(at)?)
                        };
                        Some(f32::from(raw) / max as f32)
                    })
                    .collect::<Option<Vec<f32>>>()?;
                pos = pos.checked_add(len.checked_mul(width)?)?;
                Some(v)
            };
            let a = (0..inputs)
                .map(|_| table(in_n).map(Curve::Table))
                .collect::<Option<Vec<_>>>()?;
            let entries = g
                .checked_pow(u32::try_from(inputs).ok()?)?
                .checked_mul(outputs)?;
            let data = table(entries)?;
            let b = (0..outputs)
                .map(|_| table(out_n).map(Curve::Table))
                .collect::<Option<Vec<_>>>()?;
            let pcs = match (pcs_lab, wide) {
                (false, _) => Pcs::Xyz,
                (true, true) => Pcs::LabLegacy,
                (true, false) => Pcs::Lab,
            };
            Some(Lut {
                a,
                clut: Some(Clut {
                    grid: vec![g; inputs],
                    outputs,
                    data,
                }),
                m: Vec::new(),
                matrix: None,
                b,
                pcs,
            })
        }
        b"mAB " => {
            let off = |at: usize| r.u32(at).and_then(|v| usize::try_from(v).ok());
            let (b_off, mat_off, m_off, clut_off, a_off) =
                (off(12)?, off(16)?, off(20)?, off(24)?, off(28)?);
            let b = curves(t, b_off, outputs)?;
            let opt_curves = |at: usize, k: usize| {
                if at == 0 {
                    Some(Vec::new())
                } else {
                    curves(t, at, k)
                }
            };
            let a = opt_curves(a_off, inputs)?;
            let m = opt_curves(m_off, outputs)?;
            let matrix = if mat_off == 0 {
                None
            } else {
                let mut mx = [0.0; 12];
                for (i, v) in mx.iter_mut().enumerate() {
                    *v = r.fixed(mat_off.checked_add(i.checked_mul(4)?)?)?;
                }
                Some(mx)
            };
            let clut = if clut_off == 0 {
                None
            } else {
                let grid = (0..inputs)
                    .map(|i| Some(usize::from(r.u8(clut_off.checked_add(i)?)?)))
                    .collect::<Option<Vec<_>>>()?;
                let precision = r.u8(clut_off.checked_add(16)?)?;
                let entries = grid
                    .iter()
                    .try_fold(outputs, |acc, g| acc.checked_mul(*g))
                    .filter(|e| (1..=MAX_CLUT).contains(e))?;
                let start = clut_off.checked_add(20)?;
                let data = (0..entries)
                    .map(|i| match precision {
                        1 => Some(f32::from(r.u8(start.checked_add(i)?)?) / 255.0),
                        2 => {
                            Some(f32::from(r.u16(start.checked_add(i.checked_mul(2)?)?)?) / 65535.0)
                        }
                        _ => None,
                    })
                    .collect::<Option<Vec<f32>>>()?;
                Some(Clut {
                    grid,
                    outputs,
                    data,
                })
            };
            Some(Lut {
                a,
                clut,
                m,
                matrix,
                b,
                pcs: if pcs_lab { Pcs::Lab } else { Pcs::Xyz },
            })
        }
        _ => None,
    }
}

#[cfg(test)]
#[allow(clippy::arithmetic_side_effects)]
pub(super) mod tests {
    use super::*;

    /// A profile of class `mntr` with `tags` (signature, element bytes).
    fn profile(space: &[u8; 4], pcs: &[u8; 4], tags: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
        let mut head = vec![0u8; 128];
        head[12..16].copy_from_slice(b"mntr");
        head[16..20].copy_from_slice(space);
        head[20..24].copy_from_slice(pcs);
        let mut table = (tags.len() as u32).to_be_bytes().to_vec();
        let mut body = Vec::new();
        let start = 128 + 4 + 12 * tags.len();
        for (sig, data) in tags {
            table.extend_from_slice(*sig);
            table.extend_from_slice(&((start + body.len()) as u32).to_be_bytes());
            table.extend_from_slice(&(data.len() as u32).to_be_bytes());
            body.extend_from_slice(data);
            while body.len() % 4 != 0 {
                body.push(0);
            }
        }
        [head, table, body].concat()
    }

    fn fixed(v: f64) -> [u8; 4] {
        ((v * 65536.0).round() as i32).to_be_bytes()
    }

    fn xyz(v: [f64; 3]) -> Vec<u8> {
        [
            b"XYZ ".to_vec(),
            vec![0; 4],
            fixed(v[0]).to_vec(),
            fixed(v[1]).to_vec(),
            fixed(v[2]).to_vec(),
        ]
        .concat()
    }

    fn gamma(g: f64) -> Vec<u8> {
        [
            b"curv".to_vec(),
            vec![0; 4],
            1u32.to_be_bytes().to_vec(),
            ((g * 256.0) as u16).to_be_bytes().to_vec(),
        ]
        .concat()
    }

    /// sRGB-like primaries (D50-adapted, as in sRGB IEC61966-2.1 profiles).
    pub(in crate::render) fn srgb_like() -> Vec<u8> {
        profile(
            b"RGB ",
            b"XYZ ",
            &[
                (b"rXYZ", xyz([0.4361, 0.2225, 0.0139])),
                (b"gXYZ", xyz([0.3851, 0.7169, 0.0971])),
                (b"bXYZ", xyz([0.1431, 0.0606, 0.7141])),
                (b"rTRC", gamma(2.2)),
                (b"gTRC", gamma(2.2)),
                (b"bTRC", gamma(2.2)),
            ],
        )
    }

    fn close(a: [f64; 3], b: [f64; 3], tol: f64) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() <= tol)
    }

    #[test]
    fn matrix_trc() {
        let p = Profile::parse(&srgb_like()).unwrap();
        assert_eq!(p.components(), 3);
        assert!(close(
            p.to_linear_srgb(&[1.0, 1.0, 1.0], Intent::default()),
            [1.0; 3],
            0.01
        ));
        assert!(close(
            p.to_linear_srgb(&[0.0; 3], Intent::default()),
            [0.0; 3],
            1e-9
        ));
        let red = p.to_linear_srgb(&[1.0, 0.0, 0.0], Intent::default());
        assert!(close(red, [1.0, 0.0, 0.0], 0.01), "{red:?}");
        let mid = p.to_linear_srgb(&[0.5; 3], Intent::default());
        assert!(close(mid, [0.5f64.powf(2.2); 3], 0.01), "{mid:?}");
    }

    /// sRGB's own curve as a `para` type 3 (IEC 61966-2-1).
    fn srgb_para() -> Vec<u8> {
        let mut t = [b"para".to_vec(), vec![0; 4], vec![0, 3, 0, 0]].concat();
        for v in [2.4, 1.0 / 1.055, 0.055 / 1.055, 1.0 / 12.92, 0.04045] {
            t.extend_from_slice(&fixed(v));
        }
        t
    }

    #[test]
    fn detects_srgb() {
        assert!(!Profile::parse(&srgb_like()).unwrap().is_srgb()); // gamma 2.2
        let srgb = profile(
            b"RGB ",
            b"XYZ ",
            &[
                (b"rXYZ", xyz([0.4361, 0.2225, 0.0139])),
                (b"gXYZ", xyz([0.3851, 0.7169, 0.0971])),
                (b"bXYZ", xyz([0.1431, 0.0606, 0.7141])),
                (b"rTRC", srgb_para()),
                (b"gTRC", srgb_para()),
                (b"bTRC", srgb_para()),
            ],
        );
        assert!(Profile::parse(&srgb).unwrap().is_srgb());
    }

    #[test]
    fn gray_trc() {
        let p = Profile::parse(&profile(b"GRAY", b"XYZ ", &[(b"kTRC", gamma(1.0))])).unwrap();
        assert_eq!(p.to_linear_srgb(&[0.25], Intent::default()), [0.25; 3]);
    }

    /// With PCS L*a*b* the curve gives L*, not Y.
    #[test]
    fn gray_trc_lab() {
        let p = Profile::parse(&profile(b"GRAY", b"Lab ", &[(b"kTRC", gamma(1.0))])).unwrap();
        let of = |v| p.to_linear_srgb(&[v], Intent::default());
        assert_eq!(of(0.0), [0.0; 3]);
        assert_eq!(of(1.0), [1.0; 3]);
        // L* 50.
        let mid = of(0.5);
        assert!(close(mid, [0.184; 3], 0.001), "{mid:?}");
        assert!(mid[0] == mid[1] && mid[1] == mid[2], "{mid:?}");
    }

    /// A 2-point-grid CMYK → Lab `mft2`: identity curves, and a CLUT where
    /// any ink gives L* 50 and no ink gives white.
    #[test]
    fn mft2_cmyk_lab() {
        let mut t = b"mft2".to_vec();
        t.extend_from_slice(&[0; 4]);
        t.extend_from_slice(&[4, 3, 2, 0]);
        for i in 0..9 {
            t.extend_from_slice(&fixed(if i % 4 == 0 { 1.0 } else { 0.0 }));
        }
        t.extend_from_slice(&2u16.to_be_bytes());
        t.extend_from_slice(&2u16.to_be_bytes());
        let ramp = |t: &mut Vec<u8>| t.extend_from_slice(&[0, 0, 0xFF, 0xFF]);
        for _ in 0..4 {
            ramp(&mut t);
        }
        for corner in 0..16 {
            // Legacy Lab: L* 100 is 0xFF00, a* = b* = 0 is 0x8000.
            let l: u16 = if corner == 0 { 0xFF00 } else { 0x7F80 };
            for v in [l, 0x8000, 0x8000] {
                t.extend_from_slice(&v.to_be_bytes());
            }
        }
        for _ in 0..3 {
            ramp(&mut t);
        }
        let p = Profile::parse(&profile(b"CMYK", b"Lab ", &[(b"A2B0", t)])).unwrap();
        assert_eq!(p.components(), 4);
        let white = p.to_linear_srgb(&[0.0; 4], Intent::default());
        assert!(close(white, [1.0; 3], 0.01), "{white:?}");
        // L* 50 is Y 0.184; gray stays gray.
        let ink = p.to_linear_srgb(&[0.0, 0.0, 0.0, 1.0], Intent::default());
        assert!(close(ink, [0.184; 3], 0.01), "{ink:?}");
    }

    /// The steps worked out ahead for 8-bit CMYK give the very numbers the
    /// general way does, on grids of noise, one point on an axis included.
    #[test]
    fn cmyk8_matches_the_general_way() {
        let mut x = 0x2545_F491_4F6C_DD1Du64;
        let mut below = move |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % n
        };
        for g in [1u8, 2, 3, 5] {
            let mut t = b"mft2".to_vec();
            t.extend_from_slice(&[0, 0, 0, 0, 4, 3, g, 0]);
            for i in 0..9 {
                t.extend_from_slice(&fixed(if i % 4 == 0 { 1.0 } else { 0.0 }));
            }
            t.extend_from_slice(&[0, 3, 0, 4]);
            for _ in 0..4 * 3 + usize::from(g).pow(4) * 3 + 3 * 4 {
                t.extend_from_slice(&(below(65536) as u16).to_be_bytes());
            }
            let tags = [(b"A2B0", t.clone()), (b"wtpt", xyz([0.8, 0.9, 0.7]))];
            let p = Profile::parse(&profile(b"CMYK", b"Lab ", &tags)).unwrap();
            for (intent, flip) in [
                (Intent::default(), false),
                (Intent::AbsoluteColorimetric, true),
            ] {
                let of = |k: usize, v: u8| {
                    let c = f64::from(v) / 255.0;
                    if flip && k != 2 { 1.0 - c } else { c }
                };
                let fast = p.cmyk8(intent, of).unwrap();
                for _ in 0..4000 {
                    // Often equal, or at either end.
                    let some = below(256) as u8;
                    let px: [u8; 4] = std::array::from_fn(|_| {
                        [some, 0, 255, below(256) as u8][below(4) as usize]
                    });
                    let c: [f64; 4] = std::array::from_fn(|k| of(k, px[k]));
                    assert_eq!(
                        p.cmyk8_to_linear_srgb(&fast, px, intent),
                        p.to_linear_srgb(&c, intent),
                        "{px:?} on {g} points"
                    );
                }
            }
        }
        let rgb = Profile::parse(&srgb_like()).unwrap();
        assert!(rgb.cmyk8(Intent::default(), |_, _| 0.0).is_none());
    }

    /// A CMYK → Lab `mft2` like `mft2_cmyk_lab`, with L* of any ink `l`.
    fn cmyk_table(l: u16) -> Vec<u8> {
        let mut t = b"mft2".to_vec();
        t.extend_from_slice(&[0; 4]);
        t.extend_from_slice(&[4, 3, 2, 0]);
        for i in 0..9 {
            t.extend_from_slice(&fixed(if i % 4 == 0 { 1.0 } else { 0.0 }));
        }
        t.extend_from_slice(&2u16.to_be_bytes());
        t.extend_from_slice(&2u16.to_be_bytes());
        let ramp = |t: &mut Vec<u8>| t.extend_from_slice(&[0, 0, 0xFF, 0xFF]);
        for _ in 0..4 {
            ramp(&mut t);
        }
        for corner in 0..16 {
            let l = if corner == 0 { 0xFF00 } else { l };
            for v in [l, 0x8000, 0x8000] {
                t.extend_from_slice(&v.to_be_bytes());
            }
        }
        for _ in 0..3 {
            ramp(&mut t);
        }
        t
    }

    /// Each intent reads its own table, and falls back as the ICC
    /// specification says when its tag is missing (D184).
    #[test]
    fn intents_pick_tables() {
        let all = Profile::parse(&profile(
            b"CMYK",
            b"Lab ",
            &[
                (b"A2B0", cmyk_table(0x7F80)), // L* 50
                (b"A2B1", cmyk_table(0x3300)), // L* 20
                (b"A2B2", cmyk_table(0xB200)), // L* 70
            ],
        ))
        .unwrap();
        let ink = [0.0, 0.0, 0.0, 1.0];
        let y = |p: &Profile, i| p.to_linear_srgb(&ink, i)[0];
        let (per, rel, sat) = (
            y(&all, Intent::Perceptual),
            y(&all, Intent::RelativeColorimetric),
            y(&all, Intent::Saturation),
        );
        assert!((per - 0.184).abs() < 0.01, "{per}"); // L* 50
        assert!(rel < per && per < sat, "{rel} {per} {sat}");
        assert_eq!(y(&all, Intent::AbsoluteColorimetric), rel); // no wtpt
        // Only A2B0: every intent uses it. Only A2B1: perceptual does too.
        let only0 =
            Profile::parse(&profile(b"CMYK", b"Lab ", &[(b"A2B0", cmyk_table(0x7F80))])).unwrap();
        for i in [Intent::RelativeColorimetric, Intent::Saturation] {
            assert_eq!(y(&only0, i), per);
        }
        let only1 =
            Profile::parse(&profile(b"CMYK", b"Lab ", &[(b"A2B1", cmyk_table(0x3300))])).unwrap();
        assert_eq!(y(&only1, Intent::Perceptual), rel);
        // A profile with no readable table is refused.
        assert_eq!(Profile::parse(&profile(b"CMYK", b"Lab ", &[])), None);
    }

    /// Absolute colorimetric scales by the media white point; the other
    /// intents don't.
    #[test]
    fn absolute_scales_by_the_media_white() {
        let mut tags: Vec<(&[u8; 4], Vec<u8>)> = vec![
            (b"rXYZ", xyz([0.4361, 0.2225, 0.0139])),
            (b"gXYZ", xyz([0.3851, 0.7169, 0.0971])),
            (b"bXYZ", xyz([0.1431, 0.0606, 0.7141])),
            (b"rTRC", gamma(1.0)),
            (b"gTRC", gamma(1.0)),
            (b"bTRC", gamma(1.0)),
        ];
        let plain = Profile::parse(&profile(b"RGB ", b"XYZ ", &tags)).unwrap();
        tags.push((b"wtpt", xyz([0.9, 0.95, 0.7])));
        let tinted = Profile::parse(&profile(b"RGB ", b"XYZ ", &tags)).unwrap();
        let white = [1.0; 3];
        for i in [
            Intent::Perceptual,
            Intent::RelativeColorimetric,
            Intent::Saturation,
        ] {
            assert!(close(tinted.to_linear_srgb(&white, i), [1.0; 3], 0.01));
        }
        let abs = tinted.to_linear_srgb(&white, Intent::AbsoluteColorimetric);
        assert!(abs[2] < 0.86 && abs[2] < abs[0], "{abs:?}");
        assert!(close(
            plain.to_linear_srgb(&white, Intent::AbsoluteColorimetric),
            [1.0; 3],
            0.01
        ));
    }

    /// An `mAB ` with only B curves and a matrix: RGB → XYZ.
    #[test]
    fn mab_matrix() {
        let mut t = b"mAB ".to_vec();
        t.extend_from_slice(&[0; 4]);
        t.extend_from_slice(&[3, 3, 0, 0]);
        let b_off = 32u32;
        let mat_off = b_off + 3 * 12;
        for o in [b_off, mat_off, 0, 0, 0] {
            t.extend_from_slice(&o.to_be_bytes());
        }
        for _ in 0..3 {
            t.extend_from_slice(b"curv\0\0\0\0\0\0\0\0");
        }
        // XYZ of D50 white at full input, through u1Fixed15 encoding.
        let s = 32768.0 / 65535.0;
        let cols = [
            [0.4361, 0.2225, 0.0139],
            [0.3851, 0.7169, 0.0971],
            [0.1431, 0.0606, 0.7141],
        ];
        for row in 0..3 {
            for col in cols {
                t.extend_from_slice(&fixed(col[row] * s));
            }
        }
        for _ in 0..3 {
            t.extend_from_slice(&fixed(0.0));
        }
        let p = Profile::parse(&profile(b"RGB ", b"XYZ ", &[(b"A2B0", t)])).unwrap();
        assert!(close(
            p.to_linear_srgb(&[1.0; 3], Intent::default()),
            [1.0; 3],
            0.01
        ));
        assert!(close(
            p.to_linear_srgb(&[0.0, 1.0, 0.0], Intent::default()),
            [0.0, 1.0, 0.0],
            0.01
        ));
    }

    #[test]
    fn refuses_bad_profiles() {
        assert_eq!(Profile::parse(&[]), None);
        let mut p = srgb_like();
        p[12..16].copy_from_slice(b"link");
        assert_eq!(Profile::parse(&p), None);
        let mut p = srgb_like();
        p.truncate(200); // tag data cut off
        assert_eq!(Profile::parse(&p), None);
    }
}
