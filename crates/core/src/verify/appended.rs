//! Whether reading what updates appended after the signed bytes took
//! guesses: their cross-reference sections and trailers, and every object
//! appended or listed anew. What Quire had to guess at, another reader may
//! guess differently, so no rule can then say what the update shows.
//!
//! Each is read again with its own [`Diagnostics`], so a warning the signed
//! revision already had neither hides a new one nor counts against it.
//!
//! Some appended sections take no guess to read and still show another
//! reader other objects: an object number listed twice, or a hybrid table.
//! Those count as doubtful too, and so does anything that isn't written the
//! plain way, since a reader less forgiving than Quire may rebuild the file
//! by scanning it. The appended bytes must be nothing but those sections, the
//! objects they list, white space and comments, so that no scanner comes
//! across a header another one passes over.

use std::collections::{BTreeMap, BTreeSet};

use super::reach::refs;
use super::settled::looked_ahead;
use crate::document::Document;
use crate::error::{Diagnostics, Result, WarningCode};
use crate::filters;
use crate::lexer::{Lexer, Token, is_whitespace};
use crate::limits::Limits;
use crate::object::{Dict, ObjId, Object, StreamData};
use crate::objstm;
use crate::parser::Parser;
use crate::xref::{self, XrefEntry};

/// Warnings kept per code. The newest cross-reference sections are read
/// first, so theirs are among them.
const KEPT: usize = 100;

const STARTXREF: &[u8] = b"startxref";

/// Warnings that can't change what any reader makes of an update.
fn harmless(code: WarningCode) -> bool {
    match code {
        // About where `%PDF-` is, at the very start of the signed bytes; an
        // update can't cause either.
        WarningCode::HeaderOffset | WarningCode::MissingHeader => true,
        // Says the file is encrypted, not that anything was guessed.
        WarningCode::Decrypted => true,
        _ => false,
    }
}

/// Whether the entry of `num` in `new` is one the signed revision `old`
/// didn't have, so that what it points at was appended.
pub(super) fn entry_added(old: &Document, new: &Document, num: u32) -> bool {
    let (old, new) = (old.xref(), new.xref());
    match new.get(num) {
        None | Some(XrefEntry::Free) => false,
        Some(entry) => {
            old.get(num) != Some(entry)
                || matches!(entry, XrefEntry::Compressed { stream, .. }
                    if old.get(stream) != new.get(stream))
        }
    }
}

/// Whether the cross-reference sections after byte `end` were read with
/// guesses.
fn warned(data: &[u8], end: usize, limits: &Limits) -> bool {
    let read = |bytes: &[u8]| {
        let mut diag = Diagnostics::new(false, KEPT);
        xref::load(bytes, limits, &mut diag).map(|_| diag)
    };
    let (Ok(before), Ok(after)) = (read(data.get(..end).unwrap_or(data)), read(data)) else {
        return true;
    };
    let here = |o: u64| usize::try_from(o).is_ok_and(|o| o >= end);
    after
        .warnings()
        .iter()
        .any(|w| !harmless(w.code) && w.offset.is_some_and(here))
        // An update's trailer may point back, at an `/XRefStm` say.
        || after.counts().iter().any(|(code, n)| {
            !harmless(*code) && *n > before.counts().get(code).copied().unwrap_or(0)
        })
}

/// Readers hold objects in an array, and give up on a `/Size` past this.
const MAX_SIZE: u64 = 1 << 23;

/// An appended cross-reference section.
pub(super) struct Section {
    /// Where it starts.
    pub(super) at: usize,
    /// Where a classic one has its `trailer` keyword.
    pub(super) trailer: Option<usize>,
    /// Where its `%%EOF` ends.
    after: usize,
    /// Where its own table says objects are.
    entries: Vec<(usize, ObjId)>,
}

