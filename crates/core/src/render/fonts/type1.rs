//! Type 1 font programs (Adobe Type 1 Font Format): eexec decryption,
//! `/Subrs` and `/CharStrings`, and Type 1 charstrings, as paths in
//! 1000-unit glyph space. Hints are skipped; flex (othersubrs 0–2) is
//! drawn as its two curves; `seac` composes accented glyphs.

use std::collections::HashMap;

use crate::content::{Matrix, transform};
use crate::render::path::Path;

const MAX_CALL_DEPTH: usize = 10;
const MAX_STACK: usize = 64;
/// Most operators run for one glyph, its accent's parts included.
const MAX_OPS: usize = 200_000;

/// Decrypt eexec or charstring data with key `r`, dropping `skip` bytes.
fn decrypt(data: &[u8], mut r: u16, skip: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    for &c in data {
        let p = c ^ (r >> 8) as u8;
        r = u16::from(c)
            .wrapping_add(r)
            .wrapping_mul(52845)
            .wrapping_add(22719);
        out.push(p);
    }
    out.into_iter().skip(skip).collect()
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b'\x0c' | 0)
}

/// The encrypted part after `eexec`, decrypted (binary or hex).
fn private_part(data: &[u8]) -> Option<Vec<u8>> {
    let at = find(data, b"eexec")?.checked_add(5)?;
    let mut rest = data.get(at..)?;
    while let Some((&b, r)) = rest.split_first() {
        if !is_space(b) {
            break;
        }
        rest = r;
    }
    let hex = rest.iter().take(4).all(u8::is_ascii_hexdigit);
    let bin = if hex {
        let digits: Vec<u8> = rest
            .iter()
            .filter(|b| b.is_ascii_hexdigit())
            .map(|b| (*b as char).to_digit(16).unwrap_or(0) as u8)
            .collect();
        digits
            .chunks(2)
            .map(|p| (p.first().copied().unwrap_or(0) << 4) | p.get(1).copied().unwrap_or(0))
            .collect()
    } else {
        rest.to_vec()
    };
    Some(decrypt(&bin, 55665, 4))
}

/// The number before `key` in PostScript-ish text (e.g. `/lenIV 4`).
fn number_after(text: &[u8], key: &[u8]) -> Option<f64> {
    let at = find(text, key)?.checked_add(key.len())?;
    let s: String = text
        .get(at..)?
        .iter()
        .skip_while(|b| is_space(**b))
        .take_while(|b| b.is_ascii_digit() || **b == b'-' || **b == b'.')
        .map(|b| *b as char)
        .collect();
    s.parse().ok()
}

fn font_matrix(clear: &[u8]) -> Option<Matrix> {
    let at = find(clear, b"/FontMatrix")?;
    let rest = clear.get(at..)?;
    let open = rest.iter().position(|b| *b == b'[' || *b == b'{')?;
    let close = rest.iter().position(|b| *b == b']' || *b == b'}')?;
    let inner = rest.get(open.checked_add(1)?..close)?;
    let v: Vec<f64> = String::from_utf8_lossy(inner)
        .split_ascii_whitespace()
        .filter_map(|t| t.parse().ok())
        .collect();
    match v.as_slice() {
        [a, b, c, d, e, f] if v.iter().all(|x| x.is_finite()) => Some([*a, *b, *c, *d, *e, *f]),
        _ => None,
    }
}

/// A parsed Type 1 program.
#[derive(Debug, Clone)]
pub(crate) struct Type1 {
    subrs: Vec<Vec<u8>>,
    charstrings: HashMap<String, Vec<u8>>,
    /// Font units → glyph space (1000/em).
    matrix: Matrix,
}

/// Read `n RD <n bytes>` binary blobs: returns (token before the count,
/// the blob) pairs in order. `RD` may be spelled `-|`.
fn blobs(text: &[u8], start: usize, end: usize) -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut out = Vec::new();
    let mut i = start;
    let mut toks: Vec<Vec<u8>> = Vec::new();
    while i < end {
        let Some(&b) = text.get(i) else { break };
        if is_space(b) {
            i = i.saturating_add(1);
            continue;
        }
        let tok_start = i;
        if b == b'/' {
            i = i.saturating_add(1);
        }
        while let Some(&c) = text.get(i) {
            if is_space(c) || (i > tok_start && (c == b'/' || c == b'[' || c == b'{')) {
                break;
            }
            i = i.saturating_add(1);
        }
        let tok = text.get(tok_start..i).unwrap_or_default().to_vec();
        if (tok == b"RD" || tok == b"-|") && toks.len() >= 2 {
            let n: usize =
                String::from_utf8_lossy(toks.last().map(Vec::as_slice).unwrap_or_default())
                    .parse()
                    .unwrap_or(0);
            let key = toks
                .get(toks.len().saturating_sub(2))
                .cloned()
                .unwrap_or_default();
            let data_start = i.saturating_add(1);
            let data_end = data_start.saturating_add(n);
            if let Some(blob) = text.get(data_start..data_end) {
                out.push((key, blob.to_vec()));
            }
            i = data_end;
            toks.clear();
            continue;
        }
        toks.push(tok);
        if toks.len() > 8 {
            toks.remove(0);
        }
    }
    out
}

