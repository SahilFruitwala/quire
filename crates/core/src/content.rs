//! Content streams: parse into operations, track graphics and text state,
//! write operations back (ISO 32000-1 §7.8, §8, §9).
//!
//! The parser is lenient (D10, D14): junk is kept as an operator so a
//! round trip writes it back, operands left at the end of a stream become an
//! operation with an empty operator, and unbalanced `q`/`Q` are left as they
//! are. Inline images keep their dictionary and their data byte for byte.
//!
//! [`parse`] → edit the `Vec<Op>` → [`write`] is the rewriter used by
//! redaction, cleaning and vector trimming. [`StateTracker`] follows the
//! graphics and text state through a list of operations, and [`walk_page`]
//! runs it over a page, recursing into form XObjects.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::document::Document;
use crate::error::{Diagnostics, Error, LimitKind, Result};
use crate::font::{Font, GlyphBox};
use crate::lexer::{Lexer, Token, is_delimiter, is_regular, is_whitespace};
use crate::object::{Dict, Name, ObjId, Object, Stream, StreamData};
use crate::pagetree::Page;
use crate::work;
use crate::writer::write_object;

/// Nesting limit for arrays and dictionaries inside operands.
const MAX_OPERAND_DEPTH: usize = 64;
/// Form XObject nesting limit for [`walk_page`].
pub const MAX_FORM_DEPTH: usize = 12;
/// Graphics state stack limit. Deeper `q` are still written back, but
/// the tracker stops saving state for them.
const MAX_STATE_DEPTH: usize = 256;

/// One content-stream operation.
#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    /// Operands followed by an operator such as `cm` or `Tj`. The operator
    /// is empty for operands left over at the end of the stream.
    Op {
        operator: Operator,
        operands: Vec<Object>,
    },
    /// `BI <dict> ID <data> EI`.
    InlineImage(InlineImage),
}

/// An operator's bytes: kept inline when short (every real operator is
/// one to three bytes), so an operation costs one allocation, not two
/// (D202).
#[derive(Clone)]
pub struct Operator(OperatorBytes);

#[derive(Clone)]
enum OperatorBytes {
    Inline(u8, [u8; 7]),
    Heap(Box<[u8]>),
}

impl From<&[u8]> for Operator {
    fn from(b: &[u8]) -> Operator {
        let mut inline = [0u8; 7];
        match (inline.get_mut(..b.len()), u8::try_from(b.len())) {
            (Some(dst), Ok(n)) => {
                dst.copy_from_slice(b);
                Operator(OperatorBytes::Inline(n, inline))
            }
            _ => Operator(OperatorBytes::Heap(b.into())),
        }
    }
}

impl std::ops::Deref for Operator {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match &self.0 {
            OperatorBytes::Inline(n, b) => b.get(..usize::from(*n)).unwrap_or_default(),
            OperatorBytes::Heap(b) => b,
        }
    }
}

impl PartialEq for Operator {
    fn eq(&self, other: &Operator) -> bool {
        **self == **other
    }
}

impl std::fmt::Debug for Operator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", String::from_utf8_lossy(self))
    }
}

/// An inline image: its dictionary as written (abbreviated keys kept) and
/// its raw, still-encoded data.
#[derive(Debug, Clone, PartialEq)]
pub struct InlineImage {
    pub dict: Dict,
    pub data: Vec<u8>,
}

impl Op {
    /// Make an operation from an operator and its operands.
    pub fn new(operator: &[u8], operands: Vec<Object>) -> Op {
        Op::Op {
            operator: operator.into(),
            operands,
        }
    }

    /// The operator; `BI` for an inline image.
    pub fn operator(&self) -> &[u8] {
        match self {
            Op::Op { operator, .. } => operator,
            Op::InlineImage(_) => b"BI",
        }
    }

    /// The operands; empty for an inline image.
    pub fn operands(&self) -> &[Object] {
        match self {
            Op::Op { operands, .. } => operands,
            Op::InlineImage(_) => &[],
        }
    }

    /// Operand `i` as a number.
    pub fn num(&self, i: usize) -> Option<f64> {
        self.operands().get(i).and_then(number)
    }

    /// All operands as numbers, or `None` if any isn't one.
    fn nums<const N: usize>(&self) -> Option<[f64; N]> {
        let ops = self.operands();
        // Extra leading operands are tolerated: take the last N.
        let start = ops.len().checked_sub(N)?;
        let mut out = [0.0; N];
        for (slot, o) in out.iter_mut().zip(ops.get(start..)?) {
            *slot = number(o)?;
        }
        Some(out)
    }
}

/// A number operand as `f64`.
pub fn number(o: &Object) -> Option<f64> {
    match o {
        Object::Integer(i) => Some(*i as f64),
        Object::Real(r) if r.is_finite() => Some(*r),
        _ => None,
    }
}

// ---- parsing ---------------------------------------------------------------

/// Parse content-stream bytes into operations. Never fails; problems are
/// recorded in `diag` when given (lenient, never strict).
pub fn parse(data: &[u8]) -> Vec<Op> {
    let mut diag = Diagnostics::new(false, 0);
    parse_with(data, &mut diag)
}

/// [`parse`], keeping the lexer's warnings in `diag`.
pub fn parse_with(data: &[u8], diag: &mut Diagnostics) -> Vec<Op> {
    let mut stream = OpStream::new(data, diag);
    let mut ops = Vec::new();
    while let Some(op) = stream.next_owned() {
        ops.push(op);
    }
    ops
}

/// [`parse`] that gives up (`None`) once the list would take about more
/// than `max` bytes, so that a crafted stream can't ask for gigabytes.
pub(crate) fn parse_within(data: &[u8], max: usize) -> Option<Vec<Op>> {
    let mut diag = Diagnostics::new(false, 0);
    let mut stream = OpStream::new(data, &mut diag);
    stream.room = max;
    let mut ops = Vec::new();
    while let Some(op) = stream.next_owned() {
        stream.room = stream.room.saturating_sub(std::mem::size_of::<Op>());
        ops.push(op);
    }
    (stream.room > 0).then_some(ops)
}

/// The most a page's list of operations may take.
const MAX_LIST_BYTES: usize = 512 << 20;

/// [`parse`] for drawing: charged to the operation's work, and refused
/// (for the rest of the operation) when the list would be huge.
pub(crate) fn parse_charged(doc: &Document, data: &[u8]) -> Result<Vec<Op>> {
    doc.spend(work::parsing(data.len()))?;
    parse_within(data, MAX_LIST_BYTES).ok_or_else(|| {
        let _ = doc.spend(u64::MAX);
        Error::limit(LimitKind::Work, "content has too many operations to hold")
    })
}

/// [`write`] of [`parse`], without holding the list of operations.
pub(crate) fn rewrite(data: &[u8]) -> Vec<u8> {
    let mut diag = Diagnostics::new(false, 0);
    let mut stream = OpStream::new(data, &mut diag);
    let mut out = Vec::new();
    while let Some(op) = stream.next_ref() {
        write_op(&mut out, op);
    }
    out
}

/// What [`OpStream::step`] found: an operator, its operands in
/// `OpStream::operands`, or an inline image.
enum Step<'a> {
    Operator(&'a [u8]),
    Inline(InlineImage),
}

/// A content stream's operations one at a time, as [`parse`] makes them,
/// without the list of them: a walk that visits each once needs no more
/// than one, and its operands' room is reused (D208).
struct OpStream<'a, 'd> {
    lx: Lexer<'a>,
    diag: &'d mut Diagnostics,
    operands: Vec<Object>,
    /// The inline image after operands left over before its `BI`.
    queued: Option<InlineImage>,
    done: bool,
    /// Don't read the values of numbers: each operand that is one, outside
    /// arrays and dictionaries, is `Null`. For a caller that only asks
    /// which operators there are.
    skim: bool,
    /// The bytes the objects parsed may still take; 0 ends the stream.
    room: usize,
    /// The operation [`OpStream::next_ref`] lends.
    cur: Op,
}

impl<'a, 'd> OpStream<'a, 'd> {
    fn new(data: &'a [u8], diag: &'d mut Diagnostics) -> OpStream<'a, 'd> {
        OpStream {
            lx: Lexer::new(data),
            diag,
            operands: Vec::new(),
            queued: None,
            done: false,
            skim: false,
            room: usize::MAX,
            cur: Op::new(b"", Vec::new()),
        }
    }

    /// The next operator, or inline image, leaving an operator's operands
    /// in `self.operands`.
    fn step(&mut self) -> Option<Step<'a>> {
        if let Some(i) = self.queued.take() {
            return Some(Step::Inline(i));
        }
        while !self.done && self.room > 0 {
            let start = self.lx.pos();
            if self.skim && skip_number(&mut self.lx) {
                self.operands.push(Object::Null);
                continue;
            }
            // Only strict diagnostics fail; ours never are. Stop safely.
            let Ok(tok) = self.lx.next_token(self.diag) else {
                break;
            };
            match tok {
                Token::Eof => break,
                Token::Keyword(b"BI") => {
                    let image = parse_inline_image(&mut self.lx, self.diag, &mut self.room);
                    if self.operands.is_empty() {
                        return Some(Step::Inline(image));
                    }
                    self.queued = Some(image);
                    return Some(Step::Operator(b""));
                }
                Token::Keyword(k) => match keyword_value(k) {
                    Some(v) => {
                        self.room = self.room.saturating_sub(std::mem::size_of::<Object>());
                        self.operands.push(v);
                    }
                    None => return Some(Step::Operator(k)),
                },
                // Stray closers have no operand meaning: keep them as
                // operators so the bytes survive a round trip.
                Token::ArrayClose => return Some(Step::Operator(b"]")),
                Token::DictClose => return Some(Step::Operator(b">>")),
                other => match operand(&mut self.lx, other, self.diag, 0, &mut self.room) {
                    Some(v) => self.operands.push(v),
                    None => {
                        // Unterminated array or dict at end of data.
                        if self.lx.pos() == start {
                            break;
                        }
                    }
                },
            }
        }
        self.done = true;
        if self.operands.is_empty() {
            None
        } else {
            Some(Step::Operator(b""))
        }
    }

    /// The next operation, owning its operands (an exactly sized `Vec`).
    fn next_owned(&mut self) -> Option<Op> {
        Some(match self.step()? {
            Step::Operator(k) => Op::new(k, take_operands(&mut self.operands)),
            Step::Inline(i) => Op::InlineImage(i),
        })
    }

    /// The next operation, lent until the next call.
    fn next_ref(&mut self) -> Option<&Op> {
        match self.step()? {
            Step::Operator(k) => {
                if let Op::Op { operator, operands } = &mut self.cur {
                    *operator = k.into();
                    operands.clear();
                    operands.append(&mut self.operands);
                } else {
                    self.cur = Op::new(k, take_operands(&mut self.operands));
                }
            }
            Step::Inline(i) => self.cur = Op::InlineImage(i),
        }
        Some(&self.cur)
    }
}

/// A source of operations for [`Walk`]: a list, or a stream.
trait OpSource {
    fn next_op(&mut self) -> Option<&Op>;
}

impl OpSource for std::slice::Iter<'_, Op> {
    fn next_op(&mut self) -> Option<&Op> {
        self.next()
    }
}

impl OpSource for OpStream<'_, '_> {
    fn next_op(&mut self) -> Option<&Op> {
        self.next_ref()
    }
}

/// The operands so far as an exactly sized `Vec`, leaving `operands` empty
/// but with its room, so the next operation's operands don't grow one
/// reallocation at a time (D202). `mem::take` would leave no room.
#[allow(clippy::drain_collect)]
fn take_operands(operands: &mut Vec<Object>) -> Vec<Object> {
    operands.drain(..).collect()
}