/// What updates appended.
#[derive(Default)]
pub(super) struct Appended {
    pub(super) sections: Vec<Section>,
    /// Every object, listed still or replaced since, by where it starts.
    pub(super) objects: BTreeMap<usize, (ObjId, Object)>,
}

/// Whether a trailer or cross-reference stream dictionary names the signed
/// catalog and encryption: a reader that rebuilds the file may take any.
fn same_root(dict: &Dict, signed: &Dict) -> bool {
    [&b"Root"[..], b"Encrypt"]
        .iter()
        .all(|key| dict.get(key) == signed.get(key))
}

/// Where the last `startxref` says a section is.
pub(super) fn last_section(data: &[u8]) -> Option<usize> {
    let at = data
        .windows(STARTXREF.len())
        .rposition(|w| w == STARTXREF)?;
    let mut lex = Lexer::new(data);
    lex.set_pos(at.saturating_add(STARTXREF.len()));
    match lex.next_token(&mut Diagnostics::new(false, 1)) {
        Ok(Token::Integer(n)) => usize::try_from(n).ok(),
        _ => None,
    }
}

/// White space and comments, as every reader takes them: no NUL or form
/// feed, which some don't.
pub(super) fn gap(data: &[u8], mut at: usize) -> usize {
    loop {
        match data.get(at) {
            Some(b' ' | b'\t' | b'\r' | b'\n') => at = at.saturating_add(1),
            Some(b'%') => {
                while data.get(at).is_some_and(|b| !matches!(b, b'\r' | b'\n')) {
                    at = at.saturating_add(1);
                }
            }
            _ => return at,
        }
    }
}

/// Digits without a leading zero, no more of them than an offset has.
fn plain_number(digits: &[u8]) -> bool {
    matches!(digits.len(), 1..=10)
        && digits.iter().all(u8::is_ascii_digit)
        && (digits.len() == 1 || !digits.starts_with(b"0"))
}

/// Whether `N G obj` at `at` is a header every scanner sees: at the start of
/// a line, so in no comment, and spelled with single spaces.
pub(super) fn plain_header(data: &[u8], at: usize) -> bool {
    let start = at
        .checked_sub(1)
        .is_none_or(|i| matches!(data.get(i), Some(b'\r' | b'\n')));
    let mut p = Plain(data, at);
    let mut spelled = || {
        p.number()?;
        p.word(b" ")?;
        p.number()?;
        p.word(b" obj")?;
        let next = *p.rest().first()?;
        (is_whitespace(next) || b"<[(/".contains(&next)).then_some(())
    };
    start && spelled().is_some()
}

/// Whether the dictionary that follows `at` shows every reader the same
/// numbers: each plain, and no NUL or form feed between its parts.
fn plain_dict(data: &[u8], at: usize) -> bool {
    let mut lex = Lexer::new(data);
    lex.set_pos(at);
    let mut diag = Diagnostics::new(false, 1);
    let mut depth = 0usize;
    loop {
        let from = lex.pos();
        lex.skip_whitespace();
        let start = lex.pos();
        let between = data.get(from..start).unwrap_or_default();
        if between.iter().any(|b| matches!(b, b'\0' | b'\x0c')) {
            return false;
        }
        match lex.next_token(&mut diag) {
            Ok(Token::DictOpen) => depth = depth.saturating_add(1),
            Ok(Token::DictClose) if depth <= 1 => return true,
            Ok(Token::DictClose) => depth = depth.saturating_sub(1),
            Ok(Token::Integer(_) | Token::Real(_)) => {
                if !data.get(start..lex.pos()).is_some_and(plain_number) {
                    return false;
                }
            }
            Ok(Token::Eof) | Err(_) => return false,
            Ok(_) => {}
        }
    }
}

/// A place in the file, moved past what is written the plain way.
struct Plain<'a>(&'a [u8], usize);

