//! Byte-level tokenizer (ISO 32000-1 §7.2–7.3).
//!
//! Lenient: malformed tokens are recovered with a warning through
//! [`Diagnostics`], which fails instead in strict mode.

use crate::error::{Diagnostics, Result, Warning, WarningCode};
use crate::object::{Name, PdfString};

/// White-space bytes (Table 1).
pub fn is_whitespace(b: u8) -> bool {
    matches!(b, b'\0' | b'\t' | b'\n' | b'\x0c' | b'\r' | b' ')
}

/// Which bytes are regular, as a table: tokenizing asks it of every byte.
// Evaluated at compile time: a bad index fails the build, never panics.
#[allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)]
const REGULAR: [bool; 256] = {
    let mut t = [false; 256];
    let mut b = 0usize;
    while b < 256 {
        t[b] = !matches!(b as u8, b'\0' | b'\t' | b'\n' | b'\x0c' | b'\r' | b' ')
            && !matches!(
                b as u8,
                b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
            );
        b += 1;
    }
    t
};

/// Delimiter bytes (Table 2).
pub fn is_delimiter(b: u8) -> bool {
    matches!(
        b,
        b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
    )
}

/// White space, then `<digits> <white space> <digits> <white space> obj` and a
/// delimiter, white space or the end of the data: what follows an `endobj`
/// when another object starts.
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

/// Regular characters: everything that is neither white space nor a delimiter.
#[inline]
pub fn is_regular(b: u8) -> bool {
    REGULAR.get(usize::from(b)).copied().unwrap_or(false)
}

fn hex_value(b: u8) -> Option<u8> {
    match b {
        // Range-guarded, so the wrapping ops never actually wrap.
        b'0'..=b'9' => Some(b.wrapping_sub(b'0')),
        b'a'..=b'f' => Some(b.wrapping_sub(b'a').wrapping_add(10)),
        b'A'..=b'F' => Some(b.wrapping_sub(b'A').wrapping_add(10)),
        _ => None,
    }
}

/// One lexical token.
#[derive(Debug, Clone, PartialEq)]
pub enum Token<'a> {
    Integer(i64),
    Real(f64),
    Name(Name),
    String(PdfString),
    ArrayOpen,
    ArrayClose,
    DictOpen,
    DictClose,
    /// Any other run of regular characters: `true`, `obj`, `R`, `stream`, junk.
    Keyword(&'a [u8]),
    Eof,
}

/// Tokenizer over a byte buffer with a movable cursor.
#[derive(Debug, Clone)]
pub struct Lexer<'a> {
    data: &'a [u8],
    pos: usize,
    /// Where a literal string ran into the next object, if one did: the
    /// offset of the string's `(` (the outermost one) and the offset of the
    /// first `endobj` inside it that an object header follows (D192: a string
    /// left open can run into the objects that follow).
    runs_into_next: Option<(usize, usize)>,
}

