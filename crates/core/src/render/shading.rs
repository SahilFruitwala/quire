//! Shadings (§8.7.4.5; #120, D69), parsed for drawing: function-based
//! (type 1), axial (2) and radial (3) shadings, evaluated per pixel by the
//! device, and free-form and lattice Gouraud meshes (4, 5) and Coons and
//! tensor-product patches (6, 7), which become colour triangles.
//!
//! Colour along a parametric shading is looked up in a table of
//! [`LUT_SIZE`] steps over its `t` range. Mesh vertices carry either `t`
//! (with a function) or their colour components; without a function the
//! colour is interpolated in sRGB, which matches device RGB and gray
//! exactly and other spaces closely.

use super::colour::ColourSpace;
use super::function::Function;
use crate::content::{Matrix, matrix_of, number, transform};
use crate::document::Document;
use crate::object::{Dict, Object};

/// Steps in a parametric shading's colour table.
pub(crate) const LUT_SIZE: usize = 1024;
/// Most colour components a mesh vertex may carry.
const MAX_COMPS: usize = 8;
/// Most vertices or patches read from one mesh.
const MAX_ITEMS: usize = 1 << 20;

/// A mesh vertex in shading space, with its colour inputs (`t` alone
/// when the shading has a function, else its components).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Vertex {
    pub p: (f64, f64),
    pub c: [f32; MAX_COMPS],
}

/// A tensor-product patch: 16 control points `p[i][j]` (§8.7.4.5.8) and
/// corner colour inputs at (u, v) = (0, 0), (0, 1), (1, 1), (1, 0).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Patch {
    pub p: [[(f64, f64); 4]; 4],
    pub c: [[f32; MAX_COMPS]; 4],
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Kind {
    /// Type 1: colour = f(x, y) over `domain`, mapped by `matrix`.
    Function { domain: [f64; 4], matrix: Matrix },
    /// Type 2: along the line `coords`.
    Axial {
        coords: [f64; 4],
        t: (f64, f64),
        extend: (bool, bool),
    },
    /// Type 3: between two circles `[x0 y0 r0 x1 y1 r1]`.
    Radial {
        coords: [f64; 6],
        t: (f64, f64),
        extend: (bool, bool),
    },
    /// Types 4 and 5.
    Triangles(Vec<[Vertex; 3]>),
    /// Types 6 and 7.
    Patches(Vec<Patch>),
}

/// A parsed shading.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Shading {
    pub cs: ColourSpace,
    pub function: Option<Function>,
    /// Bounds in shading space.
    pub bbox: Option<[f64; 4]>,
    /// Painted under a pattern fill, outside the shading (not by `sh`).
    pub background: Option<Vec<f64>>,
    pub kind: Kind,
    /// Mesh vertex components: 1 with a function, else the space's.
    pub comps: usize,
    /// The `t` range a function is used over (`/Domain`, or a mesh's
    /// `/Decode` for `t`).
    pub t_range: (f64, f64),
}

impl Shading {
    /// About what reading this shading cost, in `Limits::max_work` units.
    pub(crate) fn parse_cost(&self) -> u64 {
        match &self.kind {
            Kind::Triangles(t) => (t.len() as u64).saturating_mul(150),
            Kind::Patches(p) => (p.len() as u64).saturating_mul(600),
            _ => 0,
        }
    }
}

fn nums(doc: &Document, o: Option<&Object>) -> Option<Vec<f64>> {
    match doc.resolve(o?).ok()? {
        Object::Array(a) => Some(
            a.iter()
                .map(|o| doc.resolve(o).ok().and_then(number).unwrap_or(0.0))
                .collect(),
        ),
        _ => None,
    }
}

fn finite(v: &[f64]) -> bool {
    v.iter().all(|x| x.is_finite())
}

