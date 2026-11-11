//! Object streams (ISO 32000-1 §7.5.7): the header of `N` pairs
//! `objnum offset`, offsets relative to `/First`.

use crate::error::{Diagnostics, Error, Result};
use crate::lexer::{Lexer, Token};
use crate::object::Dict;

/// One entry of an object stream's header: object number and absolute
/// offset of its body within the decoded stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObjStmEntry {
    pub num: u32,
    pub offset: usize,
}

/// Read the header pairs of a decoded object stream.
pub fn read_header(
    decoded: &[u8],
    dict: &Dict,
    diag: &mut Diagnostics,
) -> Result<Vec<ObjStmEntry>> {
    let n = dict
        .get(b"N")
        .and_then(|o| o.as_integer())
        .and_then(|n| usize::try_from(n).ok());
    let first = dict
        .get(b"First")
        .and_then(|o| o.as_integer())
        .and_then(|n| usize::try_from(n).ok());
    let (Some(n), Some(first)) = (n, first) else {
        return Err(Error::syntax("object stream lacks a valid /N or /First", 0));
    };
    if first > decoded.len() {
        return Err(Error::syntax(
            "object stream /First is past the end of its data",
            0,
        ));
    }
    let header = decoded.get(..first).unwrap_or_default();
    let mut lex = Lexer::new(header);
    // Never trust /N for allocation: each pair needs at least 4 bytes.
    let mut entries = Vec::with_capacity(n.min(header.len() / 4));
    for _ in 0..n {
        match (lex.next_token(diag)?, lex.next_token(diag)?) {
            (Token::Integer(num), Token::Integer(off)) => {
                let (Ok(num), Ok(off)) = (u32::try_from(num), usize::try_from(off)) else {
                    break;
                };
                if let Some(offset) = first.checked_add(off).filter(|o| *o <= decoded.len()) {
                    entries.push(ObjStmEntry { num, offset });
                }
            }
            _ => break,
        }
    }
    Ok(entries)
}
