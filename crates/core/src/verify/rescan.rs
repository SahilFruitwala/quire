//! What a reader that rebuilds a file would see. It ignores the
//! cross-reference table and scans for `N G obj`. Readers differ on which
//! headers they see (in comments, strings and stream data, or oddly spelled)
//! and on which of two wins, so nothing here depends on that: every appended
//! header must be one they all see, and an update must not show a scanner of
//! any kind other objects than the table does.

use std::collections::{BTreeMap, BTreeSet};

use super::appended::{Appended, entry_added, plain_header};
use super::{appended, charge, reach, settled, walk};
use crate::document::Document;
use crate::error::{Diagnostics, Result, WarningCode};
use crate::lexer::{Lexer, is_whitespace};
use crate::object::{Dict, ObjId, Object, Stream};
use crate::objstm::{self, ObjStmEntry};
use crate::parser::Parser;
use crate::xref::XrefEntry;

/// Headers and `trailer`s that may be half read at once.
const MAX_PENDING: usize = 64;
/// Bytes a reader may have to step over to find the last `startxref`.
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
    /// `None` when there is too much to tell apart, or a header readers may
    /// see different numbers in. White space and comments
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
        // The last number written with a sign, a point or an exponent. Some
        // take `4.0 +0 obj` for a header, of a number others don't see.
        let mut odd = None;
        let mut at = 0usize;
        while let Some((&b, rest)) = data.get(at..).and_then(<[u8]>::split_first) {
            let mut len = 1usize;
            let word = |w: &[u8]| data.get(at..).is_some_and(|d| d.starts_with(w));
            if b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.') {
                let part = |b: &&u8| b.is_ascii_digit() || b"+-.eE".contains(b);
                len = len.saturating_add(rest.iter().take_while(part).count());
                let number = data.iter().skip(at).take(len);
                if !number.clone().all(u8::is_ascii_digit) {
                    odd = Some(at);
                    // Some skip a line end between a sign and its number.
                    if !number.clone().any(u8::is_ascii_digit) {
                        at = at.saturating_add(len);
                        continue;
                    }
                }
                let value = number.fold(0u32, |n, d| {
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
                        if odd >= Some(from) {
                            return None;
                        }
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

    /// The headers of `num`: where each starts, its generation and whether it
    /// is plain.
    fn of(&self, num: u32) -> impl DoubleEndedIterator<Item = (usize, u64, bool)> + '_ {
        let num = u64::from(num);
        let from = self.headers.partition_point(|h| h.0 < num);
        let to = self.headers.partition_point(|h| h.0 <= num);
        let found = self.headers.get(from..to).unwrap_or_default().iter();
        found.map(|&(_, start)| {
            let at = (start >> LOW_BITS) as usize;
            (at, start & (PLAIN - 1), start & PLAIN != 0)
        })
    }

    /// Where the last header of `num` starts.
    fn last(&self, num: u32) -> Option<usize> {
        self.of(num).next_back().map(|h| h.0)
    }

    fn has(&self, num: u32, at: usize) -> bool {
        let (num, at) = (u64::from(num), at as u64);
        let found = self.headers.partition_point(|h| *h < (num, at << LOW_BITS));
        self.headers
            .get(found)
            .is_some_and(|h| h.0 == num && h.1 >> LOW_BITS == at)
    }
}

/// Readers look for `startxref` and `%%EOF` near the end of the file.
fn ends_well(data: &[u8]) -> bool {
    let last = |word: &[u8]| data.windows(word.len()).rposition(|w| w == word);
    let (Some(start), Some(eof)) = (last(b"startxref"), last(b"%%EOF")) else {
        return false;
    };
    let mut lex = Lexer::new(data);
    lex.set_pos(eof.saturating_add(5));
    lex.skip_whitespace();
    data.len().saturating_sub(start) <= MAX_TAIL && start < eof && lex.pos() == data.len()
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

fn is_type(dict: &Dict, name: &[u8]) -> bool {
    dict.get(b"Type").and_then(Object::as_name) == Some(name)
}

/// Whether a scan takes the stream for an object stream. Few others have
/// both keys, so a `/Type` readers may disagree on doesn't matter.
fn holds_objects(dict: &Dict) -> bool {
    is_type(dict, b"ObjStm") || (dict.get(b"N").is_some() && dict.get(b"First").is_some())
}

/// The data of an object or cross-reference stream, if every reader unpacks
/// it alike: stored or deflated, with nothing about that said indirectly, in
/// a real number or by a key only some know.
fn unpacked(doc: &Document, s: &Stream, budget: &mut u64) -> Result<Option<Vec<u8>>> {
    let deflate = |o: &Object| o.as_name() == Some(b"FlateDecode");
    let plain = |o: &Object| match o {
        Object::Null => true,
        Object::Dict(d) => d.iter().all(|(_, v)| matches!(v, Object::Integer(_))),
        _ => false,
    };
    let each = |key: &[u8], ok: &dyn Fn(&Object) -> bool| match s.dict.get(key) {
        None => true,
        Some(Object::Array(items)) => items.len() <= 1 && items.iter().all(ok),
        Some(o) => ok(o),
    };
    let abbreviated = |key: &&[u8]| s.dict.get(key).is_some();
    if !each(b"Filter", &deflate)
        || !each(b"DecodeParms", &plain)
        || [&b"F"[..], b"DP", b"FFilter"].iter().any(abbreviated)
    {
        return Ok(None);
    }
    let before = doc.warning_counts();
    let data = doc.decoded(s)?;
    let clean = charge(budget, data.len() / 64) && doc.warning_counts() == before;
    Ok(clean.then(|| data.to_vec()))
}

/// The members of an object stream every reader takes apart alike.
fn members(doc: &Document, s: &Stream, budget: &mut u64) -> Result<Option<Vec<ObjStmEntry>>> {
    let Some(decoded) = unpacked(doc, s, budget)? else {
        return Ok(None);
    };
    let mut diag = Diagnostics::new(false, 1);
    let members = objstm::read_header(&decoded, &s.dict, &mut diag)?;
    // Quire stops at a member it can't read; others go on.
    let count = s.dict.get(b"N").and_then(Object::as_integer);
    let all = count == i64::try_from(members.len()).ok() && diag.counts().is_empty();
    Ok((all && plain_members(&decoded, &s.dict, &members)).then_some(members))
}

/// Whether Quire can use every entry of a cross-reference stream in `len`
/// bytes. It takes the others for free ones; a reader that doesn't may set
/// off a rebuild when it loads one.
fn usable(dict: &Dict, rows: &[u8], len: usize) -> bool {
    let widths = match dict.get(b"W") {
        Some(Object::Array(w)) => w.iter().map(|o| match o {
            Object::Integer(n) => usize::try_from(*n).ok().filter(|n| *n <= 8),
            _ => None,
        }),
        _ => return false,
    };
    let Some(&[w0, w1, w2]) = widths.collect::<Option<Vec<_>>>().as_deref() else {
        return false;
    };
    let row = w0.saturating_add(w1).saturating_add(w2);
    let value = |b: &[u8]| b.iter().fold(0u64, |n, b| n << 8 | u64::from(*b));
    row > 0
        && rows.chunks_exact(row).all(|r| {
            let (kind, rest) = r.split_at_checked(w0).unwrap_or_default();
            let (at, generation) = rest.split_at_checked(w1).unwrap_or_default();
            match value(kind) {
                0 if w0 > 0 => true,
                0 | 1 => value(at) < len as u64 && value(generation) <= u64::from(u16::MAX),
                kind => kind == 2,
            }
        })
}

/// Whether a linearization dictionary, read from `at` to `after`, is where
/// readers expect it: the first object, and all that comes before the first
/// section. Some look for that after the first `endobj` of the file, in a
/// string or a comment too, and some only in its first 1,024 bytes.
fn linearized_plainly(data: &[u8], scan: &Scan, at: usize, after: usize) -> bool {
    let word = b"endobj";
    let head = data.get(..after.min(1024)).unwrap_or_default();
    let ends = head.windows(word.len()).position(|w| w == word);
    let lone = data.get(after..appended::gap(data, after));
    ends.map(|e| e.saturating_add(word.len())) == Some(after)
        && !head.contains(&0)
        && lone.is_some_and(|gap| gap.iter().all(|b| is_whitespace(*b)))
        && scan.headers.iter().all(|h| h.1 >> LOW_BITS >= at as u64)
}

/// Whether the shortcuts of a linearized file (ISO 32000-2 Annex F) lead to
/// the pages the page tree has: `/N` pages, the first one `/O`, the others
/// counted from object 1 by how many objects the hint table gives each. A
/// reader that takes them doesn't see what pages inherit, so nothing may be.
fn linearized_alike(doc: &Document, dict: &Dict, budget: &mut u64) -> Result<bool> {
    let number = |key: &[u8]| dict.get(key).and_then(Object::as_integer);
    let pages = doc.page_tree()?;
    let count = i64::try_from(pages.pages.len()).ok();
    let mut ids = pages.pages.iter().map(|p| p.id);
    let Some(first) = ids.next() else {
        return Ok(false);
    };
    if !charge(budget, pages.pages.len())
        || number(b"N") != count
        || number(b"O") != Some(i64::from(first.num))
        || !matches!(dict.get(b"P"), None | Some(Object::Integer(0)))
    {
        return Ok(false);
    }
    let own = [&b"Resources"[..], b"MediaBox"];
    let inheritable = [&b"Resources"[..], b"MediaBox", b"CropBox", b"Rotate"];
    let leaves: BTreeSet<ObjId> = pages.pages.iter().map(|p| p.id).collect();
    for id in &pages.nodes {
        let Some(node) = doc.get(*id)?.as_dict() else {
            return Ok(false);
        };
        let has = |key: &&[u8]| node.get(key).is_some();
        let alone = if leaves.contains(id) {
            own.iter().all(has)
        } else {
            !inheritable.iter().any(has)
        };
        if !alone {
            return Ok(false);
        }
    }
    let hint = match dict.get(b"H") {
        // Two more would say where the tables go on.
        Some(Object::Array(at)) if at.len() == 2 => at.first().and_then(Object::as_integer),
        _ => None,
    };
    let Some(hint) = hint.and_then(|at| usize::try_from(at).ok()) else {
        return Ok(false);
    };
    let mut diag = Diagnostics::new(false, 1);
    let mut length = |r: ObjId| doc.get(r).ok().and_then(Object::as_integer);
    let found = Parser::new(doc.data(), doc.limits(), &mut diag).parse_indirect(hint, &mut length);
    let Ok((id, stream)) = found else {
        return Ok(false);
    };
    let Object::Stream(stream) = doc.decrypted(id, stream) else {
        return Ok(false);
    };
    let Some(table) = unpacked(doc, &stream, budget)? else {
        return Ok(false);
    };
    // The least number of objects a page has, and the bits of what each has
    // more, which follow a header of 36 bytes.
    let Some(&[a, b, c, d, _, _, _, _, e, f]) = table.first_chunk::<10>() else {
        return Ok(false);
    };
    let least = u64::from(u32::from_be_bytes([a, b, c, d]));
    let width = u16::from_be_bytes([e, f]);
    if width > 32 {
        return Ok(false);
    }
    let bits = table.iter().skip(36);
    let mut bits = bits.flat_map(|b| (0..8).rev().map(move |i| u64::from(b >> i & 1)));
    let mut objects = || {
        let mut more = 0u64;
        for _ in 0..width {
            more = more << 1 | bits.next()?;
        }
        least.checked_add(more)
    };
    objects();
    let mut num = 1u64;
    Ok(ids.all(|id| {
        let same = u64::from(id.num) == num;
        num = objects().map_or(u64::MAX, |n| num.saturating_add(n));
        same
    }))
}

/// Whether the trailers, catalogs and object streams a scan finds in the
/// signed bytes, listed or not, name what the table does for the numbers in
/// `referred`.
fn signed_containers(
    scan: &Scan,
    old: &Document,
    new: &Document,
    end: usize,
    referred: &BTreeSet<u32>,
    budget: &mut u64,
) -> Result<bool> {
    let data = new.data();
    let root = old.trailer().get(b"Root");
    let other_trailer = |d: &Dict| {
        [b"Root".as_slice(), b"Encrypt"].iter().any(|key| {
            d.get(key)
                .is_some_and(|v| Some(v) != old.trailer().get(key))
        })
    };
    // Bytes parsed or searched: headers may lie in one another.
    let mut read = 0usize;
    for &at in scan.trailers.iter().filter(|at| **at < end) {
        let mut diag = Diagnostics::new(false, 1);
        let mut parser = Parser::new(data, new.limits(), &mut diag);
        parser.set_pos(at.saturating_add(7));
        let found = parser.parse_object();
        read = read.saturating_add(parser.pos().saturating_sub(at));
        if read > data.len().saturating_mul(2)
            || !found.is_ok_and(|o| {
                !reach::has_nul(&o) && o.as_dict().is_some_and(|d| !other_trailer(d))
            })
        {
            return Ok(false);
        }
    }
    for &(_, start) in &scan.headers {
        let at = (start >> LOW_BITS) as usize;
        if at >= end {
            continue;
        }
        let mut diag = Diagnostics::new(false, 1);
        let mut length = |r: ObjId| old.get(r).ok().and_then(Object::as_integer);
        let mut parser = Parser::new(data, new.limits(), &mut diag);
        let found = parser.parse_indirect(at, &mut length);
        let after = parser.pos();
        let mut size = settled::looked_ahead(data, after).saturating_sub(at);
        if let Ok((_, Object::Stream(s))) = &found
            && !(is_type(&s.dict, b"XRef") || holds_objects(&s.dict))
        {
            size = size.saturating_sub(settled::stepped_over(old, s));
        }
        read = read.saturating_add(size);
        if read > data.len().saturating_mul(2) || settled::searched_for_a_bracket(&diag) {
            return Ok(false);
        }
        // Some read a header or an object that Quire can't.
        let Ok((id, obj)) = found else {
            return Ok(false);
        };
        if reach::has_nul(&obj) {
            return Ok(false);
        }
        let Some(dict) = obj.as_dict() else { continue };
        // Given the length of the whole file, readers start from the section
        // after such a dictionary, not the last one.
        if dict.get(b"Linearized").is_some() {
            let whole = end.saturating_sub(new.xref().header_offset);
            let stated = match dict.get(b"L") {
                Some(Object::Integer(n)) => usize::try_from(*n).unwrap_or(usize::MAX),
                _ => usize::MAX,
            };
            let first = Some(appended::gap(data, after));
            let same = stated < whole
                || (whole == end
                    && stated == end
                    && appended::last_section(old.data()) == first
                    && matches!(obj, Object::Dict(_))
                    && linearized_plainly(data, scan, at, after)
                    && linearized_alike(old, dict, budget)?);
            if !same || !diag.counts().is_empty() {
                return Ok(false);
            }
        }
        let kind = dict.get(b"Type");
        let is_xref = matches!(obj, Object::Stream(_)) && is_type(dict, b"XRef");
        let misleads = match kind.and_then(Object::as_name) {
            Some(b"XRef") => other_trailer(dict),
            Some(b"Catalog") => Some(&Object::Ref(id)) != root,
            _ => matches!(kind, Some(Object::Ref(_))),
        };
        if misleads {
            return Ok(false);
        }
        if !is_xref && !holds_objects(dict) {
            continue;
        }
        // One parsed with a guess, such as a key given twice, reads
        // otherwise elsewhere.
        let Object::Stream(s) = new.decrypted(id, obj) else {
            return Ok(false);
        };
        if !diag.counts().is_empty() {
            return Ok(false);
        }
        if is_xref {
            let Some(rows) = unpacked(new, &s, budget)? else {
                return Ok(false);
            };
            if !usable(&s.dict, &rows, end) {
                return Ok(false);
            }
            continue;
        }
        let Some(members) = members(new, &s, budget)? else {
            return Ok(false);
        };
        if !charge(budget, members.len()) {
            return Ok(false);
        }
        // A later copy than the listed one would win.
        let earlier = |offset: usize| offset < at;
        let hides = members.iter().any(|m| {
            referred.contains(&m.num)
                && match new.xref().get(m.num) {
                    Some(XrefEntry::InUse { offset, .. }) => earlier(offset),
                    Some(XrefEntry::Compressed { stream, .. }) if stream != id.num => {
                        matches!(new.xref().get(stream),
                            Some(XrefEntry::InUse { offset, .. }) if earlier(offset))
                    }
                    Some(XrefEntry::Compressed { .. }) => false,
                    _ => true,
                }
        });
        if hides {
            return Ok(false);
        }
    }
    Ok(true)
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
        || !charge(budget, scan.headers.len())
        // Taken for a free entry: see `usable`.
        || old.warning_counts().contains_key(&WarningCode::BadXrefEntry)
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
    for id in old.object_ids() {
        let object = old.get(id)?;
        if reach::has_nul(object) {
            return Ok(false);
        }
        refer(object);
    }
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
        if !holds_objects(&s.dict) {
            continue;
        }
        let Some(members) = members(new, s, budget)? else {
            return Ok(false);
        };
        if !charge(budget, members.len()) {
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
    if !signed_containers(scan, old, new, end, &referred, budget)? {
        return Ok(false);
    }
    // Some readers take the first or the highest generation, not the last
    // header, so appended ones all have the listed object's.
    let appended_generation = |num: u32, generation: u16| {
        let tail = scan.of(num).rev();
        let mut tail = tail.take_while(|h| h.0 >= end);
        tail.all(|h| h.1 == u64::from(generation))
    };
    let Some(walked) = walk::objects(old) else {
        return Ok(false);
    };
    // Whether every scanner finds the listed object `num`: the last header,
    // and the last plain one if there is one, are where the table says, and
    // the first is in sight of those that skip strings and streams. Kept
    // by number: many objects share a stream, and a number many headers.
    let found = |num: u32| {
        // Loading an object that isn't there sets a rebuild off.
        let Some(last) = scan.of(num).next_back() else {
            return false;
        };
        let Some(XrefEntry::InUse { offset, generation }) = new.xref().get(num) else {
            return false;
        };
        let plain = scan.of(num).rfind(|h| h.2).unwrap_or(last);
        // Some take the highest generation, wherever it is.
        scan.of(num).all(|h| h.1 <= u64::from(generation))
            && u64::from(generation) == last.1
            && (last.0 >= end || walked.contains(&last.0))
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
                && scan
                    .last(num)
                    .is_none_or(|at| at < end && scan.last(stream).is_some_and(|s| at < s))
        }
        Some(XrefEntry::InUse { .. }) => direct(num),
        // A cross-reference stream need not list itself.
        _ => scan.last(num).is_none_or(|at| {
            at >= end
                && !referred.contains(&num)
                && sections.iter().any(|s| s.trailer.is_none() && s.at == at)
        }),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::OpenOptions;
    use crate::object::Name;

    /// The shortcuts of a linearized file have to lead to its own pages.
    #[test]
    fn linearization_that_leads_elsewhere() {
        let pdf = include_bytes!("../../../../tests/corpus/generated/linearized.pdf");
        let alike = |pdf: &[u8], key: &str, value: i64| {
            let doc = Document::open(pdf.to_vec(), OpenOptions::default()).unwrap();
            let mut diag = Diagnostics::new(false, 1);
            let mut parser = Parser::new(pdf, doc.limits(), &mut diag);
            let at = pdf.windows(5).position(|w| w == b"6 0 o").unwrap();
            let (_, obj) = parser.parse_indirect(at, &mut |_| None).unwrap();
            let mut dict = obj.as_dict().unwrap().clone();
            dict.insert(Name::from(key), Object::Integer(value));
            linearized_alike(&doc, &dict, &mut 1000).unwrap()
        };
        assert!(alike(pdf, "N", 3));
        let mut split = pdf.to_vec();
        let at = split.windows(11).position(|w| w == b"[ 570 130 ]");
        split[at.unwrap()..][..11].copy_from_slice(b"[570 9 9 9]");
        assert!(!alike(&split, "N", 3));
        for (key, value) in [("N", 2), ("O", 10), ("P", 1), ("H", 570)] {
            assert!(!alike(pdf, key, value), "/{key} {value}");
        }
        // A page that inherits.
        let mut heir = pdf.to_vec();
        let at = heir.windows(9).position(|w| w == b"/MediaBox");
        heir[at.unwrap() + 1] = b'm';
        assert!(!alike(&heir, "N", 3));
        // The least number of objects a page has.
        let mut other = pdf.to_vec();
        let table = other.windows(7).rposition(|w| w == b"stream\n");
        let hint = other[570..].windows(7).position(|w| w == b"stream\n");
        assert!(table > hint);
        other[570 + hint.unwrap() + 7 + 3] += 1;
        assert!(!alike(&other, "N", 3));
    }

    /// Some readers take the bytes after the first `endobj` for the section.
    #[test]
    fn linearization_that_readers_look_for_elsewhere() {
        let plainly = |before: &str, dict: &str, gap: &str| {
            let start = format!("%PDF-1.7\n{before}");
            let object = format!("6 0 obj\n<< /Linearized 1 {dict}>>\nendobj");
            let pdf = format!("{start}{object}{gap}xref");
            let scan = Scan::new(pdf.as_bytes(), 100).unwrap();
            let after = start.len() + object.len();
            linearized_plainly(pdf.as_bytes(), &scan, start.len(), after)
        };
        assert!(plainly("%\u{e2}\n", "", "\n  \n"));
        assert!(!plainly("%endobj xref\n", "", "\n"));
        assert!(!plainly("", "/X (endobj xref) ", "\n"));
        assert!(!plainly("", "%endobj\n", "\n"));
        assert!(!plainly("", "/X (\0) ", "\n"));
        assert!(!plainly("", "", "\n% xref\n"));
        assert!(!plainly("5 0 obj null endobj\n", "", "\n"));
        assert!(!plainly(&format!("%{}\n", "x".repeat(1024)), "", "\n"));
    }
}