/// Skip white space, and the next token if the lexer would read it as a
/// number, saying whether it did.
fn skip_number(lx: &mut Lexer<'_>) -> bool {
    lx.skip_whitespace();
    let rest = lx.data().get(lx.pos()..).unwrap_or_default();
    // A token that starts like this is the run of regular characters.
    let mut len = match rest.first() {
        Some(b'+' | b'-') => 1,
        Some(b'0'..=b'9' | b'.') => 0,
        _ => return false,
    };
    let (mut digits, mut dots) = (false, 0_usize);
    while let Some(&b) = rest.get(len) {
        match b {
            b'0'..=b'9' => digits = true,
            b'.' => dots = dots.saturating_add(1),
            b if is_regular(b) => return false,
            _ => break,
        }
        len = len.saturating_add(1);
    }
    if !digits || dots > 1 {
        return false;
    }
    lx.set_pos(lx.pos().saturating_add(len));
    true
}

fn keyword_value(k: &[u8]) -> Option<Object> {
    match k {
        b"true" => Some(Object::Bool(true)),
        b"false" => Some(Object::Bool(false)),
        b"null" => Some(Object::Null),
        _ => None,
    }
}

/// Build one operand from `tok`, reading nested arrays and dictionaries.
/// Each object takes its size from `room`; `None` once that is used up.
fn operand(
    lx: &mut Lexer<'_>,
    tok: Token<'_>,
    diag: &mut Diagnostics,
    depth: usize,
    room: &mut usize,
) -> Option<Object> {
    *room = room.saturating_sub(std::mem::size_of::<Object>());
    if *room == 0 {
        return None;
    }
    match tok {
        Token::Integer(i) => Some(Object::Integer(i)),
        Token::Real(r) => Some(Object::Real(r)),
        Token::Name(n) => Some(Object::Name(n)),
        Token::String(s) => Some(Object::String(s)),
        Token::ArrayOpen => {
            let mut items = Vec::new();
            while *room > 0 {
                match lx.next_token(diag).ok()? {
                    Token::ArrayClose => return Some(Object::Array(items)),
                    Token::Eof => return Some(Object::Array(items)),
                    Token::Keyword(k) => {
                        // An operator inside an array is junk; keep reading.
                        if let Some(v) = keyword_value(k) {
                            *room = room.saturating_sub(std::mem::size_of::<Object>());
                            items.push(v);
                        }
                    }
                    t if depth < MAX_OPERAND_DEPTH => {
                        if let Some(v) = operand(lx, t, diag, depth.saturating_add(1), room) {
                            items.push(v);
                        }
                    }
                    _ => {}
                }
            }
            None
        }
        Token::DictOpen => {
            let mut d = Dict::new();
            let mut key: Option<Name> = None;
            while *room > 0 {
                let t = lx.next_token(diag).ok()?;
                let value = match t {
                    Token::DictClose | Token::Eof => return Some(Object::Dict(d)),
                    Token::Name(n) if key.is_none() => {
                        key = Some(n);
                        continue;
                    }
                    Token::Keyword(k) => keyword_value(k),
                    t if depth < MAX_OPERAND_DEPTH => {
                        operand(lx, t, diag, depth.saturating_add(1), room)
                    }
                    _ => None,
                };
                if let (Some(k), Some(v)) = (key.take(), value) {
                    d.insert(k, v);
                }
            }
            None
        }
        _ => None,
    }
}

/// Read an inline image after its `BI`. The lexer ends after `EI`.
fn parse_inline_image(lx: &mut Lexer<'_>, diag: &mut Diagnostics, room: &mut usize) -> InlineImage {
    let mut dict = Dict::new();
    let mut key: Option<Name> = None;
    while let Ok(t) = lx.next_token(diag) {
        match t {
            Token::Eof => {
                return InlineImage {
                    dict,
                    data: Vec::new(),
                };
            }
            Token::Keyword(b"ID") => break,
            Token::Name(n) if key.is_none() => key = Some(n),
            Token::Keyword(k) => {
                if let (Some(name), Some(v)) = (key.take(), keyword_value(k)) {
                    dict.insert(name, v);
                }
            }
            t => {
                let v = operand(lx, t, diag, 0, room);
                if let (Some(name), Some(v)) = (key.take(), v) {
                    dict.insert(name, v);
                }
            }
        }
    }
    let data = lx.data();
    let mut start = lx.pos();
    // Exactly one whitespace byte separates ID from the data.
    if data.get(start).copied().is_some_and(is_whitespace) {
        start = start.saturating_add(1);
    }
    let (end, resume) = inline_data_end(data, start, &dict);
    lx.set_pos(resume);
    InlineImage {
        dict,
        data: data.get(start..end).unwrap_or_default().to_vec(),
    }
}

/// Where an inline image's data ends, and where parsing resumes (after
/// `EI`). Uses the data length when the dictionary gives or implies one,
/// else searches for `EI` between whitespace and a delimiter, followed by
/// text that looks like content.
fn inline_data_end(data: &[u8], start: usize, dict: &Dict) -> (usize, usize) {
    if let Some(len) = inline_length(dict)
        && let Some(end) = start.checked_add(len)
        && let Some(resume) = ei_after(data, end)
    {
        return (end, resume);
    }
    let mut i = start;
    while let Some(w) = data.get(i..i.saturating_add(3)) {
        if w.first().copied().is_some_and(is_whitespace) && w.get(1..3) == Some(b"EI") {
            let after = i.saturating_add(3);
            let ends = data
                .get(after)
                .is_none_or(|&b| is_whitespace(b) || is_delimiter(b));
            if ends && looks_like_content(data.get(after..).unwrap_or_default()) {
                return (i, after);
            }
        }
        i = i.saturating_add(1);
    }
    (data.len(), data.len())
}

/// `EI` after optional whitespace at `pos`; returns the position after it.
fn ei_after(data: &[u8], pos: usize) -> Option<usize> {
    let mut i = pos;
    while data.get(i).copied().is_some_and(is_whitespace) {
        i = i.saturating_add(1);
    }
    if data.get(i..i.saturating_add(2)) != Some(b"EI") {
        return None;
    }
    let after = i.saturating_add(2);
    data.get(after)
        .is_none_or(|&b| is_whitespace(b) || is_delimiter(b))
        .then_some(after)
}

/// The next few bytes are printable text or whitespace, as content after
/// a real `EI` is; binary image data rarely is.
fn looks_like_content(rest: &[u8]) -> bool {
    rest.iter()
        .take(32)
        .all(|&b| is_whitespace(b) || (0x20..0x7f).contains(&b))
}

/// Data length from `/L` (`/Length`), or from the size of an unfiltered
/// image.
fn inline_length(dict: &Dict) -> Option<usize> {
    let get = |short: &[u8], long: &[u8]| dict.get(short).or_else(|| dict.get(long));
    if let Some(Object::Integer(l)) = get(b"L", b"Length") {
        return usize::try_from(*l).ok();
    }
    let filtered = match get(b"F", b"Filter") {
        None => false,
        Some(Object::Array(a)) => !a.is_empty(),
        Some(_) => true,
    };
    if filtered {
        return None;
    }
    let int = |short: &[u8], long: &[u8]| match get(short, long) {
        Some(Object::Integer(i)) => usize::try_from(*i).ok(),
        _ => None,
    };
    let w = int(b"W", b"Width")?;
    let h = int(b"H", b"Height")?;
    let mask = matches!(get(b"IM", b"ImageMask"), Some(Object::Bool(true)));
    let (bpc, comps) = if mask {
        (1, 1)
    } else {
        let comps = match get(b"CS", b"ColorSpace") {
            Some(Object::Name(n)) => match n.as_bytes() {
                b"G" | b"DeviceGray" | b"CalGray" => 1,
                b"RGB" | b"DeviceRGB" | b"CalRGB" => 3,
                b"CMYK" | b"DeviceCMYK" => 4,
                // A named resource could be anything.
                _ => return None,
            },
            Some(Object::Array(a)) => match a.first().and_then(Object::as_name) {
                Some(b"I" | b"Indexed") => 1,
                _ => return None,
            },
            _ => return None,
        };
        (int(b"BPC", b"BitsPerComponent")?, comps)
    };
    let row_bits = w.checked_mul(bpc)?.checked_mul(comps)?;
    row_bits.div_ceil(8).checked_mul(h)
}

// ---- writing ---------------------------------------------------------------

/// Write operations back as content-stream bytes, one per line.
pub fn write(ops: &[Op]) -> Vec<u8> {
    let mut out = Vec::new();
    for op in ops {
        write_op(&mut out, op);
    }
    out
}

/// Append one operation and a newline.
pub fn write_op(out: &mut Vec<u8>, op: &Op) {
    match op {
        Op::Op { operator, operands } => {
            for (i, o) in operands.iter().enumerate() {
                if i > 0 {
                    out.push(b' ');
                }
                write_object(out, o);
            }
            if !operator.is_empty() {
                if !operands.is_empty() {
                    out.push(b' ');
                }
                out.extend_from_slice(operator);
            }
        }
        Op::InlineImage(img) => {
            out.extend_from_slice(b"BI");
            for (k, v) in img.dict.iter() {
                out.push(b' ');
                write_object(out, &Object::Name(k.clone()));
                out.push(b' ');
                write_object(out, v);
            }
            out.extend_from_slice(b" ID ");
            out.extend_from_slice(&img.data);
            out.extend_from_slice(b"\nEI");
        }
    }
    out.push(b'\n');
}

// ---- geometry --------------------------------------------------------------

/// An affine matrix `[a b c d e f]`.
pub type Matrix = [f64; 6];
/// The identity matrix.
pub const IDENTITY: Matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

/// `m` applied first, then `n` (PDF's `m × n`).
pub fn concat(m: &Matrix, n: &Matrix) -> Matrix {
    let [a, b, c, d, e, f] = *m;
    let [a2, b2, c2, d2, e2, f2] = *n;
    [
        a * a2 + b * c2,
        a * b2 + b * d2,
        c * a2 + d * c2,
        c * b2 + d * d2,
        e * a2 + f * c2 + e2,
        e * b2 + f * d2 + f2,
    ]
}

/// Apply `m` to the point `(x, y)`.
pub fn transform(m: &Matrix, x: f64, y: f64) -> (f64, f64) {
    let [a, b, c, d, e, f] = *m;
    (a * x + c * y + e, b * x + d * y + f)
}

/// A matrix from a 6-number array, identity otherwise.
pub fn matrix_of(o: Option<&Object>) -> Matrix {
    let Some(Object::Array(a)) = o else {
        return IDENTITY;
    };
    let v: Vec<f64> = a.iter().filter_map(number).collect();
    match v.as_slice() {
        [a, b, c, d, e, f] => [*a, *b, *c, *d, *e, *f],
        _ => IDENTITY,
    }
}

/// An axis-aligned rectangle, `x0 <= x1`, `y0 <= y1`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}

impl Rect {
    /// The rectangle spanning two corners in any order.
    pub fn new(x0: f64, y0: f64, x1: f64, y1: f64) -> Rect {
        Rect {
            x0: x0.min(x1),
            y0: y0.min(y1),
            x1: x0.max(x1),
            y1: y0.max(y1),
        }
    }

    /// The rectangle from a 4-number array (`/BBox`, `/Rect`).
    pub fn from_array(o: Option<&Object>) -> Option<Rect> {
        let Some(Object::Array(a)) = o else {
            return None;
        };
        let v: Vec<f64> = a.iter().filter_map(number).collect();
        match v.as_slice() {
            [a, b, c, d] => Some(Rect::new(*a, *b, *c, *d)),
            _ => None,
        }
    }

    fn point(x: f64, y: f64) -> Rect {
        Rect {
            x0: x,
            y0: y,
            x1: x,
            y1: y,
        }
    }

    /// Grow to include `(x, y)`.
    pub fn include(&mut self, x: f64, y: f64) {
        self.x0 = self.x0.min(x);
        self.y0 = self.y0.min(y);
        self.x1 = self.x1.max(x);
        self.y1 = self.y1.max(y);
    }

