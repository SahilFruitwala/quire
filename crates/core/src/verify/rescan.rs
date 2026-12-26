//! What a reader that rebuilds a file would see. It ignores the
//! cross-reference table and scans for `N G obj`. Readers differ on which
//! headers they see (in comments, strings and stream data, or oddly spelled)
//! and on which of two wins, so nothing here depends on that: every appended
//! header must be one they all see, and an update must not show a scanner of
//! any kind other objects than the table does.

use std::collections::{BTreeMap, BTreeSet};

use super::appended::{Appended, entry_added, plain_header};
use super::{charge, reach};
use crate::document::Document;
use crate::error::{Diagnostics, Result};
use crate::lexer::{Lexer, is_whitespace};
use crate::object::{Dict, ObjId, Object, StreamData};
use crate::objstm::{self, ObjStmEntry};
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

/// Bits of a [`Scan`] header below where it starts: whether it is plain
/// ([`plain_header`]), then the generation. Any too large for those matches
/// no table entry.
const LOW_BITS: u32 = 20;
const PLAIN: u64 = 1 << (LOW_BITS - 1);

/// A whole file, scanned once.
pub(super) struct Scan {
    /// (number, where it starts above [`LOW_BITS`]), sorted: a shape that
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
            } else if is_whitespace(b) || matches!(b, b'\x0b' | b'\xa0') {
                // Some take a vertical tab or a no-break space for one too.
            } else if word(b"obj") {
                // Whatever follows: Poppler takes `obj1` as well.
                for p in open.drain(..) {
                    if let Pending::Generation(from, num, generation) = p {
                        let plain = if plain_header(data, from) { PLAIN } else { 0 };
                        let generation = u64::from(generation).min(PLAIN - 1);
                        let start = (from as u64) << LOW_BITS | plain | generation;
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

    /// The headers of `num`, passing over those in `skip`, which is sorted:
    /// where each starts, its generation and whether it is plain.
    fn of<'a>(
        &'a self,
        num: u32,
        skip: &'a [(u64, u64)],
    ) -> impl DoubleEndedIterator<Item = (usize, u64, bool)> + 'a {
        let num = u64::from(num);
        let from = self.headers.partition_point(|h| h.0 < num);
        let to = self.headers.partition_point(|h| h.0 <= num);
        let skipped = |at: u64| {
            let after = skip.partition_point(|s| s.0 <= at);
            let range = after.checked_sub(1).and_then(|i| skip.get(i));
            range.is_some_and(|s| at < s.1)
        };
        let found = self.headers.get(from..to).unwrap_or_default().iter();
        found
            .map(|h| h.1)
            .filter(move |&start| !skipped(start >> LOW_BITS))
            .map(|start| {
                let at = (start >> LOW_BITS) as usize;
                (at, start & (PLAIN - 1), start & PLAIN != 0)
            })
    }

    /// Where the last header of `num` starts.
    fn last(&self, num: u32, skip: &[(u64, u64)]) -> Option<usize> {
        self.of(num, skip).next_back().map(|h| h.0)
    }

    fn has(&self, num: u32, at: usize) -> bool {
        let (num, at) = (u64::from(num), at as u64);
        let found = self.headers.partition_point(|h| *h < (num, at << LOW_BITS));
        self.headers
            .get(found)
            .is_some_and(|h| h.0 == num && h.1 >> LOW_BITS == at)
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

/// Whether an object stream's header is the plain list every reader takes
/// apart alike: numbers and white space, offsets going up.
fn plain_members(decoded: &[u8], dict: &Dict, members: &[ObjStmEntry]) -> bool {
    let first = dict.get(b"First").and_then(Object::as_integer);
    let header = first
        .and_then(|n| usize::try_from(n).ok())
        .and_then(|n| decoded.get(..n));
    header.is_some_and(|h| {
        h.iter()
            .all(|b| b.is_ascii_digit() || matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
    }) && members.is_sorted_by(|a, b| a.offset < b.offset)
}

/// Whether a reader that rebuilds `new` sees the objects its table lists,
/// after `old`, its first `end` bytes. `appended` is what was read after them.
/// Every object of `old` must be known to parse in bounded time.
pub(super) fn same_objects(
    scan: &Scan,
    old: &Document,
    new: &Document,
    end: usize,
    appended: &Appended,
    budget: &mut u64,
) -> Result<bool> {
    let data = new.data();
    let sections = &appended.sections;
    let stray = |t: &usize| *t >= end && !sections.iter().any(|s| s.trailer == Some(*t));
    if !ends_well(data)
        || scan.magic.is_some_and(|at| at >= end)
        || scan.trailers.iter().any(stray)
        || !charge(budget, scan.headers.len() / 16)
    {
        return Ok(false);
    }
    // Every header after `end` starts an object read there, in plain sight.
    let mut numbers = BTreeSet::new();
    for &(num, start) in &scan.headers {
        let at = (start >> LOW_BITS) as usize;
        if at < end {
            continue;
        }
        let read = appended.objects.get(&at).is_some_and(|(id, _)| {
            u64::from(id.num) == num && u64::from(id.generation) == start & (PLAIN - 1)
        });
        if !read {
            return Ok(false);
        }
        numbers.insert(u32::try_from(num).unwrap_or(u32::MAX));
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
    // were held to the first digit above. With junk before `%PDF-`, offsets
    // count from byte 0 or from there; Quire tries byte 0 first, others only
    // the header, so the last header must be where Quire reads.
    let near = |o: usize, at: usize| {
        at.checked_sub(o).is_some_and(|gap| gap <= 2)
            && data
                .get(o..at)
                .is_some_and(|g| g.iter().all(|b| is_whitespace(*b)))
    };
    let listed_at = |num: u32, offset: usize, at: usize| {
        let there = |o: usize| scan.has(num, o) && near(offset, o);
        near(offset, at)
            || (!(0..=2).any(|gap| there(offset.saturating_add(gap)))
                && near(offset.saturating_add(shift), at))
    };
    let added = || {
        let nums = new.xref().entries.keys().copied();
        nums.filter(|&num| entry_added(old, new, num))
    };
    for num in added() {
        let Some(&XrefEntry::InUse { offset, generation }) = new.xref().entries.get(&num) else {
            continue;
        };
        // On the first digit of its header.
        if !scan.has(num, offset) && !scan.has(num, offset.saturating_add(shift)) {
            return Ok(false);
        }
        refer(new.get(ObjId::new(num, generation))?);
    }
    // A rebuilding reader takes every member of an object stream, listed or
    // not, so each must give way to the table, replaced streams' too.
    for (&at, (id, obj)) in &appended.objects {
        let Object::Stream(s) = obj else { continue };
        if s.dict.get(b"Type").and_then(Object::as_name) != Some(b"ObjStm") {
            continue;
        }
        let before = new.warning_counts();
        let decoded = new.decoded(s)?;
        let mut diag = Diagnostics::new(false, 1);
        let members = objstm::read_header(&decoded, &s.dict, &mut diag)?;
        if new.warning_counts() != before
            || !diag.counts().is_empty()
            || !plain_members(&decoded, &s.dict, &members)
            || !charge(budget, members.len())
        {
            return Ok(false);
        }
        // Where the object a table entry names is.
        let place = |num: u32| match new.xref().get(num) {
            Some(XrefEntry::InUse { offset, .. }) if appended.objects.contains_key(&offset) => {
                Some(offset)
            }
            Some(XrefEntry::InUse { offset, .. }) => Some(offset.saturating_add(shift)),
            _ => None,
        };
        let mut seen = BTreeSet::new();
        for member in members {
            let later = match new.xref().get(member.num) {
                Some(XrefEntry::Compressed { stream, .. }) => {
                    stream == id.num || place(stream).is_some_and(|other| other > at)
                }
                _ => place(member.num).is_some_and(|other| other > at),
            };
            if !seen.insert(member.num) || !later {
                return Ok(false);
            }
        }
    }
    // Some readers take the first or the highest generation, not the last
    // header, so appended ones all have the listed object's.
    let appended_generation = |num: u32, generation: u16| {
        let tail = scan.of(num, &attached).rev();
        let mut tail = tail.take_while(|h| h.0 >= end);
        tail.all(|h| h.1 == u64::from(generation))
    };
    // Whether every scanner finds the listed object `num`: the last header,
    // and the last plain one if there is one, are where the table says. Kept
    // by number: many objects share a stream, and a number many headers.
    let found = |num: u32| {
        let Some(last) = scan.of(num, &attached).next_back() else {
            return true;
        };
        let Some(XrefEntry::InUse { offset, generation }) = new.xref().get(num) else {
            return false;
        };
        let plain = scan.of(num, &attached).rfind(|h| h.2).unwrap_or(last);
        u64::from(generation) == last.1
            && listed_at(num, offset, last.0)
            && listed_at(num, offset, plain.0)
            && appended_generation(num, generation)
    };
    let mut known = BTreeMap::new();
    let mut direct = |num: u32| *known.entry(num).or_insert_with(|| found(num));
    let mut check = added().chain(referred.iter().copied()).chain(numbers);
    Ok(check.all(|num| match new.xref().get(num) {
        // Its stream comes after whatever is left of earlier copies, and no
        // copy was appended on its own: not every reader looks into streams.
        Some(XrefEntry::Compressed { stream, .. }) => {
            direct(stream)
                && appended_generation(num, 0)
                && scan.last(num, &attached).is_none_or(|at| {
                    at < end && scan.last(stream, &attached).is_some_and(|s| at < s)
                })
        }
        Some(XrefEntry::InUse { .. }) => direct(num),
        // A cross-reference stream need not list itself.
        _ => scan.last(num, &attached).is_none_or(|at| {
            at >= end
                && !referred.contains(&num)
                && sections.iter().any(|s| s.trailer.is_none() && s.at == at)
        }),
    }))
}
