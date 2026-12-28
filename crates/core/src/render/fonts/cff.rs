//! CFF font programs (Adobe TN 5176) and Type 2 charstrings (TN 5177):
//! outlines for `/FontFile3` (`Type1C`, `CIDFontType0C`, and the `CFF `
//! table of OpenType), as paths in 1000-unit glyph space.
//!
//! Hints are skipped (stem counts are kept only to size hint masks). Flex
//! is drawn as its two curves. `endchar` with four arguments composes an
//! accented glyph from StandardEncoding names, as `seac` did.

mod subset;

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use crate::content::{Matrix, concat, transform};
use crate::render::path::{P, Path};

/// Subroutine nesting limit (TN 5177 says 10).
const MAX_CALL_DEPTH: usize = 10;
/// Operand stack limit (TN 5177 says 48; CFF2 allows 513).
const MAX_STACK: usize = 513;
/// Most operators run for one glyph, its accent's parts included, against
/// looping subroutines.
const MAX_OPS: usize = 200_000;

fn u8_at(b: &[u8], at: usize) -> Option<usize> {
    b.get(at).map(|v| usize::from(*v))
}

fn u16_at(b: &[u8], at: usize) -> Option<usize> {
    Some(usize::from(u16::from_be_bytes(
        b.get(at..at.checked_add(2)?)?.try_into().ok()?,
    )))
}

fn u32_at(b: &[u8], at: usize) -> Option<usize> {
    usize::try_from(u32::from_be_bytes(
        b.get(at..at.checked_add(4)?)?.try_into().ok()?,
    ))
    .ok()
}

/// An INDEX's items (byte ranges into the whole program) and the offset
/// just past it.
fn index(b: &[u8], at: usize) -> Option<(Vec<Range<usize>>, usize)> {
    let count = u16_at(b, at)?;
    if count == 0 {
        return Some((Vec::new(), at.checked_add(2)?));
    }
    let size = u8_at(b, at.checked_add(2)?)?;
    if !(1..=4).contains(&size) {
        return None;
    }
    let offs = at.checked_add(3)?;
    let off = |i: usize| -> Option<usize> {
        let s = offs.checked_add(i.checked_mul(size)?)?;
        Some(
            b.get(s..s.checked_add(size)?)?
                .iter()
                .fold(0usize, |a, &x| (a << 8) | usize::from(x)),
        )
    };
    let base = offs
        .checked_add(count.checked_add(1)?.checked_mul(size)?)?
        .checked_sub(1)?;
    let mut items = Vec::with_capacity(count);
    for i in 0..count {
        let (s, e) = (off(i)?, off(i.checked_add(1)?)?);
        let r = base.checked_add(s)?..base.checked_add(e)?;
        if r.start > r.end || r.end > b.len() {
            return None;
        }
        items.push(r);
    }
    Some((items, base.checked_add(off(count)?)?))
}

/// DICT operands by operator (`12 x` as `1200 + x`).
fn dict(b: &[u8]) -> HashMap<u16, Vec<f64>> {
    let mut out = HashMap::new();
    dict_entries(b, &mut |op, operands, _| {
        out.insert(op, operands);
    });
    out
}

/// Calls `each` with a DICT's entries: the operator, its operands, and the
/// bytes of both.
fn dict_entries(b: &[u8], each: &mut dyn FnMut(u16, Vec<f64>, Range<usize>)) {
    let mut ops: Vec<f64> = Vec::new();
    let mut i = 0usize;
    let mut start = 0usize;
    let at = |i: usize| b.get(i).map_or(0.0, |v| f64::from(*v));
    while let Some(&b0) = b.get(i) {
        match b0 {
            0..=21 => {
                let op = if b0 == 12 {
                    i = i.saturating_add(1);
                    1200u16.saturating_add(u16::from(*b.get(i).unwrap_or(&0)))
                } else {
                    u16::from(b0)
                };
                i = i.saturating_add(1);
                each(op, std::mem::take(&mut ops), start..i);
                start = i;
            }
            28 => {
                ops.push(f64::from(i16::from_be_bytes([
                    *b.get(i.saturating_add(1)).unwrap_or(&0),
                    *b.get(i.saturating_add(2)).unwrap_or(&0),
                ])));
                i = i.saturating_add(3);
            }
            29 => {
                let v = (1..=4).fold(0u32, |a, k| {
                    (a << 8) | u32::from(*b.get(i.saturating_add(k)).unwrap_or(&0))
                });
                ops.push(f64::from(v as i32));
                i = i.saturating_add(5);
            }
            30 => {
                // Real: nibbles.
                let mut s = String::new();
                i = i.saturating_add(1);
                'real: while let Some(&byte) = b.get(i) {
                    i = i.saturating_add(1);
                    for nib in [byte >> 4, byte & 15] {
                        match nib {
                            0..=9 => s.push(char::from(b'0'.saturating_add(nib))),
                            0xa => s.push('.'),
                            0xb => s.push('E'),
                            0xc => s.push_str("E-"),
                            0xe => s.push('-'),
                            0xf => break 'real,
                            _ => {}
                        }
                    }
                }
                ops.push(s.parse().unwrap_or(0.0));
            }
            32..=246 => {
                ops.push(at(i) - 139.0);
                i = i.saturating_add(1);
            }
            247..=250 => {
                ops.push((at(i) - 247.0) * 256.0 + at(i.saturating_add(1)) + 108.0);
                i = i.saturating_add(2);
            }
            251..=254 => {
                ops.push(-(at(i) - 251.0) * 256.0 - at(i.saturating_add(1)) - 108.0);
                i = i.saturating_add(2);
            }
            _ => i = i.saturating_add(1),
        }
    }
}