    /// The overlap of two rectangles, or `None` if they don't touch.
    pub fn intersect(&self, o: &Rect) -> Option<Rect> {
        let r = Rect {
            x0: self.x0.max(o.x0),
            y0: self.y0.max(o.y0),
            x1: self.x1.min(o.x1),
            y1: self.y1.min(o.y1),
        };
        (r.x0 <= r.x1 && r.y0 <= r.y1).then_some(r)
    }

    /// The bounding box of this rectangle mapped through `m`.
    pub fn transform(&self, m: &Matrix) -> Rect {
        let (x, y) = transform(m, self.x0, self.y0);
        let mut r = Rect::point(x, y);
        for (px, py) in [(self.x1, self.y0), (self.x0, self.y1), (self.x1, self.y1)] {
            let (x, y) = transform(m, px, py);
            r.include(x, y);
        }
        r
    }
}

// ---- state -----------------------------------------------------------------

/// Text state (§9.3) plus the text and line matrices.
#[derive(Debug, Clone, PartialEq)]
pub struct TextState {
    /// `/F1` from `Tf`.
    pub font: Option<Name>,
    /// The font object set by an ExtGState `/Font [font size]` entry; `Tf`
    /// clears it. Takes precedence over `font` when set.
    pub font_object: Option<Object>,
    pub size: f64,
    /// `Tc`.
    pub char_spacing: f64,
    /// `Tw`.
    pub word_spacing: f64,
    /// `Tz`, as a fraction (100 → 1.0).
    pub horizontal_scale: f64,
    /// `TL`.
    pub leading: f64,
    /// `Tr`.
    pub render_mode: i64,
    /// `Ts`.
    pub rise: f64,
    /// `Tm`, updated by positioning operators. [`StateTracker::apply`]
    /// does not advance it past shown text, since glyph widths need the
    /// font: [`crate::font::show`] and [`walk_page`] do.
    pub matrix: Matrix,
    /// The text line matrix.
    pub line_matrix: Matrix,
}

impl Default for TextState {
    fn default() -> Self {
        TextState {
            font: None,
            font_object: None,
            size: 0.0,
            char_spacing: 0.0,
            word_spacing: 0.0,
            horizontal_scale: 1.0,
            leading: 0.0,
            render_mode: 0,
            rise: 0.0,
            matrix: IDENTITY,
            line_matrix: IDENTITY,
        }
    }
}

/// A colour: its space name and components, plus a pattern name for
/// `scn /P1`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Colour {
    pub space: Option<Name>,
    pub components: Vec<f64>,
    pub pattern: Option<Name>,
}

/// The graphics state tracked through content (§8.4).
#[derive(Debug, Clone, PartialEq)]
pub struct GraphicsState {
    /// Maps the stream's user space to the space the walk started in
    /// (page default user space for [`walk_page`]).
    pub ctm: Matrix,
    pub line_width: f64,
    pub line_cap: i64,
    pub line_join: i64,
    pub miter_limit: f64,
    /// `[array phase]` from `d`, as written.
    pub dash: Option<(Vec<Object>, f64)>,
    pub stroke: Colour,
    pub fill: Colour,
    /// Bounding box of the clip in the walk's starting space; `None` is
    /// unclipped. Paths are bounded by their control points, so it is
    /// conservative (never smaller than the true clip).
    pub clip: Option<Rect>,
    /// Text render modes 4–7 add glyphs to the clip; their boxes need font
    /// metrics, so the clip is not narrowed for them.
    pub text: TextState,
    /// ExtGState resource names applied with `gs`, in order.
    pub ext_gstates: Vec<Name>,
}

impl Default for GraphicsState {
    fn default() -> Self {
        GraphicsState {
            ctm: IDENTITY,
            line_width: 1.0,
            line_cap: 0,
            line_join: 0,
            miter_limit: 10.0,
            dash: None,
            stroke: gray(),
            fill: gray(),
            clip: None,
            text: TextState::default(),
            ext_gstates: Vec::new(),
        }
    }
}

fn gray() -> Colour {
    Colour {
        space: Some(Name::from("DeviceGray")),
        components: vec![0.0],
        pattern: None,
    }
}

/// Follows the graphics and text state through operations.
#[derive(Debug, Clone, Default)]
pub struct StateTracker {
    state: GraphicsState,
    stack: Vec<GraphicsState>,
    /// `q` not saved because the stack was full; their `Q` are ignored.
    overflow: usize,
    /// Bounds of the current path in the starting space.
    path: Option<Rect>,
    /// Current point in user space.
    current: (f64, f64),
    /// Start of the current subpath in user space.
    subpath_start: (f64, f64),
    /// `W`/`W*` seen; applies at the next painting operator.
    pending_clip: bool,
    in_text: bool,
}

impl StateTracker {
    /// A tracker starting from the default state.
    pub fn new() -> Self {
        Self::default()
    }

    /// A tracker starting from `state` (e.g. inside a form XObject).
    pub fn with_state(state: GraphicsState) -> Self {
        StateTracker {
            state,
            ..Self::default()
        }
    }

    /// The current state.
    pub fn state(&self) -> &GraphicsState {
        &self.state
    }

    /// The current state, for callers that apply things the tracker can't
    /// see (e.g. an ExtGState's entries, see [`StateTracker::apply_ext_gstate`]).
    pub fn state_mut(&mut self) -> &mut GraphicsState {
        &mut self.state
    }

    /// `q` depth (saved states).
    pub fn depth(&self) -> usize {
        self.stack.len().saturating_add(self.overflow)
    }

    /// Bounds of the path under construction, in the starting space.
    pub fn path_bounds(&self) -> Option<Rect> {
        self.path
    }

    /// Inside `BT … ET`.
    pub fn in_text(&self) -> bool {
        self.in_text
    }

    /// Move the text matrix by `(tx, ty)` in text space, as showing a glyph
    /// does (§9.4.4): `Tm = [1 0 0 1 tx ty] × Tm`.
    pub fn advance_text(&mut self, tx: f64, ty: f64) {
        let t = &mut self.state.text;
        t.matrix = concat(&[1.0, 0.0, 0.0, 1.0, tx, ty], &t.matrix);
    }

    /// Apply the entries of an ExtGState dictionary that the tracker
    /// models (`LW`, `LC`, `LJ`, `ML`, `D`, `Font`).
    pub fn apply_ext_gstate(&mut self, gs: &Dict) {
        let s = &mut self.state;
        if let Some(v) = gs.get(b"LW").and_then(number) {
            s.line_width = v;
        }
        if let Some(Object::Integer(v)) = gs.get(b"LC") {
            s.line_cap = *v;
        }
        if let Some(Object::Integer(v)) = gs.get(b"LJ") {
            s.line_join = *v;
        }
        if let Some(v) = gs.get(b"ML").and_then(number) {
            s.miter_limit = v;
        }
        if let Some(Object::Array(d)) = gs.get(b"D")
            && let [Object::Array(arr), phase] = d.as_slice()
        {
            s.dash = Some((arr.clone(), number(phase).unwrap_or(0.0)));
        }
        if let Some(Object::Array(f)) = gs.get(b"Font")
            && let [font, size] = f.as_slice()
            && let Some(size) = number(size)
        {
            s.text.size = size;
            s.text.font_object = Some(font.clone());
        }
    }

    fn add_point(&mut self, x: f64, y: f64) {
        let (px, py) = transform(&self.state.ctm, x, y);
        match &mut self.path {
            Some(r) => r.include(px, py),
            None => self.path = Some(Rect::point(px, py)),
        }
    }

    fn end_path(&mut self) {
        if self.pending_clip {
            self.pending_clip = false;
            // An empty path clips everything away: a zero-size box.
            let bounds = self.path.unwrap_or(Rect::point(0.0, 0.0));
            self.state.clip = Some(match self.state.clip {
                None => bounds,
                Some(c) => c.intersect(&bounds).unwrap_or(Rect::point(c.x0, c.y0)),
            });
        }
        self.path = None;
    }

    fn set_text_line(&mut self, m: Matrix) {
        self.state.text.line_matrix = m;
        self.state.text.matrix = m;
    }

    fn next_line(&mut self, tx: f64, ty: f64) {
        let m = concat(&[1.0, 0.0, 0.0, 1.0, tx, ty], &self.state.text.line_matrix);
        self.set_text_line(m);
    }

    /// Update the state for `op`. Call it after looking at the state
    /// `op` runs under.
    pub fn apply(&mut self, op: &Op) {
        let Op::Op { operator, operands } = op else {
            return;
        };
        let name = |i: usize| match operands.get(i) {
            Some(Object::Name(n)) => Some(n.clone()),
            _ => None,
        };
        match &**operator {
            b"q" => {
                if self.stack.len() < MAX_STATE_DEPTH {
                    self.stack.push(self.state.clone());
                } else {
                    self.overflow = self.overflow.saturating_add(1);
                }
            }
            b"Q" => {
                if self.overflow > 0 {
                    self.overflow = self.overflow.saturating_sub(1);
                } else if let Some(s) = self.stack.pop() {
                    self.state = s;
                }
                // Unbalanced Q: ignored, as viewers do.
            }
            b"cm" => {
                if let Some(m) = op.nums::<6>() {
                    self.state.ctm = concat(&m, &self.state.ctm);
                }
            }
            b"w" => {
                if let Some([v]) = op.nums() {
                    self.state.line_width = v;
                }
            }
            b"J" => {
                if let Some([v]) = op.nums() {
                    self.state.line_cap = v as i64;
                }
            }
            b"j" => {
                if let Some([v]) = op.nums() {
                    self.state.line_join = v as i64;
                }
            }
            b"M" => {
                if let Some([v]) = op.nums() {
                    self.state.miter_limit = v;
                }
            }
            b"d" => {
                if let [Object::Array(arr), phase] = operands.as_slice() {
                    self.state.dash = Some((arr.clone(), number(phase).unwrap_or(0.0)));
                }
            }
            b"gs" => {
                if let Some(n) = name(0) {
                    self.state.ext_gstates.push(n);
                }
            }
            // Colour.
            b"CS" => set_space(&mut self.state.stroke, name(0)),
            b"cs" => set_space(&mut self.state.fill, name(0)),
            b"SC" | b"SCN" => set_colour(&mut self.state.stroke, operands, None),
            b"sc" | b"scn" => set_colour(&mut self.state.fill, operands, None),
            b"G" => set_colour(&mut self.state.stroke, operands, Some("DeviceGray")),
            b"g" => set_colour(&mut self.state.fill, operands, Some("DeviceGray")),
            b"RG" => set_colour(&mut self.state.stroke, operands, Some("DeviceRGB")),
            b"rg" => set_colour(&mut self.state.fill, operands, Some("DeviceRGB")),
            b"K" => set_colour(&mut self.state.stroke, operands, Some("DeviceCMYK")),
            b"k" => set_colour(&mut self.state.fill, operands, Some("DeviceCMYK")),
            // Path construction.
            b"m" => {
                if let Some([x, y]) = op.nums() {
                    self.add_point(x, y);
                    self.current = (x, y);
                    self.subpath_start = (x, y);
                }
            }
            b"l" => {
                if let Some([x, y]) = op.nums() {
                    self.add_point(x, y);
                    self.current = (x, y);
                }
            }
            b"c" => {
                if let Some([x1, y1, x2, y2, x3, y3]) = op.nums() {
                    self.add_point(x1, y1);
                    self.add_point(x2, y2);
                    self.add_point(x3, y3);
                    self.current = (x3, y3);
                }
            }
            b"v" => {
                if let Some([x2, y2, x3, y3]) = op.nums() {
                    self.add_point(x2, y2);
                    self.add_point(x3, y3);
                    self.current = (x3, y3);
                }
            }
            b"y" => {
                if let Some([x1, y1, x3, y3]) = op.nums() {
                    self.add_point(x1, y1);
                    self.add_point(x3, y3);
                    self.current = (x3, y3);
                }
            }
            b"h" => self.current = self.subpath_start,
            b"re" => {
                if let Some([x, y, w, h]) = op.nums() {
                    self.add_point(x, y);
                    self.add_point(x + w, y);
                    self.add_point(x, y + h);
                    self.add_point(x + w, y + h);
                    self.current = (x, y);
                    self.subpath_start = (x, y);
                }
            }
            b"W" | b"W*" => self.pending_clip = true,
            b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"n" => {
                self.end_path();
            }
            // Text objects and state.
            b"BT" => {
                self.in_text = true;
                self.set_text_line(IDENTITY);
            }
            b"ET" => self.in_text = false,
            b"Tc" => {
                if let Some([v]) = op.nums() {
                    self.state.text.char_spacing = v;
                }
            }
            b"Tw" => {
                if let Some([v]) = op.nums() {
                    self.state.text.word_spacing = v;
                }
            }
            b"Tz" => {
                if let Some([v]) = op.nums() {
                    self.state.text.horizontal_scale = v / 100.0;
                }
            }
            b"TL" => {
                if let Some([v]) = op.nums() {
                    self.state.text.leading = v;
                }
            }
            b"Tf" => {
                if let (Some(n), Some(size)) = (name(0), op.num(1)) {
                    self.state.text.font = Some(n);
                    self.state.text.font_object = None;
                    self.state.text.size = size;
                }
            }
            b"Tr" => {
                if let Some([v]) = op.nums() {
                    self.state.text.render_mode = v as i64;
                }
            }
            b"Ts" => {
                if let Some([v]) = op.nums() {
                    self.state.text.rise = v;
                }
            }
            b"Td" => {
                if let Some([tx, ty]) = op.nums() {
                    self.next_line(tx, ty);
                }
            }
            b"TD" => {
                if let Some([tx, ty]) = op.nums() {
                    self.state.text.leading = -ty;
                    self.next_line(tx, ty);
                }
            }
            b"Tm" => {
                if let Some(m) = op.nums::<6>() {
                    self.set_text_line(m);
                }
            }
            b"T*" | b"'" => {
                let tl = self.state.text.leading;
                self.next_line(0.0, -tl);
            }
            b"\"" => {
                if let [aw, ac, _] = operands.as_slice() {
                    if let Some(v) = number(aw) {
                        self.state.text.word_spacing = v;
                    }
                    if let Some(v) = number(ac) {
                        self.state.text.char_spacing = v;
                    }
                }
                let tl = self.state.text.leading;
                self.next_line(0.0, -tl);
            }
            _ => {}
        }
    }
}

