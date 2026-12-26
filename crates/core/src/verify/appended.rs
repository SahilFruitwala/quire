//! Whether reading what updates appended after the signed bytes took
//! guesses: their cross-reference sections and trailers, and every object
//! whose entry is new or differs. What Quire had to guess at, another reader
//! may guess differently, so no rule can then say what the update shows.
//!
//! Each is read again with its own [`Diagnostics`], so a warning the signed
//! revision already had neither hides a new one nor counts against it.
//!
//! Some appended sections take no guess to read and still show another
//! reader other objects: an object number listed twice, or a hybrid table.
//! Those count as doubtful too.

use std::collections::{BTreeMap, BTreeSet};

use super::reach::refs;
use crate::document::Document;
use crate::error::{Diagnostics, Result, WarningCode};
use crate::lexer::{Lexer, Token};
use crate::limits::Limits;
use crate::object::{Dict, ObjId, Object, StreamData};
use crate::objstm;
use crate::parser::Parser;
use crate::xref::{self, XrefEntry};

/// Warnings kept per code. The newest cross-reference sections are read
/// first, so theirs are among them.
const KEPT: usize = 100;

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
fn entry_added(old: &Document, new: &Document, num: u32) -> bool {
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
fn sections(data: &[u8], end: usize, limits: &Limits) -> bool {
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

fn integer(lex: &mut Lexer<'_>, diag: &mut Diagnostics) -> Option<u64> {
    match lex.next_token(diag).ok()? {
        Token::Integer(n) => u64::try_from(n).ok(),
        _ => None,
    }
}

/// The trailer of the classic table whose `xref` keyword `lex` has just
/// passed, or `None` if it lists an object twice or can't be read.
fn table(
    mut lex: Lexer<'_>,
    limits: &Limits,
    diag: &mut Diagnostics,
    budget: &mut u64,
) -> Option<Dict> {
    let mut listed = BTreeSet::new();
    loop {
        let first = match lex.next_token(diag).ok()? {
            Token::Keyword(b"trailer") => break,
            Token::Integer(n) => u32::try_from(n).ok()?,
            _ => return None,
        };
        // A count beyond the data stops at its end.
        for i in 0..integer(&mut lex, diag)? {
            integer(&mut lex, diag)?;
            integer(&mut lex, diag)?;
            let Token::Keyword(b"n" | b"f") = lex.next_token(diag).ok()? else {
                return None;
            };
            let num = u32::try_from(i).ok().and_then(|i| first.checked_add(i))?;
            if !spend(budget) || !listed.insert(num) {
                return None;
            }
        }
    }
    let mut parser = Parser::new(lex.data(), limits, diag);
    parser.set_pos(lex.pos());
    match parser.parse_object() {
        Ok(Object::Dict(trailer)) => Some(trailer),
        _ => None,
    }
}

/// The dictionary of the cross-reference stream at `at`, or `None` if its
/// `/Index` ranges overlap or it can't be read.
fn stream_dict(
    data: &[u8],
    at: usize,
    limits: &Limits,
    diag: &mut Diagnostics,
    budget: &mut u64,
) -> Option<Dict> {
    let parsed = Parser::new(data, limits, diag).parse_indirect(at, &mut |_| None);
    let Ok((_, Object::Stream(stream))) = parsed else {
        return None;
    };
    let dict = stream.dict;
    if dict.get(b"Type").and_then(Object::as_name) != Some(b"XRef") {
        return None;
    }
    let number = |o: &Object| o.as_integer().and_then(|n| u64::try_from(n).ok());
    let mut ranges = match dict.get(b"Index") {
        None => vec![(0, number(dict.get(b"Size")?)?)],
        Some(Object::Array(items)) if items.len() % 2 == 0 => items
            .as_chunks::<2>()
            .0
            .iter()
            .map(|[first, count]| Some((number(first)?, number(count)?)))
            .collect::<Option<_>>()?,
        Some(_) => return None,
    };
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
    Some(dict)
}

/// Follow the cross-reference chain through the sections that start after
/// byte `end`. `None` if readers may differ on what one of them says (an
/// object listed twice; a hybrid table, which by design shows other objects
/// to a reader without cross-reference streams), if one can't be read, or if
/// the chain loops.
fn one_reading(data: &[u8], end: usize, limits: &Limits, budget: &mut u64) -> Option<()> {
    let mut diag = Diagnostics::new(false, KEPT);
    let keyword = b"startxref";
    let last = data.windows(keyword.len()).rposition(|w| w == keyword)?;
    let mut lex = Lexer::new(data);
    lex.set_pos(last.saturating_add(keyword.len()));
    let mut next = Some(integer(&mut lex, &mut diag)?);
    let mut seen = BTreeSet::new();
    let mut left = limits.max_xref_sections;
    while let Some(offset) = next {
        lex.set_pos(usize::try_from(offset).ok()?);
        // Where the section is, not where the offset points: white space and
        // comments at the end of the signed bytes lead into the update.
        lex.skip_whitespace();
        let at = lex.pos();
        if at < end {
            break;
        }
        left = left.checked_sub(1)?;
        if !seen.insert(at) || !spend(budget) {
            return None;
        }
        let dict = if lex.starts_with(b"xref") {
            lex.set_pos(at.saturating_add(4));
            table(lex.clone(), limits, &mut diag, budget)?
        } else {
            stream_dict(data, at, limits, &mut diag, budget)?
        };
        if dict.get(b"XRefStm").is_some() {
            return None;
        }
        next = match dict.get(b"Prev") {
            None => None,
            Some(prev) => Some(u64::try_from(prev.as_integer()?).ok()?),
        };
    }
    Some(())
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
        let size = parser.pos().saturating_sub(at);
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

/// Whether what `new` appended to `old`, its first `end` bytes, needed
/// guesses, or is more than `budget` lets us read.
pub(super) fn doubtful(
    old: &Document,
    new: &Document,
    end: usize,
    limits: &Limits,
    budget: &mut u64,
) -> Result<bool> {
    if sections(new.data(), end, limits) || one_reading(new.data(), end, limits, budget).is_none() {
        return Ok(true);
    }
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
                if !spend(budget) || !offsets.insert(offset) {
                    return Ok(true);
                }
                let Some(size) = direct(new, ObjId::new(num, generation), offset, limits) else {
                    return Ok(true);
                };
                read = read.saturating_add(size);
                if read > new.data().len().saturating_mul(2) {
                    return Ok(true);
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
            return Ok(true);
        };
        if s.dict.get(b"Type").and_then(Object::as_name) != Some(b"ObjStm") {
            return Ok(true);
        }
        let before = new.warning_counts();
        let decoded = new.decoded(s)?;
        let mut diag = Diagnostics::new(false, KEPT);
        let header = objstm::read_header(&decoded, &s.dict, &mut diag)?;
        if new.warning_counts() != before || !diag.counts().is_empty() {
            return Ok(true);
        }
        let mut offsets = BTreeSet::new();
        let mut read = 0usize;
        for (num, index) in members {
            let found = usize::try_from(index)
                .ok()
                .and_then(|i| header.get(i))
                .filter(|e| e.num == num);
            let Some(found) = found else {
                return Ok(true);
            };
            if !spend(budget) || !offsets.insert(found.offset) {
                return Ok(true);
            }
            let mut diag = Diagnostics::new(false, KEPT);
            let mut parser = Parser::new(&decoded, limits, &mut diag);
            parser.set_pos(found.offset);
            let Ok(obj) = parser.parse_object() else {
                return Ok(true);
            };
            let size = parser.pos().saturating_sub(found.offset);
            read = read.saturating_add(size);
            unpacked = unpacked.saturating_add(size as u64);
            if read > decoded.len().saturating_mul(2)
                || unpacked > limits.max_total_decoded
                || !clean(new, &obj, &diag)
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}
