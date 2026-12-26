//! BER to definite lengths (X.690 8.1.3.6, 8.7.3). Real CMS uses indefinite
//! lengths and OCTET STRINGs split into chunks, which [`crate::der`] does
//! not read. An element with neither, anywhere inside it, is copied byte for
//! byte: certificates and signed attributes are signed over their exact
//! encoding.

use crate::der;
use crate::error::Result;

/// Deepest nesting read.
const MAX_DEPTH: usize = 64;
/// Most elements in one blob.
const MAX_NODES: usize = 100_000;
/// Largest input and output.
const MAX_SIZE: usize = 16 << 20;

const CHUNKED_OCTETS: u8 = 0x24;

struct Node<'a> {
    tag: u8,
    /// The encoding as found.
    raw: &'a [u8],
    /// Content of a primitive element.
    body: &'a [u8],
    kids: Vec<Node<'a>>,
    /// An indefinite length or a chunked OCTET STRING here or below.
    rewrite: bool,
    /// Content length once rewritten.
    len: usize,
}

impl Node<'_> {
    fn encoded_len(&self) -> usize {
        if !self.rewrite {
            return self.raw.len();
        }
        let digits = if self.len < 0x80 {
            0
        } else {
            (usize::BITS.saturating_sub(self.len.leading_zeros()) as usize).div_ceil(8)
        };
        self.len.saturating_add(digits).saturating_add(2)
    }

    /// The bytes of an OCTET STRING, chunked or not.
    fn octets(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(self.body);
        for k in &self.kids {
            k.octets(out);
        }
    }

    fn emit(&self, out: &mut Vec<u8>) {
        if !self.rewrite {
            out.extend_from_slice(self.raw);
            return;
        }
        let chunked = self.tag == CHUNKED_OCTETS;
        out.push(if chunked { der::OCTET_STRING } else { self.tag });
        if self.len < 0x80 {
            out.push(self.len as u8);
        } else {
            let bytes = self.len.to_be_bytes();
            let skip = bytes.iter().take_while(|b| **b == 0).count();
            let digits = bytes.get(skip..).unwrap_or(&[]);
            out.push(0x80 | digits.len() as u8);
            out.extend_from_slice(digits);
        }
        if chunked {
            self.octets(out);
        } else {
            for k in &self.kids {
                k.emit(out);
            }
        }
    }
}

/// The element at the front of `data` and how many bytes it takes.
fn parse<'a>(data: &'a [u8], depth: usize, nodes: &mut usize) -> Result<(Node<'a>, usize)> {
    let bad = der::bad;
    if depth > MAX_DEPTH {
        return Err(bad("nested too deeply"));
    }
    *nodes = nodes.saturating_add(1);
    if *nodes > MAX_NODES {
        return Err(bad("too many elements"));
    }
    let (&tag, after) = data.split_first().ok_or_else(|| bad("truncated"))?;
    if tag == 0 || tag & 0x1f == 0x1f {
        return Err(bad("unexpected tag"));
    }
    let (&first, after) = after.split_first().ok_or_else(|| bad("truncated"))?;
    let constructed = tag & 0x20 != 0;
    let indefinite = first == 0x80;
    let mut header = 2usize;
    let content = if indefinite {
        if !constructed {
            return Err(bad("indefinite length on a primitive element"));
        }
        after
    } else {
        let len = if first < 0x80 {
            usize::from(first)
        } else {
            let n = usize::from(first & 0x7f);
            if n > 4 {
                return Err(bad("length too large"));
            }
            header = header.saturating_add(n);
            after
                .get(..n)
                .ok_or_else(|| bad("truncated"))?
                .iter()
                .fold(0usize, |a, b| (a << 8) | usize::from(*b))
        };
        data.get(header..header.saturating_add(len))
            .ok_or_else(|| bad("truncated"))?
    };
    let mut node = Node {
        tag,
        raw: &[],
        body: &[],
        kids: Vec::new(),
        rewrite: indefinite || tag == CHUNKED_OCTETS,
        len: content.len(),
    };
    let mut used = content.len();
    if constructed {
        let mut at = 0usize;
        loop {
            let rest = content.get(at..).unwrap_or(&[]);
            if indefinite && rest.starts_with(&[0, 0]) {
                used = at.saturating_add(2);
                break;
            }
            if rest.is_empty() {
                if indefinite {
                    return Err(bad("unterminated indefinite length"));
                }
                break;
            }
            let (kid, n) = parse(rest, depth.saturating_add(1), nodes)?;
            if tag == CHUNKED_OCTETS && !matches!(kid.tag, der::OCTET_STRING | CHUNKED_OCTETS) {
                return Err(bad("chunked string holds something else"));
            }
            node.rewrite |= kid.rewrite;
            node.kids.push(kid);
            at = at.saturating_add(n);
        }
    } else {
        node.body = content;
    }
    let total = header.saturating_add(used);
    node.raw = data.get(..total).ok_or_else(|| bad("truncated"))?;
    if node.rewrite {
        node.len = node.kids.iter().fold(0usize, |a, k| {
            a.saturating_add(if tag != CHUNKED_OCTETS {
                k.encoded_len()
            } else if k.tag == CHUNKED_OCTETS {
                k.len
            } else {
                k.body.len()
            })
        });
    }
    Ok((node, total))
}

