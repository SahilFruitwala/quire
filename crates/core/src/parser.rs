//! Object parser (ISO 32000-1 §7.3): direct objects and `N G obj … endobj`.
//!
//! Streams are located, never decoded (D13). An indirect `/Length` is
//! resolved through a caller-supplied callback; when it is missing or wrong
//! the parser scans for `endstream` and warns (lenient) or fails (strict).

use std::cell::Cell;

use crate::error::{Diagnostics, Error, LimitKind, Result, Warning, WarningCode};
use crate::lexer::{Lexer, Token, is_regular, is_whitespace};
use crate::limits::Limits;
use crate::object::{Dict, Name, ObjId, Object, Stream, StreamData};

/// Resolves an indirect `/Length` to its integer value, if possible.
pub type LengthResolver<'r> = dyn FnMut(ObjId) -> Option<i64> + 'r;

/// The last search of a whole file for `endstream`, shared by the parses of
/// it, so that many streams without one don't each search to the end of the
/// file: where it started, and what it found.
pub(crate) type EndstreamMemo = Cell<Option<(usize, Option<usize>)>>;

/// What one parse step produced.
enum Item<'a> {
    Obj(Object),
    DictClose,
    ArrayClose,
    /// A keyword that is not a value (`endobj`, `stream`, `R`, junk), with its start offset.
    Keyword(&'a [u8], usize),
    Eof,
}

/// Parser for PDF objects over a byte buffer.
pub struct Parser<'a, 'd> {
    lex: Lexer<'a>,
    limits: &'d Limits,
    diag: &'d mut Diagnostics,
    /// Reading a body that was cut short on purpose (D192): a key left
    /// without a value at the end of the data is dropped, not set to null.
    cut: bool,
    /// Kept across the parses of one file; only for all of its bytes.
    memo: Option<&'d EndstreamMemo>,
    /// The furthest byte looked at and then stepped back from, the bytes
    /// read a second time, and the bytes the memo saved reading: what
    /// [`Parser::bytes_read`] needs besides the cursor.
    ahead: usize,
    again: usize,
    spared: usize,
}

impl<'a, 'd> Parser<'a, 'd> {
    pub fn new(data: &'a [u8], limits: &'d Limits, diag: &'d mut Diagnostics) -> Self {
        Parser {
            lex: Lexer::new(data),
            limits,
            diag,
            cut: false,
            memo: None,
            ahead: 0,
            again: 0,
            spared: 0,
        }
    }

    /// Search for `endstream` through `memo`. The parser's data must be the
    /// whole file `memo` is kept for.
    pub(crate) fn remember(mut self, memo: &'d EndstreamMemo) -> Self {
        self.memo = Some(memo);
        self
    }

    /// Roughly the bytes read by this parser, which started at `from`.
    pub(crate) fn bytes_read(&self, from: usize) -> u64 {
        let read = self
            .ahead
            .max(self.lex.pos())
            .saturating_sub(from)
            .saturating_add(self.again)
            .saturating_sub(self.spared);
        u64::try_from(read).unwrap_or(u64::MAX)
    }

    /// Move the cursor back, keeping note of how far it got.
    fn rewind(&mut self, to: usize) {
        self.ahead = self.ahead.max(self.lex.pos());
        self.lex.set_pos(to);
    }

    /// The first `endstream` at or after `from`.
    fn find_endstream(&mut self, data: &[u8], from: usize) -> Option<usize> {
        const KEY: &[u8] = b"endstream";
        let Some(memo) = self.memo else {
            return find(data, from, KEY);
        };
        let (was, last) = memo.get().unwrap_or((usize::MAX, None));
        // What it found, and how far this call had to read for it.
        let (found, to) = if from >= was && last.is_none_or(|at| at >= from) {
            (last, from)
        } else {
            // Below the last start only the gap is new, though a match
            // starting in it can end past it.
            let gap = (from < was)
                .then(|| data.get(..was.saturating_add(KEY.len().saturating_sub(1))))
                .flatten();
            let hit = find(gap.unwrap_or(data), from, KEY);
            let found = hit.or(gap.and(last));
            memo.set(Some((from, found)));
            let end = if gap.is_some() { was } else { data.len() };
            (found, hit.unwrap_or(end))
        };
        let unread = found.unwrap_or(data.len()).saturating_sub(to);
        self.spared = self.spared.saturating_add(unread);
        found
    }

    pub fn pos(&self) -> usize {
        self.lex.pos()
    }

    pub fn set_pos(&mut self, pos: usize) {
        self.lex.set_pos(pos);
    }

