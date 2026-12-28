//! PDF functions (§7.10) for shadings and tint transforms (#120, D69):
//! sampled (type 0), exponential (type 2), stitching (type 3) and
//! PostScript calculator (type 4) functions, written from the
//! specification.
//!
//! Lenient (D10, D14): a function that can't be read is `None` to its
//! caller; one that fails while running gives zeros clipped to its range.

use crate::content::number;
use crate::document::Document;
use crate::object::Object;

/// Nesting of stitching functions, and of `if` blocks in calculators.
const MAX_DEPTH: usize = 8;
/// Most inputs or outputs a function may have.
const MAX_ARITY: usize = 32;
/// Most samples a sampled function may hold.
const MAX_SAMPLES: usize = 1 << 24;
/// A calculator's operand stack limit (§7.10.5.2 says 100).
const MAX_STACK: usize = 100;
/// Most operators a calculator may run per call (loops can't occur, but
/// nested `if` can still be long).
const MAX_STEPS: usize = 10_000;

/// A parsed function.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Function {
    domain: Vec<(f64, f64)>,
    range: Option<Vec<(f64, f64)>>,
    kind: Kind,
    /// About what one evaluation costs, in `Limits::max_work` units.
    cost: u64,
}

#[derive(Debug, Clone, PartialEq)]
enum Kind {
    Sampled {
        size: Vec<usize>,
        encode: Vec<(f64, f64)>,
        decode: Vec<(f64, f64)>,
        /// Samples normalised to 0–1, outputs innermost.
        samples: Vec<f32>,
        outputs: usize,
    },
    Exponential {
        c0: Vec<f64>,
        c1: Vec<f64>,
        n: f64,
    },
    Stitching {
        functions: Vec<Function>,
        bounds: Vec<f64>,
        encode: Vec<(f64, f64)>,
    },
    Calculator(Vec<Ps>),
    /// An array of 1-output functions, one per output (as shadings allow).
    Array(Vec<Function>),
}