impl Plain<'_> {
    fn rest(&self) -> &[u8] {
        self.0.get(self.1..).unwrap_or_default()
    }

    fn skip(&mut self, f: impl Fn(u8) -> bool) -> Option<usize> {
        let n = self.rest().iter().take_while(|b| f(**b)).count();
        self.1 = self.1.saturating_add(n);
        (n > 0).then_some(n)
    }

    /// White space other than NUL and form feed, which some readers don't
    /// take for it.
    fn space(&mut self) -> Option<usize> {
        self.skip(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
    }

    /// [`Plain::space`] with a line end in it.
    fn line_end(&mut self) -> Option<()> {
        let from = self.1;
        self.space()?;
        let found = self.0.get(from..self.1)?;
        found
            .iter()
            .any(|b| matches!(b, b'\r' | b'\n'))
            .then_some(())
    }

    fn number(&mut self) -> Option<u64> {
        let from = self.1;
        self.skip(|b| b.is_ascii_digit())?;
        let digits = self.0.get(from..self.1).filter(|d| plain_number(d))?;
        std::str::from_utf8(digits).ok()?.parse().ok()
    }

    fn word(&mut self, word: &[u8]) -> Option<()> {
        self.rest().starts_with(word).then(|| {
            self.1 = self.1.saturating_add(word.len());
        })
    }

    /// Entries of 20 bytes, as in ISO 32000-2 7.5.4.
    fn entry(&mut self) -> Option<()> {
        let e = self.rest().first_chunk::<20>()?;
        let ok = e.iter().enumerate().all(|(i, &b)| match i {
            10 | 16 => b == b' ',
            17 => matches!(b, b'n' | b'f'),
            18 => matches!(b, b' ' | b'\r'),
            19 => b == b'\n' || (b == b'\r' && e[18] == b' '),
            _ => b.is_ascii_digit(),
        });
        self.1 = self.1.saturating_add(20);
        ok.then_some(())
    }
}

/// The subsections of the classic table whose `xref` keyword `p` is at,
/// leaving `p` at `trailer`.
fn table(p: &mut Plain<'_>) -> Option<Vec<(u64, u64)>> {
    let mut ranges = Vec::new();
    p.word(b"xref")?;
    p.line_end()?;
    while !p.rest().starts_with(b"trailer") {
        let first = p.number()?;
        p.word(b" ")?;
        let count = p.number()?;
        p.line_end()?;
        // PDF.js takes a subsection that starts at 1 with a free entry to
        // start at 0.
        // Object 0 is free, and some give up on a table that says otherwise.
        let kind = p.rest().get(17).filter(|_| count > 0);
        if matches!((first, kind), (1, Some(b'f')) | (0, Some(b'n'))) {
            return None;
        }
        for _ in 0..count {
            p.entry()?;
        }
        p.space();
        ranges.push((first, count));
    }
    Some(ranges)
}