impl Shading {
    /// Read a shading dictionary or stream. `None` when it can't be drawn.
    pub fn parse(
        doc: &Document,
        o: &Object,
        res: Option<&Dict>,
        intent: super::colour::Intent,
    ) -> Option<Shading> {
        let o = doc.resolve(o).ok()?;
        let (dict, stream) = match o {
            Object::Dict(d) => (d, None),
            Object::Stream(s) => (&s.dict, Some(s)),
            _ => return None,
        };
        let get = |k: &[u8]| dict.get(k).and_then(|o| doc.resolve(o).ok());
        let kind_no = get(b"ShadingType").and_then(number)? as i64;
        let cs = ColourSpace::resolve(doc, dict.get(b"ColorSpace")?, res).with_intent(intent);
        if matches!(cs, ColourSpace::Pattern(_)) {
            return None;
        }
        let function = dict.get(b"Function").and_then(|f| Function::parse(doc, f));
        if matches!(kind_no, 1..=3) && function.is_none() {
            return None;
        }
        let bbox = nums(doc, dict.get(b"BBox"))
            .filter(|b| b.len() == 4 && finite(b))
            .and_then(|b| {
                let [a, c, e, f] = [*b.first()?, *b.get(1)?, *b.get(2)?, *b.get(3)?];
                Some([a.min(e), c.min(f), a.max(e), c.max(f)])
            });
        let background = nums(doc, dict.get(b"Background")).filter(|b| b.len() == cs.components());
        let comps = if function.is_some() {
            1
        } else {
            cs.components()
        };
        if comps == 0 || comps > MAX_COMPS {
            return None;
        }
        let extend = || -> (bool, bool) {
            match get(b"Extend") {
                Some(Object::Array(a)) => {
                    let b = |i: usize| {
                        matches!(
                            a.get(i).and_then(|o| doc.resolve(o).ok()),
                            Some(Object::Bool(true))
                        )
                    };
                    (b(0), b(1))
                }
                _ => (false, false),
            }
        };
        let t_range = || -> (f64, f64) {
            match nums(doc, dict.get(b"Domain")).as_deref() {
                Some([a, b, ..]) if a.is_finite() && b.is_finite() => (*a, *b),
                _ => (0.0, 1.0),
            }
        };
        let mut t_mesh = (0.0, 1.0);
        let kind = match kind_no {
            1 => {
                let d = nums(doc, dict.get(b"Domain")).unwrap_or_else(|| vec![0.0, 1.0, 0.0, 1.0]);
                let domain = match d.as_slice() {
                    [a, b, c, e] if finite(&d) => [*a, *b, *c, *e],
                    _ => [0.0, 1.0, 0.0, 1.0],
                };
                Kind::Function {
                    domain,
                    matrix: matrix_of(get(b"Matrix")),
                }
            }
            2 => {
                let c = nums(doc, dict.get(b"Coords"))?;
                let [a, b, e, f] = c.get(..4)?.try_into().ok()?;
                if !finite(&c) {
                    return None;
                }
                Kind::Axial {
                    coords: [a, b, e, f],
                    t: t_range(),
                    extend: extend(),
                }
            }
            3 => {
                let c = nums(doc, dict.get(b"Coords"))?;
                let coords: [f64; 6] = c.get(..6)?.try_into().ok()?;
                if !finite(&c) || coords[2] < 0.0 || coords[5] < 0.0 {
                    return None;
                }
                Kind::Radial {
                    coords,
                    t: t_range(),
                    extend: extend(),
                }
            }
            4..=7 => {
                let data = doc.decoded(stream?).ok()?;
                let int = |k: &[u8]| get(k).and_then(number).map(|v| v as i64);
                let bpcoord = int(b"BitsPerCoordinate")?;
                let bpcomp = int(b"BitsPerComponent")?;
                if !matches!(bpcoord, 1 | 2 | 4 | 8 | 12 | 16 | 24 | 32)
                    || !matches!(bpcomp, 1 | 2 | 4 | 8 | 12 | 16)
                {
                    return None;
                }
                let decode = nums(doc, dict.get(b"Decode"))?;
                if decode.len() < comps.saturating_mul(2).saturating_add(4) || !finite(&decode) {
                    return None;
                }
                t_mesh = (
                    decode.get(4).copied().unwrap_or(0.0),
                    decode.get(5).copied().unwrap_or(1.0),
                );
                let mut r = Reader {
                    data: &data,
                    bit: 0,
                    coord: bpcoord as u32,
                    comp: bpcomp as u32,
                    decode: &decode,
                    comps,
                };
                match kind_no {
                    4 => {
                        let bpf = int(b"BitsPerFlag")?;
                        if !matches!(bpf, 2 | 4 | 8) {
                            return None;
                        }
                        Kind::Triangles(free_form(&mut r, bpf as u32))
                    }
                    5 => {
                        let per_row = int(b"VerticesPerRow")?;
                        if !(2..=MAX_ITEMS as i64).contains(&per_row) {
                            return None;
                        }
                        Kind::Triangles(lattice(&mut r, per_row as usize))
                    }
                    _ => {
                        let bpf = int(b"BitsPerFlag")?;
                        if !matches!(bpf, 2 | 4 | 8) {
                            return None;
                        }
                        Kind::Patches(patches(&mut r, bpf as u32, kind_no == 7))
                    }
                }
            }
            _ => return None,
        };
        Some(Shading {
            cs,
            function,
            bbox,
            background,
            t_range: match kind {
                Kind::Axial { t, .. } | Kind::Radial { t, .. } => t,
                _ => t_mesh,
            },
            kind,
            comps,
        })
    }