/// A calculator instruction.
#[derive(Debug, Clone, PartialEq)]
enum Ps {
    Num(f64),
    Bool(bool),
    Op(Op),
    /// `{ … } if` and `{ … } { … } ifelse`.
    If(Vec<Ps>, Option<Vec<Ps>>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Abs,
    Add,
    Atan,
    Ceiling,
    Cos,
    Cvi,
    Cvr,
    Div,
    Exp,
    Floor,
    Idiv,
    Ln,
    Log,
    Mod,
    Mul,
    Neg,
    Round,
    Sin,
    Sqrt,
    Sub,
    Truncate,
    And,
    Or,
    Not,
    Xor,
    Bitshift,
    Eq,
    Ne,
    Ge,
    Gt,
    Le,
    Lt,
    Copy,
    Dup,
    Exch,
    Index,
    Pop,
    Roll,
}

fn op_named(name: &[u8]) -> Option<Op> {
    Some(match name {
        b"abs" => Op::Abs,
        b"add" => Op::Add,
        b"atan" => Op::Atan,
        b"ceiling" => Op::Ceiling,
        b"cos" => Op::Cos,
        b"cvi" => Op::Cvi,
        b"cvr" => Op::Cvr,
        b"div" => Op::Div,
        b"exp" => Op::Exp,
        b"floor" => Op::Floor,
        b"idiv" => Op::Idiv,
        b"ln" => Op::Ln,
        b"log" => Op::Log,
        b"mod" => Op::Mod,
        b"mul" => Op::Mul,
        b"neg" => Op::Neg,
        b"round" => Op::Round,
        b"sin" => Op::Sin,
        b"sqrt" => Op::Sqrt,
        b"sub" => Op::Sub,
        b"truncate" => Op::Truncate,
        b"and" => Op::And,
        b"or" => Op::Or,
        b"not" => Op::Not,
        b"xor" => Op::Xor,
        b"bitshift" => Op::Bitshift,
        b"eq" => Op::Eq,
        b"ne" => Op::Ne,
        b"ge" => Op::Ge,
        b"gt" => Op::Gt,
        b"le" => Op::Le,
        b"lt" => Op::Lt,
        b"copy" => Op::Copy,
        b"dup" => Op::Dup,
        b"exch" => Op::Exch,
        b"index" => Op::Index,
        b"pop" => Op::Pop,
        b"roll" => Op::Roll,
        _ => return None,
    })
}

fn pairs(v: &[f64]) -> Vec<(f64, f64)> {
    v.as_chunks::<2>().0.iter().map(|[a, b]| (*a, *b)).collect()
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

fn interpolate(x: f64, x0: f64, x1: f64, y0: f64, y1: f64) -> f64 {
    if x1 == x0 {
        y0
    } else {
        y0 + (x - x0) * (y1 - y0) / (x1 - x0)
    }
}

fn finite(v: f64) -> f64 {
    if v.is_finite() { v } else { 0.0 }
}

impl Function {
    /// Read a function object: a dictionary or stream, or (for shadings)
    /// an array of 1-output functions.
    pub fn parse(doc: &Document, o: &Object) -> Option<Function> {
        parse(doc, o, 0)
    }

    /// The input domain, one `(low, high)` pair per input.
    pub fn domain(&self) -> &[(f64, f64)] {
        &self.domain
    }

    /// For a stitching function, its bounds; empty otherwise.
    pub fn bounds(&self) -> &[f64] {
        match &self.kind {
            Kind::Stitching { bounds, .. } => bounds,
            _ => &[],
        }
    }

    /// About what one [`Function::eval`] costs (`Limits::max_work` units).
    pub(crate) fn cost(&self) -> u64 {
        self.cost
    }

    /// Run the function on `input`, writing its outputs to `out`.
    pub fn eval(&self, input: &[f64], out: &mut Vec<f64>) {
        out.clear();
        let clamp = |(i, (lo, hi)): (usize, &(f64, f64))| {
            let v = finite(input.get(i).copied().unwrap_or(*lo));
            v.clamp(lo.min(*hi), hi.max(*lo))
        };
        // The clamped inputs, on the stack for the usual few (a Vec per
        // call was an allocation per shaded pixel, plan 1.9).
        let mut small = [0.0f64; 8];
        let heap: Vec<f64>;
        let x: &[f64] = if self.domain.len() <= small.len() {
            for (o, d) in small.iter_mut().zip(self.domain.iter().enumerate()) {
                *o = clamp(d);
            }
            small.get(..self.domain.len()).unwrap_or_default()
        } else {
            heap = self.domain.iter().enumerate().map(clamp).collect();
            &heap
        };
        match &self.kind {
            Kind::Sampled {
                size,
                encode,
                decode,
                samples,
                outputs,
            } => sampled(
                x,
                &self.domain,
                size,
                encode,
                decode,
                samples,
                *outputs,
                out,
            ),
            Kind::Exponential { c0, c1, n } => {
                let t = x.first().copied().unwrap_or(0.0);
                let p = if *n == 1.0 { t } else { t.powf(*n) };
                for (a, b) in c0.iter().zip(c1) {
                    out.push(finite(a + p * (b - a)));
                }
            }
            Kind::Stitching {
                functions,
                bounds,
                encode,
            } => {
                let t = x.first().copied().unwrap_or(0.0);
                let (d0, d1) = self.domain.first().copied().unwrap_or((0.0, 1.0));
                // Subdomain k is [bounds[k-1], bounds[k]).
                let k = bounds.iter().take_while(|b| t >= **b).count();
                let lo = match k.checked_sub(1) {
                    Some(p) => bounds.get(p).copied().unwrap_or(d0),
                    None => d0,
                };
                let hi = bounds.get(k).copied().unwrap_or(d1);
                let (e0, e1) = encode.get(k).copied().unwrap_or((0.0, 1.0));
                if let Some(f) = functions.get(k) {
                    f.eval(&[interpolate(t, lo, hi, e0, e1)], out);
                }
            }
            Kind::Calculator(prog) => calculate(prog, x, out),
            Kind::Array(fs) => {
                let mut one = Vec::new();
                for f in fs {
                    f.eval(x, &mut one);
                    out.push(one.first().copied().unwrap_or(0.0));
                }
            }
        }
        if let Some(r) = &self.range {
            out.resize(r.len(), 0.0);
            for (v, (lo, hi)) in out.iter_mut().zip(r) {
                *v = finite(*v).clamp(lo.min(*hi), hi.max(*lo));
            }
        }
    }
}

fn parse(doc: &Document, o: &Object, depth: usize) -> Option<Function> {
    if depth > MAX_DEPTH {
        return None;
    }
    let o = doc.resolve(o).ok()?;
    if let Object::Array(a) = o {
        let fs: Option<Vec<Function>> = a
            .iter()
            .map(|f| parse(doc, f, depth.saturating_add(1)))
            .collect();
        let fs = fs?;
        if fs.is_empty() || fs.len() > MAX_ARITY {
            return None;
        }
        let domain = fs.first()?.domain.clone();
        let cost = fs.iter().fold(10, |a: u64, f| a.saturating_add(f.cost));
        return Some(Function {
            domain,
            range: None,
            kind: Kind::Array(fs),
            cost,
        });
    }
    let (dict, stream) = match o {
        Object::Dict(d) => (d, None),
        Object::Stream(s) => (&s.dict, Some(s)),
        _ => return None,
    };
    let get = |k: &[u8]| dict.get(k);
    let ftype = get(b"FunctionType")
        .and_then(|o| doc.resolve(o).ok())
        .and_then(number)? as i64;
    let domain = pairs(&nums(doc, get(b"Domain"))?);
    if domain.is_empty() || domain.len() > MAX_ARITY {
        return None;
    }
    let range = nums(doc, get(b"Range")).map(|r| pairs(&r));
    if range.as_ref().is_some_and(|r| r.len() > MAX_ARITY) {
        return None;
    }
    let kind = match ftype {
        0 => {
            let range = range.as_ref()?;
            let size: Vec<usize> = nums(doc, get(b"Size"))?
                .iter()
                .map(|v| v.clamp(0.0, 1e9) as usize)
                .collect();
            if size.len() != domain.len() || size.contains(&0) {
                return None;
            }
            let bps = get(b"BitsPerSample")
                .and_then(|o| doc.resolve(o).ok())
                .and_then(number)? as u32;
            if !matches!(bps, 1 | 2 | 4 | 8 | 12 | 16 | 24 | 32) {
                return None;
            }
            let outputs = range.len();
            let count = size
                .iter()
                .try_fold(outputs, |a, s| a.checked_mul(*s))
                .filter(|c| *c <= MAX_SAMPLES)?;
            let encode = nums(doc, get(b"Encode"))
                .map(|e| pairs(&e))
                .filter(|e| e.len() == size.len())
                .unwrap_or_else(|| {
                    size.iter()
                        .map(|s| (0.0, s.saturating_sub(1) as f64))
                        .collect()
                });
            let decode = nums(doc, get(b"Decode"))
                .map(|d| pairs(&d))
                .filter(|d| d.len() == outputs)
                .unwrap_or_else(|| range.clone());
            let data = doc.decoded(stream?).ok()?;
            // Unpacking a sample goes bit by bit, at every use of the space
            // or shading; the next `spend` fails when this one did.
            let _ = doc.spend((count as u64).saturating_mul(u64::from(bps).saturating_add(4)));
            let max = (2f64).powi(bps as i32) - 1.0;
            let mut samples = Vec::with_capacity(count);
            let bits = bps as usize;
            for i in 0..count {
                let start = i.saturating_mul(bits);
                let mut v: u64 = 0;
                for b in 0..bits {
                    let bit = start.saturating_add(b);
                    let byte = data.get(bit / 8).copied().unwrap_or(0);
                    v = (v << 1) | u64::from((byte >> (7usize.saturating_sub(bit % 8))) & 1);
                }
                samples.push((v as f64 / max) as f32);
            }
            Kind::Sampled {
                size,
                encode,
                decode,
                samples,
                outputs,
            }
        }
        2 => {
            let c0 = nums(doc, get(b"C0")).unwrap_or_else(|| vec![0.0]);
            let c1 = nums(doc, get(b"C1")).unwrap_or_else(|| vec![1.0]);
            if c0.len() != c1.len() || c0.len() > MAX_ARITY {
                return None;
            }
            let n = get(b"N")
                .and_then(|o| doc.resolve(o).ok())
                .and_then(number)?;
            Kind::Exponential { c0, c1, n }
        }
        3 => {
            let Object::Array(fs) = doc.resolve(get(b"Functions")?).ok()? else {
                return None;
            };
            let functions: Option<Vec<Function>> = fs
                .iter()
                .map(|f| parse(doc, f, depth.saturating_add(1)))
                .collect();
            let functions = functions?;
            let k = functions.len();
            if k == 0 || k > 256 {
                return None;
            }
            let bounds = nums(doc, get(b"Bounds")).unwrap_or_default();
            let encode = nums(doc, get(b"Encode"))
                .map(|e| pairs(&e))
                .unwrap_or_default();
            if bounds.len().saturating_add(1) != k || encode.len() != k {
                return None;
            }
            Kind::Stitching {
                functions,
                bounds,
                encode,
            }
        }
        4 => {
            let src = doc.decoded(stream?).ok()?;
            let _ = doc.spend(crate::work::parsing(src.len()));
            let mut pos = 0usize;
            skip_space(&src, &mut pos);
            if src.get(pos) != Some(&b'{') {
                return None;
            }
            pos = pos.saturating_add(1);
            Kind::Calculator(parse_ps(&src, &mut pos, 0)?)
        }
        _ => return None,
    };
    let cost = cost_of(&kind);
    Some(Function {
        domain,
        range,
        kind,
        cost,
    })
}

/// [`Function::cost`] of one kind.
fn cost_of(kind: &Kind) -> u64 {
    fn ops(ps: &[Ps]) -> u64 {
        ps.iter().fold(0, |a: u64, p| {
            a.saturating_add(match p {
                Ps::If(t, e) => ops(t).saturating_add(e.as_deref().map_or(0, ops)),
                _ => 1,
            })
        })
    }
    match kind {
        // Every corner of the cell, for every input and output.
        Kind::Sampled { size, outputs, .. } => (1u64 << size.len().min(12))
            .saturating_mul((size.len().saturating_add(*outputs) as u64).saturating_mul(2))
            .saturating_add(50),
        Kind::Exponential { c0, .. } => (c0.len() as u64).saturating_mul(30),
        Kind::Stitching { functions, .. } => functions
            .iter()
            .map(|f| f.cost)
            .max()
            .unwrap_or(0)
            .saturating_add(20),
        Kind::Calculator(ps) => ops(ps)
            .min(MAX_STEPS as u64)
            .saturating_mul(8)
            .saturating_add(50),
        Kind::Array(fs) => fs.iter().fold(10, |a: u64, f| a.saturating_add(f.cost)),
    }
}

#[allow(clippy::too_many_arguments)]
fn sampled(
    x: &[f64],
    domain: &[(f64, f64)],
    size: &[usize],
    encode: &[(f64, f64)],
    decode: &[(f64, f64)],
    samples: &[f32],
    outputs: usize,
    out: &mut Vec<f64>,
) {
    // Each input's position in its sample grid, split into a cell and a
    // fraction; multilinear interpolation over the cell's corners.
    let m = size.len();
    let mut base = Vec::with_capacity(m);
    let mut frac = Vec::with_capacity(m);
    for (i, s) in size.iter().enumerate() {
        let (d0, d1) = domain.get(i).copied().unwrap_or((0.0, 1.0));
        let (e0, e1) = encode
            .get(i)
            .copied()
            .unwrap_or((0.0, s.saturating_sub(1) as f64));
        let e = interpolate(x.get(i).copied().unwrap_or(0.0), d0, d1, e0, e1)
            .clamp(0.0, s.saturating_sub(1) as f64);
        let f = e.floor();
        base.push(f as usize);
        frac.push(e - f);
    }
    out.resize(outputs, 0.0);
    out.iter_mut().for_each(|v| *v = 0.0);
    // At most 2^m corners; m is small in practice, capped for safety.
    let corners = 1usize << m.min(12);
    for c in 0..corners {
        let mut w = 1.0;
        let mut idx = 0usize;
        let mut stride = 1usize;
        for (i, s) in size.iter().enumerate() {
            let hi = (c >> i) & 1 == 1;
            let f = frac.get(i).copied().unwrap_or(0.0);
            w *= if hi { f } else { 1.0 - f };
            let p = base
                .get(i)
                .copied()
                .unwrap_or(0)
                .saturating_add(usize::from(hi));
            idx = idx.saturating_add(p.min(s.saturating_sub(1)).saturating_mul(stride));
            stride = stride.saturating_mul(*s);
        }
        if w == 0.0 {
            continue;
        }
        for (j, o) in out.iter_mut().enumerate() {
            let at = idx.saturating_mul(outputs).saturating_add(j);
            *o += w * f64::from(samples.get(at).copied().unwrap_or(0.0));
        }
    }
    for (j, o) in out.iter_mut().enumerate() {
        let (d0, d1) = decode.get(j).copied().unwrap_or((0.0, 1.0));
        *o = d0 + *o * (d1 - d0);
    }
}

fn skip_space(s: &[u8], pos: &mut usize) {
    while let Some(&c) = s.get(*pos) {
        if c == b'%' {
            while s.get(*pos).is_some_and(|c| *c != b'\n' && *c != b'\r') {
                *pos = pos.saturating_add(1);
            }
        } else if c.is_ascii_whitespace() || c == 0 {
            *pos = pos.saturating_add(1);
        } else {
            break;
        }
    }
}

/// Parse a calculator procedure body after its `{`, through its `}`.
fn parse_ps(s: &[u8], pos: &mut usize, depth: usize) -> Option<Vec<Ps>> {
    if depth > MAX_DEPTH {
        return None;
    }
    let mut out: Vec<Ps> = Vec::new();
    // Procedures seen since the last operator, for `if` and `ifelse`.
    let mut procs: Vec<Vec<Ps>> = Vec::new();
    loop {
        skip_space(s, pos);
        let c = *s.get(*pos)?;
        if c == b'}' {
            *pos = pos.saturating_add(1);
            return procs.is_empty().then_some(out);
        }
        if c == b'{' {
            *pos = pos.saturating_add(1);
            procs.push(parse_ps(s, pos, depth.saturating_add(1))?);
            continue;
        }
        let start = *pos;
        while s
            .get(*pos)
            .is_some_and(|c| !c.is_ascii_whitespace() && !matches!(c, b'{' | b'}' | b'%'))
        {
            *pos = pos.saturating_add(1);
        }
        let tok = s.get(start..*pos)?;
        if tok.is_empty() {
            return None;
        }
        match tok {
            b"if" => {
                let p = procs.pop()?;
                if !procs.is_empty() {
                    return None;
                }
                out.push(Ps::If(p, None));
            }
            b"ifelse" => {
                let b = procs.pop()?;
                let a = procs.pop()?;
                if !procs.is_empty() {
                    return None;
                }
                out.push(Ps::If(a, Some(b)));
            }
            _ if !procs.is_empty() => return None,
            b"true" => out.push(Ps::Bool(true)),
            b"false" => out.push(Ps::Bool(false)),
            _ => {
                if let Some(op) = op_named(tok) {
                    out.push(Ps::Op(op));
                } else {
                    let v: f64 = std::str::from_utf8(tok).ok()?.parse().ok()?;
                    out.push(Ps::Num(v));
                }
            }
        }
    }
}

/// A calculator value: numbers (integers kept apart for `idiv`, `mod`
/// and the bitwise operators) and booleans.
#[derive(Debug, Clone, Copy, PartialEq)]
enum V {
    I(i64),
    R(f64),
    B(bool),
}

impl V {
    fn num(self) -> f64 {
        match self {
            V::I(i) => i as f64,
            V::R(r) => r,
            V::B(b) => f64::from(u8::from(b)),
        }
    }
}

fn calculate(prog: &[Ps], x: &[f64], out: &mut Vec<f64>) {
    let mut stack: Vec<V> = x.iter().map(|v| V::R(*v)).collect();
    let mut steps = 0usize;
    run(prog, &mut stack, &mut steps);
    out.extend(stack.iter().map(|v| finite(v.num())));
}

/// Run `prog`; `false` stops on an error (the stack is left as is).
fn run(prog: &[Ps], st: &mut Vec<V>, steps: &mut usize) -> bool {
    for ins in prog {
        *steps = steps.saturating_add(1);
        if *steps > MAX_STEPS || st.len() > MAX_STACK {
            return false;
        }
        match ins {
            Ps::Num(v) => st.push(if v.fract() == 0.0 && v.abs() < 1e15 {
                V::I(*v as i64)
            } else {
                V::R(*v)
            }),
            Ps::Bool(b) => st.push(V::B(*b)),
            Ps::If(a, b) => {
                let Some(V::B(c)) = st.pop() else {
                    return false;
                };
                let branch = if c { Some(a) } else { b.as_ref() };
                if let Some(p) = branch
                    && !run(p, st, steps)
                {
                    return false;
                }
            }
            Ps::Op(op) => {
                if !apply(*op, st) {
                    return false;
                }
            }
        }
    }
    true
}

#[allow(clippy::arithmetic_side_effects)]
fn apply(op: Op, st: &mut Vec<V>) -> bool {
    use V::{B, I, R};
    let pop = |st: &mut Vec<V>| st.pop();
    macro_rules! one {
        ($f:expr) => {{
            let Some(a) = pop(st) else { return false };
            st.push($f(a));
        }};
    }
    macro_rules! two {
        ($f:expr) => {{
            let (Some(b), Some(a)) = (pop(st), pop(st)) else {
                return false;
            };
            st.push($f(a, b));
        }};
    }
    let real = |v: f64| R(finite(v));
    match op {
        Op::Abs => one!(|a| match a {
            I(i) => I(i.checked_abs().unwrap_or(i64::MAX)),
            a => real(a.num().abs()),
        }),
        Op::Neg => one!(|a| match a {
            I(i) => I(i.checked_neg().unwrap_or(i64::MAX)),
            a => real(-a.num()),
        }),
        Op::Add => two!(|a, b| match (a, b) {
            (I(x), I(y)) => x
                .checked_add(y)
                .map_or_else(|| real(x as f64 + y as f64), I),
            (a, b) => real(a.num() + b.num()),
        }),
        Op::Sub => two!(|a, b| match (a, b) {
            (I(x), I(y)) => x
                .checked_sub(y)
                .map_or_else(|| real(x as f64 - y as f64), I),
            (a, b) => real(a.num() - b.num()),
        }),
        Op::Mul => two!(|a, b| match (a, b) {
            (I(x), I(y)) => x
                .checked_mul(y)
                .map_or_else(|| real(x as f64 * y as f64), I),
            (a, b) => real(a.num() * b.num()),
        }),
        Op::Div => two!(|a: V, b: V| real(a.num() / b.num())),
        Op::Idiv => two!(|a: V, b: V| I((a.num() as i64).checked_div(b.num() as i64).unwrap_or(0))),
        Op::Mod => two!(|a: V, b: V| I((a.num() as i64).checked_rem(b.num() as i64).unwrap_or(0))),
        Op::Atan => two!(|a: V, b: V| {
            let d = a.num().atan2(b.num()).to_degrees();
            real(if d < 0.0 { d + 360.0 } else { d })
        }),
        Op::Exp => two!(|a: V, b: V| real(a.num().powf(b.num()))),
        Op::Ceiling => one!(|a: V| match a {
            I(i) => I(i),
            a => real(a.num().ceil()),
        }),
        Op::Floor => one!(|a: V| match a {
            I(i) => I(i),
            a => real(a.num().floor()),
        }),
        Op::Round => one!(|a: V| match a {
            I(i) => I(i),
            a => real((a.num() + 0.5).floor()),
        }),
        Op::Truncate => one!(|a: V| match a {
            I(i) => I(i),
            a => real(a.num().trunc()),
        }),
        Op::Cos => one!(|a: V| real(a.num().to_radians().cos())),
        Op::Sin => one!(|a: V| real(a.num().to_radians().sin())),
        Op::Sqrt => one!(|a: V| real(a.num().max(0.0).sqrt())),
        Op::Ln => one!(|a: V| real(a.num().ln())),
        Op::Log => one!(|a: V| real(a.num().log10())),
        Op::Cvi => one!(|a: V| I(a.num().trunc().clamp(-1e15, 1e15) as i64)),
        Op::Cvr => one!(|a: V| R(a.num())),
        Op::Not => one!(|a| match a {
            B(b) => B(!b),
            a => I(!(a.num() as i64)),
        }),
        Op::And | Op::Or | Op::Xor => two!(|a, b| match (a, b) {
            (B(x), B(y)) => B(match op {
                Op::And => x && y,
                Op::Or => x || y,
                _ => x ^ y,
            }),
            (a, b) => {
                let (x, y) = (a.num() as i64, b.num() as i64);
                I(match op {
                    Op::And => x & y,
                    Op::Or => x | y,
                    _ => x ^ y,
                })
            }
        }),
        Op::Bitshift => two!(|a: V, b: V| {
            let (x, s) = (a.num() as i64, b.num() as i64);
            I(if s >= 0 {
                x.checked_shl(u32::try_from(s).unwrap_or(64)).unwrap_or(0)
            } else {
                x.checked_shr(u32::try_from(-s).unwrap_or(64)).unwrap_or(0)
            })
        }),
        Op::Eq | Op::Ne | Op::Ge | Op::Gt | Op::Le | Op::Lt => two!(|a: V, b: V| {
            let (x, y) = (a.num(), b.num());
            B(match op {
                Op::Eq => x == y,
                Op::Ne => x != y,
                Op::Ge => x >= y,
                Op::Gt => x > y,
                Op::Le => x <= y,
                _ => x < y,
            })
        }),
        Op::Dup => {
            let Some(a) = st.last().copied() else {
                return false;
            };
            st.push(a);
        }
        Op::Pop => {
            if st.pop().is_none() {
                return false;
            }
        }
        Op::Exch => {
            let n = st.len();
            if n < 2 {
                return false;
            }
            st.swap(n - 1, n - 2);
        }
        Op::Copy => {
            let Some(n) = pop(st).map(|v| v.num() as i64) else {
                return false;
            };
            let Ok(n) = usize::try_from(n) else {
                return false;
            };
            if n > st.len() || st.len() + n > MAX_STACK {
                return false;
            }
            let from = st.len() - n;
            st.extend_from_within(from..);
        }
        Op::Index => {
            let Some(n) = pop(st).map(|v| v.num() as i64) else {
                return false;
            };
            let Ok(n) = usize::try_from(n) else {
                return false;
            };
            if n >= st.len() {
                return false;
            }
            let Some(v) = st
                .len()
                .checked_sub(n.saturating_add(1))
                .and_then(|i| st.get(i))
                .copied()
            else {
                return false;
            };
            st.push(v);
        }
        Op::Roll => {
            let (Some(j), Some(n)) = (pop(st), pop(st)) else {
                return false;
            };
            let (n, j) = (n.num() as i64, j.num() as i64);
            let Ok(n) = usize::try_from(n) else {
                return false;
            };
            if n > st.len() {
                return false;
            }
            if n > 0 {
                let from = st.len() - n;
                let k = j.rem_euclid(n as i64) as usize;
                if let Some(tail) = st.get_mut(from..) {
                    tail.rotate_right(k);
                }
            }
        }
    }
    true
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::unwrap_used)]
mod tests {
    use super::*;

