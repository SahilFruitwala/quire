//! Object parser (ISO 32000-1 §7.3): direct objects and `N G obj … endobj`.
//!
//! Streams are located, never decoded (D13). An indirect `/Length` is
//! resolved through a caller-supplied callback; when it is missing or wrong
//! the parser scans for `endstream` and warns (lenient) or fails (strict).

use crate::error::{Diagnostics, Error, LimitKind, Result, Warning, WarningCode};
use crate::lexer::{Lexer, Token, is_regular, is_whitespace};
use crate::limits::Limits;
use crate::object::{Dict, Name, ObjId, Object, Stream, StreamData};

/// Resolves an indirect `/Length` to its integer value, if possible.
pub type LengthResolver<'r> = dyn FnMut(ObjId) -> Option<i64> + 'r;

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
}

impl<'a, 'd> Parser<'a, 'd> {
    pub fn new(data: &'a [u8], limits: &'d Limits, diag: &'d mut Diagnostics) -> Self {
        Parser {
            lex: Lexer::new(data),
            limits,
            diag,
        }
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
        // Lookahead must not emit warnings, so use a throwaway sink.
        let mut scratch = Diagnostics::new(false, 0);
        if let (Ok(Token::Integer(g)), Ok(Token::Keyword(b"R"))) = (
            probe.next_token(&mut scratch),
            probe.next_token(&mut scratch),
        ) && let (Ok(num), Ok(generation)) = (u32::try_from(n), u16::try_from(g))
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
                    insert(self, &mut dict, key, Object::Null, value_at)?;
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
        self.lex.take_endobj_in_string();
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
        // `endobj` the parser didn't stop at, so the body is searched only
        // when the lexer saw one in a string. Stream data starts after
        // `after` and is not looked at.
        if let Some(from) = self.lex.take_endobj_in_string()
            && from >= obj_at
            && let Some(at) = runs_into_next_object(self.lex.data(), from, after)
        {
            return Err(Error::syntax("indirect object runs into the next object", at).in_obj(id));
        }
        match self.lex.next_token(self.diag)? {
            Token::Keyword(b"endobj") => {}
            Token::Keyword(b"stream") => {
                let Object::Dict(dict) = obj else {
                    return Err(Error::syntax("'stream' after a non-dictionary", after).in_obj(id));
                };
                let data = self.locate_stream(id, &dict, length)?;
                obj = Object::Stream(Stream { dict, data });
                self.expect_endobj(id)?;
            }
            _ => {
                self.lex.set_pos(after);
                self.warn(WarningCode::MissingEndobj, after, "missing 'endobj'")?;
            }
        }
        Ok((id, obj))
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
        self.lex.set_pos(at);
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
            && let Some(after) = endstream_at(data, end)
        {
            self.set_pos(after);
            return Ok(StreamData::Raw { offset: start, len });
        }

        // Fallback: scan for `endstream` (B21).
        match find(data, start, b"endstream") {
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

/// If `endstream` follows `end` (after optional white space), return the offset just past it.
fn endstream_at(data: &[u8], end: usize) -> Option<usize> {
    let mut p = end;
    while data.get(p).copied().is_some_and(is_whitespace) {
        p = p.saturating_add(1);
    }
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

/// The offset of an `endobj` inside `data[start..end]` that is followed by
/// white space and an object header (`N G obj`), if there is one: the body
/// has run past its own end into the next object (D192). `start` is where
/// the lexer first saw `endobj` in a string; the header may extend past
/// `end`.
fn runs_into_next_object(data: &[u8], start: usize, end: usize) -> Option<usize> {
    let body = data.get(start..end)?;
    let mut from = 0;
    while let Some(i) = find(body, from, b"endobj") {
        from = i.saturating_add(b"endobj".len());
        let at = start.saturating_add(i);
        // The byte before, read from `data`: `start` can be mid-string.
        let keyword = at == 0
            || data
                .get(at.saturating_sub(1))
                .is_some_and(|b| !is_regular(*b));
        if keyword && header_follows(data, start.saturating_add(from)) {
            return Some(at);
        }
    }
    None
}

/// White space, then `<digits> <white space> <digits> <white space> obj` and a
/// delimiter, white space or the end of the data.
fn header_follows(data: &[u8], mut at: usize) -> bool {
    let skip = |at: &mut usize, f: fn(u8) -> bool| {
        let from = *at;
        while data.get(*at).is_some_and(|b| f(*b)) {
            *at = at.saturating_add(1);
        }
        *at > from
    };
    skip(&mut at, is_whitespace)
        && skip(&mut at, |b| b.is_ascii_digit())
        && skip(&mut at, is_whitespace)
        && skip(&mut at, |b| b.is_ascii_digit())
        && skip(&mut at, is_whitespace)
        && data.get(at..).is_some_and(|r| r.starts_with(b"obj"))
        && data
            .get(at.saturating_add(3))
            .is_none_or(|b| !is_regular(*b))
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
    /// following objects (D192).
    #[test]
    fn unclosed_string_running_into_next_object_is_an_error() {
        let src = b"1 0 obj\r\n<<\r\n/Creator (Developer 2000)\r\n/CreatorDate (\r\n\
/Author (Oracle Reports)\r\n>>\r\nendobj\r\n5 0 obj\r\n<</Length 6 0 R>>\r\nstream\r\nq Q\r\n\
endstream\r\nendobj\r\n6 0 obj\r\n(x)\r\nendobj\r\n7 0 obj\r\n[1 2)\r\nendobj\r\n";
        let limits = Limits::default();
        let mut diag = Diagnostics::default();
        let err = Parser::new(src, &limits, &mut diag)
            .parse_indirect(0, &mut |_| None)
            .unwrap_err();
        assert_eq!(err.kind, crate::error::ErrorKind::Syntax);
        assert!(err.code.is_none(), "recoverable in lenient mode");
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