    pub fn lexer(&mut self) -> &mut Lexer<'a> {
        &mut self.lex
    }

    pub fn diagnostics(&mut self) -> &mut Diagnostics {
        self.diag
    }

    fn warn(&mut self, code: WarningCode, offset: usize, msg: impl Into<Box<str>>) -> Result<()> {
        self.diag.warn(Warning::new(code, offset, msg))
    }

    /// Parse one direct object at the cursor (used for object streams and trailers).
    pub fn parse_object(&mut self) -> Result<Object> {
        let start = self.pos();
        match self.parse_item(0)? {
            Item::Obj(obj) => Ok(obj),
            Item::Eof => Err(Error::syntax(
                "expected an object, found end of data",
                start,
            )),
            Item::DictClose | Item::ArrayClose | Item::Keyword(..) => {
                Err(Error::syntax("expected an object", start))
            }
        }
    }

    fn parse_item(&mut self, depth: u32) -> Result<Item<'a>> {
        if depth > self.limits.max_nesting_depth {
            return Err(Error::limit(
                LimitKind::NestingDepth,
                format!(
                    "arrays/dictionaries nested deeper than {}",
                    self.limits.max_nesting_depth
                ),
            )
            .at(self.pos()));
        }
        let start = self.pos();
        let token = self.lex.next_token(self.diag)?;
        Ok(match token {
            Token::Eof => Item::Eof,
            Token::Integer(n) => Item::Obj(self.integer_or_ref(n)?),
            Token::Real(r) => Item::Obj(Object::Real(r)),
            Token::Name(n) => Item::Obj(Object::Name(n)),
            Token::String(s) => Item::Obj(Object::String(s)),
            Token::ArrayOpen => Item::Obj(self.parse_array(start, depth)?),
            Token::DictOpen => Item::Obj(Object::Dict(self.parse_dict(start, depth)?)),
            Token::ArrayClose => Item::ArrayClose,
            Token::DictClose => Item::DictClose,
            Token::Keyword(b"true") => Item::Obj(Object::Bool(true)),
            Token::Keyword(b"false") => Item::Obj(Object::Bool(false)),
            Token::Keyword(b"null") => Item::Obj(Object::Null),
            Token::Keyword(word) => Item::Keyword(word, start),
        })
    }

    /// After an integer, look ahead for `G R` to form a reference.
    fn integer_or_ref(&mut self, n: i64) -> Result<Object> {
        let save = self.pos();
        let mut probe = self.lex.clone();
        // Most integers are not followed by another: one byte tells, without
        // lexing two tokens ahead.
        probe.skip_whitespace();
        self.ahead = self.ahead.max(probe.pos());
        if !probe
            .peek_byte()
            .is_some_and(|b| matches!(b, b'0'..=b'9' | b'+' | b'-'))
        {
            return Ok(Object::Integer(n));
        }
        // The usual `0 R`, read directly; anything else is lexed below.
        if probe.peek_byte() == Some(b'0')
            && let Ok(num) = u32::try_from(n)
        {
            let mut zero = probe.clone();
            zero.set_pos(zero.pos().saturating_add(1));
            if zero.peek_byte().is_some_and(is_whitespace) {
                zero.skip_whitespace();
                if let Some([b'R', after @ ..]) = zero.data().get(zero.pos()..)
                    && after.first().is_none_or(|b| !is_regular(*b))
                {
                    self.lex.set_pos(zero.pos().saturating_add(1));
                    return Ok(Object::Ref(ObjId::new(num, 0)));
                }
            }
        }
        // Lookahead must not emit warnings, so use a throwaway sink.
        let mut scratch = Diagnostics::new(false, 0);
        let ahead = (
            probe.next_token(&mut scratch),
            probe.next_token(&mut scratch),
        );
        self.ahead = self.ahead.max(probe.pos());
        if let (Ok(Token::Integer(g)), Ok(Token::Keyword(b"R"))) = ahead
            && let (Ok(num), Ok(generation)) = (u32::try_from(n), u16::try_from(g))
        {
            self.lex.set_pos(probe.pos());
            return Ok(Object::Ref(ObjId::new(num, generation)));
        }
        self.lex.set_pos(save);
        Ok(Object::Integer(n))
    }

    fn parse_array(&mut self, start: usize, depth: u32) -> Result<Object> {
        let mut items = Vec::new();
        loop {
            match self.parse_item(depth.saturating_add(1))? {
                Item::Obj(obj) => items.push(obj),
                Item::ArrayClose => break,
                Item::Eof => {
                    self.warn(WarningCode::UnterminatedArray, start, "array not closed")?;
                    break;
                }
                Item::DictClose => {
                    self.warn(
                        WarningCode::UnexpectedToken,
                        start,
                        "'>>' inside array ignored",
                    )?;
                }
                Item::Keyword(word, at) => {
                    if is_terminator(word) {
                        self.warn(WarningCode::UnterminatedArray, start, "array not closed")?;
                        self.lex.set_pos(at);
                        break;
                    }
                    self.warn(WarningCode::UnexpectedToken, at, unexpected(word))?;
                }
            }
        }
        Ok(Object::Array(items))
    }

    fn parse_dict(&mut self, start: usize, depth: u32) -> Result<Dict> {
        let mut dict = Dict::new();
        let inner = depth.saturating_add(1);
        loop {
            let key_at = self.pos();
            let key = match self.parse_item(inner)? {
                Item::DictClose => break,
                Item::Obj(Object::Name(name)) => name,
                Item::Obj(_) => {
                    self.warn(
                        WarningCode::NonNameKey,
                        key_at,
                        "dictionary key is not a name; entry skipped",
                    )?;
                    continue;
                }
                Item::Eof => {
                    self.warn(
                        WarningCode::UnterminatedDict,
                        start,
                        "dictionary not closed",
                    )?;
                    break;
                }
                Item::ArrayClose => {
                    self.warn(
                        WarningCode::UnexpectedToken,
                        key_at,
                        "']' inside dictionary ignored",
                    )?;
                    continue;
                }
                Item::Keyword(word, at) => {
                    if is_terminator(word) {
                        self.warn(
                            WarningCode::UnterminatedDict,
                            start,
                            "dictionary not closed",
                        )?;
                        self.lex.set_pos(at);
                        break;
                    }
                    self.warn(WarningCode::UnexpectedToken, at, unexpected(word))?;
                    continue;
                }
            };
            let value_at = self.pos();
            let value = match self.parse_item(inner)? {
                Item::Obj(v) => v,
                Item::DictClose => {
                    self.warn(
                        WarningCode::UnexpectedToken,
                        value_at,
                        "dictionary key without a value",
                    )?;
                    insert(self, &mut dict, key, Object::Null, value_at)?;
                    break;
                }
                Item::Eof => {
                    self.warn(
                        WarningCode::UnterminatedDict,
                        start,
                        "dictionary not closed",
                    )?;
                    if !self.cut {
                        insert(self, &mut dict, key, Object::Null, value_at)?;
                    }
                    break;
                }
                Item::ArrayClose => {
                    self.warn(
                        WarningCode::UnexpectedToken,
                        value_at,
                        "']' as dictionary value",
                    )?;
                    Object::Null
                }
                Item::Keyword(word, at) => {
                    if is_terminator(word) {
                        self.warn(
                            WarningCode::UnterminatedDict,
                            start,
                            "dictionary not closed",
                        )?;
                        insert(self, &mut dict, key, Object::Null, value_at)?;
                        self.lex.set_pos(at);
                        break;
                    }
                    self.warn(WarningCode::UnexpectedToken, at, unexpected(word))?;
                    Object::Null
                }
            };
            insert(self, &mut dict, key, value, key_at)?;
        }
        return Ok(dict);

        // Duplicate keys: last one wins, with a warning (B13).
        fn insert(
            p: &mut Parser<'_, '_>,
            dict: &mut Dict,
            key: Name,
            value: Object,
            at: usize,
        ) -> Result<()> {
            if let Some(slot) = dict.get_mut(key.as_bytes()) {
                *slot = value;
                p.warn(
                    WarningCode::DuplicateKey,
                    at,
                    format!("duplicate key {key:?}; last value kept"),
                )?;
            } else {
                dict.push_new(key, value);
            }
            Ok(())
        }
    }

    /// Parse `N G obj <object> [stream … endstream] endobj` at `offset`.
    pub fn parse_indirect(
        &mut self,
        offset: usize,
        length: &mut LengthResolver<'_>,
    ) -> Result<(ObjId, Object)> {
        self.set_pos(offset);
        let id = self.parse_obj_header()?;
        self.lex.take_runs_into_next();
        let obj_at = self.pos();
        let mut obj = match self.parse_item(0)? {
            Item::Obj(obj) => obj,
            Item::Keyword(b"endobj", _) => {
                self.warn(
                    WarningCode::UnexpectedToken,
                    obj_at,
                    "empty indirect object read as null",
                )?;
                return Ok((id, Object::Null));
            }
            Item::Eof => {
                return Err(Error::syntax("indirect object has no body", obj_at).in_obj(id));
            }
            Item::DictClose | Item::ArrayClose | Item::Keyword(..) => {
                return Err(
                    Error::syntax("indirect object body is not an object", obj_at).in_obj(id),
                );
            }
        };

        let after = self.pos();
        // A string left open can carry the body past its own `endobj` into
        // the objects that follow (D192). Only a literal string can hold an
        // `endobj` the parser didn't stop at, and the lexer notes the string
        // when one has an object header after it, so nothing is searched
        // here. Stream data starts after `after` and is not looked at.
        if let Some((string_at, endobj_at)) = self.lex.take_runs_into_next()
            && string_at >= obj_at
        {
            let err =
                || Error::syntax("indirect object runs into the next object", endobj_at).in_obj(id);
            if self.diag.is_strict() {
                return Err(err());
            }
            // Keep what came before the string and drop the rest; with
            // nothing before it, the object is unreadable.
            let Some(kept) = self.parse_cut(obj_at, string_at)? else {
                return Err(err());
            };
            self.stream_warn(
                id,
                WarningCode::UnterminatedString,
                string_at,
                format!(
                    "indirect object runs into the next object; kept what came before the string at byte {string_at}"
                ),
            )?;
            self.rewind(endobj_at.saturating_add(b"endobj".len()));
            return Ok((id, kept));
        }
        match self.lex.next_token(self.diag)? {
            Token::Keyword(b"endobj") => {}
            Token::Keyword(b"stream") => {
                let Object::Dict(dict) = obj else {
                    return Err(Error::syntax("'stream' after a non-dictionary", after).in_obj(id));
                };
                let data = self.locate_stream(id, &dict, length)?;
                obj = Object::Stream(Box::new(Stream { dict, data }));
                self.expect_endobj(id)?;
            }
            _ => {
                self.rewind(after);
                self.warn(WarningCode::MissingEndobj, after, "missing 'endobj'")?;
            }
        }
        Ok((id, obj))
    }

    /// Parse the body at `obj_at` again as if the data ended at `end`: what
    /// is open is closed (with warnings) and a key without a value is
    /// dropped. `None` if there is no value before `end`. The cursor is left
    /// where it was.
    fn parse_cut(&mut self, obj_at: usize, end: usize) -> Result<Option<Object>> {
        self.ahead = self.ahead.max(self.lex.pos());
        self.again = self.again.saturating_add(end.saturating_sub(obj_at));
        let data = self.lex.data();
        let whole = std::mem::replace(&mut self.lex, Lexer::new(data.get(..end).unwrap_or(data)));
        self.lex.set_pos(obj_at);
        self.cut = true;
        let item = self.parse_item(0);
        self.cut = false;
        self.lex = whole;
        Ok(match item? {
            Item::Obj(obj) => Some(obj),
            _ => None,
        })
    }

    fn parse_obj_header(&mut self) -> Result<ObjId> {
        let at = self.pos();
        let num = self.lex.next_token(self.diag)?;
        let generation = self.lex.next_token(self.diag)?;
        let kw = self.lex.next_token(self.diag)?;
        match (num, generation, kw) {
            (Token::Integer(n), Token::Integer(g), Token::Keyword(b"obj")) => {
                match (u32::try_from(n), u16::try_from(g)) {
                    (Ok(num), Ok(generation)) => Ok(ObjId::new(num, generation)),
                    _ => Err(Error::syntax(
                        "object number or generation out of range",
                        at,
                    )),
                }
            }
            _ => Err(Error::syntax("expected 'N G obj'", at)),
        }
    }

    fn expect_endobj(&mut self, id: ObjId) -> Result<()> {
        let at = self.pos();
        if let Token::Keyword(b"endobj") = self.lex.next_token(self.diag)? {
            return Ok(());
        }
        self.rewind(at);
        self.diag.warn(Warning {
            obj: Some(id),
            ..Warning::new(WarningCode::MissingEndobj, at, "missing 'endobj'")
        })
    }

    /// The cursor is just past the `stream` keyword.
    fn locate_stream(
        &mut self,
        id: ObjId,
        dict: &Dict,
        length: &mut LengthResolver<'_>,
    ) -> Result<StreamData> {
        let data = self.lex.data();
        let kw_end = self.pos();

        // EOL after `stream`: CRLF or LF; tolerate CR alone and stray spaces.
        let mut start = kw_end;
        while data.get(start) == Some(&b' ') {
            start = start.saturating_add(1);
        }
        if start != kw_end {
            self.stream_warn(id, WarningCode::StreamEol, kw_end, "spaces after 'stream'")?;
        }
        match (data.get(start), data.get(start.saturating_add(1))) {
            (Some(b'\r'), Some(b'\n')) => start = start.saturating_add(2),
            (Some(b'\n'), _) => start = start.saturating_add(1),
            (Some(b'\r'), _) => {
                self.stream_warn(
                    id,
                    WarningCode::StreamEol,
                    kw_end,
                    "CR alone after 'stream'",
                )?;
                start = start.saturating_add(1);
            }
            _ => self.stream_warn(
                id,
                WarningCode::StreamEol,
                kw_end,
                "no end-of-line after 'stream'",
            )?,
        }

        let declared = match dict.get(b"Length") {
            Some(Object::Integer(n)) => Some(*n),
            Some(Object::Ref(r)) => length(*r),
            _ => None,
        };

        if let Some(len) = declared.and_then(|n| usize::try_from(n).ok())
            && let Some(end) = start.checked_add(len)
            && end <= data.len()
            && let Some(after) = endstream_at(data, end, &mut self.ahead)
        {
            self.set_pos(after);
            return Ok(StreamData::Raw { offset: start, len });
        }

        // Fallback: scan for `endstream` (B21).
        match self.find_endstream(data, start) {
            Some(kw) => {
                let len = trim_eol(data, start, kw).saturating_sub(start);
                let msg = match declared {
                    Some(n) => format!("/Length {n} is wrong; stream is {len} bytes"),
                    None => format!("/Length missing or unresolvable; stream is {len} bytes"),
                };
                self.stream_warn(id, WarningCode::BadLength, start, msg)?;
                self.set_pos(kw.saturating_add(b"endstream".len()));
                Ok(StreamData::Raw { offset: start, len })
            }
            None => {
                let len = data.len().saturating_sub(start);
                self.stream_warn(
                    id,
                    WarningCode::MissingEndstream,
                    start,
                    "no 'endstream'; stream runs to end of data",
                )?;
                self.set_pos(data.len());
                Ok(StreamData::Raw { offset: start, len })
            }
        }
    }

    fn stream_warn(
        &mut self,
        id: ObjId,
        code: WarningCode,
        at: usize,
        msg: impl Into<Box<str>>,
    ) -> Result<()> {
        self.diag.warn(Warning {
            obj: Some(id),
            ..Warning::new(code, at, msg)
        })
    }
}

