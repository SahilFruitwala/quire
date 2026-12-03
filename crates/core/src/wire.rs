//! A compact binary form of PDF objects, for bindings (D143).
//!
//! The JS binding reads and writes objects through it, and #145/#146 can
//! reuse it. Little-endian; each value is a tag byte and its payload:
//!
//! | tag | value | payload |
//! |---|---|---|
//! | 0, 1, 2 | null, false, true | — |
//! | 3 | integer | i64 |
//! | 4 | real | f64 |
//! | 5 | name | u32 length, bytes |
//! | 6, 7 | literal, hex string | u32 length, bytes |
//! | 8 | array | u32 count, values |
//! | 9 | dictionary | u32 count, then per entry: u32 key length, key bytes, value |
//! | 10 | reference | u32 number, u32 generation |
//! | 11 | stream (read only) | as a dictionary; the data is read separately |
//!
//! [`decode`] reads untrusted input: every length is checked against the
//! bytes left before anything is allocated, nesting is capped, non-finite
//! reals and generations past 65535 are refused, and
//! streams can't be written through it (they must be indirect objects with
//! their data, §7.3.8).

use crate::error::{Error, ErrorKind, Result};
use crate::object::{Dict, Name, ObjId, Object, PdfString};

const NULL: u8 = 0;
const FALSE: u8 = 1;
const TRUE: u8 = 2;
const INT: u8 = 3;
const REAL: u8 = 4;
const NAME: u8 = 5;
const STRING: u8 = 6;
const HEX: u8 = 7;
const ARRAY: u8 = 8;
const DICT: u8 = 9;
const REF: u8 = 10;
const STREAM: u8 = 11;

fn len32(out: &mut Vec<u8>, n: usize) {
    out.extend_from_slice(&u32::try_from(n).unwrap_or(u32::MAX).to_le_bytes());
}

fn bytes(out: &mut Vec<u8>, b: &[u8]) {
    len32(out, b.len());
    out.extend_from_slice(b);
}

/// Append `obj` to `out`. A stream is written as its dictionary.
pub fn encode(obj: &Object, out: &mut Vec<u8>) {
    match obj {
        Object::Null => out.push(NULL),
        Object::Bool(false) => out.push(FALSE),
        Object::Bool(true) => out.push(TRUE),
        Object::Integer(i) => {
            out.push(INT);
            out.extend_from_slice(&i.to_le_bytes());
        }
        Object::Real(r) => {
            out.push(REAL);
            out.extend_from_slice(&r.to_le_bytes());
        }
        Object::Name(n) => {
            out.push(NAME);
            bytes(out, n.as_bytes());
        }
        Object::String(s) => {
            out.push(if s.hex { HEX } else { STRING });
            bytes(out, &s.bytes);
        }
        Object::Array(a) => {
            out.push(ARRAY);
            len32(out, a.len());
            a.iter().for_each(|o| encode(o, out));
        }
        Object::Dict(d) => {
            out.push(DICT);
            encode_dict(d, out);
        }
        Object::Stream(s) => {
            out.push(STREAM);
            encode_dict(&s.dict, out);
        }
        Object::Ref(id) => {
            out.push(REF);
            out.extend_from_slice(&id.num.to_le_bytes());
            out.extend_from_slice(&u32::from(id.generation).to_le_bytes());
        }
    }
}

/// Append a dictionary's entries (count, then key and value pairs).
pub fn encode_dict(d: &Dict, out: &mut Vec<u8>) {
    len32(out, d.len());
    for (k, v) in d.iter() {
        bytes(out, k.as_bytes());
        encode(v, out);
    }
}

fn bad(msg: &str) -> Error {
    Error::new(ErrorKind::InvalidArgument, format!("invalid object: {msg}"))
}