impl Type1 {
    pub(crate) fn parse(data: &[u8]) -> Option<Type1> {
        let clear_end = find(data, b"eexec").unwrap_or(data.len());
        let clear = data.get(..clear_end)?;
        let private = private_part(data)?;
        let len_iv = number_after(&private, b"/lenIV").map_or(4i64, |v| v as i64);
        let decode = |b: &[u8]| -> Vec<u8> {
            if len_iv < 0 {
                b.to_vec()
            } else {
                decrypt(b, 4330, usize::try_from(len_iv).unwrap_or(4))
            }
        };
        let cs_at = find(&private, b"/CharStrings").unwrap_or(private.len());
        let subrs_at = find(&private, b"/Subrs");
        let mut subrs = Vec::new();
        if let Some(s) = subrs_at.filter(|s| *s < cs_at) {
            for (key, blob) in blobs(&private, s, cs_at) {
                let idx: usize = String::from_utf8_lossy(&key).parse().unwrap_or(usize::MAX);
                if idx == usize::MAX || idx > 65_535 {
                    continue;
                }
                if subrs.len() <= idx {
                    subrs.resize(idx.saturating_add(1), Vec::new());
                }
                if let Some(slot) = subrs.get_mut(idx) {
                    *slot = decode(&blob);
                }
            }
        }
        let mut charstrings = HashMap::new();
        for (key, blob) in blobs(&private, cs_at, private.len()) {
            if let Some(name) = key.strip_prefix(b"/") {
                charstrings.insert(String::from_utf8_lossy(name).into_owned(), decode(&blob));
            }
        }
        if charstrings.is_empty() {
            return None;
        }
        let m = font_matrix(clear).unwrap_or([0.001, 0.0, 0.0, 0.001, 0.0, 0.0]);
        Some(Type1 {
            subrs,
            charstrings,
            matrix: m.map(|v| v * 1000.0),
        })
    }

    #[cfg(test)]
    pub(crate) fn has(&self, name: &str) -> bool {
        self.charstrings.contains_key(name)
    }

    /// The glyph names the program defines.
    pub(crate) fn names(&self) -> impl Iterator<Item = &str> {
        self.charstrings.keys().map(String::as_str)
    }

    /// The outline of glyph `name`.
    pub(crate) fn outline(&self, name: &str, cost: &mut u64) -> Option<Path> {
        self.outline_and_advance(name, cost).map(|(p, _)| p)
    }

    /// The outline of glyph `name` and its advance width (`hsbw`/`sbw`),
    /// both in 1000-unit glyph space. Adds what it took to `cost`
    /// (`Limits::max_work`), whether or not it failed.
    pub(crate) fn outline_and_advance(
        &self,
        name: &str,
        cost: &mut u64,
    ) -> Option<(Path, Option<f64>)> {
        let mut run = Run::new(self);
        let done = run.glyph(name, 0);
        *cost = cost.saturating_add((run.ops as u64).saturating_mul(10));
        done?;
        let advance = run.wx.map(|w| w * self.matrix[0]);
        let m = self.matrix;
        let mut path = Path::default();
        for s in run.path.segs {
            match s {
                crate::render::path::Seg::Move(p) => path.move_to(transform(&m, p.0, p.1)),
                crate::render::path::Seg::Line(p) => path.line_to(transform(&m, p.0, p.1)),
                crate::render::path::Seg::Cubic(a, b, c) => path.curve_to(
                    transform(&m, a.0, a.1),
                    transform(&m, b.0, b.1),
                    transform(&m, c.0, c.1),
                ),
                crate::render::path::Seg::Close => path.close(),
            }
        }
        Some((path, advance))
    }
}

struct Run<'a> {
    font: &'a Type1,
    stack: Vec<f64>,
    /// Results of `callothersubr` for `pop`.
    ps: Vec<f64>,
    x: f64,
    y: f64,
    open: bool,
    flex: Option<Vec<(f64, f64)>>,
    path: Path,
    ops: usize,
    /// Left sidebearing from `hsbw`/`sbw`.
    sbx: f64,
    /// Advance width from the glyph's first `hsbw`/`sbw` (an accent's,
    /// under `seac`, doesn't count).
    wx: Option<f64>,
}