/// The dictionary of the cross-reference stream at `p`, leaving `p` after it,
/// and its `/Index` ranges.
fn stream_dict(
    p: &mut Plain<'_>,
    limits: &Limits,
    diag: &mut Diagnostics,
) -> Option<(Dict, Vec<(u64, u64)>)> {
    let mut parser = Parser::new(p.0, limits, diag);
    let parsed = parser.parse_indirect(p.1, &mut |_| None);
    p.1 = parser.pos();
    let Ok((_, Object::Stream(stream))) = parsed else {
        return None;
    };
    let dict = stream.dict;
    if dict.get(b"Type").and_then(Object::as_name) != Some(b"XRef") {
        return None;
    }
    // Widths every reader reads alike.
    let Some(Object::Array(w)) = dict.get(b"W") else {
        return None;
    };
    let widths: Vec<i64> = w.iter().filter_map(Object::as_integer).collect();
    if !matches!(widths[..], [0 | 1, 1..=8, 0..=4]) {
        return None;
    }
    let number = |o: &Object| o.as_integer().and_then(|n| u64::try_from(n).ok());
    let ranges = match dict.get(b"Index") {
        None => vec![(0, number(dict.get(b"Size")?)?)],
        Some(Object::Array(items)) if items.len() % 2 == 0 => items
            .as_chunks::<2>()
            .0
            .iter()
            .map(|[first, count]| Some((number(first)?, number(count)?)))
            .collect::<Option<Vec<_>>>()?,
        Some(_) => return None,
    };
    // Every entry is of a type there is, and there are as many as said, or
    // some readers give up on the table.
    let StreamData::Raw { offset, len } = stream.data else {
        return None;
    };
    let raw = p.0.get(offset..offset.checked_add(len)?)?;
    let rows = filters::decode(raw, &dict, limits.max_stream_decoded, offset, diag).ok()?;
    let row = widths.iter().sum::<i64>();
    let rows = rows.chunks(usize::try_from(row).ok()?);
    let count = ranges.iter().try_fold(0u64, |n, r| n.checked_add(r.1))?;
    let typed = widths.first() == Some(&1);
    let zero = ranges.first().is_some_and(|r| r.0 == 0 && r.1 > 0);
    if rows.len() as u64 != count
        || !diag.counts().is_empty()
        || rows
            .clone()
            .any(|r| r.len() as i64 != row || (typed && r.first() > Some(&2)))
        || (zero && !(typed && rows.clone().next().is_some_and(|r| r.first() == Some(&0))))
    {
        return None;
    }
    Some((dict, ranges))
}

/// Whether a reader could take what is at `at` for a cross-reference
/// section.
fn looks_like_section(data: &[u8], at: usize) -> bool {
    let mut lex = Lexer::new(data);
    lex.set_pos(at);
    lex.skip_whitespace();
    let mut diag = Diagnostics::new(false, 1);
    let mut next = || lex.next_token(&mut diag);
    match next() {
        Ok(Token::Keyword(word)) => word.starts_with(b"xref"),
        Ok(Token::Integer(_)) => {
            matches!(next(), Ok(Token::Integer(_))) && matches!(next(), Ok(Token::Keyword(b"obj")))
        }
        _ => false,
    }
}