fn first(d: &HashMap<u16, Vec<f64>>, op: u16) -> Option<f64> {
    d.get(&op).and_then(|v| v.first().copied())
}

fn offset(v: f64) -> Option<usize> {
    (0.0..4.0e9).contains(&v).then_some(v as usize)
}

fn matrix(d: &HashMap<u16, Vec<f64>>) -> Option<Matrix> {
    match d.get(&1207).map(Vec::as_slice) {
        Some([a, b, c, e, f, g]) if [*a, *b, *c, *e, *f, *g].iter().all(|v| v.is_finite()) => {
            Some([*a, *b, *c, *e, *f, *g])
        }
        _ => None,
    }
}

/// A Private DICT's subroutines and widths.
#[derive(Debug, Clone, Default)]
struct Private {
    /// Where the subroutines' INDEX is, and its items, shared by the Font
    /// DICTs that name the same one.
    subrs_at: Option<usize>,
    subrs: Arc<Vec<Range<usize>>>,
    /// `defaultWidthX` and `nominalWidthX` (font units).
    default_width: f64,
    nominal_width: f64,
}

/// Where a Font DICT (or a name-keyed font's Top DICT) has its Private DICT.
fn private_range(d: &HashMap<u16, Vec<f64>>) -> Option<Range<usize>> {
    let [size, off] = <[f64; 2]>::try_from(d.get(&18)?.as_slice()).ok()?;
    let off = offset(off)?;
    Some(off..off.checked_add(offset(size)?)?)
}

/// The Private DICT of Font DICT `d`, after those in `others`.
fn private(b: &[u8], d: &HashMap<u16, Vec<f64>>, others: &[Private]) -> Private {
    let Some((r, pd)) = private_range(d).and_then(|r| Some((r.clone(), b.get(r)?))) else {
        return Private::default();
    };
    let pd = dict(pd);
    let subrs_at = first(&pd, 19)
        .and_then(offset)
        .and_then(|s| r.start.checked_add(s));
    let subrs = match others.iter().find(|p| p.subrs_at == subrs_at) {
        Some(p) => p.subrs.clone(),
        None => subrs_at
            .and_then(|at| index(b, at))
            .map(|(v, _)| Arc::new(v))
            .unwrap_or_default(),
    };
    Private {
        subrs_at,
        subrs,
        default_width: first(&pd, 20).unwrap_or(0.0),
        nominal_width: first(&pd, 21).unwrap_or(0.0),
    }
}

/// A parsed CFF program (its first font).
#[derive(Debug, Clone)]
pub(crate) struct Cff {
    data: Vec<u8>,
    /// The Top DICT.
    top: Range<usize>,
    /// The Font DICTs: one per FDArray entry for a CID font, else the Top
    /// DICT.
    fonts: Vec<Range<usize>>,
    charstrings: Vec<Range<usize>>,
    gsubrs: Vec<Range<usize>>,
    /// One for a name-keyed font; one per FDArray entry for a CID font.
    privates: Vec<Private>,
    /// Per FD: font units → glyph space (1000/em).
    matrices: Vec<Matrix>,
    /// GID → FD (CID fonts).
    fd_select: Vec<u8>,
    /// GID → SID (name-keyed) or CID (CID-keyed).
    charset: Vec<u16>,
    pub(crate) cid_keyed: bool,
    names: HashMap<String, u16>,
    cids: HashMap<u16, u16>,
}