impl<'a> Run<'a> {
    fn new(font: &'a Type1) -> Run<'a> {
        Run {
            font,
            stack: Vec::new(),
            ps: Vec::new(),
            x: 0.0,
            y: 0.0,
            open: false,
            flex: None,
            path: Path::default(),
            ops: 0,
            sbx: 0.0,
            wx: None,
        }
    }

    fn glyph(&mut self, name: &str, depth: usize) -> Option<()> {
        // Borrowed: a large one may be drawn many times.
        let font = self.font;
        self.exec(font.charstrings.get(name)?, depth)?;
        if self.open {
            self.path.close();
            self.open = false;
        }
        Some(())
    }

    fn arg(&self, i: usize) -> f64 {
        self.stack.get(i).copied().unwrap_or(0.0)
    }

    fn move_to(&mut self, x: f64, y: f64) {
        self.x = x;
        self.y = y;
        if let Some(f) = &mut self.flex {
            f.push((x, y));
            return;
        }
        if self.open {
            self.path.close();
        }
        self.path.move_to((x, y));
        self.open = true;
    }

    fn line_to(&mut self, x: f64, y: f64) {
        if !self.open {
            self.path.move_to((self.x, self.y));
            self.open = true;
        }
        self.x = x;
        self.y = y;
        self.path.line_to((x, y));
    }

    fn curve_by(&mut self, a: f64, b: f64, c: f64, d: f64, e: f64, f: f64) {
        if !self.open {
            self.path.move_to((self.x, self.y));
            self.open = true;
        }
        let p1 = (self.x + a, self.y + b);
        let p2 = (p1.0 + c, p1.1 + d);
        let p3 = (p2.0 + e, p2.1 + f);
        self.path.curve_to(p1, p2, p3);
        self.x = p3.0;
        self.y = p3.1;
    }

    fn exec(&mut self, code: &[u8], depth: usize) -> Option<bool> {
        if depth > MAX_CALL_DEPTH {
            return None;
        }
        let mut i = 0usize;
        while let Some(&b0) = code.get(i) {
            self.ops = self.ops.saturating_add(1);
            if self.ops > MAX_OPS {
                return None;
            }
            i = i.saturating_add(1);
            let next = |i: usize| f64::from(*code.get(i).unwrap_or(&0));
            let push = |s: &mut Vec<f64>, v: f64| {
                if s.len() < MAX_STACK {
                    s.push(v);
                }
            };
            match b0 {
                32..=246 => push(&mut self.stack, f64::from(b0) - 139.0),
                247..=250 => {
                    push(
                        &mut self.stack,
                        (f64::from(b0) - 247.0) * 256.0 + next(i) + 108.0,
                    );
                    i = i.saturating_add(1);
                }
                251..=254 => {
                    push(
                        &mut self.stack,
                        -(f64::from(b0) - 251.0) * 256.0 - next(i) - 108.0,
                    );
                    i = i.saturating_add(1);
                }
                255 => {
                    let v = (0..4).fold(0u32, |a, k| {
                        (a << 8) | u32::from(*code.get(i.saturating_add(k)).unwrap_or(&0))
                    });
                    push(&mut self.stack, f64::from(v as i32));
                    i = i.saturating_add(4);
                }
                13 => {
                    // hsbw: sbx wx
                    self.sbx = self.arg(0);
                    self.wx = self.wx.or(Some(self.arg(1)));
                    self.x = self.sbx;
                    self.y = 0.0;
                    self.stack.clear();
                }
                9 => {
                    if self.open {
                        self.path.close();
                        self.open = false;
                    }
                    self.stack.clear();
                }
                21 => {
                    let (dx, dy) = (self.arg(0), self.arg(1));
                    self.move_to(self.x + dx, self.y + dy);
                    self.stack.clear();
                }
                22 => {
                    let dx = self.arg(0);
                    self.move_to(self.x + dx, self.y);
                    self.stack.clear();
                }
                4 => {
                    let dy = self.arg(0);
                    self.move_to(self.x, self.y + dy);
                    self.stack.clear();
                }
                5 => {
                    let (dx, dy) = (self.arg(0), self.arg(1));
                    self.line_to(self.x + dx, self.y + dy);
                    self.stack.clear();
                }
                6 => {
                    let dx = self.arg(0);
                    self.line_to(self.x + dx, self.y);
                    self.stack.clear();
                }
                7 => {
                    let dy = self.arg(0);
                    self.line_to(self.x, self.y + dy);
                    self.stack.clear();
                }
                8 => {
                    let v: Vec<f64> = (0..6).map(|k| self.arg(k)).collect();
                    if let [a, b, c, d, e, f] = v.as_slice() {
                        self.curve_by(*a, *b, *c, *d, *e, *f);
                    }
                    self.stack.clear();
                }
                30 => {
                    // vhcurveto: dy1 dx2 dy2 dx3
                    let (a, b, c, d) = (self.arg(0), self.arg(1), self.arg(2), self.arg(3));
                    self.curve_by(0.0, a, b, c, d, 0.0);
                    self.stack.clear();
                }
                31 => {
                    // hvcurveto: dx1 dx2 dy2 dy3
                    let (a, b, c, d) = (self.arg(0), self.arg(1), self.arg(2), self.arg(3));
                    self.curve_by(a, 0.0, b, c, 0.0, d);
                    self.stack.clear();
                }
                1 | 3 => self.stack.clear(),
                10 => {
                    let n = self.stack.pop().unwrap_or(-1.0);
                    // Borrowed: a large one may be called many times.
                    let font = self.font;
                    let sub = usize::try_from(n as i64)
                        .ok()
                        .and_then(|n| font.subrs.get(n));
                    if let Some(sub) = sub
                        && self.exec(sub, depth.saturating_add(1))?
                    {
                        return Some(true);
                    }
                }
                11 => return Some(false),
                14 => {
                    if self.open {
                        self.path.close();
                        self.open = false;
                    }
                    return Some(true);
                }
                12 => {
                    let op = *code.get(i).unwrap_or(&0);
                    i = i.saturating_add(1);
                    if self.escape(op, depth)? {
                        return Some(true);
                    }
                }
                _ => self.stack.clear(),
            }
        }
        Some(false)
    }

    /// `12 op`; `Some(true)` when `seac` ended the glyph.
    fn escape(&mut self, op: u8, depth: usize) -> Option<bool> {
        match op {
            7 => {
                // sbw: sbx sby wx wy
                self.sbx = self.arg(0);
                self.wx = self.wx.or(Some(self.arg(2)));
                self.x = self.sbx;
                self.y = self.arg(1);
                self.stack.clear();
            }
            12 => {
                // div
                let b = self.stack.pop().unwrap_or(1.0);
                let a = self.stack.pop().unwrap_or(0.0);
                self.stack.push(if b == 0.0 { 0.0 } else { a / b });
            }
            16 => {
                // callothersubr: args… n othersubr#
                let which = self.stack.pop().unwrap_or(-1.0) as i64;
                let n = (self.stack.pop().unwrap_or(0.0).max(0.0) as usize).min(self.stack.len());
                let args: Vec<f64> = self.stack.split_off(self.stack.len().saturating_sub(n));
                match which {
                    1 => self.flex = Some(Vec::new()),
                    2 => {}
                    0 => {
                        // End of flex: 7 points (the first is the reference).
                        let pts = self.flex.take().unwrap_or_default();
                        if pts.len() >= 7 {
                            let p = |k: usize| pts.get(k).copied().unwrap_or((0.0, 0.0));
                            let start = p(0);
                            if !self.open {
                                self.path.move_to(start);
                                self.open = true;
                            }
                            self.path.curve_to(p(1), p(2), p(3));
                            self.path.curve_to(p(4), p(5), p(6));
                            let end = p(6);
                            self.x = end.0;
                            self.y = end.1;
                            // `pop pop setcurrentpoint` follows.
                            self.ps = vec![end.1, end.0];
                        } else {
                            self.ps = vec![self.y, self.x];
                        }
                    }
                    3 => self.ps = vec![3.0],
                    _ => self.ps = args.into_iter().rev().collect(),
                }
            }
            17 => {
                // pop
                let v = self.ps.pop().unwrap_or(0.0);
                self.stack.push(v);
            }
            33 => {
                // setcurrentpoint
                self.x = self.arg(0);
                self.y = self.arg(1);
                self.stack.clear();
            }
            6 => {
                // seac: asb adx ady bchar achar
                let (asb, adx, ady, bchar, achar) = (
                    self.arg(0),
                    self.arg(1),
                    self.arg(2),
                    self.arg(3),
                    self.arg(4),
                );
                let name = |c: f64| -> Option<&'static str> {
                    let g = *crate::std14::STANDARD.get(usize::try_from(c as i64).ok()?)?;
                    (g != crate::std14::NONE)
                        .then(|| crate::std14::glyph_names().get(usize::from(g)).copied())
                        .flatten()
                };
                if self.open {
                    self.path.close();
                    self.open = false;
                }
                if let Some(b) = name(bchar) {
                    let mut r = Run::new(self.font);
                    // The parts' operators count against this glyph's MAX_OPS.
                    r.ops = self.ops;
                    if r.glyph(b, depth.saturating_add(1)).is_some() {
                        self.path.segs.extend(r.path.segs);
                    }
                    self.ops = r.ops;
                }
                if let Some(a) = name(achar) {
                    let mut r = Run::new(self.font);
                    r.ops = self.ops;
                    if r.glyph(a, depth.saturating_add(1)).is_some() {
                        let shift = [1.0, 0.0, 0.0, 1.0, adx - asb, ady];
                        self.path.segs.extend(r.path.transform(&shift).segs);
                    }
                    self.ops = r.ops;
                }
                // A part ran out: not drawn, like any over-long glyph.
                if self.ops > MAX_OPS {
                    return None;
                }
                self.stack.clear();
                return Some(true);
            }
            _ => self.stack.clear(),
        }
        Some(false)
    }
}