    /// sRGB (0–1) of colour inputs `c` (`t`, or components), or `None`
    /// where nothing is painted.
    pub fn rgb(&self, c: &[f64], buf: &mut Vec<f64>) -> Option<[f64; 3]> {
        match &self.function {
            Some(f) => {
                f.eval(c, buf);
                buf.resize(self.cs.components(), 0.0);
                Some(self.cs.to_device(buf)?.to_srgb())
            }
            None => Some(self.cs.to_device(c)?.to_srgb()),
        }
    }

    /// Entry `i` of the colour table of a parametric shading over
    /// `t0..=t1` ([`LUT_SIZE`] steps).
    pub fn lut_entry(&self, t0: f64, t1: f64, i: usize, buf: &mut Vec<f64>) -> Option<[f32; 3]> {
        let t = t0 + (t1 - t0) * i as f64 / (LUT_SIZE - 1) as f64;
        self.rgb(&[t], buf).map(|c| c.map(|v| v as f32))
    }
}

/// Reads mesh data: big-endian bit fields (§8.7.4.5.5).
struct Reader<'a> {
    data: &'a [u8],
    bit: usize,
    coord: u32,
    comp: u32,
    decode: &'a [f64],
    comps: usize,
}

impl Reader<'_> {
    fn has(&self, bits: u32) -> bool {
        self.bit.saturating_add(bits as usize) <= self.data.len().saturating_mul(8)
    }

    fn read(&mut self, bits: u32) -> Option<u32> {
        if !self.has(bits) {
            return None;
        }
        let mut v: u64 = 0;
        for _ in 0..bits {
            let byte = self.data.get(self.bit / 8).copied()?;
            v = (v << 1) | u64::from((byte >> (7usize.saturating_sub(self.bit % 8))) & 1);
            self.bit = self.bit.saturating_add(1);
        }
        u32::try_from(v).ok()
    }

    fn align(&mut self) {
        self.bit = self.bit.div_ceil(8).saturating_mul(8);
    }

    fn scaled(&mut self, bits: u32, lo: f64, hi: f64) -> Option<f64> {
        let max = (2f64).powi(bits as i32) - 1.0;
        Some(lo + f64::from(self.read(bits)?) * (hi - lo) / max)
    }

    fn point(&mut self) -> Option<(f64, f64)> {
        let d = |i: usize| self.decode.get(i).copied().unwrap_or(0.0);
        let (x0, x1, y0, y1) = (d(0), d(1), d(2), d(3));
        let x = self.scaled(self.coord, x0, x1)?;
        let y = self.scaled(self.coord, y0, y1)?;
        Some((x, y))
    }

    fn colour(&mut self) -> Option<[f32; MAX_COMPS]> {
        let mut c = [0f32; MAX_COMPS];
        for i in 0..self.comps {
            let lo = self
                .decode
                .get(i.saturating_mul(2).saturating_add(4))
                .copied()
                .unwrap_or(0.0);
            let hi = self
                .decode
                .get(i.saturating_mul(2).saturating_add(5))
                .copied()
                .unwrap_or(1.0);
            let v = self.scaled(self.comp, lo, hi)?;
            if let Some(o) = c.get_mut(i) {
                *o = v as f32;
            }
        }
        Some(c)
    }

    fn vertex(&mut self) -> Option<Vertex> {
        let p = self.point()?;
        let c = self.colour()?;
        Some(Vertex { p, c })
    }
}

