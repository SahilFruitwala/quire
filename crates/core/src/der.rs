//! Minimal DER (ITU-T X.690) reading and writing for signing (D38).
//!
//! Only what CMS, X.509 certificate lookup and RFC 3161 timestamps need:
//! definite lengths, single-byte tags, no BER.

use crate::error::{Error, ErrorKind, Result};

pub(crate) const INTEGER: u8 = 0x02;
pub(crate) const OCTET_STRING: u8 = 0x04;
pub(crate) const NULL: u8 = 0x05;
pub(crate) const OID: u8 = 0x06;
pub(crate) const SEQUENCE: u8 = 0x30;
pub(crate) const SET: u8 = 0x31;
pub(crate) const BOOLEAN: u8 = 0x01;
pub(crate) const UTF8_STRING: u8 = 0x0c;
pub(crate) const PRINTABLE_STRING: u8 = 0x13;
pub(crate) const IA5_STRING: u8 = 0x16;
pub(crate) const BMP_STRING: u8 = 0x1e;
pub(crate) const T61_STRING: u8 = 0x14;

/// Context-specific constructed tag `[n]`.
pub(crate) const fn ctx(n: u8) -> u8 {
    0xa0 | n
}

// ---- writing ----

/// One TLV.
pub(crate) fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(content.len().saturating_add(6));
    out.push(tag);
    let n = content.len();
    if n < 0x80 {
        out.push(n as u8);
    } else {
        let bytes = n.to_be_bytes();
        let skip = bytes.iter().take_while(|b| **b == 0).count();
        let len = bytes.get(skip..).unwrap_or(&[]);
        out.push(0x80 | len.len() as u8);
        out.extend_from_slice(len);
    }
    out.extend_from_slice(content);
    out
}

/// A constructed TLV from encoded children.
pub(crate) fn cons(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
    tlv(tag, &parts.concat())
}

pub(crate) fn seq(parts: &[&[u8]]) -> Vec<u8> {
    cons(SEQUENCE, parts)
}

/// A DER `SET OF`: elements sorted by their encodings (X.690 11.6).
pub(crate) fn set_of(mut parts: Vec<Vec<u8>>) -> Vec<u8> {
    crate::sortkey::sort_by(&mut parts, |a, b| a < b);
    tlv(SET, &parts.concat())
}

/// An object identifier from its dotted arcs.
pub(crate) fn oid(arcs: &[u64]) -> Vec<u8> {
    let mut body = Vec::new();
    let (first, rest) = match arcs {
        [a, b, rest @ ..] => (a.saturating_mul(40).saturating_add(*b), rest),
        [a] => (a.saturating_mul(40), &[][..]),
        [] => (0, &[][..]),
    };
    for arc in std::iter::once(first).chain(rest.iter().copied()) {
        let mut chunk = vec![(arc & 0x7f) as u8];
        let mut v = arc >> 7;
        while v > 0 {
            chunk.push(0x80 | (v & 0x7f) as u8);
            v >>= 7;
        }
        chunk.reverse();
        body.extend_from_slice(&chunk);
    }
    tlv(OID, &body)
}

/// A non-negative INTEGER from big-endian magnitude bytes.
pub(crate) fn uint(magnitude: &[u8]) -> Vec<u8> {
    let skip = magnitude.iter().take_while(|b| **b == 0).count();
    let m = magnitude.get(skip..).unwrap_or(&[]);
    let mut body = Vec::with_capacity(m.len().saturating_add(1));
    if m.first().is_none_or(|b| b & 0x80 != 0) {
        body.push(0);
    }
    body.extend_from_slice(m);
    tlv(INTEGER, &body)
}

pub(crate) fn small_int(v: u8) -> Vec<u8> {
    uint(&[v])
}

pub(crate) fn octets(b: &[u8]) -> Vec<u8> {
    tlv(OCTET_STRING, b)
}

pub(crate) fn null() -> Vec<u8> {
    vec![NULL, 0]
}

// ---- reading ----

