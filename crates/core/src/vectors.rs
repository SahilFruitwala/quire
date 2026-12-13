//! Vector precision trimming for save (#108, D133): numbers in page content
//! streams written with more decimals than anyone can see are rounded to
//! the fewest decimals that keep what they position within a tolerance on
//! the page.
//!
//! The tolerance is in points on the page (default user space times
//! `/UserUnit`), measured through the CTM and, for text, the text matrix,
//! with each matrix's largest stretch, so it holds in every direction.
//! Only operands whose error can't build up are trimmed directly:
//!
//! - path construction (`m`, `l`, `c`, `v`, `y`, `re`), each number moving
//!   what it positions by at most half the tolerance;
//! - the line width (`w`), never rounded to 0 (a different meaning: the
//!   thinnest line a device can draw);
//! - the translation of `Tm` (its scale and rotation stay exact).
//!
//! Relative moves (`Td`, `TD` and the numbers in `TJ`) carry the rounding
//! error so far into the next number they round, so a line or a column of
//! lines never drifts by more than one rounding. `TD`'s y operand stays
//! exact, because it also sets the leading every later `T*` moves by.
//! Everything else is left as written: `cm` (chains of them would add up
//! their errors), dash arrays (an error repeats every dash), `Tc`, `Tw`,
//! `TL`, `Tz` and `Tf` (applied per glyph or per line), colours, and
//! anything in an inline image.
//!
//! Only page content streams are trimmed. A stream is skipped when another
//! page or another position on the same page uses it, and a page is
//! skipped when one of its streams can't be decoded or ends inside an
//! operation (its operands then belong to the next stream). Form XObjects,
//! annotation appearances, patterns and Type 3 glyphs are left alone,
//! because they can be drawn at scales a page walk doesn't see.

use std::collections::HashMap;

use crate::content::{self, Matrix, Op, StateTracker, number};
use crate::document::Document;
use crate::object::{Dict, ObjId, Object};
use crate::pagetree::{Page, PageInfo};

/// The default tolerance, in points on the page: 1/100 pt, about 0.004 mm,
/// a tenth of a pixel at 600 dpi.
pub const DEFAULT_TOLERANCE: f64 = 0.01;

/// Never write more decimals than this; a number that needs more to stay
/// within the tolerance (a page drawn at a huge scale) is kept as written.
const MAX_DECIMALS: i32 = 9;

/// Numbers this large are kept: PDF reals have no exponent form and the
/// writer marks whole numbers this size as reals.
const MAX_MAGNITUDE: f64 = 1e15;

/// New decoded content for each page content stream that trimming
/// shortens, by object. Streams that don't get shorter are left out.
/// Pages in `skip` are left out (clean has rewritten them, trimming its
/// output through [`trim_ops`]).
#[inline(never)] // D195: out of line, cold on a first call
pub(crate) fn plan(
    doc: &Document,
    tolerance: f64,
    skip: &std::collections::HashSet<ObjId>,
) -> HashMap<ObjId, Vec<u8>> {
    let mut out = HashMap::new();
    let Ok(pages) = doc.pages() else {
        return out;
    };
    let lists: Vec<Option<Vec<ObjId>>> = pages.iter().map(|p| content_ids(doc, p)).collect();
    let mut uses: HashMap<ObjId, usize> = HashMap::new();
    for id in lists.iter().flatten().flatten() {
        let n = uses.entry(*id).or_insert(0);
        *n = n.saturating_add(1);
    }
    for (page, ids) in pages.iter().zip(&lists) {
        let Some(ids) = ids else {
            continue;
        };
        if skip.contains(&page.id) {
            continue;
        }
        trim_page(doc, page, ids, &uses, tolerance, &mut out);
    }
    out
}