/// Type 4: each vertex has a flag; 0 starts a triangle, 1 and 2 add one
/// sharing an edge with the previous (§8.7.4.5.5).
fn free_form(r: &mut Reader<'_>, bpf: u32) -> Vec<[Vertex; 3]> {
    let mut out: Vec<[Vertex; 3]> = Vec::new();
    let mut pending: Vec<Vertex> = Vec::new();
    while out.len() < MAX_ITEMS {
        let Some(flag) = r.read(bpf) else { break };
        let Some(v) = r.vertex() else { break };
        r.align();
        if pending.is_empty() && flag != 0 {
            // Continue from the last triangle.
            if let Some([a, b, c]) = out.last().copied() {
                let t = if flag == 1 { [b, c, v] } else { [a, c, v] };
                out.push(t);
            }
            continue;
        }
        pending.push(v);
        if let [a, b, c] = pending.as_slice() {
            out.push([*a, *b, *c]);
            pending.clear();
        }
    }
    out
}

/// Type 5: rows of `per_row` vertices; each pair of rows forms quads.
fn lattice(r: &mut Reader<'_>, per_row: usize) -> Vec<[Vertex; 3]> {
    let mut verts = Vec::new();
    while verts.len() < MAX_ITEMS {
        let Some(v) = r.vertex() else { break };
        r.align();
        verts.push(v);
    }
    let rows = verts.len().checked_div(per_row).unwrap_or(0);
    let mut out = Vec::new();
    for row in 1..rows {
        for i in 1..per_row {
            let at = |rr: usize, ii: usize| {
                verts
                    .get(rr.saturating_mul(per_row).saturating_add(ii))
                    .copied()
            };
            if let (Some(a), Some(b), Some(c), Some(d)) = (
                at(row.saturating_sub(1), i.saturating_sub(1)),
                at(row.saturating_sub(1), i),
                at(row, i.saturating_sub(1)),
                at(row, i),
            ) {
                out.push([a, b, c]);
                out.push([b, d, c]);
            }
        }
    }
    out
}

/// A patch's boundary points and corner colours, for the next patch.
type Edge = ([(f64, f64); 12], [[f32; MAX_COMPS]; 4]);