/// Follow the cross-reference chain through the sections that start after
/// byte `end`, the newest first. `None` if readers may differ on what one of
/// them says (an object listed twice; a hybrid table, which by design shows
/// other objects to a reader without cross-reference streams), if one can't
/// be read or isn't written the plain way, if one names another catalog or
/// encryption than the signed trailer, or if the chain loops or doesn't end
/// where the signed one starts.
fn one_reading(
    old: &Document,
    new: &Document,
    end: usize,
    limits: &Limits,
    budget: &mut u64,
) -> Option<Vec<Section>> {
    let data = new.data();
    let shift = new.xref().header_offset;
    let highest = old.xref().entries.keys().next_back().copied().unwrap_or(0);
    let signed = old.trailer();
    let max_size = signed
        .get(b"Size")
        .and_then(Object::as_integer)
        .and_then(|n| u64::try_from(n).ok())
        .map_or(MAX_SIZE, |n| n.max(MAX_SIZE));
    let mut diag = Diagnostics::new(false, KEPT);
    let last = data
        .windows(STARTXREF.len())
        .rposition(|w| w == STARTXREF)?;
    let mut p = Plain(data, last.saturating_add(STARTXREF.len()));
    p.line_end()?;
    let mut next = Some(p.number()?);
    let mut sections = Vec::new();
    let mut seen = BTreeSet::new();
    let mut left = limits.max_xref_sections;
    while let Some(offset) = next {
        let offset = usize::try_from(offset).ok()?;
        let starts = |at: usize| {
            data.get(at..).is_some_and(|d| {
                d.starts_with(b"xref") || d.first().is_some_and(u8::is_ascii_digit)
            })
        };
        // As the reader does for junk before `%PDF-`. Others only count
        // from the header, and must find no other section there.
        let from = if starts(offset) {
            if shift > 0 && looks_like_section(data, offset.saturating_add(shift)) {
                return None;
            }
            offset
        } else {
            offset.saturating_add(shift)
        };
        // Where the section is, not where the offset points: white space and
        // comments at the end of the signed bytes lead into the update.
        let mut lex = Lexer::new(data);
        lex.set_pos(from);
        lex.skip_whitespace();
        let at = lex.pos();
        if at < end {
            let same = last_section(data.get(..end)?) == Some(offset);
            return (same || sections.is_empty()).then_some(sections);
        }
        left = left.checked_sub(1)?;
        let inside = |i: usize| data.get(i).is_some_and(u8::is_ascii_digit);
        if !seen.insert(at)
            || !spend(budget)
            || at != from
            || !starts(at)
            || (inside(at) && at.checked_sub(1).is_some_and(inside))
        {
            return None;
        }
        let mut p = Plain(data, at);
        let (dict, mut ranges, trailer) = if p.rest().starts_with(b"xref") {
            let ranges = table(&mut p)?;
            let trailer = p.1;
            let mut parser = Parser::new(data, limits, &mut diag);
            parser.set_pos(trailer.saturating_add(7));
            let Ok(Object::Dict(dict)) = parser.parse_object() else {
                return None;
            };
            p.1 = parser.pos();
            if !plain_dict(data, trailer.saturating_add(7)) {
                return None;
            }
            // Some readers find `<<` only after white space.
            let mut between = Plain(data, trailer.saturating_add(7));
            between.space();
            between.word(b"<<")?;
            (dict, ranges, Some(trailer))
        } else {
            let (dict, ranges) = stream_dict(&mut p, limits, &mut diag)?;
            if !plain_dict(data, at) {
                return None;
            }
            (dict, ranges, None)
        };
        // No number twice, and /Size above them all and those signed: a
        // reader ignores objects past it.
        ranges.sort_unstable();
        let mut free_from = 0;
        for (first, count) in ranges {
            if count == 0 {
                continue;
            }
            if first < free_from || count > *budget {
                return None;
            }
            *budget = budget.saturating_sub(count);
            free_from = first.checked_add(count)?;
        }
        let size = u64::try_from(dict.get(b"Size")?.as_integer()?).ok()?;
        if size < free_from
            || size <= u64::from(highest)
            || size > max_size
            || dict.get(b"XRefStm").is_some()
            || !same_root(&dict, signed)
        {
            return None;
        }
        // iText puts its name in a comment here.
        p.1 = gap(data, p.1);
        if sections.is_empty() && p.1 != last {
            return None;
        }
        p.word(STARTXREF)?;
        p.line_end()?;
        let stated = usize::try_from(p.number()?).ok()?;
        p.line_end()?;
        p.word(b"%%EOF")?;
        if stated != at && stated.checked_add(shift) != Some(at) {
            return None;
        }
        let (local, _) = xref::read_section(data, at, limits, &mut diag).ok()?;
        let entries = local.into_iter().filter_map(|(num, entry)| match entry {
            XrefEntry::InUse { offset, generation } => Some((offset, ObjId::new(num, generation))),
            _ => None,
        });
        sections.push(Section {
            at,
            trailer,
            after: p.1,
            entries: entries.collect(),
        });
        next = match dict.get(b"Prev") {
            None => None,
            Some(prev) => Some(u64::try_from(prev.as_integer()?).ok()?),
        };
    }
    // Appended sections that lead to no signed one.
    sections.is_empty().then_some(sections)
}

/// Whether an object read with `diag` was read without guesses, and its
/// references name the generations the file now has.
fn clean(new: &Document, obj: &Object, diag: &Diagnostics) -> bool {
    let mut ok = diag.counts().keys().all(|c| harmless(*c));
    refs(obj, &mut |to| {
        ok &= new.generation(to.num).is_none_or(|g| g == to.generation);
    });
    ok
}