/// The objects of a page's content streams, in order. `None` when the
/// contents aren't all indirect streams (a direct stream can't be replaced
/// on its own).
fn content_ids(doc: &Document, page: &Page) -> Option<Vec<ObjId>> {
    let one = |o: &Object| match o {
        Object::Ref(id) if matches!(doc.get(*id), Ok(Object::Stream(_))) => Some(*id),
        _ => None,
    };
    match page.dict.get(b"Contents")? {
        Object::Array(a) => a.iter().map(one).collect(),
        Object::Ref(id) => match doc.get(*id).ok()? {
            Object::Stream(_) => Some(vec![*id]),
            Object::Array(a) => a.iter().map(one).collect(),
            _ => None,
        },
        _ => None,
    }
}

fn trim_page(
    doc: &Document,
    page: &Page,
    ids: &[ObjId],
    uses: &HashMap<ObjId, usize>,
    tolerance: f64,
    out: &mut HashMap<ObjId, Vec<u8>>,
) {
    let mut decoded = Vec::with_capacity(ids.len());
    for id in ids {
        let Ok(Object::Stream(s)) = doc.get(*id) else {
            return;
        };
        // External data: the stream body isn't the content.
        if s.dict.get(b"F").is_some_and(|f| !matches!(f, Object::Null)) {
            return;
        }
        let Ok(data) = doc.decoded(s) else {
            return;
        };
        decoded.push((*id, data));
    }
    // Parsing and rewriting cost about as much as the rest of a compress;
    // a page whose numbers all have two decimals or fewer has nothing to
    // trim at ordinary scales and is skipped.
    if !decoded.iter().any(|(_, d)| has_long_decimals(d)) {
        return;
    }
    let mut streams = Vec::with_capacity(decoded.len());
    for (id, data) in decoded {
        let ops = content::parse(&data);
        if ops.last().is_some_and(|op| op.operator().is_empty()) {
            return;
        }
        streams.push((id, data.len(), ops));
    }
    let Some(mut t) = trimmer(doc, page, tolerance) else {
        return;
    };
    for (id, len, ops) in &mut streams {
        let mine = uses.get(id).copied().unwrap_or(0) == 1;
        if !t.run(ops, mine) {
            continue;
        }
        let bytes = content::write(ops);
        if bytes.len() < *len {
            out.insert(*id, bytes);
        }
    }
}

/// Trim one page's whole content, given as operations (#141: clean's
/// combined stream). Returns whether anything changed.
pub(crate) fn trim_ops(doc: &Document, page: &Page, ops: &mut [Op], tolerance: f64) -> bool {
    match trimmer(doc, page, tolerance) {
        Some(mut t) => t.run(ops, true),
        None => false,
    }
}

fn trimmer<'a>(doc: &'a Document, page: &'a Page, tolerance: f64) -> Option<Trimmer<'a>> {
    let unit = PageInfo::of(doc, page).user_unit;
    if !(unit.is_finite() && unit > 0.0) {
        return None;
    }
    let gstates = doc
        .resolve(page.dict.get(b"Resources").unwrap_or(&Object::Null))
        .ok()
        .and_then(|r| match r {
            Object::Dict(d) => d.get(b"ExtGState"),
            _ => None,
        })
        .and_then(|g| match doc.resolve(g).ok()? {
            Object::Dict(d) => Some(d),
            _ => None,
        });
    Some(Trimmer::new(doc, gstates, tolerance / unit))
}

/// A point in user space as written in the input and as it will be
/// written.
type Pair = [(f64, f64); 2];

/// Largest change in a stroked segment's direction, as its sine (1°).
/// Caps, joins and miters follow segment directions, and a segment much
/// shorter than the rounding can turn a long way.
const MAX_TURN: f64 = 0.017_452;