impl Cff {
    /// Parse a CFF program; an OpenType wrapper (`OTTO`) is unwrapped.
    pub(crate) fn parse(data: &[u8]) -> Option<Cff> {
        let data = match data.get(..4) {
            Some(b"OTTO") => sfnt_table(data, b"CFF ")?,
            _ => data,
        };
        let b = data;
        let hdr = u8_at(b, 2)?;
        let (_, after_names) = index(b, hdr)?;
        let (tops, after_tops) = index(b, after_names)?;
        let (strings, after_strings) = index(b, after_tops)?;
        let (gsubrs, _) = index(b, after_strings).unwrap_or((Vec::new(), 0));
        let top_range = tops.first()?.clone();
        let top = dict(b.get(top_range.clone())?);
        let cs_off = first(&top, 17).and_then(offset)?;
        let (charstrings, _) = index(b, cs_off)?;
        let n = charstrings.len();
        let top_m = matrix(&top).unwrap_or([0.001, 0.0, 0.0, 0.001, 0.0, 0.0]);
        let cid_keyed = top.contains_key(&1230);
        let (fonts, privates, matrices, fd_select) = if cid_keyed {
            let mut fds = first(&top, 1236)
                .and_then(offset)
                .and_then(|o| index(b, o))
                .map(|(v, _)| v)
                .unwrap_or_default();
            // FDSelect reaches no further.
            fds.truncate(256);
            let mut privates = Vec::new();
            let mut matrices = Vec::new();
            for r in &fds {
                let fd = dict(b.get(r.clone()).unwrap_or_default());
                privates.push(private(b, &fd, &privates));
                // A FontDICT's matrix applies before the top one.
                let m = match matrix(&fd) {
                    Some(m) => concat(&m, &matrix(&top).unwrap_or(crate::content::IDENTITY)),
                    None => top_m,
                };
                matrices.push(m);
            }
            let sel = first(&top, 1237)
                .and_then(offset)
                .and_then(|o| fd_select(b, o, n))
                .unwrap_or_default();
            (fds, privates, matrices, sel)
        } else {
            let fonts = vec![top_range.clone()];
            (fonts, vec![private(b, &top, &[])], vec![top_m], Vec::new())
        };
        let matrices = matrices
            .into_iter()
            .map(|m| m.map(|v| v * 1000.0))
            .collect();
        let charset = charset(b, first(&top, 15).unwrap_or(0.0), n);
        let mut names = HashMap::new();
        let mut cids = HashMap::new();
        for (gid, sid) in charset.iter().enumerate() {
            let Ok(gid) = u16::try_from(gid) else { break };
            if cid_keyed {
                cids.entry(*sid).or_insert(gid);
            } else {
                let sid = usize::from(*sid);
                let name = match sid.checked_sub(391) {
                    None => crate::agl::cff_standard(sid).map(str::to_owned),
                    Some(i) => strings
                        .get(i)
                        .and_then(|r| b.get(r.clone()))
                        .map(|s| String::from_utf8_lossy(s).into_owned()),
                };
                if let Some(name) = name {
                    names.entry(name).or_insert(gid);
                }
            }
        }
        Some(Cff {
            data: data.to_vec(),
            top: top_range,
            fonts,
            charstrings,
            gsubrs,
            privates,
            matrices,
            fd_select,
            charset,
            cid_keyed,
            names,
            cids,
        })
    }

    pub(crate) fn num_glyphs(&self) -> usize {
        self.charstrings.len()
    }

    pub(crate) fn gid_for_name(&self, name: &str) -> Option<u16> {
        self.names.get(name).copied()
    }

    /// The glyph for a CID: through the charset for a CID-keyed font, else
    /// the CID is the glyph index.
    pub(crate) fn gid_for_cid(&self, cid: u32) -> Option<u16> {
        let cid = u16::try_from(cid).ok()?;
        if self.cid_keyed {
            self.cids.get(&cid).copied()
        } else {
            (usize::from(cid) < self.num_glyphs()).then_some(cid)
        }
    }

    /// GID → SID (name-keyed fonts).
    pub(crate) fn has_charset(&self) -> bool {
        !self.charset.is_empty()
    }

    /// The index of glyph `gid`'s Font DICT.
    fn fd(&self, gid: u16) -> usize {
        self.fd_select
            .get(usize::from(gid))
            .map_or(0, |v| usize::from(*v))
    }

    /// Glyph `gid` as a path in 1000-unit glyph space.
    pub(crate) fn outline(&self, gid: u16, cost: &mut u64) -> Option<Path> {
        self.outline_and_advance(gid, cost).map(|(p, _)| p)
    }

    /// Name-keyed glyphs: (name, glyph index).
    pub(crate) fn glyph_names(&self) -> impl Iterator<Item = (&str, u16)> {
        self.names.iter().map(|(n, g)| (n.as_str(), *g))
    }

    /// Glyph `gid` as a path and its advance width (the charstring's
    /// width, else `defaultWidthX`), both in 1000-unit glyph space. Adds
    /// what it took to `cost` (`Limits::max_work`), whether or not it
    /// failed.
    pub(crate) fn outline_and_advance(
        &self,
        gid: u16,
        cost: &mut u64,
    ) -> Option<(Path, Option<f64>)> {
        let fd = self.fd(gid);
        let m = self.matrices.get(fd).or(self.matrices.first())?;
        let mut path = Path::default();
        let mut run = Run::new(self, fd);
        let done = run.glyph(gid, 0);
        *cost = cost.saturating_add((run.ops as u64).saturating_mul(10));
        done?;
        run.close();
        let advance = self.privates.get(fd).map(|p| {
            let w = run
                .width_arg
                .map_or(p.default_width, |w| p.nominal_width + w);
            w * m[0]
        });
        for s in run.segs {
            match s {
                Seg::M(p) => path.move_to(transform(m, p.0, p.1)),
                Seg::L(p) => path.line_to(transform(m, p.0, p.1)),
                Seg::C(a, b, c) => path.curve_to(
                    transform(m, a.0, a.1),
                    transform(m, b.0, b.1),
                    transform(m, c.0, c.1),
                ),
                Seg::Z => path.close(),
            }
        }
        Some((path, advance))
    }
}

