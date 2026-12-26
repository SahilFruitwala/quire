//! The signed bytes from start to end, as a reader that rebuilds a file goes
//! through them if it doesn't look into strings, comments and stream data.

use std::collections::BTreeSet;

use crate::document::Document;
use crate::error::{Diagnostics, WarningCode};
use crate::lexer::{Lexer, Token, is_whitespace};
use crate::object::Object;
use crate::parser::Parser;

/// Warnings about an object that don't leave its end in doubt.
fn ends_plainly(code: WarningCode) -> bool {
    !matches!(
        code,
        WarningCode::UnterminatedString
            | WarningCode::UnterminatedHexString
            | WarningCode::UnterminatedArray
            | WarningCode::UnterminatedDict
            | WarningCode::BadLength
            | WarningCode::MissingEndstream
            | WarningCode::MissingEndobj
    )
}

/// What comes after white space and comments, and whether it is in no
/// comment itself. Some writers put an object straight after `%%EOF`.
fn next(data: &[u8], mut at: usize) -> (usize, bool) {
    let eof = b"%%EOF";
    loop {
        let rest = data.get(at..).unwrap_or_default();
        let after = at.saturating_add(eof.len());
        match rest {
            [b, ..] if is_whitespace(*b) => at = at.saturating_add(1),
            _ if rest.starts_with(eof) && data.get(after).is_some_and(u8::is_ascii_digit) => {
                return (after, false);
            }
            [b'%', ..] => {
                let line = rest.iter().take_while(|b| !matches!(b, b'\r' | b'\n'));
                at = at.saturating_add(line.count());
            }
            _ => return (at, true),
        }
    }
}

/// Where the objects of `doc` start, if there is nothing between them but
/// cross-reference sections, white space and comments. Anything else, such
/// as a bracket left open, may hide what follows from some readers.
pub(super) fn objects(doc: &Document) -> Option<BTreeSet<usize>> {
    let data = doc.data();
    let mut found = BTreeSet::new();
    let mut at = doc.xref().header_offset;
    loop {
        let mut diag = Diagnostics::new(false, 1);
        let (start, in_sight) = next(data, at);
        let mut lex = Lexer::new(data);
        lex.set_pos(start);
        let mut parser = Parser::new(data, doc.limits(), &mut diag);
        match data.get(start..)? {
            [] => return Some(found),
            [b'0'..=b'9', ..] => {
                let mut length = |r| doc.get(r).ok().and_then(Object::as_integer);
                parser.parse_indirect(start, &mut length).ok()?;
                if in_sight {
                    found.insert(start);
                }
                at = parser.pos();
            }
            [b's', ..] => {
                let mut token = || lex.next_token(&mut diag).ok();
                if token()? != Token::Keyword(b"startxref") {
                    return None;
                }
                let Token::Integer(_) = token()? else {
                    return None;
                };
                at = lex.pos();
            }
            [b't', ..] => {
                // Its table was read on the way here.
                if !data.get(start..)?.starts_with(b"trailer") {
                    return None;
                }
                parser.set_pos(start.saturating_add(7));
                let Ok(Object::Dict(_)) = parser.parse_object() else {
                    return None;
                };
                at = parser.pos();
            }
            _ => {
                let mut token = || lex.next_token(&mut diag).ok();
                if token()? != Token::Keyword(b"xref") {
                    return None;
                }
                loop {
                    let from = lex.pos();
                    match lex.next_token(&mut diag).ok()? {
                        Token::Integer(_) | Token::Keyword(b"n" | b"f") => {}
                        Token::Keyword(b"trailer") => {
                            lex.set_pos(from);
                            break;
                        }
                        _ => return None,
                    }
                }
                at = lex.pos();
            }
        }
        if !diag.counts().keys().all(|c| ends_plainly(*c)) {
            return None;
        }
    }
}