    fn calc(src: &str, x: &[f64]) -> Vec<f64> {
        let mut pos = 1;
        let prog = parse_ps(src.as_bytes(), &mut pos, 0).unwrap();
        let mut out = Vec::new();
        calculate(&prog, x, &mut out);
        out
    }

    #[test]
    fn calculator() {
        assert_eq!(calc("{ 2 mul 1 add }", &[3.0]), vec![7.0]);
        assert_eq!(
            calc("{ dup 0.5 gt { pop 1 } { pop 0 } ifelse }", &[0.7]),
            vec![1.0]
        );
        assert_eq!(
            calc("{ dup 0.5 gt { pop 1 } { pop 0 } ifelse }", &[0.2]),
            vec![0.0]
        );
        assert_eq!(
            calc("{ 0 0 0 4 -1 roll }", &[0.25]),
            vec![0.0, 0.0, 0.0, 0.25]
        );
        assert_eq!(calc("{ 1 2 3 3 1 roll }", &[]), vec![3.0, 1.0, 2.0]);
        assert_eq!(
            calc("{ 7 2 idiv 7 2 mod 1 3 bitshift }", &[]),
            vec![3.0, 1.0, 8.0]
        );
        assert_eq!(
            calc("{ 1 2 2 copy 3 index }", &[]),
            vec![1.0, 2.0, 1.0, 2.0, 1.0]
        );
        let t = calc("{ 0 1 atan 90 sin }", &[]);
        assert!(t[0].abs() < 1e-12 && (t[1] - 1.0).abs() < 1e-12, "{t:?}");
        // Errors stop the program without panicking.
        assert_eq!(calc("{ pop pop pop }", &[1.0]), Vec::<f64>::new());
        assert_eq!(calc("{ 1 0 div }", &[]), vec![0.0]);
        let mut pos = 1;
        assert!(parse_ps(b"{ { 1 } }", &mut pos, 0).is_none());
    }