impl<'a> Lexer<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Lexer {
            data,
            pos: 0,
            runs_into_next: None,
        }
    }

    pub fn data(&self) -> &'a [u8] {
        self.data
    }

    pub fn pos(&self) -> usize {
        self.pos
    }

    /// Move the cursor; positions past the end are clamped to the end.
    /// Where a literal string first ran into the next object since the last
    /// call, clearing it: `(string start, endobj offset)`. An `endobj` inside
    /// a string counts only when white space and an object header
    /// (`N G obj`) follow it.
    pub fn take_runs_into_next(&mut self) -> Option<(usize, usize)> {
        self.runs_into_next.take()
    }

    pub fn set_pos(&mut self, pos: usize) {
        self.pos = pos.min(self.data.len());
    }

    pub fn peek_byte(&self) -> Option<u8> {
        self.data.get(self.pos).copied()
    }

    fn byte_at(&self, pos: usize) -> Option<u8> {
        self.data.get(pos).copied()
    }

    fn bump(&mut self) {
        self.pos = self.pos.saturating_add(1).min(self.data.len());
    }

    fn next_byte(&mut self) -> Option<u8> {
        let b = self.peek_byte()?;
        self.bump();
        Some(b)
    }

    /// Skip white space and comments.
    pub fn skip_whitespace(&mut self) {
        while let Some(b) = self.peek_byte() {
            if is_whitespace(b) {
                self.bump();
            } else if b == b'%' {
                while let Some(c) = self.peek_byte() {
                    if c == b'\r' || c == b'\n' {
                        break;
                    }
                    self.bump();
                }
            } else {
                break;
            }
        }
    }

    /// Skip a run of regular characters.
    #[inline]
    fn skip_regular(&mut self) {
        let rest = self.data.get(self.pos..).unwrap_or_default();
        let run = rest.iter().position(|&b| !is_regular(b));
        self.pos = self.pos.saturating_add(run.unwrap_or(rest.len()));
    }

    /// Does the buffer contain `needle` at the cursor?
    pub fn starts_with(&self, needle: &[u8]) -> bool {
        self.data
            .get(self.pos..)
            .is_some_and(|rest| rest.starts_with(needle))
    }

    /// Read the next token.
    pub fn next_token(&mut self, diag: &mut Diagnostics) -> Result<Token<'a>> {
        self.skip_whitespace();
        let start = self.pos;
        let Some(b) = self.next_byte() else {
            return Ok(Token::Eof);
        };
        match b {
            b'[' => Ok(Token::ArrayOpen),
            b']' => Ok(Token::ArrayClose),
            b'<' if self.peek_byte() == Some(b'<') => {
                self.bump();
                Ok(Token::DictOpen)
            }
            b'>' if self.peek_byte() == Some(b'>') => {
                self.bump();
                Ok(Token::DictClose)
            }
            b'<' => self.lex_hex_string(start, diag).map(Token::String),
            b'(' => self.lex_literal_string(start, diag).map(Token::String),
            b'/' => self.lex_name(diag).map(Token::Name),
            // Stray delimiters: return them as one-byte keywords for the parser to reject.
            b')' | b'>' | b'{' | b'}' => Ok(Token::Keyword(self.slice(start, self.pos))),
            _ => {
                self.skip_regular();
                let word = self.slice(start, self.pos);
                Ok(classify_word(word))
            }
        }
    }

    fn slice(&self, start: usize, end: usize) -> &'a [u8] {
        self.data.get(start..end).unwrap_or_default()
    }

    fn lex_literal_string(&mut self, start: usize, diag: &mut Diagnostics) -> Result<PdfString> {
        let mut out = Vec::new();
        let mut depth: u32 = 1;
        loop {
            let Some(b) = self.next_byte() else {
                diag.warn(Warning::new(
                    WarningCode::UnterminatedString,
                    start,
                    "literal string not closed before end of data",
                ))?;
                break;
            };
            match b {
                b'\\' => self.lex_escape(&mut out),
                b'(' => {
                    depth = depth.saturating_add(1);
                    out.push(b);
                }
                b')' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        break;
                    }
                    out.push(b);
                }
                b'\r' => {
                    // A raw EOL (CR, LF or CRLF) reads as a single LF.
                    if self.peek_byte() == Some(b'\n') {
                        self.bump();
                    }
                    out.push(b'\n');
                }
                b'e' => {
                    if self.runs_into_next.is_none()
                        && self
                            .data
                            .get(self.pos..)
                            .is_some_and(|r| r.starts_with(b"ndobj"))
                    {
                        self.note_endobj_in_string(start);
                    }
                    out.push(b);
                }
                _ => out.push(b),
            }
        }
        Ok(PdfString {
            bytes: out,
            hex: false,
        })
    }

    /// The cursor is at `ndobj`, just past an `e` inside the literal string
    /// that starts at `start`. Remember the string if this `endobj` is a
    /// keyword followed by an object header: the next object, swallowed.
    fn note_endobj_in_string(&mut self, start: usize) {
        let at = self.pos.saturating_sub(1);
        let keyword = at
            .checked_sub(1)
            .and_then(|i| self.byte_at(i))
            .is_none_or(|b| !is_regular(b));
        if keyword && header_follows(self.data, at.saturating_add(b"endobj".len())) {
            self.runs_into_next = Some((start, at));
        }
    }

    fn lex_escape(&mut self, out: &mut Vec<u8>) {
        let Some(b) = self.next_byte() else { return };
        match b {
            b'n' => out.push(b'\n'),
            b'r' => out.push(b'\r'),
            b't' => out.push(b'\t'),
            b'b' => out.push(0x08),
            b'f' => out.push(0x0c),
            b'(' | b')' | b'\\' => out.push(b),
            b'0'..=b'7' => {
                let mut value = u32::from(b.wrapping_sub(b'0'));
                for _ in 0..2 {
                    match self.peek_byte() {
                        Some(d @ b'0'..=b'7') => {
                            value = (value << 3) | u32::from(d.wrapping_sub(b'0'));
                            self.bump();
                        }
                        _ => break,
                    }
                }
                // High-order overflow is ignored (§7.3.4.2).
                out.push((value & 0xff) as u8);
            }
            b'\r' => {
                if self.peek_byte() == Some(b'\n') {
                    self.bump();
                }
            }
            b'\n' => {}
            // Backslash before any other byte is dropped.
            other => out.push(other),
        }
    }

    fn lex_hex_string(&mut self, start: usize, diag: &mut Diagnostics) -> Result<PdfString> {
        let mut out = Vec::new();
        let mut high: Option<u8> = None;
        loop {
            let pos = self.pos;
            let Some(b) = self.next_byte() else {
                diag.warn(Warning::new(
                    WarningCode::UnterminatedHexString,
                    start,
                    "hex string not closed before end of data",
                ))?;
                break;
            };
            if b == b'>' {
                break;
            }
            if is_whitespace(b) {
                continue;
            }
            let Some(v) = hex_value(b) else {
                diag.warn(Warning::new(
                    WarningCode::BadHexDigit,
                    pos,
                    format!("invalid byte 0x{b:02x} in hex string skipped"),
                ))?;
                continue;
            };
            match high.take() {
                Some(h) => out.push((h << 4) | v),
                None => high = Some(v),
            }
        }
        // Odd digit count: the final digit is followed by an implied 0.
        if let Some(h) = high {
            out.push(h << 4);
        }
        Ok(PdfString {
            bytes: out,
            hex: true,
        })
    }

    fn lex_name(&mut self, diag: &mut Diagnostics) -> Result<Name> {
        // Fast path: a name without `#` escapes is its raw bytes, copied in
        // one allocation.
        let rest = self.data.get(self.pos..).unwrap_or_default();
        let run = rest
            .iter()
            .position(|&b| !is_regular(b) || b == b'#')
            .unwrap_or(rest.len());
        if rest.get(run) != Some(&b'#')
            && let Some(raw) = rest.get(..run)
        {
            self.pos = self.pos.saturating_add(run);
            return Ok(Name::new(raw));
        }
        let mut out = Vec::new();
        while let Some(b) = self.peek_byte() {
            if !is_regular(b) {
                break;
            }
            let pos = self.pos;
            self.bump();
            if b == b'#' {
                let hi = self.byte_at(self.pos).and_then(hex_value);
                let lo = self.byte_at(self.pos.saturating_add(1)).and_then(hex_value);
                if let (Some(hi), Some(lo)) = (hi, lo) {
                    self.bump();
                    self.bump();
                    out.push((hi << 4) | lo);
                    continue;
                }
                // PDF 1.1-era names keep a bare '#'.
                diag.warn(Warning::new(
                    WarningCode::BadNameEscape,
                    pos,
                    "'#' in name not followed by two hex digits; kept literally",
                ))?;
            }
            out.push(b);
        }
        Ok(Name::new(out))
    }
}

