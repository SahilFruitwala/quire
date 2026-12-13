//! Standard security handler: decryption (ISO 32000-2 §7.6).
//!
//! Supports `/Filter /Standard` with `/V` 1, 2, 4 and 5 (`/R` 2–6): RC4 with
//! 40–128-bit keys, AES-128 (`AESV2`) and AES-256 (`AESV3`) crypt filters.
//! Objects are decrypted as they are loaded, so the rest of the engine only
//! ever sees plain data. Encrypting on save is in `encrypt.rs` (D118).
//!
//! Written from the specification only (docs/CLEAN_ROOM.md). AES and the
//! SHA-2 family come from RustCrypto (D3); MD5 and RC4 are local.

use aes::cipher::generic_array::GenericArray;
use aes::cipher::{BlockDecrypt, BlockEncrypt, KeyInit};
use aes::{Aes128, Aes256};
use sha2::{Digest, Sha256, Sha384, Sha512};

use crate::error::{Error, ErrorKind, Result};
use crate::md5;
use crate::object::{Dict, Name, ObjId, Object, PdfString};

/// Password padding string (§7.6.4.3.2, Algorithm 2 step a).
pub(crate) const PAD: [u8; 32] = [
    0x28, 0xBF, 0x4E, 0x5E, 0x4E, 0x75, 0x8A, 0x41, 0x64, 0x00, 0x4E, 0x56, 0xFF, 0xFA, 0x01, 0x08,
    0x2E, 0x2E, 0x00, 0xB6, 0xD0, 0x68, 0x3E, 0x80, 0x2F, 0x0C, 0xA9, 0xFE, 0x64, 0x53, 0x69, 0x7A,
];

/// How one class of data (strings or streams) is encrypted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Identity,
    Rc4,
    Aes128,
    Aes256,
}

/// Which password opened the document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opened {
    User,
    Owner,
}

/// A validated decryption context for one document.
#[derive(Debug, Clone)]
pub struct Crypt {
    key: Vec<u8>,
    strings: Method,
    streams: Method,
    /// Crypt filters by name, for streams with their own `/Crypt` filter.
    filters: Vec<(Vec<u8>, Method)>,
    encrypt_metadata: bool,
    /// The `/Encrypt` dictionary's own object, never decrypted.
    pub encrypt_id: Option<ObjId>,
    pub revision: i64,
    pub opened: Opened,
}

fn encrypted(msg: impl Into<Box<str>>) -> Error {
    Error::new(ErrorKind::Encrypted, msg)
}

fn int(d: &Dict, key: &[u8]) -> Option<i64> {
    d.get(key).and_then(Object::as_integer)
}

fn string<'a>(d: &'a Dict, key: &[u8]) -> Option<&'a [u8]> {
    match d.get(key) {
        Some(Object::String(s)) => Some(&s.bytes),
        _ => None,
    }
}