fn set_space(c: &mut Colour, space: Option<Name>) {
    // Initial values per §8.6.8: zeros for most spaces; callers that need
    // the exact initial colour of a named space resolve it themselves.
    let n = match space.as_ref().map(Name::as_bytes) {
        Some(b"DeviceRGB" | b"CalRGB" | b"Lab") => 3,
        Some(b"DeviceCMYK") => 4,
        Some(b"Pattern") => 0,
        _ => 1,
    };
    let components = vec![0.0; n];
    *c = Colour {
        space,
        components,
        pattern: None,
    };
}

fn set_colour(c: &mut Colour, operands: &[Object], space: Option<&str>) {
    if let Some(s) = space {
        c.space = Some(Name::from(s));
    }
    c.components = operands.iter().filter_map(number).collect();
    c.pattern = match operands.last() {
        Some(Object::Name(n)) => Some(n.clone()),
        _ => None,
    };
}

/// Whether `op` ends the current path: it paints it, or `n` drops it.
pub(crate) fn paints(op: &[u8]) -> bool {
    matches!(
        op,
        b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"n"
    )
}

/// Operations that close whatever `ops` leave open (a path under
/// construction, a text object, `q` levels, marked-content sequences), so
/// content appended after them starts from the stream's initial state,
/// outside any optional content group.
/// An open path, or a clip waiting for its paint operator, is ended first,
/// with `n`: `q`/`Q` don't clear it (§8.5), so the next paint operator
/// would paint or clip with it. Levels are closed innermost first, so
/// `q`/`Q` and `BMC`/`BDC`/`EMC` stay nested. Extra `Q`s and `EMC`s in
/// `ops` are ignored, as readers do.
pub fn closers(ops: &[Op]) -> Vec<Op> {
    Open::of(ops).finish()
}

#[derive(Debug, PartialEq)]
enum Level {
    Save,
    Marked,
}

/// What a content stream leaves open or changed, followed one operator at
/// a time: what [`closers`] closes, and whether the graphics state ends as
/// it began.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Open {
    /// `q` levels and marked-content sequences, outermost first.
    levels: Vec<Level>,
    /// How many of `levels` are `q`s.
    saves: usize,
    in_text: bool,
    path: bool,
    /// An operator has been seen.
    any: bool,
    /// An operator that changes the state was outside every `q`.
    changed: bool,
    /// A `Q` had no `q` to end.
    pub(crate) stray_q: bool,
}

impl Open {
    /// The state after `ops`.
    pub(crate) fn of(ops: &[Op]) -> Open {
        let mut open = Open::default();
        ops.iter().for_each(|op| open.step(op.operator()));
        open
    }

    pub(crate) fn step(&mut self, operator: &[u8]) {
        self.any = true;
        match operator {
            b"q" => {
                self.levels.push(Level::Save);
                self.saves = self.saves.saturating_add(1);
            }
            b"Q" => match self.saves.checked_sub(1) {
                Some(n) => {
                    self.saves = n;
                    self.close(Level::Save);
                }
                None => self.stray_q = true,
            },
            b"BMC" | b"BDC" => self.levels.push(Level::Marked),
            b"EMC" => self.close(Level::Marked),
            b"MP" | b"DP" => {}
            o => {
                self.changed |= self.saves == 0;
                match o {
                    b"BT" => self.in_text = true,
                    b"ET" => self.in_text = false,
                    b"m" | b"l" | b"c" | b"v" | b"y" | b"re" | b"h" | b"W" | b"W*" => {
                        self.path = true;
                    }
                    o if paints(o) => self.path = false,
                    _ => {}
                }
            }
        }
    }

    /// Remove the innermost `level` only: a `Q` doesn't end marked content
    /// opened inside its `q`, nor an `EMC` a `q` (content that interleaves
    /// them). None open is a stray closer.
    fn close(&mut self, level: Level) {
        if let Some(i) = self.levels.iter().rposition(|l| *l == level) {
            self.levels.remove(i);
        }
    }

    /// The closers of what is open now; see [`closers`].
    pub(crate) fn finish(&self) -> Vec<Op> {
        let mut out = Vec::with_capacity(self.levels.len().saturating_add(2));
        if self.path {
            out.push(Op::new(b"n", vec![]));
        }
        if self.in_text {
            out.push(Op::new(b"ET", vec![]));
        }
        out.extend(self.levels.iter().rev().map(|l| match l {
            Level::Save => Op::new(b"Q", vec![]),
            Level::Marked => Op::new(b"EMC", vec![]),
        }));
        out
    }

    /// Whether the graphics state ends as it began: all that changes it is
    /// inside `q … Q`, and nothing is left open. False for no operators.
    pub(crate) fn leaves_initial_state(&self) -> bool {
        self.any
            && !self.changed
            && !self.stray_q
            && !self.path
            && !self.in_text
            && self.levels.is_empty()
    }
}

/// The state before the last operator of `content`, which must be a `Q`
/// with no operands: what a `Q` added after a page's content reads back as
/// when the content ends cleanly. `None` when it doesn't. These are
/// [`parse`]'s operations one at a time, with no list of them.
pub(crate) fn open_before_q(content: &[u8]) -> Option<Open> {
    let open = open_scan(content, true);
    // Every test and fuzz run that draws compares the two scans.
    debug_assert_eq!(open, open_scan(content, false));
    open
}

/// [`open_before_q`]; the answer is the same without `quick`.
fn open_scan(content: &[u8], quick: bool) -> Option<Open> {
    let mut diag = Diagnostics::new(false, 0);
    let mut stream = OpStream::new(content, &mut diag);
    stream.skim = true;
    let mut open = Open::default();
    // One behind, so the last operator isn't followed.
    let mut last: Option<(&[u8], bool)> = None;
    let mut follow = |next| {
        if let Some((operator, _)) = last.replace(next) {
            open.step(operator);
        }
    };
    // Steps to take before the next quick scan.
    let mut wait = if quick { 0 } else { usize::MAX };
    let mut pause = QUICK_WAIT.0;
    loop {
        if wait == 0 && stream.queued.is_none() {
            let from = stream.lx.pos();
            let to = quick_scan(content, from, &mut follow);
            stream.lx.set_pos(to);
            // Text has few plain operators in a row: look less and less often.
            if to.saturating_sub(from) < BLOCK {
                wait = pause;
                pause = pause.saturating_mul(2).min(QUICK_WAIT.1);
            } else {
                pause = QUICK_WAIT.0;
            }
        }
        wait = wait.saturating_sub(1);
        let Some(step) = stream.step() else { break };
        follow(match step {
            Step::Operator(k) => (k, stream.operands.is_empty()),
            Step::Inline(_) => (b"BI", false),
        });
        stream.operands.clear();
    }
    matches!(last, Some((b"Q", true))).then_some(open)
}

/// Bytes [`quick_scan`] looks at together: one bit each in a `u64`.
const BLOCK: usize = 64;
/// How many operations to read one by one after a quick scan that found
/// less than a block: at first, and at most, after more such scans.
const QUICK_WAIT: (usize, usize) = (16, 256);

/// Which bytes of a block are what, the first byte in the lowest bit.
#[derive(Debug, Default, PartialEq)]
struct Kinds {
    /// Space, line feed and carriage return; other white space is rare.
    space: u64,
    digit: u64,
    dot: u64,
    sign: u64,
}

#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
fn kinds(block: &[u8; BLOCK]) -> Kinds {
    use core::arch::wasm32::{
        u8x16_bitmask, u8x16_eq, u8x16_lt, u8x16_splat, u8x16_sub, u64x2, v128, v128_or,
    };
    let mut out = Kinds::default();
    let (halves, _) = block.as_chunks::<8>();
    let (pairs, _) = halves.as_chunks::<2>();
    // Last bytes first: each round moves the earlier ones up.
    for [a, b] in pairs.iter().rev() {
        let v = u64x2(u64::from_le_bytes(*a), u64::from_le_bytes(*b));
        let is = |b: u8| u8x16_eq(v, u8x16_splat(b));
        let add = |mask: &mut u64, found: v128| {
            *mask = (*mask << 16) | u64::from(u8x16_bitmask(found));
        };
        add(
            &mut out.space,
            v128_or(is(b' '), v128_or(is(b'\n'), is(b'\r'))),
        );
        add(
            &mut out.digit,
            u8x16_lt(u8x16_sub(v, u8x16_splat(b'0')), u8x16_splat(10)),
        );
        add(&mut out.dot, is(b'.'));
        add(&mut out.sign, v128_or(is(b'+'), is(b'-')));
    }
    out
}

/// Eight bytes at a time in a `u64`, each answer in the byte's top bit.
/// No sum carries into the next byte: the top bits are left out of it.
#[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
fn kinds(block: &[u8; BLOCK]) -> Kinds {
    const LOW: u64 = 0x7f7f_7f7f_7f7f_7f7f;
    let splat = |b: u8| u64::from_ne_bytes([b; 8]);
    let mut out = Kinds::default();
    let (words, _) = block.as_chunks::<8>();
    // Last bytes first: each round moves the earlier ones up.
    for word in words.iter().rev() {
        let v = u64::from_le_bytes(*word);
        // Whether each byte of `x` is less than `n`, up to 128.
        let less =
            |x: u64, n: u8| !((x & LOW).wrapping_add(splat(0x80_u8.wrapping_sub(n))) | x) & !LOW;
        let is = |b: u8| less(v ^ splat(b), 1);
        // The top bits next to each other, the first byte's lowest.
        let add = |mask: &mut u64, found: u64| {
            let bits = (found >> 7).wrapping_mul(0x0102_0408_1020_4080) >> 56;
            *mask = (*mask << 8) | bits;
        };
        add(&mut out.space, is(b' ') | is(b'\n') | is(b'\r'));
        add(&mut out.digit, less(v ^ splat(b'0'), 10));
        add(&mut out.dot, is(b'.'));
        add(&mut out.sign, is(b'+') | is(b'-'));
    }
    out
}