fn is_terminator(word: &[u8]) -> bool {
    matches!(
        word,
        b"endobj" | b"stream" | b"endstream" | b"obj" | b"xref" | b"trailer" | b"startxref"
    )
}

fn unexpected(word: &[u8]) -> String {
    format!(
        "unexpected token '{}' ignored",
        String::from_utf8_lossy(word)
    )
}

/// If `endstream` follows `end` (after optional white space), return the offset
/// just past it. `looked` is raised to where the white space ends.
fn endstream_at(data: &[u8], end: usize, looked: &mut usize) -> Option<usize> {
    let mut p = end;
    while data.get(p).copied().is_some_and(is_whitespace) {
        p = p.saturating_add(1);
    }
    *looked = (*looked).max(p);
    let rest = data.get(p..)?;
    rest.starts_with(b"endstream")
        .then(|| p.saturating_add(b"endstream".len()))
}

fn find(data: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    let hay = data.get(from..)?;
    hay.windows(needle.len())
        .position(|w| w == needle)
        .map(|i| from.saturating_add(i))
}

/// Drop one EOL (CRLF, LF or CR) immediately before `end`, not going below `start`.
fn trim_eol(data: &[u8], start: usize, end: usize) -> usize {
    let at = |i: usize| {
        if i >= start {
            data.get(i).copied()
        } else {
            None
        }
    };
    match (
        end.checked_sub(2).and_then(at),
        end.checked_sub(1).and_then(at),
    ) {
        (Some(b'\r'), Some(b'\n')) => end.saturating_sub(2),
        (_, Some(b'\n' | b'\r')) => end.saturating_sub(1),
        _ => end,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object::PdfString;

    fn parse(input: &[u8]) -> (Result<Object>, Diagnostics) {
        let limits = Limits::default();
        let mut diag = Diagnostics::default();
        let r = Parser::new(input, &limits, &mut diag).parse_object();
        (r, diag)
    }

    fn obj(input: &[u8]) -> Object {
        parse(input).0.unwrap()
    }

    fn indirect(input: &[u8]) -> (ObjId, Object, Diagnostics) {
        let limits = Limits::default();
        let mut diag = Diagnostics::default();
        let (id, o) = Parser::new(input, &limits, &mut diag)
            .parse_indirect(0, &mut |_| None)
            .unwrap();
        (id, o, diag)
    }

    /// The look-ahead shortcuts for `N G R` (most integers have no second
    /// one, most generations are 0) read what lexing three tokens would.
    #[test]
    fn integers_and_references_look_ahead() {
        let r = |n, g| Object::Ref(ObjId::new(n, g));
        let int = Object::Integer;
        let cases: [(&[u8], Vec<Object>); 12] = [
            (b"[1 0 R 2]", vec![r(1, 0), int(2)]),
            (b"[1\r\n%c\n0 %c\n R]", vec![r(1, 0)]),
            (b"[1 0 R/A]", vec![r(1, 0), Object::Name(Name::from("A"))]),
            (b"[1 00 R]", vec![r(1, 0)]),
            (b"[1 +0 R 1 -0 R]", vec![r(1, 0), r(1, 0)]),
            (b"[1 65535 R]", vec![r(1, 65535)]),
            (b"[1 0 1 0 R]", vec![int(1), int(0), r(1, 0)]),
            (b"[0 0 0]", vec![int(0), int(0), int(0)]),
            (b"[1 2.0]", vec![int(1), Object::Real(2.0)]),
            (b"[-1 0 R]", vec![int(-1), int(0)]),
            (b"[4294967296 0 R]", vec![int(4_294_967_296), int(0)]),
            (b"[1 0]", vec![int(1), int(0)]),
        ];
        for (input, want) in cases {
            assert_eq!(obj(input), Object::Array(want), "{}", input.escape_ascii());
        }
    }

    #[test]
    fn scalars_and_refs() {
        assert_eq!(obj(b"true"), Object::Bool(true));
        assert_eq!(obj(b"null"), Object::Null);
        assert_eq!(obj(b"12 0 R"), Object::Ref(ObjId::new(12, 0)));
        assert_eq!(
            obj(b"[1 2 0 R 3 4]"),
            Object::Array(vec![
                Object::Integer(1),
                Object::Ref(ObjId::new(2, 0)),
                Object::Integer(3),
                Object::Integer(4),
            ])
        );
        assert_eq!(
            obj(b"[1 2 R]"),
            Object::Array(vec![Object::Ref(ObjId::new(1, 2))])
        );
        // Not a reference: negative number, or no R.
        assert_eq!(
            obj(b"[-1 0 R]"),
            Object::Array(vec![Object::Integer(-1), Object::Integer(0)])
        );
    }

    #[test]
    fn dictionaries() {
        let o = obj(b"<</Type /Page /Kids [3 0 R] /Sub <</A (x)>> /N 1.5>>");
        let d = o.as_dict().unwrap();
        assert_eq!(d.get(b"Type").and_then(Object::as_name), Some(&b"Page"[..]));
        assert_eq!(
            d.get(b"Kids"),
            Some(&Object::Array(vec![Object::Ref(ObjId::new(3, 0))]))
        );
        let sub = d.get(b"Sub").and_then(Object::as_dict).unwrap();
        assert_eq!(
            sub.get(b"A"),
            Some(&Object::String(PdfString {
                bytes: b"x".to_vec(),
                hex: false
            }))
        );
        assert_eq!(d.get(b"N"), Some(&Object::Real(1.5)));
        let keys: Vec<_> = d.iter().map(|(k, _)| k.as_bytes().to_vec()).collect();
        assert_eq!(
            keys,
            vec![
                b"Type".to_vec(),
                b"Kids".to_vec(),
                b"Sub".to_vec(),
                b"N".to_vec()
            ]
        );
    }

    #[test]
    fn lenient_dictionary_recovery() {
        let (r, diag) = parse(b"<</A 1 /A 2 3 /B>>");
        let o = r.unwrap();
        let d = o.as_dict().unwrap();
        assert_eq!(d.get(b"A"), Some(&Object::Integer(2)));
        assert_eq!(d.get(b"B"), Some(&Object::Null));
        let codes: Vec<_> = diag.warnings().iter().map(|w| w.code).collect();
        assert_eq!(
            codes,
            vec![
                WarningCode::DuplicateKey,
                WarningCode::NonNameKey,
                WarningCode::UnexpectedToken
            ]
        );
    }

    /// Searching through the memo finds what searching the file finds, in
    /// whatever order it is asked.
    #[test]
    fn endstream_memo_finds_what_a_plain_search_does() {
        let data = b"ab endstream cd endstreamendstream e endstrea".repeat(3);
        let limits = Limits::default();
        for step in [1, 7, 29, 61, data.len()] {
            let memo = EndstreamMemo::default();
            let mut from = 0;
            for _ in 0..=data.len() {
                let mut diag = Diagnostics::default();
                let mut p = Parser::new(&data, &limits, &mut diag).remember(&memo);
                let want = find(&data, from, b"endstream");
                assert_eq!(p.find_endstream(&data, from), want, "{from} by {step}");
                from = (from + step) % (data.len() + 1);
            }
        }
        // Asked again further on, it reads nothing.
        let memo = EndstreamMemo::default();
        let none = [b' '; 100];
        for (from, read) in [(10, 90), (40, 0), (5, 5)] {
            let mut diag = Diagnostics::default();
            let mut p = Parser::new(&none, &limits, &mut diag).remember(&memo);
            assert_eq!(p.find_endstream(&none, from), None);
            p.set_pos(none.len());
            assert_eq!(p.bytes_read(from), read, "{from}");
        }
    }

    #[test]
    fn nesting_limit() {
        let deep = "[".repeat(300);
        let err = parse(deep.as_bytes()).0.unwrap_err();
        assert_eq!(err.kind, crate::ErrorKind::Limit(LimitKind::NestingDepth));
    }

    #[test]
    fn indirect_object() {
        let (id, o, diag) = indirect(b"7 0 obj\n<</A 1>>\nendobj");
        assert_eq!(id, ObjId::new(7, 0));
        assert!(o.as_dict().is_some());
        assert!(diag.warnings().is_empty());
    }

    #[test]
    fn stream_with_correct_length() {
        let src = b"1 0 obj <</Length 5>> stream\r\nhello\nendstream endobj";
        let (_, o, diag) = indirect(src);
        let Object::Stream(s) = o else { panic!() };
        let StreamData::Raw { offset, len } = s.data else {
            panic!()
        };
        assert_eq!(&src[offset..offset + len], b"hello");
        assert!(diag.warnings().is_empty());
    }

    #[test]
    fn stream_with_wrong_length_is_rescanned() {
        let src = b"1 0 obj <</Length 99>> stream\nhello world\r\nendstream\nendobj";
        let (_, o, diag) = indirect(src);
        let Object::Stream(s) = o else { panic!() };
        let StreamData::Raw { offset, len } = s.data else {
            panic!()
        };
        assert_eq!(&src[offset..offset + len], b"hello world");
        assert_eq!(diag.warnings()[0].code, WarningCode::BadLength);
    }

    #[test]
    fn stream_with_indirect_length() {
        let src = b"1 0 obj <</Length 2 0 R>> stream\nabc\nendstream endobj";
        let limits = Limits::default();
        let mut diag = Diagnostics::default();
        let mut resolver = |id: ObjId| (id == ObjId::new(2, 0)).then_some(3);
        let (_, o) = Parser::new(src, &limits, &mut diag)
            .parse_indirect(0, &mut resolver)
            .unwrap();
        let Object::Stream(s) = o else { panic!() };
        assert!(matches!(s.data, StreamData::Raw { len: 3, .. }));
        assert!(diag.warnings().is_empty());
    }

    #[test]
    fn missing_endobj_and_cr_eol() {
        let (_, o, diag) = indirect(b"3 0 obj <</Length 1>> stream\rx\nendstream 4 0 obj");
        assert!(matches!(o, Object::Stream(_)));
        let codes: Vec<_> = diag.warnings().iter().map(|w| w.code).collect();
        assert_eq!(
            codes,
            vec![WarningCode::StreamEol, WarningCode::MissingEndobj]
        );
    }

    #[test]
    fn strict_rejects_bad_length() {
        let limits = Limits::default();
        let mut diag = Diagnostics::new(true, 100);
        let err = Parser::new(
            b"1 0 obj <</Length 9>> stream\nab\nendstream endobj",
            &limits,
            &mut diag,
        )
        .parse_indirect(0, &mut |_| None)
        .unwrap_err();
        assert_eq!(err.code, Some(WarningCode::BadLength));
    }

    /// The shape of tier-C 0000459: a `(` that is never closed swallows the
    /// following objects (D192). What came before the string is kept.
    #[test]
    fn unclosed_string_running_into_next_object_keeps_what_came_before() {
        let src = b"1 0 obj\r\n<<\r\n/Creator (Developer 2000)\r\n/CreatorDate (\r\n\
/Author (Oracle Reports)\r\n>>\r\nendobj\r\n5 0 obj\r\n<</Length 6 0 R>>\r\nstream\r\nq Q\r\n\
endstream\r\nendobj\r\n6 0 obj\r\n(x)\r\nendobj\r\n7 0 obj\r\n[1 2)\r\nendobj\r\n";
        let (id, o, diag) = indirect(src);
        assert_eq!(id, ObjId::new(1, 0));
        let d = o.as_dict().unwrap();
        assert_eq!(d.len(), 1, "{d:?}");
        assert_eq!(
            d.get(b"Creator"),
            Some(&Object::String(PdfString {
                bytes: b"Developer 2000".to_vec(),
                hex: false
            }))
        );
        // The warning says where the string starts; the dictionary is closed
        // with its own warning, not an error.
        let string_at = src.windows(5).position(|w| w == b"Date ").unwrap() + 5;
        assert_eq!(src[string_at], b'(');
        let ours: Vec<_> = diag
            .warnings()
            .iter()
            .filter(|w| w.msg.contains("runs into the next object"))
            .collect();
        assert_eq!(ours.len(), 1);
        assert_eq!(ours[0].code, WarningCode::UnterminatedString);
        assert_eq!(ours[0].obj, Some(ObjId::new(1, 0)));
        assert_eq!(ours[0].offset, Some(string_at as u64));
        assert!(diag.counts().contains_key(&WarningCode::UnterminatedDict));
    }

    #[test]
    fn running_into_next_object_cuts_at_the_string_that_did_it() {
        // The warning's offset is the `(` of the open string, not an earlier
        // string that merely contains the word `endobj`.
        let src = b"1 0 obj <</A 1 /B (see endobj) /C (a (b) endobj
2 0 obj <</D 1>> endobj";
        let (_, o, diag) = indirect(src);
        let d = o.as_dict().unwrap();
        assert_eq!(d.len(), 2);
        assert!(d.get(b"A").is_some() && d.get(b"B").is_some());
        let w = diag
            .warnings()
            .iter()
            .find(|w| w.msg.contains("runs into the next object"))
            .unwrap();
        assert_eq!(
            w.offset,
            Some(src.windows(4).position(|w| w == b"(a (").unwrap() as u64)
        );
    }

    #[test]
    fn running_into_next_object_when_the_broken_string_is_the_first_value() {
        // Nothing before it to keep: an empty dictionary (tier-C 0000749).
        let src = b"6 0 obj <</Lang(x-unkn\x01 /Metadata 3 0 R /Type/Catalog>> endobj\n7 0 obj <</A 1>> endobj";
        let (id, o, diag) = indirect(src);
        assert_eq!(id, ObjId::new(6, 0));
        assert_eq!(o.as_dict().map(Dict::len), Some(0));
        assert!(
            diag.warnings()
                .iter()
                .any(|w| w.msg.contains("runs into the next object"))
        );
    }

    #[test]
    fn running_into_next_object_inside_an_array_keeps_the_array_so_far() {
        let src = b"1 0 obj <</A 1 /B [1 (oops /C 2>> endobj\n2 0 obj <</D 1>> endobj";
        let (_, o, diag) = indirect(src);
        let d = o.as_dict().unwrap();
        assert_eq!(d.len(), 2, "{d:?}");
        assert_eq!(d.get(b"A"), Some(&Object::Integer(1)));
        assert_eq!(d.get(b"B"), Some(&Object::Array(vec![Object::Integer(1)])));
        assert!(d.get(b"C").is_none());
        assert!(diag.counts().contains_key(&WarningCode::UnterminatedArray));
    }

    #[test]
    fn running_into_next_object_drops_a_key_left_without_a_value() {
        let src = b"1 0 obj <</A 1 /B (oops endobj\n2 0 obj <</D 1>> endobj";
        let (_, o, _) = indirect(src);
        let d = o.as_dict().unwrap();
        assert_eq!(d.len(), 1);
        assert!(d.get(b"B").is_none(), "no /B null");
    }

    #[test]
    fn running_into_next_object_with_nothing_before_is_an_error() {
        // The body is the string itself.
        let limits = Limits::default();
        let mut diag = Diagnostics::default();
        let err = Parser::new(b"1 0 obj (a endobj\n2 0 obj (b) endobj", &limits, &mut diag)
            .parse_indirect(0, &mut |_| None)
            .unwrap_err();
        assert_eq!(err.kind, crate::error::ErrorKind::Syntax);
        assert!(err.code.is_none(), "recoverable in lenient mode");
        assert_eq!(err.obj, Some(ObjId::new(1, 0)));
        assert_eq!(err.message(), "indirect object runs into the next object");
        assert_eq!(err.offset, Some(11));
    }

    #[test]
    fn running_into_next_object_keeps_only_the_dictionary_of_a_stream() {
        let src =
            b"1 0 obj <</Length 4 /T (a endobj\n2 0 obj\n<</D 1>> stream\nabcd\nendstream endobj";
        let (_, o, _) = indirect(src);
        let d = o.as_dict().expect("a dictionary, not a stream");
        assert_eq!(d.get(b"Length"), Some(&Object::Integer(4)));
        assert!(d.get(b"T").is_none());
    }

    #[test]
    fn running_into_next_object_is_an_error_in_strict_mode() {
        let src = b"1 0 obj <</A 1 /B (oops endobj\n2 0 obj <</D 1>> endobj )>>";
        let limits = Limits::default();
        let mut diag = Diagnostics::new(true, 100);
        let err = Parser::new(src, &limits, &mut diag)
            .parse_indirect(0, &mut |_| None)
            .unwrap_err();
        assert_eq!(err.obj, Some(ObjId::new(1, 0)));
        assert_eq!(err.message(), "indirect object runs into the next object");
        let at = src.windows(6).position(|w| w == b"endobj").unwrap();
        assert_eq!(err.offset, Some(at as u64));
    }

    #[test]
    fn endobj_text_without_a_header_is_fine() {
        // In a string, followed by something that is not `N G obj`.
        for body in [
            &b"(see endobj and more)"[..],
            b"(endobj 5 0)",
            b"(endobj 5 0 object)",
            b"(endobj 5 0 obj1)",
            b"(endobj\r\n)",
            b"(xendobj 5 0 obj)",
        ] {
            let mut src = b"1 0 obj <</T ".to_vec();
            src.extend_from_slice(body);
            src.extend_from_slice(b">> endobj");
            let (id, o, diag) = indirect(&src);
            assert_eq!(id, ObjId::new(1, 0));
            assert!(matches!(o, Object::Dict(_)), "{body:?}");
            assert!(diag.warnings().is_empty(), "{body:?}");
        }
        // The end of the data after `obj` counts as the end of the header.
        let limits = Limits::default();
        let mut diag = Diagnostics::default();
        let err = Parser::new(b"1 0 obj (a endobj 2 0 obj", &limits, &mut diag)
            .parse_indirect(0, &mut |_| None);
        assert!(err.is_err());
    }

    #[test]
    fn stream_data_is_not_scanned_for_a_next_object() {
        let src = b"1 0 obj <</Length 21>> stream\nendobj 5 0 obj (abc) \nendstream endobj\n";
        let (_, o, diag) = indirect(src);
        let Object::Stream(s) = o else { panic!() };
        assert!(matches!(s.data, StreamData::Raw { len: 21, .. }));
        assert!(diag.warnings().is_empty());
        // Same with a /Length that is wrong, so the parser scans for endstream.
        let src = b"1 0 obj <</Length 3>> stream\nendobj 5 0 obj (abc) \nendstream endobj\n";
        let (_, o, _) = indirect(src);
        assert!(matches!(o, Object::Stream(_)));
    }
}