impl Crypt {
    /// Validate `password` (or the empty password) against `/Encrypt`.
    ///
    /// `enc` must have its `/CF` sub-dictionaries resolved. `id0` is the
    /// first element of the trailer `/ID` (empty if absent).
    #[inline(never)] // D195: out of line, cold on a first call
    pub fn new(enc: &Dict, id0: &[u8], password: Option<&str>) -> Result<Crypt> {
        let filter = enc.get(b"Filter").and_then(Object::as_name).unwrap_or(b"");
        if filter != b"Standard" {
            return Err(encrypted(format!(
                "document is encrypted with the unsupported /{} security handler",
                String::from_utf8_lossy(filter)
            )));
        }
        let v = int(enc, b"V").unwrap_or(0);
        let r = int(enc, b"R").unwrap_or(0);
        let encrypt_metadata = !matches!(enc.get(b"EncryptMetadata"), Some(Object::Bool(false)));

        let (strings, streams, filters) = match v {
            1 | 2 => (Method::Rc4, Method::Rc4, Vec::new()),
            4 | 5 => {
                let mut filters = Vec::new();
                if let Some(Object::Dict(cf)) = enc.get(b"CF") {
                    for (name, f) in cf.iter() {
                        let Object::Dict(f) = f else { continue };
                        let m = match f.get(b"CFM").and_then(Object::as_name) {
                            Some(b"V2") => Method::Rc4,
                            Some(b"AESV2") => Method::Aes128,
                            Some(b"AESV3") => Method::Aes256,
                            Some(b"None") | None => Method::Identity,
                            Some(other) => {
                                return Err(encrypted(format!(
                                    "unsupported crypt filter method /{}",
                                    String::from_utf8_lossy(other)
                                )));
                            }
                        };
                        filters.push((name.as_bytes().to_vec(), m));
                    }
                }
                let pick = |key: &[u8]| -> Result<Method> {
                    let name = enc
                        .get(key)
                        .and_then(Object::as_name)
                        .unwrap_or(b"Identity");
                    if name == b"Identity" {
                        return Ok(Method::Identity);
                    }
                    filters
                        .iter()
                        .find(|(n, _)| n == name)
                        .map(|(_, m)| *m)
                        .ok_or_else(|| {
                            encrypted(format!(
                                "crypt filter /{} is not defined in /CF",
                                String::from_utf8_lossy(name)
                            ))
                        })
                };
                (pick(b"StrF")?, pick(b"StmF")?, filters)
            }
            _ => {
                return Err(encrypted(format!("unsupported encryption version /V {v}")));
            }
        };

        let o = string(enc, b"O").unwrap_or(&[]);
        let u = string(enc, b"U").unwrap_or(&[]);
        let pw = password.unwrap_or("");
        let (key, opened) = match r {
            2..=4 => {
                let p = int(enc, b"P").unwrap_or(0);
                // /P is a signed 32-bit value; some writers store it unsigned.
                let p = (p as u64 & 0xFFFF_FFFF) as u32;
                // Key length in bytes. A missing or invalid /Length (it
                // must be a multiple of 8 in 40..=128) falls back to 40 bits,
                // then 128 bits, the two lengths writers actually use.
                let declared = int(enc, b"Length")
                    .filter(|l| (40..=128).contains(l) && l % 8 == 0)
                    .and_then(|l| usize::try_from(l / 8).ok());
                let lengths: &[usize] = match (r, declared) {
                    (2, _) => &[5],
                    (_, Some(n)) => &[n][..],
                    (_, None) => &[5, 16],
                };
                let user_pw = latin1(pw);
                let mut found = None;
                for &n in lengths {
                    let ctx = Legacy {
                        o,
                        u,
                        p,
                        id0,
                        n,
                        r,
                        encrypt_metadata,
                    };
                    if let Some(k) = ctx.try_user(&user_pw) {
                        found = Some((k, Opened::User));
                    } else if let Some(k) = ctx.try_owner(&user_pw) {
                        found = Some((k, Opened::Owner));
                    }
                    if found.is_some() {
                        break;
                    }
                }
                found.ok_or_else(|| bad_password(password))?
            }
            5 | 6 => {
                let oe = string(enc, b"OE").unwrap_or(&[]);
                let ue = string(enc, b"UE").unwrap_or(&[]);
                let r6 = r == 6;
                // SASLprep form first (§7.6.4.3.3), then the password as
                // given, for files written by tools that skip SASLprep.
                let mut found = None;
                for pw in utf8_passwords(pw) {
                    if let Some(k) = modern_key(&pw, u, ue, &[], r6) {
                        found = Some((k, Opened::User));
                    } else if let Some(k) =
                        u.get(..48).and_then(|u48| modern_key(&pw, o, oe, u48, r6))
                    {
                        found = Some((k, Opened::Owner));
                    }
                    if found.is_some() {
                        break;
                    }
                }
                found.ok_or_else(|| bad_password(password))?
            }
            _ => {
                return Err(encrypted(format!(
                    "unsupported standard security handler revision /R {r}"
                )));
            }
        };
        Ok(Crypt {
            key,
            strings,
            streams,
            filters,
            encrypt_metadata,
            encrypt_id: None,
            revision: r,
            opened,
        })
    }