struct Reader<'a> {
    b: &'a [u8],
    max_depth: u32,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if n > self.b.len() {
            return Err(bad("truncated"));
        }
        let (head, rest) = self.b.split_at(n);
        self.b = rest;
        Ok(head)
    }

    fn u8(&mut self) -> Result<u8> {
        self.take(1)?
            .first()
            .copied()
            .ok_or_else(|| bad("truncated"))
    }

    fn arr<const N: usize>(&mut self) -> Result<[u8; N]> {
        self.take(N)?.try_into().map_err(|_| bad("truncated"))
    }

    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.arr()?))
    }

    /// A count of items, each at least `min` bytes: never more than the
    /// bytes left can hold, so a bogus count can't allocate.
    fn count(&mut self, min: usize) -> Result<usize> {
        let n = usize::try_from(self.u32()?).map_err(|_| bad("count too large"))?;
        if n.saturating_mul(min) > self.b.len() {
            return Err(bad("count larger than the data"));
        }
        Ok(n)
    }

    fn bytes(&mut self) -> Result<&'a [u8]> {
        let n = self.count(1)?;
        self.take(n)
    }

    fn dict(&mut self, depth: u32) -> Result<Dict> {
        // Each entry is at least a 4-byte key length and a 1-byte value.
        let n = self.count(5)?;
        let mut d = Dict::new();
        for _ in 0..n {
            let k = Name::new(self.bytes()?);
            let v = self.value(depth)?;
            d.insert(k, v);
        }
        Ok(d)
    }

    fn value(&mut self, depth: u32) -> Result<Object> {
        if depth >= self.max_depth {
            return Err(bad("nested too deeply"));
        }
        let depth = depth.saturating_add(1);
        Ok(match self.u8()? {
            NULL => Object::Null,
            FALSE => Object::Bool(false),
            TRUE => Object::Bool(true),
            INT => Object::Integer(i64::from_le_bytes(self.arr()?)),
            REAL => {
                let r = f64::from_le_bytes(self.arr()?);
                if !r.is_finite() {
                    return Err(bad("a number must be finite"));
                }
                Object::Real(r)
            }
            NAME => Object::Name(Name::new(self.bytes()?)),
            t @ (STRING | HEX) => Object::String(PdfString {
                bytes: self.bytes()?.to_vec(),
                hex: t == HEX,
            }),
            ARRAY => {
                let n = self.count(1)?;
                let mut a = Vec::with_capacity(n);
                for _ in 0..n {
                    a.push(self.value(depth)?);
                }
                Object::Array(a)
            }
            DICT => Object::Dict(self.dict(depth)?),
            REF => {
                let num = self.u32()?;
                let generation =
                    u16::try_from(self.u32()?).map_err(|_| bad("generation past 65535"))?;
                Object::Ref(ObjId::new(num, generation))
            }
            STREAM => {
                return Err(bad(
                    "a stream can only be written with setStream or addStream",
                ));
            }
            _ => return Err(bad("unknown tag")),
        })
    }

    fn end(&self) -> Result<()> {
        if self.b.is_empty() {
            Ok(())
        } else {
            Err(bad("trailing bytes"))
        }
    }
}

/// Read one object written by [`encode`] (or a binding), nested at most
/// `max_depth` deep. It must use all of `b`.
pub fn decode(b: &[u8], max_depth: u32) -> Result<Object> {
    let mut r = Reader { b, max_depth };
    let v = r.value(0)?;
    r.end()?;
    Ok(v)
}

/// Read a dictionary's entries as [`encode_dict`] writes them (no tag).
pub fn decode_dict(b: &[u8], max_depth: u32) -> Result<Dict> {
    let mut r = Reader { b, max_depth };
    let d = r.dict(0)?;
    r.end()?;
    Ok(d)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round(o: &Object) -> Object {
        let mut v = Vec::new();
        encode(o, &mut v);
        decode(&v, 64).expect("decode")
    }

    #[test]
    fn round_trips_every_type() {
        let mut d = Dict::new();
        d.insert(Name::new(&b"K\xff"[..]), Object::Real(0.5));
        d.insert(Name::from("R"), Object::Ref(ObjId::new(7, 2)));
        let o = Object::Array(vec![
            Object::Null,
            Object::Bool(true),
            Object::Bool(false),
            Object::Integer(i64::MIN),
            Object::Name(Name::new(&b""[..])),
            Object::String(PdfString {
                bytes: vec![0, 1, 255],
                hex: true,
            }),
            Object::String(PdfString {
                bytes: b"(x)".to_vec(),
                hex: false,
            }),
            Object::Dict(d),
        ]);
        assert_eq!(round(&o), o);
        // Files hold `0 0 R` (it resolves to null), so it reads and writes.
        let zero = Object::Ref(ObjId::new(0, 0));
        assert_eq!(round(&zero), zero);
    }

    #[test]
    fn refuses_bad_input() {
        let real = |r: f64| [&[REAL][..], &r.to_le_bytes()].concat();
        let reference = |n: u32, g: u32| [&[REF][..], &n.to_le_bytes(), &g.to_le_bytes()].concat();
        for b in [
            vec![],
            vec![99],
            vec![NULL, NULL],
            vec![INT, 1, 2],
            real(f64::NAN),
            real(f64::INFINITY),
            reference(1, 65_536),
            // A count far past the data must not allocate.
            vec![ARRAY, 255, 255, 255, 255],
            vec![NAME, 255, 255, 255, 255],
            vec![DICT, 1, 0, 0, 0],
            vec![STREAM, 0, 0, 0, 0],
        ] {
            assert!(decode(&b, 64).is_err(), "{b:?}");
        }
        let deep = [[ARRAY, 1, 0, 0, 0].repeat(10), vec![NULL]].concat();
        assert!(decode(&deep, 10).is_err());
        assert!(decode(&deep, 11).is_ok());
    }
}