/// The bytes it took to parse the object at `offset`, stream data aside, if
/// it reads cleanly as `id`.
fn direct(new: &Document, id: ObjId, offset: usize, limits: &Limits) -> Option<usize> {
    let read = |at: usize| {
        let mut diag = Diagnostics::new(false, KEPT);
        let mut length = |r: ObjId| new.get(r).ok().and_then(Object::as_integer);
        let mut parser = Parser::new(new.data(), limits, &mut diag);
        let parsed = parser.parse_indirect(at, &mut length);
        let size = looked_ahead(new.data(), parser.pos()).saturating_sub(at);
        parsed.map(|p| (p, size, diag))
    };
    // As the reader does for junk before `%PDF-`.
    let shift = new.xref().header_offset;
    let found = read(offset).or_else(|e| match offset.checked_add(shift) {
        Some(at) if shift > 0 => read(at),
        _ => Err(e),
    });
    let ((found, obj), size, diag) = found.ok()?;
    let data = match &obj {
        Object::Stream(s) => match s.data {
            StreamData::Raw { len, .. } => len,
            _ => 0,
        },
        _ => 0,
    };
    (found == id && clean(new, &obj, &diag)).then_some(size.saturating_sub(data))
}

fn spend(budget: &mut u64) -> bool {
    let left = *budget > 0;
    *budget = budget.saturating_sub(1);
    left
}

/// Every object appended after byte `end`. `None` unless what is there is
/// the sections, objects their tables list, white space and comments, or if
/// one of those objects takes guesses to read.
fn tile(
    old: &Document,
    new: &Document,
    end: usize,
    sections: &[Section],
    limits: &Limits,
    budget: &mut u64,
) -> Option<BTreeMap<usize, (ObjId, Object)>> {
    let data = new.data();
    let shift = new.xref().header_offset;
    let mut listed = BTreeSet::new();
    for &(offset, id) in sections.iter().flat_map(|s| &s.entries) {
        listed.insert((offset, id));
        listed.insert((offset.saturating_add(shift), id));
    }
    let starts: BTreeMap<usize, &Section> = sections.iter().map(|s| (s.at, s)).collect();
    let mut objects = BTreeMap::new();
    let mut seen = 0usize;
    let mut at = gap(data, end);
    while at < data.len() {
        let section = starts.get(&at);
        seen = seen.saturating_add(usize::from(section.is_some()));
        if let Some(s) = section
            && s.trailer.is_some()
        {
            at = gap(data, s.after);
            continue;
        }
        if !spend(budget) || !plain_header(data, at) {
            return None;
        }
        let mut diag = Diagnostics::new(false, KEPT);
        let mut length = |r: ObjId| new.get(r).ok().and_then(Object::as_integer);
        let mut parser = Parser::new(data, limits, &mut diag);
        let (id, obj) = parser.parse_indirect(at, &mut length).ok()?;
        let after = section.map_or(parser.pos(), |s| s.after);
        if !(section.is_some() || listed.contains(&(at, id))) || !clean(new, &obj, &diag) {
            return None;
        }
        if let Object::Stream(s) = &obj {
            // A reader that doesn't go by `/Length` would stop there. A
            // cross-reference stream no section uses (some signing tools
            // write one beside a table) is a trailer to some.
            let early = new.raw(s).ok()?.windows(9).any(|w| w == b"endstream");
            let kind = s.dict.get(b"Type");
            let is_xref = kind.and_then(Object::as_name) == Some(b"XRef");
            if early
                || matches!(kind, Some(Object::Ref(_)))
                || (is_xref && !same_root(&s.dict, old.trailer()))
            {
                return None;
            }
        }
        objects.insert(at, (id, new.decrypted(id, obj)));
        at = gap(data, after);
    }
    (seen == sections.len()).then_some(objects)
}