/// Follows the true state through a page and rounds what can be rounded.
struct Trimmer<'a> {
    doc: &'a Document,
    gstates: Option<&'a Dict>,
    /// Allowed error per number, in default user space units.
    half: f64,
    t: StateTracker,
    /// True minus written translation of the text line matrix, in user
    /// space, from rounding `Tm`, `Td` and `TD`.
    line_carry: (f64, f64),
    /// True minus written `TJ` adjustments on the current line, in text
    /// space units along the line.
    tj_carry: f64,
    /// Rounded path construction since the last painting operator, as
    /// (index in the stream, new operation): written only if the painting
    /// operator allows it.
    pending: Vec<(usize, Op)>,
    /// Some segment of the pending path changed direction by more than
    /// [`MAX_TURN`], or became or stopped being zero length.
    turned: bool,
    /// The pending path's geometry isn't fully known (an operation with
    /// operands that aren't numbers, or a path begun in an earlier stream).
    unknown: bool,
    in_path: bool,
    current: Pair,
    subpath: Pair,
}

impl<'a> Trimmer<'a> {
    fn new(doc: &'a Document, gstates: Option<&'a Dict>, tolerance: f64) -> Self {
        Trimmer {
            doc,
            gstates,
            half: tolerance / 2.0,
            t: StateTracker::new(),
            line_carry: (0.0, 0.0),
            tj_carry: 0.0,
            pending: Vec::new(),
            turned: false,
            unknown: false,
            in_path: false,
            current: [(0.0, 0.0); 2],
            subpath: [(0.0, 0.0); 2],
        }
    }

    /// Trim one stream in place (nothing written when `write` is false);
    /// returns whether anything changed.
    fn run(&mut self, ops: &mut [Op], write: bool) -> bool {
        let mut edits = Vec::new();
        for (i, op) in ops.iter().enumerate() {
            self.step(i, op, write, &mut edits);
        }
        self.end_stream();
        let changed = !edits.is_empty();
        for (i, op) in edits {
            if let Some(slot) = ops.get_mut(i) {
                *slot = op;
            }
        }
        changed
    }

    /// Look at operation `i` of a stream, adding what to write instead to
    /// `edits`; nothing when `write` is false (a stream kept as it is),
    /// where the carries follow the exact numbers. The tracker then
    /// follows `op` as written in the input, so the state stays the true
    /// one.
    fn step(&mut self, i: usize, op: &Op, write: bool, edits: &mut Vec<(usize, Op)>) {
        let operator = op.operator();
        match operator {
            b"m" | b"l" | b"c" | b"v" | b"y" | b"re" => self.path(i, op, write),
            b"h" => self.close(),
            b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"n" => {
                if matches!(operator, b"s" | b"b" | b"b*") {
                    self.close();
                }
                let strokes = matches!(operator, b"S" | b"s" | b"B" | b"B*" | b"b" | b"b*");
                let dashed = self
                    .t
                    .state()
                    .dash
                    .as_ref()
                    .is_some_and(|(a, _)| !a.is_empty());
                let safe = !strokes || !(self.turned || self.unknown || dashed);
                if safe {
                    edits.append(&mut self.pending);
                }
                self.pending.clear();
                (self.turned, self.unknown, self.in_path) = (false, false, false);
            }
            _ if write => {
                if let Some(new) = self.trim(op) {
                    edits.push((i, new));
                }
            }
            b"Tm" => {
                self.line_carry = (0.0, 0.0);
                self.tj_carry = 0.0;
            }
            b"Td" | b"TD" => self.tj_carry = 0.0,
            _ => {}
        }
        self.t.apply(op);
        match operator {
            b"BT" | b"T*" | b"'" | b"\"" => {
                if operator == b"BT" {
                    self.line_carry = (0.0, 0.0);
                }
                self.tj_carry = 0.0;
            }
            b"gs" => {
                if let Some(Object::Name(n)) = op.operands().first()
                    && let Some(g) = self.gstates.and_then(|g| g.get(n.as_bytes()))
                    && let Ok(Object::Dict(d)) = self.doc.resolve(g)
                {
                    self.t.apply_ext_gstate(d);
                }
            }
            _ => {}
        }
    }

    /// A stream ended: a path still open continues in the next stream,
    /// where it can't be checked whole, and nothing of it is written.
    fn end_stream(&mut self) {
        self.pending.clear();
        if self.in_path {
            self.unknown = true;
        }
    }