    /// Decrypt every string and stream in an object loaded from the file.
    /// `data` is the source buffer that `StreamData::Raw` points into.
    pub fn decrypt_object(&self, id: ObjId, obj: Object, data: &[u8]) -> Object {
        if Some(id) == self.encrypt_id {
            return obj;
        }
        match obj {
            Object::Stream(mut s) => {
                let ty = s.dict.get(b"Type").and_then(Object::as_name);
                if ty == Some(b"XRef") {
                    return Object::Stream(s);
                }
                let skip = ty == Some(b"Metadata") && !self.encrypt_metadata;
                let method = match self.take_crypt_filter(&mut s.dict) {
                    Some(m) => m,
                    None if skip => Method::Identity,
                    None => self.streams,
                };
                self.decrypt_dict(id, &mut s.dict);
                if method != Method::Identity {
                    let raw = match &s.data {
                        crate::object::StreamData::Raw { offset, len } => offset
                            .checked_add(*len)
                            .and_then(|end| data.get(*offset..end))
                            .unwrap_or(&[]),
                        crate::object::StreamData::Owned { bytes, .. } => bytes,
                        crate::object::StreamData::Shared { buf, offset, len } => offset
                            .checked_add(*len)
                            .and_then(|end| buf.0.get(*offset..end))
                            .unwrap_or(&[]),
                    };
                    let plain = self.decrypt(method, id, raw);
                    s.dict.insert(
                        Name::from("Length"),
                        Object::Integer(i64::try_from(plain.len()).unwrap_or(i64::MAX)),
                    );
                    s.data = crate::object::StreamData::Owned {
                        bytes: plain,
                        encoded: true,
                    };
                }
                Object::Stream(s)
            }
            mut other => {
                self.decrypt_strings(id, &mut other);
                other
            }
        }
    }

    fn decrypt_dict(&self, id: ObjId, d: &mut Dict) {
        // A signature's /Contents is never encrypted (§7.6.2).
        let sig = d.get(b"ByteRange").is_some();
        for (k, v) in d.iter_mut() {
            if sig && k.as_bytes() == b"Contents" {
                continue;
            }
            self.decrypt_strings(id, v);
        }
    }

    fn decrypt_strings(&self, id: ObjId, obj: &mut Object) {
        match obj {
            Object::String(PdfString { bytes, .. }) => {
                if self.strings != Method::Identity {
                    *bytes = self.decrypt(self.strings, id, bytes);
                }
            }
            Object::Array(a) => {
                for v in a.iter_mut() {
                    self.decrypt_strings(id, v);
                }
            }
            Object::Dict(d) => self.decrypt_dict(id, d),
            Object::Stream(s) => self.decrypt_dict(id, &mut s.dict),
            _ => {}
        }
    }

    /// A stream-level `/Crypt` filter (§7.4.10): remove it from the filter
    /// chain and return the method it names.
    fn take_crypt_filter(&self, d: &mut Dict) -> Option<Method> {
        let filters: Vec<Object> = match d.get(b"Filter") {
            Some(Object::Array(a)) => a.clone(),
            Some(n @ Object::Name(_)) => vec![n.clone()],
            _ => return None,
        };
        let pos = filters
            .iter()
            .position(|f| f.as_name() == Some(&b"Crypt"[..]))?;
        let params: Vec<Object> = match d.get(b"DecodeParms") {
            Some(Object::Array(a)) => a.clone(),
            Some(p) => vec![p.clone()],
            None => Vec::new(),
        };
        let name = match params.get(pos) {
            Some(Object::Dict(p)) => p
                .get(b"Name")
                .and_then(Object::as_name)
                .unwrap_or(b"Identity"),
            _ => b"Identity",
        }
        .to_vec();
        let mut filters = filters;
        filters.remove(pos);
        let mut params = params;
        if pos < params.len() {
            params.remove(pos);
        }
        if filters.is_empty() {
            d.remove(b"Filter");
            d.remove(b"DecodeParms");
        } else {
            d.insert(Name::from("Filter"), Object::Array(filters));
            if params.is_empty() {
                d.remove(b"DecodeParms");
            } else {
                d.insert(Name::from("DecodeParms"), Object::Array(params));
            }
        }
        if name == b"Identity" {
            return Some(Method::Identity);
        }
        Some(
            self.filters
                .iter()
                .find(|(n, _)| *n == name)
                .map_or(self.streams, |(_, m)| *m),
        )
    }

