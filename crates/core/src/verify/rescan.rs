//! What a reader that rebuilds a file would see. It ignores the
//! cross-reference table, takes every `N G obj` it comes across, in a comment
//! or a stream too, and lets the last one of a number win. An update must not
//! show it other objects than the table does.

use std::collections::BTreeSet;

use super::appended::{Section, entry_added};
use super::{charge, reach};
use crate::document::Document;
use crate::error::{Diagnostics, Result};
use crate::lexer::{Lexer, is_whitespace};
use crate::object::{ObjId, Object, StreamData};
use crate::objstm;
use crate::xref::XrefEntry;

/// Headers and `trailer`s that may be half read at once.
const MAX_PENDING: usize = 64;
/// Bytes a reader may have to step over to find the last `%%EOF`.
const MAX_TAIL: usize = 1000;

/// What may be the start of a header or a trailer, by where it starts.
#[derive(Clone, Copy)]
enum Pending {
    /// `N`.
    Number(usize, u32),
    /// `N G`.
    Generation(usize, u32, u32),
    /// `trailer`.
    Trailer(usize),
}

/// Bits of a [`Scan`] header that hold the generation; any too large for
/// them matches no table entry.
const GEN_BITS: u32 = 20;

/// A whole file, scanned once.
pub(super) struct Scan {
    /// (number, where it starts above the generation), sorted: a shape that
    /// is sorted elsewhere already, which keeps the module small.
    headers: Vec<(u64, u64)>,
    /// Where `trailer` is followed by a dictionary.
    trailers: Vec<usize>,
    /// The last `%PDF-`.
    magic: Option<usize>,
}

impl Scan {
    /// `None` when there is too much to tell apart. White space and comments
    /// may separate the parts of a header, and a header may be in a comment,
    /// so what a comment interrupts is kept apart until its line ends.
    pub(super) fn new(data: &[u8], max: u64) -> Option<Scan> {
        let mut out = Scan {
            headers: Vec::new(),
            trailers: Vec::new(),
            magic: None,
        };
        let max = usize::try_from(max).unwrap_or(usize::MAX);
        let (mut open, mut commented) = (Vec::new(), Vec::new());
        let mut at = 0usize;
        while let Some((&b, rest)) = data.get(at..).and_then(<[u8]>::split_first) {
            let mut len = 1usize;
            let word = |w: &[u8]| data.get(at..).is_some_and(|d| d.starts_with(w));
            if b.is_ascii_digit() {
                len = len.saturating_add(rest.iter().take_while(|b| b.is_ascii_digit()).count());
                let value = data.iter().skip(at).take(len).fold(0u32, |n, d| {
                    n.saturating_mul(10)
                        .saturating_add(u32::from(d.saturating_sub(b'0')))
                });
                open.retain_mut(|p| match *p {
                    Pending::Number(from, num) => {
                        *p = Pending::Generation(from, num, value);
                        true
                    }
                    _ => false,
                });
                open.push(Pending::Number(at, value));
            } else if b == b'\r' || b == b'\n' {
                open.append(&mut commented);
            } else if b == b'%' {
                if word(b"%PDF-") {
                    out.magic = Some(at);
                }
                commented.append(&mut open);
            } else if is_whitespace(b) {
            } else if word(b"obj") && !rest.get(2).is_some_and(u8::is_ascii_alphanumeric) {
                for p in open.drain(..) {
                    if let Pending::Generation(from, num, generation) = p {
                        let generation = generation.min((1 << GEN_BITS) - 1);
                        let start = (from as u64) << GEN_BITS | u64::from(generation);
                        out.headers.push((u64::from(num), start));
                    }
                }
            } else if word(b"trailer") {
                len = 7;
                open.clear();
                open.push(Pending::Trailer(at));
            } else {
                for p in open.drain(..) {
                    if let (b'<', Pending::Trailer(from)) = (b, p) {
                        out.trailers.push(from);
                    }
                }
            }
            if open.len().saturating_add(commented.len()) > MAX_PENDING
                || out.headers.len() > max
                || out.trailers.len() > max
            {
                return None;
            }
            at = at.saturating_add(len);
        }
        out.headers.sort_unstable();
        Some(out)
    }

    /// Where the last header of `num` starts, and its generation, passing
    /// over those in `skip`, which is sorted.
    fn last(&self, num: u32, skip: &[(u64, u64)]) -> Option<(usize, u32)> {
        let num = u64::from(num);
        let after = self.headers.partition_point(|h| h.0 <= num);
        let skipped = |at: u64| {
            let after = skip.partition_point(|s| s.0 <= at);
            let range = after.checked_sub(1).and_then(|i| skip.get(i));
            range.is_some_and(|s| at < s.1)
        };
        let earlier = self.headers.get(..after)?.iter().rev();
        earlier
            .map(|&(n, start)| (n, start >> GEN_BITS, start))
            .find(|&(n, at, _)| n != num || !skipped(at))
            .filter(|h| h.0 == num)
            .map(|(_, at, start)| (at as usize, start as u32 & ((1 << GEN_BITS) - 1)))
    }

    fn has(&self, num: u32, at: usize) -> bool {
        let (num, at) = (u64::from(num), at as u64);
        let found = self.headers.partition_point(|h| *h < (num, at << GEN_BITS));
        self.headers
            .get(found)
            .is_some_and(|h| h.0 == num && h.1 >> GEN_BITS == at)
    }
}