/// What `new` appended to `old`, its first `end` bytes. `None` if reading it
/// needed guesses, or is more than `budget` lets us read.
pub(super) fn read(
    old: &Document,
    new: &Document,
    end: usize,
    limits: &Limits,
    budget: &mut u64,
) -> Result<Option<Appended>> {
    let shift = new.xref().header_offset;
    if warned(new.data(), end, limits) {
        return Ok(None);
    }
    let Some(sections) = one_reading(old, new, end, limits, budget) else {
        return Ok(None);
    };
    let Some(objects) = tile(old, new, end, &sections, limits, budget) else {
        return Ok(None);
    };
    // Entries that share bytes are a guess in themselves, and would have
    // the same bytes read once for each.
    let mut offsets = BTreeSet::new();
    // Entries at different places can still read the same bytes. Objects
    // don't overlap, so parsing far more than there is means some do.
    let mut read = 0usize;
    let mut streams: BTreeMap<u32, Vec<(u32, u32)>> = BTreeMap::new();
    for (&num, &entry) in &new.xref().entries {
        if !entry_added(old, new, num) {
            continue;
        }
        match entry {
            XrefEntry::InUse { offset, generation } => {
                // Appended objects were read above.
                if offset >= end {
                    let found = objects
                        .get(&offset)
                        .or_else(|| objects.get(&offset.saturating_add(shift)));
                    if found.is_none_or(|(id, _)| *id != ObjId::new(num, generation)) {
                        return Ok(None);
                    }
                    continue;
                }
                if !spend(budget) || !offsets.insert(offset) {
                    return Ok(None);
                }
                let Some(size) = direct(new, ObjId::new(num, generation), offset, limits) else {
                    return Ok(None);
                };
                read = read.saturating_add(size);
                if read > new.data().len().saturating_mul(2) {
                    return Ok(None);
                }
            }
            XrefEntry::Compressed { stream, index } => {
                streams.entry(stream).or_default().push((num, index));
            }
            XrefEntry::Free => {}
        }
    }
    // Decoded bytes parsed, over all object streams.
    let mut unpacked = 0u64;
    for (stream, members) in streams {
        let Object::Stream(s) = new.get(ObjId::new(stream, 0))? else {
            return Ok(None);
        };
        if s.dict.get(b"Type").and_then(Object::as_name) != Some(b"ObjStm") {
            return Ok(None);
        }
        let before = new.warning_counts();
        let decoded = new.decoded(s)?;
        let mut diag = Diagnostics::new(false, KEPT);
        let header = objstm::read_header(&decoded, &s.dict, &mut diag)?;
        if new.warning_counts() != before || !diag.counts().is_empty() {
            return Ok(None);
        }
        let mut offsets = BTreeSet::new();
        let mut read = 0usize;
        for (num, index) in members {
            let found = usize::try_from(index)
                .ok()
                .and_then(|i| header.get(i))
                .filter(|e| e.num == num);
            let Some(found) = found else {
                return Ok(None);
            };
            if !spend(budget) || !offsets.insert(found.offset) {
                return Ok(None);
            }
            let mut diag = Diagnostics::new(false, KEPT);
            let mut parser = Parser::new(&decoded, limits, &mut diag);
            parser.set_pos(found.offset);
            let Ok(obj) = parser.parse_object() else {
                return Ok(None);
            };
            let size = parser.pos().saturating_sub(found.offset);
            // PDF.js reads a member no further than where the next one
            // starts.
            let next = usize::try_from(index)
                .ok()
                .and_then(|i| header.get(i.saturating_add(1)));
            if next.is_some_and(|n| n.offset < parser.pos()) {
                return Ok(None);
            }
            read = read.saturating_add(size);
            unpacked = unpacked.saturating_add(size as u64);
            if read > decoded.len().saturating_mul(2)
                || unpacked > limits.max_total_decoded
                || !clean(new, &obj, &diag)
            {
                return Ok(None);
            }
        }
    }
    Ok(Some(Appended { sections, objects }))
}