/// A table of an sfnt wrapper.
pub(crate) fn sfnt_table<'a>(data: &'a [u8], tag: &[u8; 4]) -> Option<&'a [u8]> {
    let n = u16_at(data, 4)?;
    for i in 0..n {
        let rec = 12usize.checked_add(i.checked_mul(16)?)?;
        if data.get(rec..rec.checked_add(4)?)? == tag {
            let off = u32_at(data, rec.checked_add(8)?)?;
            let len = u32_at(data, rec.checked_add(12)?)?;
            return data
                .get(off..off.checked_add(len)?)
                .or_else(|| data.get(off..));
        }
    }
    None
}

fn fd_select(b: &[u8], at: usize, n: usize) -> Option<Vec<u8>> {
    match u8_at(b, at)? {
        0 => Some(
            b.get(at.checked_add(1)?..at.checked_add(1)?.checked_add(n)?)?
                .to_vec(),
        ),
        3 => {
            let ranges = u16_at(b, at.checked_add(1)?)?;
            let mut out = vec![0u8; n];
            let mut p = at.checked_add(3)?;
            for _ in 0..ranges {
                let first = u16_at(b, p)?;
                let fd = *b.get(p.checked_add(2)?)?;
                let next = u16_at(b, p.checked_add(3)?)?;
                for g in first..next.min(n) {
                    if let Some(s) = out.get_mut(g) {
                        *s = fd;
                    }
                }
                p = p.checked_add(3)?;
            }
            Some(out)
        }
        _ => None,
    }
}

/// GID → SID or CID. Predefined charsets give SID = GID.
fn charset(b: &[u8], offset: f64, n: usize) -> Vec<u16> {
    let ident = || (0..n).map(|g| u16::try_from(g).unwrap_or(0)).collect();
    if offset < 3.0 {
        return ident();
    }
    let Some(at) = self::offset(offset) else {
        return ident();
    };
    let mut out = vec![0u16];
    let Some(format) = u8_at(b, at) else {
        return ident();
    };
    let mut p = at.saturating_add(1);
    while out.len() < n {
        match format {
            0 => match u16_at(b, p) {
                Some(s) => {
                    out.push(u16::try_from(s).unwrap_or(0));
                    p = p.saturating_add(2);
                }
                None => break,
            },
            1 | 2 => {
                let (Some(first), Some(left)) = (
                    u16_at(b, p),
                    if format == 1 {
                        u8_at(b, p.saturating_add(2))
                    } else {
                        u16_at(b, p.saturating_add(2))
                    },
                ) else {
                    break;
                };
                for k in 0..=left {
                    if out.len() >= n {
                        break;
                    }
                    out.push(u16::try_from(first.saturating_add(k)).unwrap_or(0));
                }
                p = p.saturating_add(if format == 1 { 3 } else { 4 });
            }
            _ => break,
        }
    }
    out
}

#[derive(Debug, Clone, Copy)]
enum Seg {
    M(P),
    L(P),
    C(P, P, P),
    Z,
}

/// One Type 2 charstring run.
struct Run<'a> {
    cff: &'a Cff,
    fd: usize,
    stack: Vec<f64>,
    x: f64,
    y: f64,
    open: bool,
    stems: usize,
    seen_width: bool,
    /// The leading width operand, when the charstring has one.
    width_arg: Option<f64>,
    segs: Vec<Seg>,
    /// The subroutines called: whether global, and the index.
    called: Vec<(bool, usize)>,
    /// Whether `endchar` put an accent on another glyph.
    accented: bool,
    ops: usize,
    transient: [f64; 32],
}

fn bias(n: usize) -> i64 {
    if n < 1240 {
        107
    } else if n < 33900 {
        1131
    } else {
        32768
    }
}