/// Readers look for `%%EOF` near the end of the file.
fn ends_well(data: &[u8]) -> bool {
    let eof = b"%%EOF";
    let Some(at) = data.windows(eof.len()).rposition(|w| w == eof) else {
        return false;
    };
    let mut lex = Lexer::new(data);
    lex.set_pos(at.saturating_add(eof.len()));
    let tail = data.len().saturating_sub(lex.pos());
    lex.skip_whitespace();
    tail <= MAX_TAIL && lex.pos() == data.len()
}

/// Whether a reader that rebuilds `new` sees the objects its table lists,
/// after `old`, its first `end` bytes. `sections` are the cross-reference
/// sections appended. Every object of `old` must be known to parse in bounded
/// time.
pub(super) fn same_objects(
    scan: &Scan,
    old: &Document,
    new: &Document,
    end: usize,
    sections: &[Section],
    budget: &mut u64,
) -> Result<bool> {
    let data = new.data();
    let stray = |t: &usize| *t >= end && !sections.iter().any(|s| s.trailer == Some(*t));
    if !ends_well(data)
        || scan.magic.is_some_and(|at| at >= end)
        || scan.trailers.iter().any(stray)
        || !charge(budget, scan.headers.len() / 16)
    {
        return Ok(false);
    }
    // What the signed revision or the update refers to.
    let mut referred = BTreeSet::new();
    let mut refer = |o: &Object| {
        reach::refs(o, &mut |to| {
            referred.insert(to.num);
        });
    };
    for (_, value) in old.trailer().iter().chain(new.trailer().iter()) {
        refer(value);
    }
    // A PDF attached uncompressed (or in stored deflate blocks, as iText
    // writes them) has headers of its own that a rebuilding reader takes,
    // before any update as after it.
    let mut attached = Vec::new();
    for id in old.object_ids() {
        let obj = old.get(id)?;
        refer(obj);
        if let Object::Stream(s) = obj
            && s.dict.get(b"Type").and_then(Object::as_name) == Some(b"EmbeddedFile")
            && let StreamData::Raw { offset, len } = s.data
            && let Ok(raw) = old.raw(s)
            // Past the zlib and stored block headers.
            && raw.windows(5).take(12).any(|w| w == b"%PDF-")
        {
            attached.push((offset as u64, offset.saturating_add(len) as u64));
        }
    }
    attached.sort_unstable();
    let shift = new.xref().header_offset;
    // Some writers point at the line end before an object. Appended entries
    // were held to the first digit above.
    let listed_at = |offset: usize, at: usize| {
        [Some(offset), offset.checked_add(shift)]
            .into_iter()
            .flatten()
            .any(|o| {
                at.checked_sub(o).is_some_and(|gap| gap <= 2)
                    && data
                        .get(o..at)
                        .is_some_and(|g| g.iter().all(|b| is_whitespace(*b)))
            })
    };
    let added = || {
        let nums = new.xref().entries.keys().copied();
        nums.filter(|&num| entry_added(old, new, num))
    };
    for num in added() {
        let Some(&entry) = new.xref().entries.get(&num) else {
            continue;
        };
        let XrefEntry::InUse { offset, generation } = entry else {
            continue;
        };
        // On the first digit of its header.
        let at = if scan.has(num, offset) {
            offset
        } else {
            offset.saturating_add(shift)
        };
        if !scan.has(num, at) {
            return Ok(false);
        }
        let obj = new.get(ObjId::new(num, generation))?;
        refer(obj);
        // A rebuilding reader takes every member of an object stream, listed
        // or not.
        let Object::Stream(s) = obj else { continue };
        if at < end || s.dict.get(b"Type").and_then(Object::as_name) != Some(b"ObjStm") {
            continue;
        }
        let mut diag = Diagnostics::new(false, 1);
        let members = objstm::read_header(&new.decoded(s)?, &s.dict, &mut diag)?;
        if !charge(budget, members.len()) {
            return Ok(false);
        }
        let mut seen = BTreeSet::new();
        for member in members {
            let later = |e: Option<XrefEntry>| match e {
                Some(XrefEntry::InUse { offset: other, .. }) => other > offset,
                Some(XrefEntry::Compressed { stream, .. }) => {
                    stream == num
                        || matches!(new.xref().get(stream),
                            Some(XrefEntry::InUse { offset: other, .. }) if other > offset)
                }
                _ => false,
            };
            if !seen.insert(member.num) || !later(new.xref().get(member.num)) {
                return Ok(false);
            }
        }
    }
    // The last header of each number that has one appended.
    let appended = scan.headers.chunk_by(|a, b| a.0 == b.0);
    let appended = appended
        .filter_map(<[_]>::last)
        .filter(|h| h.1 >> GEN_BITS >= end as u64)
        .map(|h| u32::try_from(h.0).unwrap_or(u32::MAX));
    let direct = |num: u32| {
        let Some((at, generation)) = scan.last(num, &attached) else {
            return true;
        };
        matches!(new.xref().get(num), Some(XrefEntry::InUse { offset, generation: g })
            if u32::from(g) == generation && listed_at(offset, at))
    };
    let mut check = added().chain(referred.iter().copied()).chain(appended);
    Ok(check.all(|num| match new.xref().get(num) {
        // Its stream comes after whatever is left of earlier copies.
        Some(XrefEntry::Compressed { stream, .. }) => {
            direct(stream)
                && scan
                    .last(num, &attached)
                    .is_none_or(|(at, _)| scan.last(stream, &attached).is_some_and(|s| at < s.0))
        }
        Some(XrefEntry::InUse { .. }) => direct(num),
        // A cross-reference stream need not list itself.
        _ => scan.last(num, &attached).is_none_or(|(at, _)| {
            at >= end
                && !referred.contains(&num)
                && sections.iter().any(|s| s.trailer.is_none() && s.at == at)
        }),
    }))
}