/// One element: tag, content and the whole encoding.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Tlv<'a> {
    pub(crate) tag: u8,
    pub(crate) content: &'a [u8],
    pub(crate) raw: &'a [u8],
}

pub(crate) fn bad(m: &str) -> Error {
    Error::new(ErrorKind::InvalidArgument, format!("malformed DER: {m}"))
}

/// Read one element from the front of `data`; returns it and the rest.
pub(crate) fn read(data: &[u8]) -> Result<(Tlv<'_>, &[u8])> {
    let (&tag, after_tag) = data.split_first().ok_or_else(|| bad("truncated"))?;
    if tag & 0x1f == 0x1f {
        return Err(bad("multi-byte tags are not supported"));
    }
    let (&first, after_len) = after_tag.split_first().ok_or_else(|| bad("truncated"))?;
    let (len, body) = if first < 0x80 {
        (usize::from(first), after_len)
    } else {
        let n = usize::from(first & 0x7f);
        if n == 0 {
            return Err(bad("indefinite length"));
        }
        if n > 4 {
            return Err(bad("length too large"));
        }
        let lb = after_len.get(..n).ok_or_else(|| bad("truncated"))?;
        let len = lb.iter().fold(0usize, |a, b| (a << 8) | usize::from(*b));
        (len, after_len.get(n..).unwrap_or(&[]))
    };
    let content = body.get(..len).ok_or_else(|| bad("truncated"))?;
    let header = data.len().saturating_sub(body.len());
    let raw = data
        .get(..header.saturating_add(len))
        .ok_or_else(|| bad("truncated"))?;
    Ok((Tlv { tag, content, raw }, body.get(len..).unwrap_or(&[])))
}

/// Read one element that must have `tag`.
pub(crate) fn expect(data: &[u8], tag: u8) -> Result<(Tlv<'_>, &[u8])> {
    let (t, rest) = read(data)?;
    if t.tag != tag {
        return Err(bad(&format!(
            "expected tag {tag:#04x}, found {:#04x}",
            t.tag
        )));
    }
    Ok((t, rest))
}

/// Every element of a constructed value's content.
pub(crate) fn children(mut content: &[u8]) -> Result<Vec<Tlv<'_>>> {
    let mut out = Vec::new();
    while !content.is_empty() {
        let (t, rest) = read(content)?;
        out.push(t);
        content = rest;
    }
    Ok(out)
}

/// The INTEGER magnitude with any sign-padding zero removed.
pub(crate) fn int_magnitude(content: &[u8]) -> &[u8] {
    match content {
        [0, rest @ ..] if !rest.is_empty() => rest,
        _ => content,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oid_encoding() {
        // 1.2.840.113549.1.7.2 (signedData)
        assert_eq!(
            oid(&[1, 2, 840, 113549, 1, 7, 2]),
            [
                0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x02
            ]
        );
    }

    #[test]
    fn long_lengths_round_trip() {
        let body = vec![7u8; 300];
        let enc = tlv(OCTET_STRING, &body);
        assert_eq!(&enc[..4], &[0x04, 0x82, 0x01, 0x2c]);
        let (t, rest) = read(&enc).unwrap();
        assert_eq!(t.content, &body[..]);
        assert_eq!(t.raw, &enc[..]);
        assert!(rest.is_empty());
    }

    #[test]
    fn integers_are_minimal_and_positive() {
        assert_eq!(uint(&[0, 0, 5]), [2, 1, 5]);
        assert_eq!(uint(&[0x80]), [2, 2, 0, 0x80]);
        assert_eq!(uint(&[]), [2, 1, 0]);
    }

    #[test]
    fn set_of_sorts() {
        let s = set_of(vec![vec![4, 1, 2], vec![2, 1, 9]]);
        assert_eq!(s, [0x31, 6, 2, 1, 9, 4, 1, 2]);
    }

    #[test]
    fn rejects_bad_input() {
        assert!(read(&[0x30]).is_err());
        assert!(read(&[0x30, 0x80, 0, 0]).is_err());
        assert!(read(&[0x30, 5, 1]).is_err());
    }
}