impl Kinds {
    /// The bytes that make a word something else than a number
    /// [`skip_number`] skips or a word without digits, dots and signs. The
    /// block starts at the start of a word. A word cut off by the block's
    /// end may be marked or not.
    fn odd(&self) -> u64 {
        let Kinds {
            space,
            digit,
            dot,
            sign,
        } = *self;
        let number = digit | dot | sign;
        let starts = !space & ((space << 1) | 1);
        // Where a number's bytes and others meet inside a word.
        let mixed = !space & !starts & (number ^ (number << 1));
        // A sign is a number's first byte, and more follows it.
        let signs = sign & (!starts | !((digit | dot) >> 1));
        // A dot has a digit beside it.
        let dots = dot & !(digit << 1) & !(digit >> 1);
        // A second dot, right after the first or after digits: adding a one
        // at the first of them carries it to the byte after the last.
        let next = dot << 1;
        let after = next | ((digit & next).wrapping_add(digit) & !digit);
        mixed | signs | dots | (after & dot)
    }
}

/// Follow the operators from `pos`, the start of a token, as long as there
/// is nothing but numbers and short operators between white space, most of
/// what a drawing is. Each operator goes to `follow`, with whether it has no
/// operands. Returns the position after the last one, where [`OpStream`]
/// takes over: it finds the same operators, one byte at a time.
fn quick_scan<'a>(
    content: &'a [u8],
    mut pos: usize,
    follow: &mut impl FnMut((&'a [u8], bool)),
) -> usize {
    let mut end = pos;
    // Numbers since the last operator.
    let mut operands = false;
    while let Some(block) = content.get(pos..).and_then(<[u8]>::first_chunk::<BLOCK>) {
        let kinds = kinds(block);
        let number = kinds.digit | kinds.dot | kinds.sign;
        let odd = kinds.odd().trailing_zeros();
        // The first bytes of operators.
        let mut words = !kinds.space & !number & ((kinds.space << 1) | 1);
        // The block from its last operator on.
        let mut rest = u64::MAX;
        while words != 0 {
            let at = words.trailing_zeros();
            words &= words.wrapping_sub(1);
            let from = u64::MAX.checked_shl(at).unwrap_or(0);
            // The white space after it; 64 when the block ends first.
            let stop = (kinds.space & from).trailing_zeros();
            if stop >= odd {
                break;
            }
            let start = pos.saturating_add(at as usize);
            let next = pos.saturating_add(stop as usize);
            let word = content.get(start..next).unwrap_or_default();
            // Longer words can be values (`true`), and what follows a `BI`
            // is no content.
            if word.len() > 3 || !word.iter().all(|b| is_regular(*b)) || word == b"BI" {
                return end;
            }
            operands |= number & rest & !from != 0;
            follow((word, !operands));
            operands = false;
            rest = from;
            end = next;
        }
        // The next block starts after the last white space, so that no word
        // is seen in two parts.
        let Some(space) = kinds.space.checked_ilog2() else {
            break;
        };
        if odd < space {
            break;
        }
        let seen = !u64::MAX.checked_shl(space).unwrap_or(0);
        operands |= number & rest & seen != 0;
        pos = pos.saturating_add(space as usize).saturating_add(1);
    }
    end
}

// ---- pages -----------------------------------------------------------------

/// Where an operation seen by [`walk_page`] lives.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Location {
    /// The form XObject whose content holds the operation; `None` for the
    /// page's own content.
    pub form: Option<ObjId>,
    /// Form nesting depth (0 for page content).
    pub depth: usize,
    /// Index of the operation in its stream's parsed list.
    pub index: usize,
}

impl Document {
    /// A page's content: its `/Contents` streams decoded and joined with
    /// newlines (§7.8.2). Missing or null entries are skipped; a stream
    /// that can't be decoded is an error, so a rewrite never drops content
    /// it couldn't read.
    pub fn page_content(&self, page: &Page) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        let mut add = |o: &Object| -> Result<()> {
            if let Object::Stream(s) = self.resolve(o)? {
                let data = self.decoded(s)?;
                // Most pages have one stream: no copy of it.
                if out.is_empty() {
                    out = data;
                } else {
                    out.extend_from_slice(&data);
                }
                out.push(b'\n');
            }
            Ok(())
        };
        match page
            .dict
            .get(b"Contents")
            .map(|o| self.resolve(o))
            .transpose()?
        {
            Some(Object::Array(a)) => a.iter().try_for_each(&mut add)?,
            Some(other) => add(other)?,
            None => {}
        }
        Ok(out)
    }

    /// The page's content streams as far as they can be read, for reading
    /// a page rather than rewriting it: a stream that can't be decoded (a
    /// filter this build doesn't have, say) ends the content there, with a
    /// warning, as drawing does. In strict mode the warning is an error.
    pub(crate) fn page_content_lenient(&self, page: &Page) -> Result<Vec<u8>> {
        let streams: Vec<Object> = match page.dict.get(b"Contents").map(|c| self.resolve(c)) {
            Some(Ok(Object::Array(a))) => a.clone(),
            Some(Ok(o @ Object::Stream(_))) => vec![o.clone()],
            _ => Vec::new(),
        };
        let mut out = Vec::new();
        for s in &streams {
            let Ok(Object::Stream(st)) = self.resolve(s) else {
                continue;
            };
            match self.decoded(st) {
                Ok(bytes) => {
                    out.extend_from_slice(&bytes);
                    out.push(b'\n');
                }
                Err(e) => {
                    let id = match s {
                        Object::Ref(id) => Some(*id),
                        _ => None,
                    };
                    self.warn(crate::error::Warning::about(
                        crate::error::WarningCode::UnreadableObject,
                        id,
                        format!("page content stops at a stream that can't be decoded: {e}"),
                    ))?;
                    break;
                }
            }
        }
        Ok(out)
    }

    /// A page's content parsed into operations.
    pub fn page_ops(&self, page: &Page) -> Result<Vec<Op>> {
        Ok(parse(&self.page_content(page)?))
    }

    /// Replace a page's content with `ops`, as one new stream (Flate
    /// encoded on save). The old streams are left to garbage collection.
    pub fn set_page_ops(&mut self, page: ObjId, ops: &[Op]) -> Result<()> {
        let stream = Object::Stream(Box::new(Stream {
            dict: Dict::new(),
            data: StreamData::Owned {
                bytes: write(ops),
                encoded: false,
            },
        }));
        let mut dict = match self.get(page)? {
            Object::Dict(d) => d.clone(),
            _ => {
                return Err(crate::error::Error::new(
                    crate::error::ErrorKind::InvalidArgument,
                    "page object is not a dictionary",
                ));
            }
        };
        let id = self.add(stream)?;
        dict.insert(Name::from("Contents"), Object::Ref(id));
        self.set(page, Object::Dict(dict));
        Ok(())
    }

    fn resource_dict<'a>(&'a self, res: Option<&'a Dict>, kind: &[u8]) -> Option<&'a Dict> {
        match self.resolve(res?.get(kind)?).ok()? {
            Object::Dict(d) => Some(d),
            _ => None,
        }
    }

    fn resolved_dict<'a>(&'a self, o: Option<&'a Object>) -> Option<&'a Dict> {
        match self.resolve(o?).ok()? {
            Object::Dict(d) => Some(d),
            Object::Stream(s) => Some(&s.dict),
            _ => None,
        }
    }
}

/// One operation seen by [`walk_page`].
#[derive(Debug)]
pub struct Visit<'a> {
    pub op: &'a Op,
    /// The state the operation runs under (before it applies).
    pub state: &'a GraphicsState,
    pub location: Location,
    /// For a text-showing operation, the glyphs it shows, in the walk's
    /// starting space; empty otherwise.
    pub glyphs: &'a [GlyphBox],
    /// The font of a text-showing operation ([`Font::fallback`] when the
    /// page's font can't be read); `None` for other operations.
    pub font: Option<&'a Font>,
    /// Bounds of the path under construction (control points included),
    /// in the walk's starting space, before the operation applies.
    pub path: Option<Rect>,
    /// The resources the operation's stream runs under (for named
    /// property lists of `BDC`, for instance).
    pub resources: Option<&'a Dict>,
}