/// Turn a run of regular characters into a number or keyword.
fn classify_word(word: &[u8]) -> Token<'_> {
    parse_number(word).unwrap_or(Token::Keyword(word))
}

/// Parse `[+-]?digits` or a real with one `.`. Returns `None` if not a number.
fn parse_number(word: &[u8]) -> Option<Token<'static>> {
    let (negative, digits) = match word.split_first() {
        Some((b'-', rest)) => (true, rest),
        Some((b'+', rest)) => (false, rest),
        _ => (false, word),
    };
    if digits.is_empty() {
        return None;
    }
    // One pass: the integer's value is built while the bytes are checked
    // (`None` once it no longer fits).
    let mut dot = false;
    let mut value = Some(0i64);
    for &b in digits {
        match b {
            b'0'..=b'9' => {
                let d = i64::from(b.wrapping_sub(b'0'));
                value = value.and_then(|v| v.checked_mul(10)).and_then(|v| {
                    if negative {
                        v.checked_sub(d)
                    } else {
                        v.checked_add(d)
                    }
                });
            }
            b'.' if !dot => dot = true,
            _ => return None,
        }
    }
    if dot {
        if digits.len() == 1 {
            return None; // a lone "."
        }
        let text = std::str::from_utf8(digits).ok()?;
        let text = if text.starts_with('.') {
            format!("0{text}")
        } else {
            text.to_owned()
        };
        let value: f64 = text.parse().ok()?;
        return Some(Token::Real(if negative { -value } else { value }));
    }
    match value {
        Some(v) => Some(Token::Integer(v)),
        None => {
            // Too large for i64: keep it as a real rather than failing.
            let text = std::str::from_utf8(digits).ok()?;
            let real: f64 = text.parse().ok()?;
            Some(Token::Real(if negative { -real } else { real }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(input: &[u8]) -> Vec<Token<'_>> {
        let mut diag = Diagnostics::default();
        let mut lx = Lexer::new(input);
        let mut out = Vec::new();
        loop {
            match lx.next_token(&mut diag) {
                Ok(Token::Eof) | Err(_) => break,
                Ok(t) => out.push(t),
            }
        }
        out
    }

    fn string(input: &[u8]) -> Vec<u8> {
        match tokens(input).into_iter().next() {
            Some(Token::String(s)) => s.bytes,
            other => panic!("expected string, got {other:?}"),
        }
    }

    #[test]
    fn regular_table_is_neither_space_nor_delimiter() {
        for b in 0..=255u8 {
            assert_eq!(is_regular(b), !is_whitespace(b) && !is_delimiter(b), "{b}");
        }
    }

    #[test]
    fn numbers() {
        assert_eq!(
            tokens(b"0 +17 -98 34.5 -3.62 +123.6 4. -.002 .5"),
            vec![
                Token::Integer(0),
                Token::Integer(17),
                Token::Integer(-98),
                Token::Real(34.5),
                Token::Real(-3.62),
                Token::Real(123.6),
                Token::Real(4.0),
                Token::Real(-0.002),
                Token::Real(0.5),
            ]
        );
        assert_eq!(tokens(b"99999999999999999999"), vec![Token::Real(1e20)]);
        assert_eq!(
            tokens(b"1.2.3 . -"),
            vec![
                Token::Keyword(b"1.2.3"),
                Token::Keyword(b"."),
                Token::Keyword(b"-"),
            ]
        );
    }

    #[test]
    fn literal_strings() {
        assert_eq!(string(b"(a (nested) b)"), b"a (nested) b");
        assert_eq!(
            string(b"(\\n\\r\\t\\b\\f\\(\\)\\\\)"),
            b"\n\r\t\x08\x0c()\\"
        );
        assert_eq!(string(b"(\\053\\53\\0053)"), b"++\x053");
        assert_eq!(string(b"(\\777)"), b"\xff");
        assert_eq!(string(b"(line\\\r\ncont)"), b"linecont");
        assert_eq!(string(b"(a\r\nb\rc\nd)"), b"a\nb\nc\nd");
        assert_eq!(string(b"(\\q)"), b"q");
    }

    #[test]
    fn hex_strings() {
        assert_eq!(string(b"<901FA3>"), b"\x90\x1f\xa3");
        assert_eq!(string(b"<901FA>"), b"\x90\x1f\xa0");
        assert_eq!(string(b"<90 1f\na3>"), b"\x90\x1f\xa3");
        assert_eq!(string(b"<>"), b"");
    }

    #[test]
    fn names() {
        let names: Vec<_> = tokens(b"/Name1 /A;Name_With-Various***Characters? /lime#20Green /paired#28#29parentheses / /A#B")
            .into_iter()
            .map(|t| match t {
                Token::Name(n) => n.as_bytes().to_vec(),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(
            names,
            vec![
                b"Name1".to_vec(),
                b"A;Name_With-Various***Characters?".to_vec(),
                b"lime Green".to_vec(),
                b"paired()parentheses".to_vec(),
                b"".to_vec(),
                b"A#B".to_vec(),
            ]
        );
    }

    #[test]
    fn structure_and_comments() {
        assert_eq!(
            tokens(b"<</A[1]>> % comment\ntrue"),
            vec![
                Token::DictOpen,
                Token::Name(Name::from("A")),
                Token::ArrayOpen,
                Token::Integer(1),
                Token::ArrayClose,
                Token::DictClose,
                Token::Keyword(b"true"),
            ]
        );
    }

    #[test]
    fn strict_mode_rejects_recoverable_problems() {
        let mut diag = Diagnostics::new(true, 100);
        let mut lx = Lexer::new(b"(unterminated");
        let err = lx.next_token(&mut diag).unwrap_err();
        assert_eq!(err.code, Some(WarningCode::UnterminatedString));

        let mut lenient = Diagnostics::default();
        let mut lx = Lexer::new(b"<4G1>");
        assert_eq!(
            lx.next_token(&mut lenient).ok(),
            Some(Token::String(PdfString {
                bytes: vec![0x41],
                hex: true
            }))
        );
        assert_eq!(lenient.warnings().len(), 1);
    }
}