/// A Type 1 program (eexec-encrypted, as fonts ship) with one glyph,
/// `name`: a 300×400 box at x = 100, advance 244.
#[cfg(test)]
#[allow(clippy::arithmetic_side_effects)]
pub(crate) fn box_font(name: &str) -> Vec<u8> {
    fn encrypt(data: &[u8], mut r: u16) -> Vec<u8> {
        data.iter()
            .map(|&p| {
                let c = p ^ (r >> 8) as u8;
                r = u16::from(c)
                    .wrapping_add(r)
                    .wrapping_mul(52845)
                    .wrapping_add(22719);
                c
            })
            .collect()
    }
    // 0 244 hsbw 100 0 rmoveto 300 hlineto 400 vlineto -300 hlineto closepath endchar
    let cs_plain: Vec<u8> = [
        vec![0, 0, 0, 0],
        vec![
            139,
            247,
            136,
            13,
            139 + 100,
            139,
            21,
            247,
            192,
            6,
            248,
            36,
            7,
            251,
            192,
            6,
            9,
            14,
        ],
    ]
    .concat();
    let cs = encrypt(&cs_plain, 4330);
    let mut private = b"dup /Private 8 dict dup begin /lenIV 4 def /Subrs 0 array\n2 dict dup begin /CharStrings 2 dict dup begin\n/".to_vec();
    private.extend_from_slice(format!("{name} {} RD ", cs.len()).as_bytes());
    private.extend_from_slice(&cs);
    private.extend_from_slice(b" ND\nend end\nmark currentfile closefile\n");
    let mut data = b"%!PS-AdobeFont-1.0: Test\n/FontMatrix [0.001 0 0 0.001 0 0] readonly def\ncurrentfile eexec\n".to_vec();
    data.extend_from_slice(&encrypt(&[vec![1, 2, 3, 4], private].concat(), 55665));
    data
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_draw() {
        let f = Type1::parse(&box_font("box")).unwrap();
        assert!(f.has("box"));
        let (p, advance) = f.outline_and_advance("box", &mut 0).unwrap();
        assert_eq!(advance, Some(244.0));
        let p = p.flatten(0.1);
        assert_eq!(p.len(), 1);
        assert_eq!(
            p[0].points,
            vec![(100.0, 0.0), (400.0, 0.0), (400.0, 400.0), (100.0, 400.0)]
        );
    }

    #[test]
    fn accent_parts_share_the_budget() {
        // `lines` rlinetos, then seac with base "A" (65) and `achar`.
        let seac = |lines: usize, achar: &[u8]| {
            let mut c = [140, 139, 5].repeat(lines);
            c.extend_from_slice(&[139, 139, 139, 204]);
            c.extend_from_slice(achar);
            c.extend_from_slice(&[12, 6]);
            c
        };
        let line = vec![140, 139, 5, 14];
        let draw = |a: Vec<u8>| {
            let font = Type1 {
                subrs: Vec::new(),
                charstrings: HashMap::from([
                    ("A".to_owned(), a),
                    ("acute".to_owned(), line.clone()),
                    // Accent 194 is "acute".
                    ("x".to_owned(), seac(0, &[247, 86])),
                ]),
                matrix: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            };
            (font.outline("A", &mut 0), font.outline("x", &mut 0))
        };
        let (_, accented) = draw(line.clone());
        assert_eq!(accented.unwrap().flatten(0.1).len(), 2);
        // Its own base and accent: cheap, it draws; long, it doesn't.
        assert!(draw(seac(1, &[204])).0.is_some());
        assert!(draw(seac(1000, &[204])).0.is_none());
    }
}