impl<'a> Run<'a> {
    fn new(cff: &'a Cff, fd: usize) -> Run<'a> {
        Run {
            cff,
            fd,
            stack: Vec::new(),
            x: 0.0,
            y: 0.0,
            open: false,
            stems: 0,
            seen_width: false,
            width_arg: None,
            segs: Vec::new(),
            called: Vec::new(),
            accented: false,
            ops: 0,
            transient: [0.0; 32],
        }
    }

    fn close(&mut self) {
        if self.open {
            self.segs.push(Seg::Z);
            self.open = false;
        }
    }

    fn move_by(&mut self, dx: f64, dy: f64) {
        self.close();
        self.x += dx;
        self.y += dy;
        self.segs.push(Seg::M((self.x, self.y)));
        self.open = true;
    }

    fn line_by(&mut self, dx: f64, dy: f64) {
        if !self.open {
            self.segs.push(Seg::M((self.x, self.y)));
            self.open = true;
        }
        self.x += dx;
        self.y += dy;
        self.segs.push(Seg::L((self.x, self.y)));
    }

    #[allow(clippy::too_many_arguments)]
    fn curve_by(&mut self, a: f64, b: f64, c: f64, d: f64, e: f64, f: f64) {
        if !self.open {
            self.segs.push(Seg::M((self.x, self.y)));
            self.open = true;
        }
        let p1 = (self.x + a, self.y + b);
        let p2 = (p1.0 + c, p1.1 + d);
        let p3 = (p2.0 + e, p2.1 + f);
        self.segs.push(Seg::C(p1, p2, p3));
        self.x = p3.0;
        self.y = p3.1;
    }

    /// Drop a leading width operand when `n_args` (the count without it)
    /// says one is there.
    fn width(&mut self, odd_means_width: bool, expected: usize) {
        if self.seen_width {
            return;
        }
        self.seen_width = true;
        let has = if odd_means_width {
            self.stack.len() % 2 == 1
        } else {
            self.stack.len() > expected
        };
        if has && !self.stack.is_empty() {
            self.width_arg = Some(self.stack.remove(0));
        }
    }

    fn arg(&self, i: usize) -> f64 {
        self.stack.get(i).copied().unwrap_or(0.0)
    }

    fn glyph(&mut self, gid: u16, depth: usize) -> Option<()> {
        let cff = self.cff;
        let r = cff.charstrings.get(usize::from(gid))?.clone();
        self.exec(cff.data.get(r)?, depth).map(|_| ())
    }

    /// Run a charstring; `Some(true)` when `endchar` ended it.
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
            match b0 {
                28 => {
                    let v = i16::from_be_bytes([
                        *code.get(i).unwrap_or(&0),
                        *code.get(i.saturating_add(1)).unwrap_or(&0),
                    ]);
                    self.push(f64::from(v))?;
                    i = i.saturating_add(2);
                }
                32..=246 => self.push(f64::from(b0) - 139.0)?,
                247..=250 => {
                    self.push((f64::from(b0) - 247.0) * 256.0 + next(i) + 108.0)?;
                    i = i.saturating_add(1);
                }
                251..=254 => {
                    self.push(-(f64::from(b0) - 251.0) * 256.0 - next(i) - 108.0)?;
                    i = i.saturating_add(1);
                }
                255 => {
                    let v = (0..4).fold(0u32, |a, k| {
                        (a << 8) | u32::from(*code.get(i.saturating_add(k)).unwrap_or(&0))
                    });
                    self.push(f64::from(v as i32) / 65536.0)?;
                    i = i.saturating_add(4);
                }
                1 | 3 | 18 | 23 => {
                    // hstem vstem hstemhm vstemhm
                    self.width(true, 0);
                    self.stems = self.stems.saturating_add(self.stack.len() / 2);
                    self.stack.clear();
                }
                19 | 20 => {
                    // hintmask cntrmask: pending operands are an implied vstem.
                    self.width(true, 0);
                    self.stems = self.stems.saturating_add(self.stack.len() / 2);
                    self.stack.clear();
                    i = i.saturating_add(self.stems.saturating_add(7) / 8);
                }
                21 => {
                    self.width(false, 2);
                    let (dx, dy) = (self.arg(0), self.arg(1));
                    self.move_by(dx, dy);
                    self.stack.clear();
                }
                22 => {
                    self.width(false, 1);
                    let dx = self.arg(0);
                    self.move_by(dx, 0.0);
                    self.stack.clear();
                }
                4 => {
                    self.width(false, 1);
                    let dy = self.arg(0);
                    self.move_by(0.0, dy);
                    self.stack.clear();
                }
                5 => {
                    let s = std::mem::take(&mut self.stack);
                    for p in s.chunks(2) {
                        if let [dx, dy] = p {
                            self.line_by(*dx, *dy);
                        }
                    }
                }
                6 | 7 => {
                    let s = std::mem::take(&mut self.stack);
                    let mut horizontal = b0 == 6;
                    for v in s {
                        if horizontal {
                            self.line_by(v, 0.0);
                        } else {
                            self.line_by(0.0, v);
                        }
                        horizontal = !horizontal;
                    }
                }
                8 => {
                    let s = std::mem::take(&mut self.stack);
                    for c in s.chunks(6) {
                        if let [a, b, c2, d, e, f] = c {
                            self.curve_by(*a, *b, *c2, *d, *e, *f);
                        }
                    }
                }
                24 => {
                    // rcurveline
                    let s = std::mem::take(&mut self.stack);
                    let curves = s.len().saturating_sub(2) / 6;
                    for c in s.chunks(6).take(curves) {
                        if let [a, b, c2, d, e, f] = c {
                            self.curve_by(*a, *b, *c2, *d, *e, *f);
                        }
                    }
                    if let [dx, dy] = s.get(curves.saturating_mul(6)..).unwrap_or(&[]) {
                        self.line_by(*dx, *dy);
                    }
                }
                25 => {
                    // rlinecurve
                    let s = std::mem::take(&mut self.stack);
                    let lines = s.len().saturating_sub(6) / 2;
                    for p in s.chunks(2).take(lines) {
                        if let [dx, dy] = p {
                            self.line_by(*dx, *dy);
                        }
                    }
                    if let [a, b, c2, d, e, f] = s.get(lines.saturating_mul(2)..).unwrap_or(&[]) {
                        self.curve_by(*a, *b, *c2, *d, *e, *f);
                    }
                }
                26 => {
                    // vvcurveto: dx1? {dya dxb dyb dyc}+
                    let mut s = std::mem::take(&mut self.stack);
                    let mut dx1 = 0.0;
                    if s.len() % 4 == 1 {
                        dx1 = s.remove(0);
                    }
                    for c in s.chunks(4) {
                        if let [a, b, c2, d] = c {
                            self.curve_by(dx1, *a, *b, *c2, 0.0, *d);
                            dx1 = 0.0;
                        }
                    }
                }
                27 => {
                    // hhcurveto: dy1? {dxa dxb dyb dxc}+
                    let mut s = std::mem::take(&mut self.stack);
                    let mut dy1 = 0.0;
                    if s.len() % 4 == 1 {
                        dy1 = s.remove(0);
                    }
                    for c in s.chunks(4) {
                        if let [a, b, c2, d] = c {
                            self.curve_by(*a, dy1, *b, *c2, *d, 0.0);
                            dy1 = 0.0;
                        }
                    }
                }
                30 | 31 => {
                    // vhcurveto / hvcurveto, alternating, an optional last
                    // operand closing the final curve's other direction.
                    let s = std::mem::take(&mut self.stack);
                    let mut horizontal = b0 == 31;
                    let mut k = 0usize;
                    while k.saturating_add(4) <= s.len() {
                        let v = |j: usize| s.get(k.saturating_add(j)).copied().unwrap_or(0.0);
                        let last = k.saturating_add(5) == s.len();
                        let extra = if last { v(4) } else { 0.0 };
                        if horizontal {
                            self.curve_by(v(0), 0.0, v(1), v(2), extra, v(3));
                        } else {
                            self.curve_by(0.0, v(0), v(1), v(2), v(3), extra);
                        }
                        horizontal = !horizontal;
                        k = k.saturating_add(4);
                    }
                }
                10 | 29 => {
                    let n = self.stack.pop()?;
                    let cff = self.cff;
                    let subrs = if b0 == 10 {
                        &cff.privates.get(self.fd)?.subrs
                    } else {
                        &cff.gsubrs
                    };
                    let idx = (n as i64).checked_add(bias(subrs.len()))?;
                    let idx = usize::try_from(idx).ok()?;
                    let r = subrs.get(idx)?.clone();
                    self.called.push((b0 == 29, idx));
                    // Borrowed: a large one may be called many times.
                    if self.exec(cff.data.get(r)?, depth.saturating_add(1))? {
                        return Some(true);
                    }
                }
                11 => return Some(false),
                14 => {
                    // endchar, maybe with seac-style accent arguments; a
                    // width makes the count 1 or 5.
                    if !self.seen_width {
                        self.seen_width = true;
                        if matches!(self.stack.len(), 1 | 5) {
                            self.width_arg = Some(self.stack.remove(0));
                        }
                    }
                    if self.stack.len() >= 4 && depth < MAX_CALL_DEPTH {
                        let n = self.stack.len();
                        let get = |k: usize| {
                            self.stack
                                .get(n.saturating_sub(4).saturating_add(k))
                                .copied()
                                .unwrap_or(0.0)
                        };
                        let (adx, ady, bchar, achar) = (get(0), get(1), get(2), get(3));
                        self.close();
                        self.seac(adx, ady, bchar, achar, depth)?;
                    }
                    self.close();
                    self.stack.clear();
                    return Some(true);
                }
                12 => {
                    let op = *code.get(i).unwrap_or(&0);
                    i = i.saturating_add(1);
                    self.escape(op)?;
                }
                _ => self.stack.clear(),
            }
        }
        Some(false)
    }

    fn push(&mut self, v: f64) -> Option<()> {
        if self.stack.len() >= MAX_STACK {
            return None;
        }
        self.stack.push(v);
        Some(())
    }

    fn seac(&mut self, adx: f64, ady: f64, bchar: f64, achar: f64, depth: usize) -> Option<()> {
        let name = |c: f64| -> Option<&'static str> {
            let g = *crate::std14::STANDARD.get(usize::try_from(c as i64).ok()?)?;
            (g != crate::std14::NONE)
                .then(|| crate::std14::glyph_names().get(usize::from(g)).copied())
                .flatten()
        };
        let base = self.cff.gid_for_name(name(bchar)?)?;
        let accent = self.cff.gid_for_name(name(achar)?)?;
        self.accented = true;
        let mut b = Run::new(self.cff, self.fd);
        // The parts' operators count against this glyph's MAX_OPS.
        b.ops = self.ops;
        b.glyph(base, depth.saturating_add(1))?;
        b.close();
        let mut a = Run::new(self.cff, self.fd);
        a.ops = b.ops;
        a.x = adx;
        a.y = ady;
        a.glyph(accent, depth.saturating_add(1))?;
        a.close();
        self.ops = a.ops;
        self.segs.extend(b.segs);
        // The accent was drawn from (adx, ady): its moves are relative to
        // that start already.
        self.segs.extend(a.segs);
        Some(())
    }

    fn escape(&mut self, op: u8) -> Option<()> {
        let pop = |s: &mut Vec<f64>| s.pop().unwrap_or(0.0);
        match op {
            35 => {
                // flex: two curves, then fd
                let s = std::mem::take(&mut self.stack);
                let v = |k: usize| s.get(k).copied().unwrap_or(0.0);
                self.curve_by(v(0), v(1), v(2), v(3), v(4), v(5));
                self.curve_by(v(6), v(7), v(8), v(9), v(10), v(11));
            }
            34 => {
                // hflex: dx1 dx2 dy2 dx3 dx4 dx5 dx6
                let s = std::mem::take(&mut self.stack);
                let v = |k: usize| s.get(k).copied().unwrap_or(0.0);
                self.curve_by(v(0), 0.0, v(1), v(2), v(3), 0.0);
                self.curve_by(v(4), 0.0, v(5), -v(2), v(6), 0.0);
            }
            36 => {
                // hflex1: dx1 dy1 dx2 dy2 dx3 dx4 dx5 dy5 dx6
                let s = std::mem::take(&mut self.stack);
                let v = |k: usize| s.get(k).copied().unwrap_or(0.0);
                self.curve_by(v(0), v(1), v(2), v(3), v(4), 0.0);
                self.curve_by(v(5), 0.0, v(6), v(7), v(8), -(v(1) + v(3) + v(7)));
            }
            37 => {
                // flex1: five points, the last coordinate implied.
                let s = std::mem::take(&mut self.stack);
                let v = |k: usize| s.get(k).copied().unwrap_or(0.0);
                let dx: f64 = [0, 2, 4, 6, 8].iter().map(|&k| v(k)).sum();
                let dy: f64 = [1, 3, 5, 7, 9].iter().map(|&k| v(k)).sum();
                self.curve_by(v(0), v(1), v(2), v(3), v(4), v(5));
                if dx.abs() > dy.abs() {
                    self.curve_by(v(6), v(7), v(8), v(9), v(10), -dy);
                } else {
                    self.curve_by(v(6), v(7), v(8), v(9), -dx, v(10));
                }
            }
            3 => {
                let (b, a) = (pop(&mut self.stack), pop(&mut self.stack));
                self.push(f64::from(u8::from(a != 0.0 && b != 0.0)))?;
            }
            4 => {
                let (b, a) = (pop(&mut self.stack), pop(&mut self.stack));
                self.push(f64::from(u8::from(a != 0.0 || b != 0.0)))?;
            }
            5 => {
                let a = pop(&mut self.stack);
                self.push(f64::from(u8::from(a == 0.0)))?;
            }
            9 => {
                let a = pop(&mut self.stack);
                self.push(a.abs())?;
            }
            10 => {
                let (b, a) = (pop(&mut self.stack), pop(&mut self.stack));
                self.push(a + b)?;
            }
            11 => {
                let (b, a) = (pop(&mut self.stack), pop(&mut self.stack));
                self.push(a - b)?;
            }
            12 => {
                let (b, a) = (pop(&mut self.stack), pop(&mut self.stack));
                self.push(if b == 0.0 { 0.0 } else { a / b })?;
            }
            14 => {
                let a = pop(&mut self.stack);
                self.push(-a)?;
            }
            15 => {
                let (b, a) = (pop(&mut self.stack), pop(&mut self.stack));
                self.push(f64::from(u8::from(a == b)))?;
            }
            18 => {
                self.stack.pop();
            }
            20 => {
                let (i, v) = (pop(&mut self.stack), pop(&mut self.stack));
                if let Some(slot) = usize::try_from(i as i64)
                    .ok()
                    .and_then(|i| self.transient.get_mut(i))
                {
                    *slot = v;
                }
            }
            21 => {
                let i = pop(&mut self.stack);
                let v = usize::try_from(i as i64)
                    .ok()
                    .and_then(|i| self.transient.get(i))
                    .copied()
                    .unwrap_or(0.0);
                self.push(v)?;
            }
            22 => {
                let (v2, v1, s2, s1) = (
                    pop(&mut self.stack),
                    pop(&mut self.stack),
                    pop(&mut self.stack),
                    pop(&mut self.stack),
                );
                self.push(if v1 > v2 { s2 } else { s1 })?;
            }
            23 => self.push(0.5)?,
            24 => {
                let (b, a) = (pop(&mut self.stack), pop(&mut self.stack));
                self.push(a * b)?;
            }
            26 => {
                let a = pop(&mut self.stack);
                self.push(a.max(0.0).sqrt())?;
            }
            27 => {
                let a = self.stack.last().copied().unwrap_or(0.0);
                self.push(a)?;
            }
            28 => {
                let n = self.stack.len();
                if n >= 2 {
                    self.stack.swap(n.saturating_sub(1), n.saturating_sub(2));
                }
            }
            29 => {
                let i = pop(&mut self.stack);
                let n = self.stack.len();
                let k = if i < 0.0 { 0 } else { i as usize };
                let v = n
                    .checked_sub(k.saturating_add(1))
                    .and_then(|j| self.stack.get(j))
                    .copied()
                    .unwrap_or(0.0);
                self.push(v)?;
            }
            30 => {
                let (j, n) = (pop(&mut self.stack), pop(&mut self.stack));
                let n = if n > 0.0 {
                    (n as usize).min(self.stack.len())
                } else {
                    0
                };
                if n > 0 {
                    let start = self.stack.len().saturating_sub(n);
                    let j = (j as i64).rem_euclid(n as i64) as usize;
                    if let Some(s) = self.stack.get_mut(start..) {
                        s.rotate_right(j);
                    }
                }
            }
            _ => self.stack.clear(),
        }
        Some(())
    }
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
    fn dict_numbers() {
        // 100 (int), -1.5e-3 (real), op 1207
        let d = dict(&[0xef, 30, 0xe1, 0xa5, 0xc3, 0xff, 12, 7]);
        assert_eq!(d[&1207][0], 100.0);
        assert!((d[&1207][1] + 1.5e-3).abs() < 1e-12, "{:?}", d[&1207]);
    }

    #[test]
    fn charstring_box() {
        // A minimal CFF by hand: one glyph drawing a 100×200 box.
        let cs: Vec<u8> = vec![
            139 + 50,
            139,
            21, // 50 0 rmoveto
            139 + 100,
            6, // 100 hlineto
            247,
            92,
            7,  // 200 vlineto (247: 108 + 92 = 200)
            39, // -100
            6,  // -100 hlineto
            14,
        ];
        let cff = Cff {
            data: cs.clone(),
            top: 0..0,
            fonts: Vec::new(),
            charstrings: std::iter::once(0..cs.len()).collect(),
            gsubrs: Vec::new(),
            privates: vec![Private::default()],
            matrices: vec![[1.0, 0.0, 0.0, 1.0, 0.0, 0.0]],
            fd_select: Vec::new(),
            charset: vec![0],
            cid_keyed: false,
            names: HashMap::new(),
            cids: HashMap::new(),
        };
        let p = cff.outline(0, &mut 0).unwrap();
        let polys = p.flatten(0.1);
        assert_eq!(polys.len(), 1);
        assert_eq!(
            polys[0].points,
            vec![(50.0, 0.0), (150.0, 0.0), (150.0, 200.0), (50.0, 200.0)]
        );
        assert!(polys[0].closed);
    }

    #[test]
    fn accent_parts_share_the_budget() {
        // `lines` rlinetos, then endchar with base "A" (65) and `achar`.
        let seac = |lines: usize, achar: &[u8]| {
            let mut c = [140, 139, 5].repeat(lines);
            c.extend_from_slice(&[139, 139, 204]);
            c.extend_from_slice(achar);
            c.push(14);
            c
        };
        let line = vec![140, 139, 5, 14];
        let draw = |a: Vec<u8>, gid: u16| {
            // Accent 194 is "acute".
            let glyphs = [a, line.clone(), seac(0, &[247, 86])];
            let mut data = Vec::new();
            let mut charstrings = Vec::new();
            for g in glyphs {
                charstrings.push(data.len()..data.len() + g.len());
                data.extend(g);
            }
            let cff = Cff {
                data,
                top: 0..0,
                fonts: Vec::new(),
                charstrings,
                gsubrs: Vec::new(),
                privates: vec![Private::default()],
                matrices: vec![[1.0, 0.0, 0.0, 1.0, 0.0, 0.0]],
                fd_select: Vec::new(),
                charset: vec![0; 3],
                cid_keyed: false,
                names: HashMap::from([("A".to_owned(), 0), ("acute".to_owned(), 1)]),
                cids: HashMap::new(),
            };
            cff.outline(gid, &mut 0)
        };
        assert_eq!(draw(line.clone(), 2).unwrap().flatten(0.1).len(), 2);
        // Its own base and accent: cheap, it draws; long, it doesn't.
        assert!(draw(seac(1, &[204]), 0).is_some());
        assert!(draw(seac(1000, &[204]), 0).is_none());
    }
}