    /// Path construction: round the operands and follow the segments,
    /// true and rounded, to see whether a stroke would change shape.
    fn path(&mut self, i: usize, op: &Op, write: bool) {
        self.in_path = true;
        let operator = op.operator();
        let operands = op.operands();
        let count = match operator {
            b"m" | b"l" => 2,
            b"c" => 6,
            _ => 4,
        };
        let vals: Option<Vec<f64>> = if operands.len() == count {
            operands.iter().map(number).collect()
        } else {
            None
        };
        let Some(vals) = vals else {
            self.unknown = true;
            return;
        };
        let h = self.half / stretch(&self.t.state().ctm);
        let new: Vec<f64> = if write {
            vals.iter().map(|&v| shortest(v, h).unwrap_or(v)).collect()
        } else {
            vals.clone()
        };
        let pt = |k: usize| -> Pair {
            let get = |v: &[f64], j: usize| v.get(j).copied().unwrap_or(0.0);
            [
                (get(&vals, k), get(&vals, k.saturating_add(1))),
                (get(&new, k), get(&new, k.saturating_add(1))),
            ]
        };
        match operator {
            b"m" => {
                self.current = pt(0);
                self.subpath = self.current;
            }
            b"l" => self.line_to(pt(0)),
            b"c" => {
                self.line_to(pt(0));
                self.line_to(pt(2));
                self.line_to(pt(4));
            }
            // `v` and `y` repeat the current point or the end point as a
            // control point; their segments are the same legs.
            b"v" | b"y" => {
                self.line_to(pt(0));
                self.line_to(pt(2));
            }
            _ => {
                let [(x, y), (nx, ny)] = pt(0);
                let [(w, hh), (nw, nh)] = pt(2);
                let corner = |dx: bool, dy: bool| -> Pair {
                    let o = |c: bool, v: f64| if c { v } else { 0.0 };
                    [
                        (x + o(dx, w), y + o(dy, hh)),
                        (nx + o(dx, nw), ny + o(dy, nh)),
                    ]
                };
                self.current = corner(false, false);
                self.subpath = self.current;
                self.line_to(corner(true, false));
                self.line_to(corner(true, true));
                self.line_to(corner(false, true));
                self.close();
            }
        }
        if new != vals {
            let mut objs = operands.to_vec();
            for ((o, v), r) in objs.iter_mut().zip(&vals).zip(&new) {
                replace(o, *v, *r);
            }
            self.pending.push((i, Op::new(operator, objs)));
        }
    }

    fn close(&mut self) {
        let start = self.subpath;
        self.line_to(start);
    }

    /// A segment from the current point to `to`, true and rounded,
    /// compared in device space.
    fn line_to(&mut self, to: Pair) {
        let [a, b, c, d, ..] = self.t.state().ctm;
        let dev = |(fx, fy): (f64, f64), (tx, ty): (f64, f64)| {
            let (dx, dy) = (tx - fx, ty - fy);
            (dx * a + dy * c, dx * b + dy * d)
        };
        let (ox, oy) = dev(self.current[0], to[0]);
        let (nx, ny) = dev(self.current[1], to[1]);
        let zero_o = ox == 0.0 && oy == 0.0;
        let zero_n = nx == 0.0 && ny == 0.0;
        if zero_o != zero_n {
            self.turned = true;
        } else if !zero_o {
            let lo = ox.hypot(oy);
            let ln = nx.hypot(ny);
            let cross = ox * ny - oy * nx;
            let dot = ox * nx + oy * ny;
            if dot <= 0.0 || cross.abs() > MAX_TURN * lo * ln {
                self.turned = true;
            }
        }
        self.current = to;
    }