    #[test]
    fn exponential_and_stitching() {
        let f = Function {
            cost: 0,
            domain: vec![(0.0, 1.0)],
            range: None,
            kind: Kind::Exponential {
                c0: vec![1.0, 0.0],
                c1: vec![0.0, 1.0],
                n: 2.0,
            },
        };
        let mut out = Vec::new();
        f.eval(&[0.5], &mut out);
        assert_eq!(out, vec![0.75, 0.25]);
        let s = Function {
            cost: 0,
            domain: vec![(0.0, 1.0)],
            range: None,
            kind: Kind::Stitching {
                functions: vec![f.clone(), f],
                bounds: vec![0.5],
                encode: vec![(0.0, 1.0), (1.0, 0.0)],
            },
        };
        s.eval(&[0.25], &mut out);
        assert_eq!(out, vec![0.75, 0.25]);
        s.eval(&[0.75], &mut out);
        assert_eq!(out, vec![0.75, 0.25]);
    }

    #[test]
    fn sampled_interpolates() {
        let f = Function {
            cost: 0,
            domain: vec![(0.0, 1.0)],
            range: Some(vec![(0.0, 1.0)]),
            kind: Kind::Sampled {
                size: vec![2],
                encode: vec![(0.0, 1.0)],
                decode: vec![(0.0, 1.0)],
                samples: vec![0.0, 1.0],
                outputs: 1,
            },
        };
        let mut out = Vec::new();
        f.eval(&[0.25], &mut out);
        assert!((out[0] - 0.25).abs() < 1e-6);
    }
}