/// Run `visit` over every operation on a page, with the state each one runs
/// under, recursing into form XObjects (their `Do` is visited first, then
/// their content under `/Matrix` and clipped to `/BBox`). ExtGState
/// entries named by `gs` are applied, and text-showing operations get their
/// glyph boxes (#94), with the text matrix advanced past them. Forms are
/// guarded against cycles and nested at most [`MAX_FORM_DEPTH`] deep.
/// Fails if the page's content can't be decoded; a form whose content
/// can't be decoded is skipped (its `Do` is still visited).
pub fn walk_page(doc: &Document, page: &Page, visit: &mut dyn FnMut(&Visit<'_>)) -> Result<()> {
    let _op = doc.operation();
    doc.start_page(page.id);
    let content = doc.page_content(page)?;
    walk_content(doc, page, &content, visit);
    doc.check_work()
}

/// Like [`walk_page`], for reading text: content that can't be decoded
/// ends the page there with a warning instead of failing (D204). Not for
/// rewriting, which must not drop content it couldn't read.
pub fn walk_page_lenient(
    doc: &Document,
    page: &Page,
    visit: &mut dyn FnMut(&Visit<'_>),
) -> Result<()> {
    let _op = doc.operation();
    doc.start_page(page.id);
    let content = match doc.page_content(page) {
        Ok(c) => c,
        Err(_) => doc.page_content_lenient(page)?,
    };
    walk_content(doc, page, &content, visit);
    doc.check_work()
}

/// Walk a page's content as it is parsed (D208).
fn walk_content(doc: &Document, page: &Page, content: &[u8], visit: &mut dyn FnMut(&Visit<'_>)) {
    let res = doc.resolved_dict(page.dict.get(b"Resources"));
    let mut w = Walk {
        doc,
        active: HashSet::new(),
        fonts: HashMap::new(),
        fallback: None,
        missing: None,
        direct: HashMap::new(),
    };
    let mut diag = Diagnostics::new(false, 0);
    let mut stream = OpStream::new(content, &mut diag);
    if doc.spend(work::parsing(content.len())).is_ok() {
        w.ops(&mut stream, res, GraphicsState::default(), None, 0, visit);
    }
}

/// Like [`walk_page`], for any content stream: `ops` run under `res`
/// starting from `start` (its matrix and clip in the walk's starting
/// space). Operations of the stream itself have `location.form == None`.
/// A walk that goes over `Limits::max_work` stops there.
pub fn walk_ops(
    doc: &Document,
    ops: &[Op],
    res: Option<&Dict>,
    start: GraphicsState,
    visit: &mut dyn FnMut(&Visit<'_>),
) {
    let mut w = Walk {
        doc,
        active: HashSet::new(),
        fonts: HashMap::new(),
        fallback: None,
        missing: None,
        direct: HashMap::new(),
    };
    let _op = doc.operation();
    w.ops(&mut ops.iter(), res, start, None, 0, visit);
}

struct Walk<'d> {
    doc: &'d Document,
    active: HashSet<ObjId>,
    /// Fonts by object; direct font dictionaries are loaded each time.
    /// Shared (not cloned) by every operation that shows text with one,
    /// and kept in the document for the next page (D202).
    fonts: HashMap<ObjId, Arc<Font>>,
    fallback: Option<Arc<Font>>,
    /// Helvetica for a missing `Tf` font (D231).
    missing: Option<Arc<Font>>,
    /// Direct font dictionaries, by address (D202).
    direct: HashMap<usize, Arc<Font>>,
}

impl Walk<'_> {
    /// The font for `name`; [`Font::fallback`] when it's missing or
    /// unreadable, so shown text always gets boxes.
    /// Helvetica, for a `Tf` whose font is missing or isn't a font (D231).
    fn missing(&mut self) -> Arc<Font> {
        let doc = self.doc;
        Arc::clone(self.missing.get_or_insert_with(|| {
            let mut f = Font::load(doc, &Font::missing_font_dict());
            // The real font is unknown: its metrics are a guess.
            f.approximate = true;
            Arc::new(f)
        }))
    }

    fn font(&mut self, fonts: Option<&Dict>, text: &TextState) -> Arc<Font> {
        let named = || {
            fonts
                .zip(text.font.as_ref())
                .and_then(|(f, n)| f.get(n.as_bytes()))
        };
        let Some(o) = text.font_object.as_ref().or_else(named) else {
            // `Tf` named a font that isn't there: Helvetica, as rendering
            // draws it (D231). No `Tf` at all keeps the boxes-only stand-in.
            if text.font.is_some() {
                return self.missing();
            }
            return Arc::clone(
                self.fallback
                    .get_or_insert_with(|| Arc::new(Font::fallback())),
            );
        };
        if let Object::Ref(id) = o {
            if let Some(f) = self.fonts.get(id) {
                return Arc::clone(f);
            }
            if let Some(f) = self.doc.walk_font(*id) {
                self.fonts.insert(*id, Arc::clone(&f));
                return f;
            }
        }
        // A direct font dictionary in a resource dictionary lives in the
        // document for the whole walk, so its address names it: it's
        // loaded once per walk, not once per operation (D202). One in a
        // graphics-state `/Font` entry is a temporary and is loaded each
        // time.
        let direct = match (o, text.font_object.as_ref()) {
            (Object::Dict(_), None) => Some(std::ptr::from_ref(o) as usize),
            _ => None,
        };
        if let Some(a) = direct
            && let Some(f) = self.direct.get(&a)
        {
            return Arc::clone(f);
        }
        let f = match self.doc.resolved_dict(Some(o)) {
            Some(d) if Font::is_font_dict(d) => Arc::new(Font::load(self.doc, d)),
            _ => self.missing(),
        };
        if let Object::Ref(id) = o {
            self.fonts.insert(*id, Arc::clone(&f));
            self.doc.keep_walk_font(*id, &f);
        } else if let Some(a) = direct {
            self.direct.insert(a, Arc::clone(&f));
        }
        f
    }

    fn ops(
        &mut self,
        ops: &mut dyn OpSource,
        res: Option<&Dict>,
        start: GraphicsState,
        form: Option<ObjId>,
        depth: usize,
        visit: &mut dyn FnMut(&Visit<'_>),
    ) {
        let doc = self.doc;
        let mut t = StateTracker::with_state(start);
        let xobjects = doc.resource_dict(res, b"XObject");
        let gstates = doc.resource_dict(res, b"ExtGState");
        let fonts = doc.resource_dict(res, b"Font");
        let mut index = 0usize;
        while let Some(op) = ops.next_op() {
            if doc.spend(work::WALK_OP).is_err() {
                return;
            }
            let location = Location { form, depth, index };
            index = index.saturating_add(1);
            if matches!(op.operator(), b"Tj" | b"TJ") {
                // Showing moves only the text matrix, so the state the
                // operation started under is the current one with that
                // matrix put back for the visit: no copy of the whole
                // state per string (D202).
                let font = self.font(fonts, &t.state().text);
                let start = t.state().text.matrix;
                let glyphs = crate::font::show(&font, &mut t, op);
                if doc.spend(work::walk_glyphs(glyphs.len())).is_err() {
                    return;
                }
                let end = std::mem::replace(&mut t.state_mut().text.matrix, start);
                visit(&Visit {
                    op,
                    state: t.state(),
                    location,
                    glyphs: &glyphs,
                    font: Some(&font),
                    path: None,
                    resources: res,
                });
                t.state_mut().text.matrix = end;
                continue;
            }
            if crate::font::shows_text(op) {
                let before = t.state().clone();
                // `'` and `"` move to the next line before showing; the
                // glyphs are computed on a copy so `visit` sees the state
                // the operation started under.
                let font = self.font(fonts, &before.text);
                let glyphs = crate::font::show(&font, &mut t, op);
                if doc.spend(work::walk_glyphs(glyphs.len())).is_err() {
                    return;
                }
                visit(&Visit {
                    op,
                    state: &before,
                    location,
                    glyphs: &glyphs,
                    font: Some(&font),
                    path: None,
                    resources: res,
                });
                continue;
            }
            visit(&Visit {
                op,
                state: t.state(),
                location,
                glyphs: &[],
                font: None,
                path: t.path_bounds(),
                resources: res,
            });
            t.apply(op);
            let Some(Object::Name(n)) = op.operands().first() else {
                continue;
            };
            match op.operator() {
                b"gs" => {
                    if let Some(gs) = doc.resolved_dict(gstates.and_then(|g| g.get(n.as_bytes()))) {
                        t.apply_ext_gstate(gs);
                    }
                }
                b"Do" if depth < MAX_FORM_DEPTH => {
                    let Some(Object::Ref(id)) = xobjects.and_then(|x| x.get(n.as_bytes())) else {
                        continue;
                    };
                    let Ok(Object::Stream(s)) = doc.get(*id) else {
                        continue;
                    };
                    if s.dict.get(b"Subtype").and_then(Object::as_name) != Some(b"Form")
                        || !self.active.insert(*id)
                    {
                        continue;
                    }
                    let mut inner = t.state().clone();
                    inner.ctm = concat(&matrix_of(s.dict.get(b"Matrix")), &inner.ctm);
                    if let Some(bbox) = Rect::from_array(s.dict.get(b"BBox")) {
                        let b = bbox.transform(&inner.ctm);
                        inner.clip = Some(match inner.clip {
                            None => b,
                            Some(c) => c.intersect(&b).unwrap_or(Rect::point(c.x0, c.y0)),
                        });
                    }
                    let Ok(content) = doc.decoded(s) else {
                        self.active.remove(id);
                        continue;
                    };
                    if doc
                        .spend(work::FORM.saturating_add(work::parsing(content.len())))
                        .is_err()
                    {
                        return;
                    }
                    let mut diag = Diagnostics::new(false, 0);
                    let mut form_ops = OpStream::new(&content, &mut diag);
                    let own = doc.resolved_dict(s.dict.get(b"Resources"));
                    self.ops(
                        &mut form_ops,
                        own.or(res),
                        inner,
                        Some(*id),
                        depth.saturating_add(1),
                        visit,
                    );
                    self.active.remove(id);
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::indexing_slicing,
        clippy::unwrap_used,
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation
    )]
    use super::*;

    #[test]
    fn a_list_over_its_bound_is_given_up() {
        let data = b"0 0 m 1 1 l S [1 2 3] 0 d".repeat(10);
        assert_eq!(parse_within(&data, 1 << 20), Some(parse(&data)));
        assert_eq!(parse_within(&data, 400), None);
    }

    #[test]
    fn rewrite_is_write_of_parse() {
        for data in [
            &b"q 1 0 0 1 5 5 cm BT [(a) -2 (b)] TJ ET Q"[..],
            b"1 BI /W 1 /H 1 /CS /G /BPC 8 ID x EI Q 2 3 m ] >> S",
            b"/P <</MCID 0>> BDC (cut",
            b"0 0",
            b"",
        ] {
            assert_eq!(rewrite(data), write(&parse(data)));
        }
    }

    fn ops_of(src: &[u8]) -> Vec<Op> {
        parse(src)
    }

    /// `parse_with` as it was before D208: every operation into a list.
    fn parse_listing(data: &[u8], diag: &mut Diagnostics) -> Vec<Op> {
        let mut lx = Lexer::new(data);
        let mut ops = Vec::new();
        let mut operands: Vec<Object> = Vec::new();
        loop {
            let start = lx.pos();
            let Ok(tok) = lx.next_token(diag) else { break };
            match tok {
                Token::Eof => break,
                Token::Keyword(b"BI") => {
                    if !operands.is_empty() {
                        ops.push(Op::new(b"", take_operands(&mut operands)));
                    }
                    ops.push(Op::InlineImage(parse_inline_image(&mut lx, diag, &mut {
                        usize::MAX
                    })));
                }
                Token::Keyword(k) => match keyword_value(k) {
                    Some(v) => operands.push(v),
                    None => ops.push(Op::new(k, take_operands(&mut operands))),
                },
                Token::ArrayClose => ops.push(Op::new(b"]", take_operands(&mut operands))),
                Token::DictClose => ops.push(Op::new(b">>", take_operands(&mut operands))),
                other => match operand(&mut lx, other, diag, 0, &mut { usize::MAX }) {
                    Some(v) => operands.push(v),
                    None => {
                        if lx.pos() == start {
                            break;
                        }
                    }
                },
            }
        }
        if !operands.is_empty() {
            ops.push(Op::new(b"", operands));
        }
        ops
    }

    /// The stream, lent one operation at a time, and the list `parse`
    /// returns, are the list the parser made before D208, on content with
    /// inline images, stray closers, unterminated operands, operands left
    /// over, and cut off at every byte (D208).
    #[test]
    fn a_stream_of_operations_is_the_list() {
        let whole: &[u8] = b"q 1 0 0 1 10 20 cm /F1 12 Tf [(A) -120 (B)] TJ Q \
            1 2 BI /W 2 /H 1 /BPC 8 /CS /G ID \x01\x02 EI 0 g ] >> 3 4 \
            << /K [1 2 (x)] >> BDC (s) ' true false null 5 6 BI ID EI [1 2 \
            (open";
        for n in 0..=whole.len() {
            let data = &whole[..n];
            let want = parse_listing(data, &mut Diagnostics::new(false, 0));
            assert_eq!(parse(data), want, "{n}");
            let mut diag = Diagnostics::new(false, 0);
            let mut s = OpStream::new(data, &mut diag);
            let mut lent = Vec::new();
            while let Some(op) = s.next_ref() {
                lent.push(op.clone());
            }
            assert_eq!(lent, want, "{n}");
            assert!(s.next_ref().is_none() && s.next_owned().is_none());
        }
        assert!(parse(whole).len() > 10, "{}", parse(whole).len());
    }

    #[test]
    fn parses_operators_and_operands() {
        let ops = ops_of(b"q 1 0 0 1 10 20 cm /F1 12 Tf [(A) -120 (B)] TJ Q");
        let names: Vec<&[u8]> = ops.iter().map(Op::operator).collect();
        assert_eq!(names, [&b"q"[..], b"cm", b"Tf", b"TJ", b"Q"]);
        assert_eq!(ops.get(1).map(|o| o.operands().len()), Some(6));
        assert!(
            matches!(ops.get(3).and_then(|o| o.operands().first()), Some(Object::Array(a)) if a.len() == 3)
        );
    }

    #[test]
    fn round_trips() {
        let src: &[u8] = b"BT /F1 12 Tf 72 700 Td (Hello \\(world\\)) Tj <00410042> Tj ET\n\
            /OC /oc1 BDC /P <</MCID 3 /ActualText (x)>> BDC EMC EMC\n\
            0.5 g 10 10 100 50 re f* true false null 1 2";
        let ops = parse(src);
        let again = parse(&write(&ops));
        assert_eq!(ops, again);
        assert_eq!(ops.last().map(Op::operator), Some(&b""[..]));
    }

    #[test]
    fn whole_reals_write_as_the_same_value() {
        // Fuzz find: `0.` is Real(0.0), written as `0`, read back as
        // Integer(0). Same value; the written bytes are stable.
        let ops = parse(b"0. 11 0.0 -3.0 Td");
        let once = write(&ops);
        assert_eq!(once, b"0 11 0 -3 Td\n");
        assert_eq!(write(&parse(&once)), once);
    }

    #[test]
    fn closers_close_text_saves_and_marked_content_innermost_first() {
        let names = |src: &[u8]| -> Vec<String> {
            closers(&parse(src))
                .iter()
                .map(|o| String::from_utf8_lossy(o.operator()).into_owned())
                .collect()
        };
        assert!(names(b"q Q /P BMC EMC BT ET").is_empty());
        assert_eq!(names(b"q /OC /a BDC q BT"), ["ET", "Q", "EMC", "Q"]);
        // Interleaved: the Q ends the first q, not the BMC inside it.
        assert_eq!(names(b"q /P BMC Q"), ["EMC"]);
        assert_eq!(names(b"/P BMC q EMC"), ["Q"]);
        // Stray closers are ignored.
        assert_eq!(names(b"Q EMC q"), ["Q"]);
    }

    #[test]
    fn closers_end_a_path_left_open() {
        let names = |src: &str| -> Vec<String> {
            closers(&parse(src.as_bytes()))
                .iter()
                .map(|o| String::from_utf8_lossy(o.operator()).into_owned())
                .collect()
        };
        for open in [
            "0 0 m",
            "0 0 l",
            "0 0 1 1 2 2 c",
            "0 0 1 1 v",
            "0 0 1 1 y",
            "h",
        ] {
            assert_eq!(names(open), ["n"], "{open}");
        }
        assert_eq!(names("0 0 1 1 re"), ["n"]);
        // A clip waiting for its paint operator would clip the next path.
        assert_eq!(names("W"), ["n"]);
        assert_eq!(names("0 0 1 1 re W*"), ["n"]);
        // Before the other closers.
        assert_eq!(names("/P BMC q BT 0 0 m"), ["n", "ET", "Q", "EMC"]);
        // q, Q, BT and ET don't end a path.
        assert_eq!(names("q 0 0 m Q"), ["n"]);
        assert_eq!(names("0 0 m BT ET"), ["n"]);
        for paint in ["S", "s", "f", "F", "f*", "B", "B*", "b", "b*", "n"] {
            assert!(names(&format!("0 0 m 1 1 l {paint}")).is_empty(), "{paint}");
        }
        assert!(names("0 0 1 1 re W n").is_empty());
        assert!(names("q 0 0 1 1 re W* n Q").is_empty());
    }

    #[test]
    fn keeps_junk_and_stray_closers() {
        let ops = parse(b"1 2 junk ] >> q");
        assert_eq!(parse(&write(&ops)), ops);
        assert_eq!(ops.first().map(Op::operator), Some(&b"junk"[..]));
    }

    #[test]
    fn inline_image_by_size() {
        // 2x2 RGB, 8 bpc: 12 bytes, containing a fake " EI ".
        let mut src = b"q BI /W 2 /H 2 /CS /RGB /BPC 8 ID ".to_vec();
        src.extend_from_slice(b"\x01 EI \x02\x03\x04\x05\x06\x07\x08");
        src.extend_from_slice(b"\nEI Q");
        let ops = parse(&src);
        assert_eq!(ops.len(), 3);
        let Some(Op::InlineImage(img)) = ops.get(1) else {
            panic!("no inline image");
        };
        assert_eq!(img.data.len(), 12);
        assert_eq!(parse(&write(&ops)), ops);
    }

    #[test]
    fn inline_image_filtered() {
        let src = b"BI /W 4 /H 4 /F /AHx /CS /G /BPC 8 ID 00ff00ff> EI 1 0 0 RG";
        let ops = parse(src);
        let Some(Op::InlineImage(img)) = ops.first() else {
            panic!("no inline image");
        };
        assert_eq!(img.data, b"00ff00ff>");
        assert_eq!(ops.get(1).map(Op::operator), Some(&b"RG"[..]));
    }

    #[test]
    fn unterminated_input_is_safe() {
        for src in [
            &b"[1 2 (abc"[..],
            b"<< /A [",
            b"BI /W 1 ID \xff\xfe",
            b"(",
            b"<",
        ] {
            let ops = parse(src);
            let _ = write(&ops);
        }
    }

    #[test]
    fn tracks_ctm_and_text() {
        let mut t = StateTracker::new();
        for op in parse(b"q 2 0 0 2 10 10 cm BT /F1 9 Tf 14 TL 5 6 Td T* ET Q 3 w") {
            t.apply(&op);
            if op.operator() == b"ET" {
                assert_eq!(t.state().ctm, [2.0, 0.0, 0.0, 2.0, 10.0, 10.0]);
                assert_eq!(t.state().text.matrix, [1.0, 0.0, 0.0, 1.0, 5.0, -8.0]);
                assert_eq!(t.state().text.size, 9.0);
            }
        }
        assert_eq!(t.state().ctm, IDENTITY);
        assert_eq!(t.state().line_width, 3.0);
        assert_eq!(t.depth(), 0);
    }

    #[test]
    fn unbalanced_q_is_lenient() {
        let mut t = StateTracker::new();
        for op in parse(b"Q Q 2 0 0 2 0 0 cm") {
            t.apply(&op);
        }
        assert_eq!(t.state().ctm, [2.0, 0.0, 0.0, 2.0, 0.0, 0.0]);
    }

    #[test]
    fn tracks_clip() {
        let mut t = StateTracker::new();
        for op in parse(b"q 10 10 100 100 re W n 50 50 200 200 re W n") {
            t.apply(&op);
        }
        assert_eq!(t.state().clip, Some(Rect::new(50.0, 50.0, 110.0, 110.0)));
        t.apply(&Op::new(b"Q", vec![]));
        assert_eq!(t.state().clip, None);
    }

    #[test]
    fn colours() {
        let mut t = StateTracker::new();
        for op in parse(b"1 0 0 rg /Pattern cs /P1 scn 0 0 0 1 K") {
            t.apply(&op);
        }
        assert_eq!(t.state().fill.pattern, Some(Name::from("P1")));
        assert_eq!(t.state().stroke.components, vec![0.0, 0.0, 0.0, 1.0]);
    }

    #[test]
    fn random_token_soup_round_trips() {
        // Deterministic xorshift over a token alphabet, as a cheap stand-in
        // for the `content` fuzz target.
        let alphabet: [&[u8]; 24] = [
            b"q", b"Q", b"1", b"-2.5", b"/N", b"(s\\)", b"<0a>", b"[", b"]", b"<<", b">>", b"BI",
            b"ID", b"EI", b"cm", b"Tj", b"BT", b"ET", b"re", b"W", b"n", b"true", b"%c\n", b"\xff",
        ];
        let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
        for _ in 0..5000 {
            let mut src = Vec::new();
            for _ in 0..(x % 40) {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                src.extend_from_slice(alphabet.get((x % 24) as usize).copied().unwrap_or_default());
                src.push(if x & 64 == 0 { b' ' } else { b'\n' });
            }
            x = x.wrapping_add(1);
            let ops = parse(&src);
            let mut t = StateTracker::new();
            ops.iter().for_each(|o| t.apply(o));
            let again = parse(&write(&ops));
            // Garbage inline-image data without a real `EI` is ambiguous to
            // every reader; only require that it doesn't panic.
            if !ops.iter().any(|o| matches!(o, Op::InlineImage(_))) {
                assert_eq!(again, ops, "{}", String::from_utf8_lossy(&src));
            }
        }
    }

    /// `closers` and `leaves_initial_state` as they were before the scan,
    /// kept as the reference.
    fn old_closers(ops: &[Op]) -> Vec<Op> {
        let mut open: Vec<bool> = Vec::new();
        let (mut in_text, mut path) = (false, false);
        let close = |open: &mut Vec<bool>, save: bool| {
            if let Some(i) = open.iter().rposition(|l| *l == save) {
                open.remove(i);
            }
        };
        for op in ops {
            match op.operator() {
                b"q" => open.push(true),
                b"Q" => close(&mut open, true),
                b"BMC" | b"BDC" => open.push(false),
                b"EMC" => close(&mut open, false),
                b"BT" => in_text = true,
                b"ET" => in_text = false,
                b"m" | b"l" | b"c" | b"v" | b"y" | b"re" | b"h" | b"W" | b"W*" => path = true,
                o if paints(o) => path = false,
                _ => {}
            }
        }
        let mut out = Vec::new();
        if path {
            out.push(Op::new(b"n", vec![]));
        }
        if in_text {
            out.push(Op::new(b"ET", vec![]));
        }
        out.extend(
            open.iter()
                .rev()
                .map(|save| Op::new(if *save { b"Q" } else { b"EMC" }, vec![])),
        );
        out
    }

    fn old_leaves_initial_state(ops: &[Op]) -> bool {
        let mut depth = 0_usize;
        for op in ops {
            match op.operator() {
                b"q" => depth += 1,
                b"Q" => match depth.checked_sub(1) {
                    Some(d) => depth = d,
                    None => return false,
                },
                b"BMC" | b"BDC" | b"EMC" | b"MP" | b"DP" => {}
                _ if depth == 0 => return false,
                _ => {}
            }
        }
        !ops.is_empty() && old_closers(ops).is_empty()
    }

    fn has_stray_q(ops: &[Op]) -> bool {
        let mut depth = 0_usize;
        ops.iter().any(|op| match op.operator() {
            b"q" => {
                depth += 1;
                false
            }
            b"Q" => depth.checked_sub(1).map(|d| depth = d).is_none(),
            _ => false,
        })
    }

    /// The scan of `body` says what parsing it into a list says, and a
    /// stream that skims numbers has the list's operations.
    fn check_scan(body: &[u8]) {
        let show = String::from_utf8_lossy(body);
        let mut content = body.to_vec();
        content.extend_from_slice(b"\nQ");
        let mut ops = parse(&content);

        let mut diag = Diagnostics::new(false, 0);
        let mut s = OpStream::new(&content, &mut diag);
        s.skim = true;
        let mut skimmed = Vec::new();
        while let Some(op) = s.next_owned() {
            skimmed.push(op);
        }
        let mut blanked = ops.clone();
        for op in &mut blanked {
            if let Op::Op { operands, .. } = op {
                for o in operands {
                    if matches!(o, Object::Integer(_) | Object::Real(_)) {
                        *o = Object::Null;
                    }
                }
            }
        }
        assert_eq!(skimmed, blanked, "{show}");

        let clean = ops
            .pop_if(|op| op.operator() == b"Q" && op.operands().is_empty())
            .is_some();
        let open = open_before_q(&content);
        assert_eq!(open.is_some(), clean, "{show}");
        if let Some(open) = open {
            assert_eq!(open.finish(), old_closers(&ops), "{show}");
            assert_eq!(
                open.leaves_initial_state(),
                old_leaves_initial_state(&ops),
                "{show}"
            );
            assert_eq!(open.stray_q, has_stray_q(&ops), "{show}");
        }
        assert_eq!(closers(&ops), old_closers(&ops), "{show}");
    }

    /// Both scans of `content`, which need not end in a `Q`.
    fn check_quick(content: &[u8]) {
        let plain = open_scan(content, false);
        let show = String::from_utf8_lossy(content);
        assert_eq!(open_scan(content, true), plain, "{show:?}");
    }

    /// `snippet` at every place in a block, between plain operators.
    fn check_quick_shifted(snippet: &[u8]) {
        for before in 0..=BLOCK {
            let mut c = b"q ".to_vec();
            c.extend(b"1 ".iter().cycle().take(before));
            c.extend_from_slice(b"\nw ");
            c.extend_from_slice(snippet);
            check_quick(&c);
            c.extend_from_slice(b" Q");
            check_quick(&c);
            for _ in 0..30 {
                c.extend_from_slice(b" 1 -2.5 m");
            }
            check_quick(&c);
            c.extend_from_slice(b"\nQ");
            check_quick(&c);
            // Outside any `q`, where every operator but these counts.
            let mut c = b"q Q ".to_vec();
            c.extend(b"1 ".iter().cycle().take(before));
            c.extend_from_slice(b" MP ");
            c.extend_from_slice(snippet);
            c.extend_from_slice(b" MP 1 DP");
            c.extend_from_slice(&[b' '; BLOCK]);
            c.push(b'Q');
            check_quick(&c);
        }
    }

    /// Whether the last operator has operands, however far before it, and
    /// with white space after it.
    #[test]
    fn the_quick_scan_sees_operands_blocks_before() {
        for gap in 0..3 * BLOCK {
            for before in ["", "5", "q", "q 5", "5 q"] {
                let gap = " ".repeat(gap);
                let end = " ".repeat(2 * BLOCK);
                check_quick(format!("q {before} {gap} Q{end}").as_bytes());
            }
        }
    }

    /// An image after operands is two steps; no scan goes between them.
    #[test]
    fn the_quick_scan_waits_for_an_image() {
        for steps in 0..60 {
            let text = "(a) MP ".repeat(steps);
            let rest = "1 MP ".repeat(40);
            let image = "1 BI /W 1 /H 1 /BPC 8 /CS /G ID x EI";
            // The image is inside the `q`, so it changes nothing after it.
            check_quick(format!("q {text}{image} Q {rest}\nQ").as_bytes());
        }
    }

    #[test]
    fn the_quick_scan_agrees_with_the_plain_one() {
        let snippets = "\
            |5 Q|Q 5|q|Q|Q Q|q q Q|BT|BT ET|f*|W* n|T*|re|BMC|EMC EMC|BI|BI /W 1 ID x EI\
            |BI /W 1 /H 1 /BPC 8 /CS /G ID Q EI|1 BI ID Q Q Q EI|ID|EI\
            |1.5|-1.5|+1|.5|5.|-.5|+5.|.|-|+|-.|+.|--5|+-5|1-2|1+|5-|1.2.3|..5|5..|1..2|.5.|-.5.\
            |12.34.56|1.2 3.4|1.2-3.4|1e5|5m|5Q|5.Q|-Q|.Q|Q5|m5|d0|d1|Q.|Q-|Q.5|q-1\
            |true|false|null|truex|abcd|abcde m|QQ|Q*|'|\"|(a) '|(a)Tj|(Q Q|(Q) Q|<51> Q|<Q|>>|]|[|[1 2] 0 d\
            |[Q] Q|<</A Q>> Q|/P BMC|/P<<>>BDC|/Q Q|/Q|/|%Q\nQ|% Q|Q%|Q%\n|{Q}|Q}|Q)|Q(a)|Q/a|Q[|1%\nQ\
            |Q\0|Q\0Q|\0|1\0Q|Q\x0cQ|Q\tQ|\tQ|Q\rQ|Q\r\nQ|1\t2 m|1\t-|\x0b|Q\x0bQ|Q\x7f|q\u{80}|\u{e9}|R|1 0 R\
            |1 0 obj|endstream";
        for snippet in snippets.split('|') {
            check_quick_shifted(snippet.as_bytes());
        }
    }

    /// Words of a few pieces each, some of them no words, in a fixed order
    /// that looks random.
    #[test]
    fn the_quick_scan_agrees_on_random_content() {
        let words: &[&[u8]] = &[
            b"q",
            b"Q",
            b"m",
            b"l",
            b"c",
            b"S",
            b"W*",
            b"re",
            b"BT",
            b"ET",
            b"BMC",
            b"EMC",
            b"cm",
            b"0",
            b"12",
            b"3.25",
            b"-7.5",
            b".5",
            b"100.123456",
        ];
        let odd: &[&[u8]] = &[
            b".", b"-", b"+", b"5", b"Q", b"q", b"BI", b"ID", b"EI", b"(", b")", b"<", b">", b"[",
            b"]", b"/", b"%", b"*", b"\t", b"\0", b"\x0c", b"\r", b"true", b"null", b"\xff", b"'",
        ];
        let mut x = 0x2545_f491_4f6c_dd1d_u64;
        let mut next = |n: usize| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 16) as usize % n
        };
        for round in 0..40_000 {
            let mut c = Vec::new();
            // From none to many odd pieces.
            let rate = [2, 8, 60, 400][round % 4];
            for _ in 0..next(60) {
                if next(rate) == 0 {
                    c.extend_from_slice(odd[next(odd.len())]);
                } else {
                    c.extend_from_slice(words[next(words.len())]);
                    c.push(b" \n\r "[next(4)]);
                }
            }
            check_quick(&c);
            c.extend_from_slice(b"\nQ");
            check_quick(&c);
        }
    }

    #[test]
    fn kinds_of_every_byte_at_every_place() {
        for b in 0..=255_u8 {
            for at in 0..BLOCK {
                // Neighbours that a carry would show in.
                for other in [0, b'0', b'9', 0x7f, 0x80, 0xff] {
                    let mut block = [other; BLOCK];
                    block[at] = b;
                    let of = |is: fn(u8) -> bool| {
                        let bits = block.iter().enumerate();
                        bits.fold(0, |m, (i, b)| m | (u64::from(is(*b)) << i))
                    };
                    let want = Kinds {
                        space: of(|b| matches!(b, b' ' | b'\n' | b'\r')),
                        digit: of(|b| b.is_ascii_digit()),
                        dot: of(|b| b == b'.'),
                        sign: of(|b| matches!(b, b'+' | b'-')),
                    };
                    assert_eq!(kinds(&block), want, "{b} at {at} in {other}");
                }
            }
        }
    }

    #[test]
    fn the_quick_scan_reads_plain_drawings() {
        let c = b"q 1 0 0 -1 .5 -2.25 cm\n10 20. m 30.125 +40 l S\n0 0 5 5 re W* n\n".repeat(9);
        let mut seen = Vec::new();
        let end = quick_scan(&c, 0, &mut |(k, alone): (&[u8], bool)| {
            seen.push((k.to_vec(), alone));
        });
        // All but what is in the last, short block.
        assert!(c.len() - end <= BLOCK, "{end} of {}", c.len());
        let ops = parse(&c[..end]);
        let all = ops
            .iter()
            .map(|op| (op.operator().to_vec(), op.operands().is_empty()));
        assert_eq!(seen, all.collect::<Vec<_>>());
        // Odd things stop it at the last operator before them.
        for odd in ["(a)", "1-2", "BI", "true", "5\0", "."] {
            let c = format!("q 1 w {odd} {}", "1 2 m ".repeat(20));
            assert_eq!(quick_scan(c.as_bytes(), 0, &mut |_| ()), 5, "{odd}");
        }
    }

    #[test]
    fn page_content_joins_streams() {
        let stream = |s: &[u8]| {
            Object::Stream(Box::new(Stream {
                dict: Dict::new(),
                data: StreamData::Owned {
                    bytes: s.to_vec(),
                    encoded: false,
                },
            }))
        };
        for (streams, want) in [
            (&[][..], &b""[..]),
            (&[Some(&b"q"[..])], b"q\n"),
            (&[Some(b"q"), Some(b"Q")], b"q\nQ\n"),
            (&[Some(b""), Some(b"Q"), Some(b"")], b"\nQ\n\n"),
            (&[None, Some(b"Q"), None, Some(b"n")], b"Q\nn\n"),
        ] {
            let mut doc = Document::empty(Default::default());
            let kids = streams
                .iter()
                .map(|s| s.map_or(Object::Null, |s| Object::Ref(doc.add(stream(s)).unwrap())))
                .collect();
            let mut dict = Dict::new();
            dict.insert(Name::from("Contents"), Object::Array(kids));
            let page = Page {
                id: ObjId::new(1, 0),
                dict,
            };
            assert_eq!(doc.page_content(&page).unwrap(), want);
        }
    }

    #[test]
    fn the_scan_agrees_with_the_parsed_list() {
        // The closers' and the drawing tests' contents, and number-like
        // words.
        let snippets: &[&[u8]] = &[
            b"",
            b"q Q /P BMC EMC BT ET",
            b"q /OC /a BDC q BT",
            b"q /P BMC Q",
            b"/P BMC q EMC",
            b"Q EMC q",
            b"0 0 m",
            b"0 0 1 1 2 2 c",
            b"0 0 1 1 re W*",
            b"/P BMC q BT 0 0 m",
            b"q 0 0 1 1 re W* n Q",
            b"0 0 1 rg 0 0 40 40 re f",
            b"q 0.5 0 0 0.5 0 0 cm 0 0 1 rg 0 0 40 40 re f Q",
            b"q Q 0.5 0 0 0.5 0 0 cm",
            b"Q q Q",
            b"Q 0.5 0 0 0.5 0 0 cm",
            b"q BT Q",
            b"/OC /X BDC q Q",
            b"q Q MP /P DP",
            b"0 0 1 rg (abc",
            b"q Q (abc",
            b"0 0 1 rg <41",
            b"0 0 1 rg [1 2",
            b"<< /A 1",
            b"BI /W 1 /H 1 /CS /G /BPC 8 ID x",
            b"q BI /W 1 /H 1 /CS /G /BPC 8 ID x EI Q",
            b"q 1 2 BI /W 1 /H 1 /CS /G /BPC 8 ID x\nEI Q",
            b"BI /F /AHx ID 00> EI",
            b"0.5 0 0 0.5 0 0 cm 5 5",
            b"5",
            b"(a string) Tj",
            b"q Q (a string)",
            b"q Q % comment",
            b"+1 -2 .5 4. -.002 99999999999999999999 q Q",
            b". q",
            b"- + +. -. 1.2.3 1-2 +-1 4e5 1,5 0x1F .e",
            b"1(2)3<4>5[6]7/8{9}0>>1]2)3%4\n5\x006\x0c7\r8\t9 Q",
            b"q Q 1",
            b"q Q -",
            b"q Q true",
            b"q Q ]",
            b"1.5q Q.5 Q",
        ];
        for body in snippets {
            // Whole, cut at every byte, and two joined.
            for n in 0..=body.len() {
                check_scan(&body[..n]);
            }
            for other in snippets {
                check_scan(&[body, &b"\n"[..], other].concat());
            }
        }
        // The pages of the generated corpus, whole, cut and altered.
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/corpus/generated");
        let mut pages = 0;
        let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut random = move |n: usize| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x % n as u64) as usize
        };
        for entry in std::fs::read_dir(dir).unwrap() {
            let data = std::fs::read(entry.unwrap().path()).unwrap();
            let Ok(doc) = Document::open(data, Default::default()) else {
                continue;
            };
            let Ok(list) = doc.pages() else { continue };
            for page in list.iter().take(5) {
                let Ok(content) = doc.page_content(page) else {
                    continue;
                };
                pages += 1;
                check_scan(&content);
                if content.is_empty() {
                    continue;
                }
                for _ in 0..50 {
                    let mut altered = content.clone();
                    for _ in 0..=random(3) {
                        let at = random(altered.len());
                        altered[at] = b"()<>[]/%Q q.-+1BI \n\xff"[random(20)];
                    }
                    altered.truncate(random(altered.len() + 1));
                    check_scan(&altered);
                }
            }
        }
        assert!(pages > 10, "{pages}");
        // Token soup.
        let alphabet: &[&[u8]] = &[
            b"q", b"Q", b"BT", b"ET", b"BMC", b"EMC", b"BDC", b"MP", b"m", b"re", b"W", b"n", b"f",
            b"cm", b"BI", b"ID", b"EI", b"1", b"-2.5", b".", b"+.5", b"4.", b"1.2.3", b"-", b"/N",
            b"(s)", b"(", b")", b"<0a>", b"<", b">", b"[", b"]", b"<<", b">>", b"true", b"null",
            b"%c\n", b"{", b"\xff",
        ];
        for _ in 0..20_000 {
            let mut body = Vec::new();
            for _ in 0..random(30) {
                body.extend_from_slice(alphabet[random(alphabet.len())]);
                body.extend_from_slice([&b" "[..], b"\n", b""][random(3)]);
            }
            check_scan(&body);
        }
    }
}