    fn decrypt(&self, method: Method, id: ObjId, data: &[u8]) -> Vec<u8> {
        match method {
            Method::Identity => data.to_vec(),
            Method::Rc4 => rc4(&self.object_key(id, false), data),
            Method::Aes128 => aes_cbc_decrypt(&self.object_key(id, true), data),
            Method::Aes256 => aes_cbc_decrypt(&self.key, data),
        }
    }

    /// Algorithm 1: per-object key for RC4 and AES-128.
    fn object_key(&self, id: ObjId, aes: bool) -> Vec<u8> {
        let mut m = self.key.clone();
        m.extend_from_slice(id.num.to_le_bytes().get(..3).unwrap_or(&[]));
        m.extend_from_slice(&id.generation.to_le_bytes());
        if aes {
            m.extend_from_slice(b"sAlT");
        }
        let h = md5::digest(&m);
        let n = self.key.len().saturating_add(5).min(16);
        h.get(..n).unwrap_or(&h).to_vec()
    }
}

fn bad_password(given: Option<&str>) -> Error {
    Error::new(
        ErrorKind::Password,
        if given.is_some() {
            "incorrect password"
        } else {
            "document needs a password"
        },
    )
}

/// R2–R4 passwords are PDFDocEncoding; Latin-1 covers the common subset.
pub(crate) fn latin1(pw: &str) -> Vec<u8> {
    pw.chars()
        .map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?'))
        .collect()
}

/// Candidate R5/R6 password bytes: the SASLprep (RFC 4013) form, then the
/// password as given when that differs or SASLprep rejects it.
#[inline(never)]
pub(crate) fn utf8_passwords(pw: &str) -> Vec<Vec<u8>> {
    let raw = utf8_password(pw);
    match crate::saslprep::saslprep(pw) {
        Some(prepped) => {
            let p = utf8_password(&prepped);
            if p == raw { vec![p] } else { vec![p, raw] }
        }
        None => vec![raw],
    }
}

/// R5/R6 passwords are UTF-8, at most 127 bytes (§7.6.4.3.3).
fn utf8_password(pw: &str) -> Vec<u8> {
    let mut end = pw.len().min(127);
    while !pw.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    pw.get(..end).unwrap_or("").as_bytes().to_vec()
}

#[inline(never)]
pub(crate) fn padded(pw: &[u8]) -> [u8; 32] {
    let mut out = PAD;
    let n = pw.len().min(32);
    if let (Some(dst), Some(src)) = (out.get_mut(..n), pw.get(..n)) {
        dst.copy_from_slice(src);
    }
    if let (Some(dst), Some(src)) = (out.get_mut(n..), PAD.get(..32usize.saturating_sub(n))) {
        dst.copy_from_slice(src);
    }
    out
}

/// Parameters of an R2–R4 handler.
pub(crate) struct Legacy<'a> {
    pub(crate) o: &'a [u8],
    pub(crate) u: &'a [u8],
    pub(crate) p: u32,
    pub(crate) id0: &'a [u8],
    pub(crate) n: usize,
    pub(crate) r: i64,
    pub(crate) encrypt_metadata: bool,
}