/// Types 6 and 7: patches with flags sharing an edge with the previous
/// one (§8.7.4.5.7). Points are read in boundary order, then (type 7) the
/// four interior ones.
fn patches(r: &mut Reader<'_>, bpf: u32, tensor: bool) -> Vec<Patch> {
    // Boundary order of the 12 edge points as (i, j) of p[i][j].
    const EDGE: [(usize, usize); 12] = [
        (0, 0),
        (0, 1),
        (0, 2),
        (0, 3),
        (1, 3),
        (2, 3),
        (3, 3),
        (3, 2),
        (3, 1),
        (3, 0),
        (2, 0),
        (1, 0),
    ];
    const INNER: [(usize, usize); 4] = [(1, 1), (1, 2), (2, 2), (2, 1)];
    let mut out: Vec<Patch> = Vec::new();
    let mut prev: Option<Edge> = None;
    while out.len() < MAX_ITEMS {
        let Some(flag) = r.read(bpf) else { break };
        let mut edge = [(0.0, 0.0); 12];
        let mut cols = [[0f32; MAX_COMPS]; 4];
        let (shared_pts, shared_cols) = match (flag, &prev) {
            (0, _) => (0, 0),
            (1..=3, Some((pe, pc))) => {
                let (s, c) = match flag {
                    1 => ([3, 4, 5, 6], [1, 2]),
                    2 => ([6, 7, 8, 9], [2, 3]),
                    _ => ([9, 10, 11, 0], [3, 0]),
                };
                for (k, i) in s.iter().enumerate() {
                    if let (Some(d), Some(v)) = (edge.get_mut(k), pe.get(*i)) {
                        *d = *v;
                    }
                }
                for (k, i) in c.iter().enumerate() {
                    if let (Some(d), Some(v)) = (cols.get_mut(k), pc.get(*i)) {
                        *d = *v;
                    }
                }
                (4, 2)
            }
            _ => break,
        };
        let mut ok = true;
        for e in edge.iter_mut().skip(shared_pts) {
            match r.point() {
                Some(p) => *e = p,
                None => ok = false,
            }
        }
        let mut inner = [(0.0, 0.0); 4];
        if tensor {
            for e in &mut inner {
                match r.point() {
                    Some(p) => *e = p,
                    None => ok = false,
                }
            }
        }
        for c in cols.iter_mut().skip(shared_cols) {
            match r.colour() {
                Some(v) => *c = v,
                None => ok = false,
            }
        }
        if !ok {
            break;
        }
        let mut p = [[(0.0, 0.0); 4]; 4];
        for ((i, j), v) in EDGE.iter().zip(edge) {
            if let Some(d) = p.get_mut(*i).and_then(|row| row.get_mut(*j)) {
                *d = v;
            }
        }
        if tensor {
            for ((i, j), v) in INNER.iter().zip(inner) {
                if let Some(d) = p.get_mut(*i).and_then(|row| row.get_mut(*j)) {
                    *d = v;
                }
            }
        } else {
            coons_interior(&mut p);
        }
        // Colours in stream order belong to p00, p03, p33, p30.
        out.push(Patch {
            p,
            c: [cols[0], cols[1], cols[2], cols[3]],
        });
        prev = Some((edge, cols));
    }
    out
}

/// The interior control points of a Coons patch as a tensor patch
/// (§8.7.4.5.8).
#[allow(clippy::indexing_slicing)]
fn coons_interior(p: &mut [[(f64, f64); 4]; 4]) {
    let f = |a: (f64, f64), w: f64| (a.0 * w, a.1 * w);
    let add = |pts: &[((f64, f64), f64)]| {
        let (mut x, mut y) = (0.0, 0.0);
        for (q, w) in pts {
            let v = f(*q, *w);
            x += v.0;
            y += v.1;
        }
        (x / 9.0, y / 9.0)
    };
    let q = *p;
    p[1][1] = add(&[
        (q[0][0], -4.0),
        (q[0][1], 6.0),
        (q[1][0], 6.0),
        (q[0][3], -2.0),
        (q[3][0], -2.0),
        (q[3][1], 3.0),
        (q[1][3], 3.0),
        (q[3][3], -1.0),
    ]);
    p[1][2] = add(&[
        (q[0][3], -4.0),
        (q[0][2], 6.0),
        (q[1][3], 6.0),
        (q[0][0], -2.0),
        (q[3][3], -2.0),
        (q[3][2], 3.0),
        (q[1][0], 3.0),
        (q[3][0], -1.0),
    ]);
    p[2][1] = add(&[
        (q[3][0], -4.0),
        (q[3][1], 6.0),
        (q[2][0], 6.0),
        (q[3][3], -2.0),
        (q[0][0], -2.0),
        (q[0][1], 3.0),
        (q[2][3], 3.0),
        (q[0][3], -1.0),
    ]);
    p[2][2] = add(&[
        (q[3][3], -4.0),
        (q[3][2], 6.0),
        (q[2][3], 6.0),
        (q[3][0], -2.0),
        (q[0][3], -2.0),
        (q[0][2], 3.0),
        (q[2][0], 3.0),
        (q[0][0], -1.0),
    ]);
}

impl Patch {
    /// The surface point at (u, v).
    pub fn at(&self, u: f64, v: f64) -> (f64, f64) {
        let b = |t: f64| {
            let s = 1.0 - t;
            [s * s * s, 3.0 * t * s * s, 3.0 * t * t * s, t * t * t]
        };
        let (bu, bv) = (b(u), b(v));
        let (mut x, mut y) = (0.0, 0.0);
        for (row, wu) in self.p.iter().zip(bu) {
            for (q, wv) in row.iter().zip(bv) {
                x += q.0 * wu * wv;
                y += q.1 * wu * wv;
            }
        }
        (x, y)
    }

