//! Whether the signed revision reads the same whatever follows it. A
//! `/Length` past its end, or an object its end cuts short, leaves it to the
//! reader whether bytes an update appended belong to that object. Objects
//! that overlap leave it to the reader which of them a scan finds.

use super::changes::same;
use super::charge;
use crate::document::Document;
use crate::error::{Diagnostics, Result, WarningCode};
use crate::lexer::Lexer;
use crate::object::{ObjId, Object, Stream, StreamData};
use crate::parser::Parser;
use crate::xref::XrefEntry;

fn stated_length(doc: &Document, stream: &Stream) -> u64 {
    match stream.dict.get(b"Length").and_then(|v| doc.resolve(v).ok()) {
        Some(Object::Integer(n)) => u64::try_from(*n).unwrap_or(0),
        Some(Object::Real(r)) => *r as u64,
        _ => 0,
    }
}

/// Whether the parser looked for the end of a string far past the object, and
/// went back: more was read than its position tells.
pub(super) fn searched_for_a_bracket(diag: &Diagnostics) -> bool {
    diag.counts().contains_key(&WarningCode::UnterminatedString)
}

/// Past the white space and comments at `at`, where a parser at `at` has
/// looked for what comes next.
pub(super) fn looked_ahead(data: &[u8], at: usize) -> usize {
    let mut lex = Lexer::new(data);
    lex.set_pos(at);
    lex.skip_whitespace();
    lex.pos()
}

/// How much of a parsed stream's data the parser stepped over because
/// `/Length` was right. Otherwise it searched all of it for `endstream`.
pub(super) fn stepped_over(doc: &Document, stream: &Stream) -> usize {
    match stream.data {
        StreamData::Raw { len, .. } if stated_length(doc, stream) == len as u64 => len,
        _ => 0,
    }
}

/// Checks the objects of a signed revision, the whole of `old`'s data.
pub(super) struct Settled<'a> {
    old: &'a Document,
    /// Bytes parsed or searched so far, stream data stepped over aside.
    read: usize,
    /// Where each object read starts and ends.
    extents: Vec<(u64, u64)>,
}

impl<'a> Settled<'a> {
    pub(super) fn new(old: &'a Document) -> Self {
        Settled {
            old,
            read: 0,
            extents: Vec::new(),
        }
    }

    /// Whether the objects read so far lie apart.
    pub(super) fn apart(&mut self) -> bool {
        self.extents.sort_unstable();
        self.extents.is_sorted_by(|a, b| a.1 <= b.0)
    }

    /// Whether the object behind `entry` ends inside the data. Also false
    /// once the objects add up to far more than the data holds: they don't
    /// overlap, so entries then share bytes, and each would be read again.
    pub(super) fn object(&mut self, entry: XrefEntry) -> bool {
        // An object stream has an entry of its own, which covers its members.
        let XrefEntry::InUse { offset, .. } = entry else {
            return true;
        };
        let old = self.old;
        let data = old.data();
        let mut length = |r: ObjId| old.get(r).ok().and_then(Object::as_integer);
        let mut diag = Diagnostics::new(false, 1);
        let mut parser = Parser::new(data, old.limits(), &mut diag);
        let mut from = offset;
        let mut parsed = parser.parse_indirect(from, &mut length);
        // As the reader does for junk before `%PDF-`.
        let shift = old.xref().header_offset;
        if parsed.is_err() && shift > 0 {
            from = offset.saturating_add(shift);
            parsed = parser.parse_indirect(from, &mut length);
        }
        let mut lex = Lexer::new(data);
        // Past what may come before the header: white space and comments.
        lex.set_pos(from);
        lex.skip_whitespace();
        self.extents.push((lex.pos() as u64, parser.pos() as u64));
        lex.set_pos(parser.pos());
        // Something has to follow: had the data run out, the reader would
        // have made do with what it had.
        let _ = lex.next_token(&mut diag);
        if lex.pos() >= data.len() {
            return false;
        }
        if searched_for_a_bracket(&diag) {
            return false;
        }
        let mut size = lex.pos().saturating_sub(from);
        if let Ok((_, Object::Stream(stream))) = parsed
            && let StreamData::Raw { offset: start, .. } = stream.data
        {
            size = size.saturating_sub(stepped_over(old, &stream));
            if stated_length(old, &stream) > data.len().saturating_sub(start) as u64 {
                return false;
            }
        }
        self.read = self.read.saturating_add(size);
        self.read <= data.len().saturating_mul(2)
    }
}

/// For an update of white space alone: whether every object of `old` reads
/// the same in `new`, and none can be read further. False also when the
/// budget is spent.
pub(super) fn unchanged(old: &Document, new: &Document, budget: &mut u64) -> Result<bool> {
    if old.xref().reconstructed || new.xref().reconstructed {
        return Ok(false);
    }
    let _old_op = old.operation();
    let mut settled = Settled::new(old);
    for id in old.object_ids() {
        let Some(entry) = old.xref().get(id.num) else {
            continue;
        };
        if !charge(budget, 1)
            || !settled.object(entry)
            || !same(old, old.get(id)?, new, new.get(id)?)
        {
            return Ok(false);
        }
    }
    Ok(settled.apart())
}