impl Legacy<'_> {
    /// Algorithm 2: file key from a user password.
    #[inline(never)]
    pub(crate) fn key(&self, pw: &[u8]) -> Vec<u8> {
        let mut m = padded(pw).to_vec();
        m.extend_from_slice(self.o.get(..32).unwrap_or(self.o));
        m.extend_from_slice(&self.p.to_le_bytes());
        m.extend_from_slice(self.id0);
        if self.r >= 4 && !self.encrypt_metadata {
            m.extend_from_slice(&[0xFF; 4]);
        }
        let mut h = md5::digest(&m);
        if self.r >= 3 {
            for _ in 0..50 {
                h = md5::digest(h.get(..self.n).unwrap_or(&h));
            }
        }
        h.get(..self.n).unwrap_or(&h).to_vec()
    }

    /// Algorithms 4–6: the key if `pw` is the user password.
    fn try_user(&self, pw: &[u8]) -> Option<Vec<u8>> {
        let key = self.key(pw);
        let ok = if self.r == 2 {
            Some(rc4(&key, &PAD).as_slice()) == self.u.get(..32)
        } else {
            let mut m = PAD.to_vec();
            m.extend_from_slice(self.id0);
            let mut x = rc4(&key, &md5::digest(&m));
            for i in 1..=19u8 {
                let k: Vec<u8> = key.iter().map(|b| b ^ i).collect();
                x = rc4(&k, &x);
            }
            x.get(..16).is_some() && x.get(..16) == self.u.get(..16)
        };
        ok.then_some(key)
    }

    /// Algorithm 7: recover the user password from the owner password,
    /// then authenticate with it.
    fn try_owner(&self, pw: &[u8]) -> Option<Vec<u8>> {
        let mut h = md5::digest(&padded(pw));
        if self.r >= 3 {
            for _ in 0..50 {
                h = md5::digest(&h);
            }
        }
        let k = h.get(..self.n).unwrap_or(&h);
        let o = self.o.get(..32).unwrap_or(self.o);
        let user = if self.r == 2 {
            rc4(k, o)
        } else {
            let mut x = o.to_vec();
            for i in (0..=19u8).rev() {
                let ki: Vec<u8> = k.iter().map(|b| b ^ i).collect();
                x = rc4(&ki, &x);
            }
            x
        };
        self.try_user(&user)
    }
}

/// R5/R6 (Algorithms 2.A/2.B): validate against `/U` or `/O` (`hash_src`)
/// and unwrap the file key from `/UE` or `/OE`. `udata` is the first 48
/// bytes of `/U` for the owner check, empty for the user check.
fn modern_key(
    pw: &[u8],
    hash_src: &[u8],
    wrapped: &[u8],
    udata: &[u8],
    r6: bool,
) -> Option<Vec<u8>> {
    let check = hash_src.get(..32)?;
    let vsalt = hash_src.get(32..40)?;
    let ksalt = hash_src.get(40..48)?;
    if hash_2b(pw, vsalt, udata, r6).get(..) != Some(check) {
        return None;
    }
    let ik = hash_2b(pw, ksalt, udata, r6);
    let wrapped = wrapped.get(..32)?;
    let cipher = Aes256::new_from_slice(&ik).ok()?;
    // AES-256 CBC, zero IV, no padding.
    let mut prev = [0u8; 16];
    let mut out = Vec::with_capacity(32);
    for block in wrapped.as_chunks::<16>().0 {
        let mut b = GenericArray::clone_from_slice(block);
        cipher.decrypt_block(&mut b);
        out.extend(b.iter().zip(prev).map(|(x, p)| x ^ p));
        prev = *block;
    }
    Some(out)
}

/// Algorithm 2.B (R6), or plain SHA-256 for R5.
#[inline(never)]
pub(crate) fn hash_2b(pw: &[u8], salt: &[u8], udata: &[u8], r6: bool) -> Vec<u8> {
    let mut k: Vec<u8> = Sha256::new()
        .chain_update(pw)
        .chain_update(salt)
        .chain_update(udata)
        .finalize()
        .to_vec();
    if !r6 {
        return k;
    }
    let mut round: u32 = 0;
    let mut last: u8 = 0;
    while round < 64 || u32::from(last) > round.saturating_sub(32) {
        let mut k1 = Vec::with_capacity(
            pw.len()
                .saturating_add(k.len())
                .saturating_add(udata.len())
                .saturating_mul(64),
        );
        for _ in 0..64 {
            k1.extend_from_slice(pw);
            k1.extend_from_slice(&k);
            k1.extend_from_slice(udata);
        }
        let (Some(key), Some(iv)) = (k.get(..16), k.get(16..32)) else {
            break;
        };
        let e = aes128_cbc_encrypt_nopad(key, iv, &k1);
        let sum: u32 = e.iter().take(16).map(|b| u32::from(*b)).sum();
        k = match sum % 3 {
            0 => Sha256::digest(&e).to_vec(),
            1 => Sha384::digest(&e).to_vec(),
            _ => Sha512::digest(&e).to_vec(),
        };
        last = e.last().copied().unwrap_or(0);
        round = round.saturating_add(1);
    }
    k.truncate(32);
    k
}