    /// The colour inputs at (u, v), bilinear between the corners.
    pub fn colour(&self, u: f32, v: f32) -> [f32; MAX_COMPS] {
        let [c00, c03, c33, c30] = &self.c;
        let mut out = [0f32; MAX_COMPS];
        for (k, o) in out.iter_mut().enumerate() {
            let g = |c: &[f32; MAX_COMPS]| c.get(k).copied().unwrap_or(0.0);
            let a = g(c00) + (g(c03) - g(c00)) * v;
            let b = g(c30) + (g(c33) - g(c30)) * v;
            *o = a + (b - a) * u;
        }
        out
    }

    /// Split into an `n × n` grid of triangles in device space (`m` maps
    /// shading space to device pixels).
    // `n` is clamped to 1–64, so the index arithmetic can't overflow.
    #[allow(clippy::arithmetic_side_effects)]
    pub fn triangles(&self, m: &Matrix, n: usize, out: &mut Vec<[Vertex; 3]>) {
        let n = n.clamp(1, 64);
        let mut grid = Vec::with_capacity((n + 1) * (n + 1));
        for i in 0..=n {
            for j in 0..=n {
                let (u, v) = (i as f64 / n as f64, j as f64 / n as f64);
                let p = self.at(u, v);
                grid.push(Vertex {
                    p: transform(m, p.0, p.1),
                    c: self.colour(u as f32, v as f32),
                });
            }
        }
        let at = |i: usize, j: usize| grid.get(i * (n + 1) + j).copied();
        for i in 0..n {
            for j in 0..n {
                if let (Some(a), Some(b), Some(c), Some(d)) =
                    (at(i, j), at(i, j + 1), at(i + 1, j), at(i + 1, j + 1))
                {
                    out.push([a, b, c]);
                    out.push([b, d, c]);
                }
            }
        }
    }

    /// The control points' bounds in device pixels `[x0 y0 x1 y1]`. The
    /// surface lies inside them (a Bézier patch stays in its control
    /// points' convex hull).
    pub fn bounds(&self, m: &Matrix) -> [f64; 4] {
        let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for q in self.p.iter().flatten() {
            let (x, y) = transform(m, q.0, q.1);
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
        [x0, y0, x1, y1]
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn reader_bits_and_free_form() {
        // Three 8-bit-flag vertices, 8-bit coordinates, one 8-bit component.
        let data = [
            0u8, 0, 0, 0, 0, 255, 0, 255, 0, 0, 255, 255, 1, 255, 255, 128,
        ];
        let decode = [0.0, 255.0, 0.0, 255.0, 0.0, 1.0];
        let mut r = Reader {
            data: &data,
            bit: 0,
            coord: 8,
            comp: 8,
            decode: &decode,
            comps: 1,
        };
        let tris = free_form(&mut r, 8);
        assert_eq!(tris.len(), 2);
        assert_eq!(tris[0][1].p, (255.0, 0.0));
        assert_eq!(tris[1][0].p, (255.0, 0.0)); // flag 1 shares b, c
        assert!((tris[1][2].c[0] - 128.0 / 255.0).abs() < 1e-6);
    }

    #[test]
    fn coons_flat_patch_is_bilinear() {
        // A unit square's edges as straight Béziers.
        let mut p = [[(0.0, 0.0); 4]; 4];
        for (i, row) in p.iter_mut().enumerate() {
            for (j, q) in row.iter_mut().enumerate() {
                *q = (i as f64 / 3.0, j as f64 / 3.0);
            }
        }
        let flat = p;
        coons_interior(&mut p);
        for i in 1..3 {
            for j in 1..3 {
                assert!((p[i][j].0 - flat[i][j].0).abs() < 1e-9);
                assert!((p[i][j].1 - flat[i][j].1).abs() < 1e-9);
            }
        }
        let patch = Patch {
            p,
            c: [[0.0; MAX_COMPS]; 4],
        };
        let q = patch.at(0.25, 0.75);
        assert!((q.0 - 0.25).abs() < 1e-9 && (q.1 - 0.75).abs() < 1e-9);
    }
}