    fn trim(&mut self, op: &Op) -> Option<Op> {
        let Op::Op { operator, operands } = op else {
            return None;
        };
        let ctm = self.t.state().ctm;
        match &**operator {
            b"w" => {}
            b"Tm" => return self.trim_tm(operands, &ctm),
            b"Td" | b"TD" => return self.trim_td(operator, operands, &ctm),
            b"TJ" => return self.trim_tj(operands, &ctm),
            _ => return None,
        }
        // `w`: a zero width is the thinnest line a device can draw, a
        // different meaning, so a width is never rounded to 0.
        let [o] = operands.as_slice() else {
            return None;
        };
        let v = number(o)?;
        let r = shortest(v, self.half / stretch(&ctm))?;
        if r == 0.0 && v != 0.0 {
            return None;
        }
        let mut new = o.clone();
        replace(&mut new, v, r).then(|| Op::new(operator, vec![new]))
    }

    /// `a b c d e f Tm`: the translation is rounded, the rest kept.
    fn trim_tm(&mut self, operands: &[Object], ctm: &Matrix) -> Option<Op> {
        self.tj_carry = 0.0;
        self.line_carry = (0.0, 0.0);
        let [.., e, f] = operands else {
            return None;
        };
        if operands.len() != 6 || operands.iter().any(|o| number(o).is_none()) {
            return None;
        }
        let (ve, vf) = (number(e)?, number(f)?);
        let h = self.half / stretch(ctm);
        let re = shortest(ve, h).unwrap_or(ve);
        let rf = shortest(vf, h).unwrap_or(vf);
        self.line_carry = (ve - re, vf - rf);
        let mut new = operands.to_vec();
        let mut changed = false;
        if let [.., oe, of] = new.as_mut_slice() {
            changed |= replace(oe, ve, re);
            changed |= replace(of, vf, rf);
        }
        changed.then(|| Op::new(b"Tm", new))
    }

    /// `tx ty Td` and `tx ty TD`: rounded with the line carry folded in, so
    /// the written line position stays within one rounding of the true
    /// one. `TD`'s ty also sets the leading and stays exact.
    fn trim_td(&mut self, operator: &[u8], operands: &[Object], ctm: &Matrix) -> Option<Op> {
        self.tj_carry = 0.0;
        let [ox, oy] = operands else {
            return None;
        };
        let (tx, ty) = (number(ox)?, number(oy)?);
        let l = self.t.state().text.line_matrix;
        let [a, b, c, d, ..] = l;
        let det = a * d - b * c;
        let lc = content::concat(&[a, b, c, d, 0.0, 0.0], ctm);
        let s = stretch(&lc);
        if !(det.is_finite() && det.abs() > 1e-12) || s == 0.0 {
            return None;
        }
        // The carry in line space: (cx, cy) · L⁻¹.
        let (cx, cy) = self.line_carry;
        let kx = (cx * d - cy * c) / det;
        let ky = (cy * a - cx * b) / det;
        let h = self.half / s;
        let wx = shortest(tx + kx, h).unwrap_or(tx);
        let wy = if operator == b"TD" {
            ty
        } else {
            shortest(ty + ky, h).unwrap_or(ty)
        };
        // New carry: c + ((tx, ty) − (wx, wy)) · L.
        let (dx, dy) = (tx - wx, ty - wy);
        self.line_carry = (cx + dx * a + dy * c, cy + dx * b + dy * d);
        let mut new = operands.to_vec();
        let mut changed = false;
        if let [nx, ny] = new.as_mut_slice() {
            changed |= replace(nx, tx, wx);
            changed |= replace(ny, ty, wy);
        }
        changed.then(|| Op::new(operator, new))
    }