fn aes128_cbc_encrypt_nopad(key: &[u8], iv: &[u8], data: &[u8]) -> Vec<u8> {
    let Ok(cipher) = Aes128::new_from_slice(key) else {
        return Vec::new();
    };
    let mut prev = [0u8; 16];
    if let Some(iv) = iv.first_chunk::<16>() {
        prev = *iv;
    }
    let mut out = Vec::with_capacity(data.len());
    for block in data.as_chunks::<16>().0 {
        let mut b = GenericArray::from([0u8; 16]);
        for ((d, x), p) in b.iter_mut().zip(block).zip(prev) {
            *d = x ^ p;
        }
        cipher.encrypt_block(&mut b);
        prev.copy_from_slice(&b);
        out.extend_from_slice(&b);
    }
    out
}

/// AES-CBC with the IV in the first 16 bytes and PKCS#7 padding
/// (§7.6.3). Damaged data decrypts as far as it goes.
fn aes_cbc_decrypt(key: &[u8], data: &[u8]) -> Vec<u8> {
    let Some((iv, body)) = data.split_first_chunk::<16>() else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(body.len());
    let mut prev = *iv;
    let mut run = |dec: &dyn Fn(&mut GenericArray<u8, aes::cipher::consts::U16>)| {
        for block in body.as_chunks::<16>().0 {
            let mut b = GenericArray::clone_from_slice(block);
            dec(&mut b);
            out.extend(b.iter().zip(prev).map(|(x, p)| x ^ p));
            prev = *block;
        }
    };
    match key.len() {
        16 => match Aes128::new_from_slice(key) {
            Ok(c) => run(&|b| c.decrypt_block(b)),
            Err(_) => return Vec::new(),
        },
        32 => match Aes256::new_from_slice(key) {
            Ok(c) => run(&|b| c.decrypt_block(b)),
            Err(_) => return Vec::new(),
        },
        _ => return Vec::new(),
    }
    if let Some(&pad) = out.last() {
        let pad = usize::from(pad);
        let len = out.len();
        if (1..=16).contains(&pad)
            && pad <= len
            && out
                .get(len.saturating_sub(pad)..)
                .is_some_and(|t| t.iter().all(|b| usize::from(*b) == pad))
        {
            out.truncate(len.saturating_sub(pad));
        }
    }
    out
}

/// RC4 (ARC4) stream cipher.
#[inline(never)]
pub(crate) fn rc4(key: &[u8], data: &[u8]) -> Vec<u8> {
    if key.is_empty() {
        return data.to_vec();
    }
    let mut s: [u8; 256] = std::array::from_fn(|i| i as u8);
    let mut j: u8 = 0;
    for (i, k) in (0..256usize).zip(key.iter().copied().cycle()) {
        let si = s.get(i).copied().unwrap_or(0);
        j = j.wrapping_add(si).wrapping_add(k);
        s.swap(i, usize::from(j));
    }
    let (mut i, mut j) = (0u8, 0u8);
    data.iter()
        .map(|b| {
            i = i.wrapping_add(1);
            let si = s.get(usize::from(i)).copied().unwrap_or(0);
            j = j.wrapping_add(si);
            s.swap(usize::from(i), usize::from(j));
            // After the swap s[j] holds the old s[i] and s[i] the old s[j].
            let sj = s.get(usize::from(i)).copied().unwrap_or(0);
            let t = si.wrapping_add(sj);
            b ^ s.get(usize::from(t)).copied().unwrap_or(0)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{aes_cbc_decrypt, rc4};

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    #[test]
    fn rc4_vectors() {
        // Classic test vectors (Key/Plaintext, Wiki/pedia, Secret/Attack at dawn).
        assert_eq!(hex(&rc4(b"Key", b"Plaintext")), "bbf316e8d940af0ad3");
        assert_eq!(hex(&rc4(b"Wiki", b"pedia")), "1021bf0420");
        assert_eq!(
            hex(&rc4(b"Secret", b"Attack at dawn")),
            "45a01f645fc35b383552544b9bf5"
        );
    }

    #[test]
    fn aes_cbc_short_input_is_empty_not_a_panic() {
        assert!(aes_cbc_decrypt(&[0; 16], &[1, 2, 3]).is_empty());
        assert!(aes_cbc_decrypt(&[0; 7], &[0; 48]).is_empty());
    }
}