/// The first element of `data` with definite lengths. What follows it (the
/// zero padding of `/Contents`) is ignored.
pub(crate) fn normalise(data: &[u8]) -> Result<Vec<u8>> {
    if data.len() > MAX_SIZE {
        return Err(der::bad("too large"));
    }
    let (node, _) = parse(data, 0, &mut 0)?;
    if node.encoded_len() > MAX_SIZE {
        return Err(der::bad("too large"));
    }
    let mut out = Vec::with_capacity(node.encoded_len());
    node.emit(&mut out);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn definite_input_is_copied_byte_for_byte() {
        // A non-minimal length stays as it was; padding is dropped.
        let data = [0x30, 0x81, 0x03, 0x02, 0x01, 0x05, 0, 0, 0];
        assert_eq!(normalise(&data).unwrap(), &data[..6]);
    }

    #[test]
    fn indefinite_and_chunked_become_definite() {
        let data = [
            0x30, 0x80, // SEQUENCE, indefinite
            0x24, 0x80, // chunked OCTET STRING
            0x04, 0x02, 1, 2, //
            0x24, 0x03, 0x04, 0x01, 3, // a chunked chunk
            0, 0, //
            0x30, 0x81, 0x03, 0x02, 0x01, 0x05, // kept as is
            0, 0,
        ];
        assert_eq!(
            normalise(&data).unwrap(),
            [
                0x30, 0x0b, 0x04, 0x03, 1, 2, 3, 0x30, 0x81, 0x03, 0x02, 0x01, 0x05
            ]
        );
    }

    #[test]
    fn long_lengths() {
        let mut data = vec![0x30, 0x80];
        data.extend(der::tlv(der::OCTET_STRING, &[9; 300]));
        data.extend([0, 0]);
        let out = normalise(&data).unwrap();
        assert_eq!(&out[..4], &[0x30, 0x82, 0x01, 0x30]);
        assert_eq!(out.len(), 4 + 304);
    }

    #[test]
    fn rejects_bad_input() {
        for data in [
            &[][..],
            &[0x30],
            &[0x30, 0x80, 0x02, 0x01, 0x00], // no end of contents
            &[0x04, 0x80, 0, 0],             // indefinite primitive
            &[0x30, 0x05, 0x02],             // truncated
            &[0x24, 0x03, 0x02, 0x01, 0x00], // not a chunk
            &[0x30, 0x85, 1, 1, 1, 1, 1],
        ] {
            assert!(normalise(data).is_err(), "{data:?}");
        }
        // Depth is capped.
        let deep: Vec<u8> = [0x30, 0x80].repeat(10_000);
        assert!(normalise(&deep).is_err());
    }
}