    /// `[…] TJ`: each adjustment moves the text by −n/1000 × Tfs × Th, so
    /// the numbers are rounded with the line's carry folded in.
    fn trim_tj(&mut self, operands: &[Object], ctm: &Matrix) -> Option<Op> {
        let [Object::Array(items)] = operands else {
            return None;
        };
        let text = &self.t.state().text;
        // Text space units moved per unit of adjustment. Vertical fonts
        // move by Tfs alone; the larger factor keeps the budget safe, and
        // the carry stays proportional either way.
        let k = text.size * text.horizontal_scale / 1000.0;
        let kb = (text.size * text.horizontal_scale.abs().max(1.0) / 1000.0).abs();
        let [a, b, c, d, ..] = text.matrix;
        let s = stretch(&content::concat(&[a, b, c, d, 0.0, 0.0], ctm)) * kb;
        if !(k.is_finite() && k != 0.0 && s.is_finite() && s > 0.0) {
            return None;
        }
        let h = self.half / s;
        let mut new = items.clone();
        let mut changed = false;
        for o in &mut new {
            let Some(n) = number(o) else {
                continue;
            };
            let target = n + self.tj_carry / k;
            let w = shortest(target, h).unwrap_or(n);
            self.tj_carry += (n - w) * k;
            changed |= replace(o, n, w);
        }
        changed.then(|| Op::new(b"TJ", vec![Object::Array(new)]))
    }
}

/// Whether `data` has a number with three or more decimals.
fn has_long_decimals(data: &[u8]) -> bool {
    let mut run: Option<u8> = None;
    for &b in data {
        run = match (run, b) {
            (_, b'.') => Some(0),
            (Some(n), b'0'..=b'9') => {
                if n >= 2 {
                    return true;
                }
                Some(n.saturating_add(1))
            }
            _ => None,
        };
    }
    false
}

/// The largest factor by which the linear part of `m` stretches a
/// vector (its largest singular value).
fn stretch(m: &Matrix) -> f64 {
    let [a, b, c, d, ..] = *m;
    let sum = a * a + b * b + c * c + d * d;
    let det = a * d - b * c;
    let disc = (sum * sum - 4.0 * det * det).max(0.0).sqrt();
    let s = ((sum + disc) / 2.0).sqrt();
    if s.is_finite() { s } else { f64::INFINITY }
}

/// `v` with the fewest decimals within `h` of it, or `None` when no
/// candidate up to [`MAX_DECIMALS`] fits (or `v` is out of range).
fn shortest(v: f64, h: f64) -> Option<f64> {
    if !(v.is_finite() && v.abs() < MAX_MAGNITUDE && h.is_finite() && h > 0.0) {
        return None;
    }
    let mut scale = 1.0f64;
    for _ in 0..=MAX_DECIMALS {
        let r = (v * scale).round() / scale;
        if (r - v).abs() <= h {
            return Some(r);
        }
        scale *= 10.0;
    }
    None
}

/// Write `r` in place of `v` in `o`; false when they're the same number,
/// so integers and short reals keep their form.
fn replace(o: &mut Object, v: f64, r: f64) -> bool {
    if r == v {
        return false;
    }
    *o = if r.fract() == 0.0 && r.abs() < MAX_MAGNITUDE {
        #[allow(clippy::cast_possible_truncation)]
        Object::Integer(r as i64)
    } else {
        Object::Real(r)
    };
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortest_picks_fewest_decimals() {
        assert_eq!(shortest(12.345678, 0.005), Some(12.35));
        assert_eq!(shortest(12.345678, 0.5), Some(12.0));
        assert_eq!(shortest(12.0, 0.000_001), Some(12.0));
        assert_eq!(shortest(0.123456789123, 1e-12), None);
        assert_eq!(shortest(f64::NAN, 0.1), None);
        assert_eq!(shortest(1e16, 0.1), None);
    }

    #[test]
    fn long_decimals_are_found() {
        assert!(has_long_decimals(b"1 2.345 m"));
        assert!(has_long_decimals(b"[(a) -.123] TJ"));
        assert!(!has_long_decimals(b"1.25 2.5 m 100 200 l (3.14) Tj"));
        assert!(!has_long_decimals(b""));
    }

    #[test]
    fn stretch_is_the_largest_singular_value() {
        assert!((stretch(&[2.0, 0.0, 0.0, 0.5, 9.0, 9.0]) - 2.0).abs() < 1e-12);
        // 90° rotation, scale 3.
        assert!((stretch(&[0.0, 3.0, -3.0, 0.0, 0.0, 0.0]) - 3.0).abs() < 1e-12);
        assert_eq!(stretch(&[0.0; 6]), 0.0);
    }
}
