//! Standard security handler: encryption on save (ISO 32000-2 §7.6, D118).
//!
//! Two methods: AES-256 (`/V 5 /R 6`, `AESV3`), the default, and AES-128
//! (`/V 4 /R 4`, `AESV2`) for older readers. RC4 is not offered: it is
//! broken and PDF 2.0 deprecates it.
//!
//! Quire has no random source of its own, so the caller passes a 32-byte
//! seed (the JS binding fills it from `crypto.getRandomValues`). Every key,
//! salt and IV is derived from it with SHA-256 in counter mode, so the same
//! seed gives the same bytes.
//!
//! Written from the specification only (docs/CLEAN_ROOM.md); the key
//! derivations are the ones `crypt.rs` checks passwords with.

use aes::cipher::consts::U16;
use aes::cipher::generic_array::GenericArray;
use aes::cipher::{BlockEncrypt, KeyInit};
use aes::{Aes128, Aes256};
use sha2::{Digest, Sha256};

use crate::crypt::{Legacy, PAD, hash_2b, latin1, padded, rc4, utf8_passwords};
use crate::error::{Error, ErrorKind, Result};
use crate::md5;
use crate::object::{Dict, Name, Object, PdfString};

/// The cipher a document is encrypted with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EncryptMethod {
    /// AES-256 (`/V 5 /R 6`), PDF 2.0. The default.
    #[default]
    Aes256,
    /// AES-128 (`/V 4 /R 4`), PDF 1.6, for readers without AES-256.
    /// Passwords must be Latin-1.
    Aes128,
}

/// What a reader may do when the document is opened with the user
/// password (`/P`, Table 22). Everything is allowed by default. Readers
/// enforce these; Quire records them only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Permissions {
    /// Print (bit 3).
    pub print: bool,
    /// Print at full quality; with `print` off this has no effect (bit 12).
    pub print_high_quality: bool,
    /// Change the document in ways other than those below (bit 4).
    pub modify: bool,
    /// Copy or extract text and graphics (bit 5).
    pub copy: bool,
    /// Add or change annotations, and fill forms (bit 6).
    pub annotate: bool,
    /// Fill existing form fields, even with `annotate` off (bit 9).
    pub fill_forms: bool,
    /// Extract text and graphics for accessibility (bit 10).
    pub accessibility: bool,
    /// Insert, rotate or delete pages and build bookmarks (bit 11).
    pub assemble: bool,
}

impl Default for Permissions {
    fn default() -> Self {
        Permissions {
            print: true,
            print_high_quality: true,
            modify: true,
            copy: true,
            annotate: true,
            fill_forms: true,
            accessibility: true,
            assemble: true,
        }
    }
}

impl Permissions {
    /// The `/P` value: reserved bits 7–8 and 13–32 set, 1–2 clear.
    pub fn bits(&self) -> u32 {
        let mut p: u32 = 0xFFFF_F0C0;
        // Bit n of Table 22 is 1 << (n - 1).
        for (on, mask) in [
            (self.print, 1 << 2),
            (self.modify, 1 << 3),
            (self.copy, 1 << 4),
            (self.annotate, 1 << 5),
            (self.fill_forms, 1 << 8),
            (self.accessibility, 1 << 9),
            (self.assemble, 1 << 10),
            (self.print_high_quality, 1 << 11),
        ] {
            if on {
                p |= mask;
            }
        }
        p
    }
}

/// [`crate::SaveOptions::encrypt`]: encrypt the saved document.
#[derive(Clone, PartialEq, Eq)]
pub struct Encryption {
    pub method: EncryptMethod,
    /// Needed to open the document; empty opens it without a prompt
    /// (useful with restricted `permissions`).
    pub user_password: String,
    /// Gives full access. `None` uses the user password.
    pub owner_password: Option<String>,
    pub permissions: Permissions,
    /// 32 random bytes. Keys, salts and IVs are derived from them, so they
    /// must come from a cryptographic random source and never be reused.
    pub seed: [u8; 32],
}

impl std::fmt::Debug for Encryption {
    // Passwords and the seed stay out of logs.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Encryption")
            .field("method", &self.method)
            .field("permissions", &self.permissions)
            .finish_non_exhaustive()
    }
}

/// SHA-256 in counter mode over the caller's seed.
struct Drbg {
    seed: [u8; 32],
    counter: u64,
    buf: Vec<u8>,
}

impl Drbg {
    fn new(seed: [u8; 32]) -> Self {
        Drbg {
            seed,
            counter: 0,
            buf: Vec::new(),
        }
    }

    fn fill(&mut self, out: &mut [u8]) {
        for b in out {
            if self.buf.is_empty() {
                let block = Sha256::new()
                    .chain_update(b"quire-encrypt")
                    .chain_update(self.seed)
                    .chain_update(self.counter.to_le_bytes())
                    .finalize();
                self.counter = self.counter.wrapping_add(1);
                self.buf = block.to_vec();
            }
            *b = self.buf.pop().unwrap_or(0);
        }
    }

    fn bytes<const N: usize>(&mut self) -> [u8; N] {
        let mut out = [0u8; N];
        self.fill(&mut out);
        out
    }
}

/// Encrypts the strings and streams of one save.
pub(crate) struct Encrypter {
    method: EncryptMethod,
    key: Vec<u8>,
    rng: Drbg,
    /// The `/Encrypt` dictionary, written unencrypted.
    pub(crate) dict: Dict,
    /// First `/ID` element; AES-128 keys depend on it.
    pub(crate) id0: Vec<u8>,
}

fn invalid(msg: &str) -> Error {
    Error::new(ErrorKind::InvalidArgument, msg)
}

fn name(n: &str) -> Object {
    Object::Name(Name::from(n))
}

fn dict_of(entries: Vec<(&str, Object)>) -> Dict {
    let mut d = Dict::new();
    for (k, v) in entries {
        d.insert(Name::from(k), v);
    }
    d
}

/// The `/Encrypt` strings of one method, by key.
type Strings = Vec<(&'static str, Vec<u8>)>;

/// AES-256 (R6): the file key, `/U`, `/UE`, `/O`, `/OE` and `/Perms`.
#[inline(never)]
fn r6(user: &str, owner: &str, p: u32, rng: &mut Drbg) -> (Vec<u8>, Strings) {
    let user = r6_password(user);
    let owner = r6_password(owner);
    let key = rng.bytes::<32>();
    let (uvs, uks) = (rng.bytes::<8>(), rng.bytes::<8>());
    let (ovs, oks) = (rng.bytes::<8>(), rng.bytes::<8>());
    // Algorithm 8: /U and /UE.
    let mut u = hash_2b(&user, &uvs, &[], true);
    u.extend_from_slice(&uvs);
    u.extend_from_slice(&uks);
    let ue = aes256_wrap(&hash_2b(&user, &uks, &[], true), &key);
    // Algorithm 9: /O and /OE, over the 48 bytes of /U.
    let mut o = hash_2b(&owner, &ovs, &u, true);
    o.extend_from_slice(&ovs);
    o.extend_from_slice(&oks);
    let oe = aes256_wrap(&hash_2b(&owner, &oks, &u, true), &key);
    // Algorithm 10: /Perms.
    let mut perms = [0u8; 16];
    let tail = rng.bytes::<4>();
    for (dst, src) in perms.iter_mut().zip(
        p.to_le_bytes()
            .into_iter()
            .chain([0xFF; 4])
            .chain(*b"Tadb")
            .chain(tail),
    ) {
        *dst = src;
    }
    let perms = aes256_wrap(&key, &perms);
    (
        key.to_vec(),
        vec![("O", o), ("U", u), ("OE", oe), ("UE", ue), ("Perms", perms)],
    )
}

/// AES-128 (R4): the file key, `/O` and `/U`.
#[inline(never)]
fn r4(user: &str, owner: &str, p: u32, id0: &[u8], rng: &mut Drbg) -> Result<(Vec<u8>, Strings)> {
    let user = r4_password(user)?;
    let owner = r4_password(owner)?;
    // Algorithm 3: /O from the owner and user passwords.
    let mut h = md5::digest(&padded(&owner));
    for _ in 0..50 {
        h = md5::digest(&h);
    }
    let mut o = rc4(&h, &padded(&user));
    for i in 1..=19u8 {
        let k: Vec<u8> = h.iter().map(|b| b ^ i).collect();
        o = rc4(&k, &o);
    }
    // Algorithm 2: the file key.
    let key = Legacy {
        o: &o,
        u: &[],
        p,
        id0,
        n: 16,
        r: 4,
        encrypt_metadata: true,
    }
    .key(&user);
    // Algorithm 5: /U.
    let mut m = PAD.to_vec();
    m.extend_from_slice(id0);
    let mut u = rc4(&key, &md5::digest(&m));
    for i in 1..=19u8 {
        let k: Vec<u8> = key.iter().map(|b| b ^ i).collect();
        u = rc4(&k, &u);
    }
    u.extend_from_slice(&rng.bytes::<16>());
    Ok((key, vec![("O", o), ("U", u)]))
}

impl Encrypter {
    /// `id0` is the first `/ID` element the file will carry, or `None` to
    /// make a random one.
    pub(crate) fn new(opts: &Encryption, id0: Option<Vec<u8>>) -> Result<Encrypter> {
        let mut rng = Drbg::new(opts.seed);
        let id0 = id0.unwrap_or_else(|| rng.bytes::<16>().to_vec());
        let owner = opts
            .owner_password
            .as_deref()
            .unwrap_or(&opts.user_password);
        let p = opts.permissions.bits();
        let (v, cfm, key, strings) = match opts.method {
            EncryptMethod::Aes256 => {
                let (key, strings) = r6(&opts.user_password, owner, p, &mut rng);
                (5, "AESV3", key, strings)
            }
            EncryptMethod::Aes128 => {
                let (key, strings) = r4(&opts.user_password, owner, p, &id0, &mut rng)?;
                (4, "AESV2", key, strings)
            }
        };
        let bits = i64::try_from(key.len()).unwrap_or(0).saturating_mul(8);
        let std_cf = dict_of(vec![
            ("Type", name("CryptFilter")),
            ("CFM", name(cfm)),
            ("AuthEvent", name("DocOpen")),
            ("Length", Object::Integer(bits / 8)),
        ]);
        let mut entries = vec![
            ("Filter", name("Standard")),
            ("V", Object::Integer(v)),
            // /R is 6 for /V 5 and 4 for /V 4.
            ("R", Object::Integer(if v == 5 { 6 } else { 4 })),
            ("Length", Object::Integer(bits)),
            (
                "CF",
                Object::Dict(dict_of(vec![("StdCF", Object::Dict(std_cf))])),
            ),
            ("StmF", name("StdCF")),
            ("StrF", name("StdCF")),
            // /P is a signed 32-bit integer.
            (
                "P",
                Object::Integer(i64::from(i32::from_le_bytes(p.to_le_bytes()))),
            ),
        ];
        for (k, b) in strings {
            entries.push((
                k,
                Object::String(PdfString {
                    bytes: b,
                    hex: true,
                }),
            ));
        }
        Ok(Encrypter {
            method: opts.method,
            key,
            rng,
            dict: dict_of(entries),
            id0,
        })
    }

    /// The lowest PDF version that defines the method.
    pub(crate) fn min_version(&self) -> (u8, u8) {
        match self.method {
            EncryptMethod::Aes256 => (2, 0),
            EncryptMethod::Aes128 => (1, 6),
        }
    }

    /// Encrypt data of object `num` (generation 0): AES-CBC with a fresh IV
    /// in front and PKCS#7 padding (§7.6.3).
    pub(crate) fn encrypt(&mut self, num: u32, data: &[u8]) -> Vec<u8> {
        let iv = self.rng.bytes::<16>();
        match self.method {
            EncryptMethod::Aes256 => match Aes256::new_from_slice(&self.key) {
                Ok(c) => cbc_pkcs7(&c, iv, data),
                Err(_) => Vec::new(),
            },
            EncryptMethod::Aes128 => {
                // Algorithm 1 with "sAlT" for AES.
                let mut m = self.key.clone();
                m.extend_from_slice(num.to_le_bytes().get(..3).unwrap_or(&[]));
                m.extend_from_slice(&[0, 0]);
                m.extend_from_slice(b"sAlT");
                match Aes128::new_from_slice(&md5::digest(&m)) {
                    Ok(c) => cbc_pkcs7(&c, iv, data),
                    Err(_) => Vec::new(),
                }
            }
        }
    }

    /// Encrypt every string in `o`, except a signature's `/Contents`.
    pub(crate) fn encrypt_strings(&mut self, num: u32, o: &mut Object) {
        match o {
            Object::String(s) => {
                s.bytes = self.encrypt(num, &s.bytes);
                s.hex = true;
            }
            Object::Array(a) => {
                for x in a {
                    self.encrypt_strings(num, x);
                }
            }
            Object::Dict(d) => self.encrypt_dict(num, d),
            Object::Stream(s) => self.encrypt_dict(num, &mut s.dict),
            _ => {}
        }
    }

    pub(crate) fn encrypt_dict(&mut self, num: u32, d: &mut Dict) {
        // §7.6.2: a signature dictionary's /Contents is never encrypted.
        let signature = d.get(b"ByteRange").is_some();
        for (k, v) in d.iter_mut() {
            if signature && k.as_bytes() == b"Contents" {
                continue;
            }
            self.encrypt_strings(num, v);
        }
    }
}

/// R6 password bytes: SASLprep (RFC 4013), UTF-8, at most 127 bytes.
fn r6_password(pw: &str) -> Vec<u8> {
    utf8_passwords(pw).into_iter().next().unwrap_or_default()
}

/// R4 password bytes: Latin-1 (PDFDocEncoding's common subset).
fn r4_password(pw: &str) -> Result<Vec<u8>> {
    if pw.chars().any(|c| u32::from(c) > 0xFF) {
        return Err(invalid(
            "AES-128 passwords must be Latin-1; use AES-256 for other characters",
        ));
    }
    Ok(latin1(pw))
}

/// AES-256 CBC with a zero IV and no padding, for /UE, /OE and /Perms.
#[inline(never)]
fn aes256_wrap(key: &[u8], data: &[u8]) -> Vec<u8> {
    let Ok(c) = Aes256::new_from_slice(key) else {
        return Vec::new();
    };
    let mut prev = [0u8; 16];
    let mut out = Vec::with_capacity(data.len());
    for block in data.as_chunks::<16>().0 {
        let mut b = GenericArray::from([0u8; 16]);
        for ((d, x), p) in b.iter_mut().zip(block).zip(prev) {
            *d = x ^ p;
        }
        c.encrypt_block(&mut b);
        prev.copy_from_slice(&b);
        out.extend_from_slice(&b);
    }
    out
}

/// AES-CBC with `iv` written first and PKCS#7 padding.
#[inline(never)]
fn cbc_pkcs7(c: &impl BlockEncrypt<BlockSize = U16>, iv: [u8; 16], data: &[u8]) -> Vec<u8> {
    let pad = 16usize.saturating_sub(data.len() % 16);
    let mut out = Vec::with_capacity(data.len().saturating_add(pad).saturating_add(16));
    out.extend_from_slice(&iv);
    let mut prev = iv;
    let (full, rest) = data.as_chunks::<16>();
    let mut last = [u8::try_from(pad).unwrap_or(16); 16];
    if let Some(dst) = last.get_mut(..rest.len()) {
        dst.copy_from_slice(rest);
    }
    for block in full.iter().chain(std::iter::once(&last)) {
        let mut b = GenericArray::from([0u8; 16]);
        for ((d, x), p) in b.iter_mut().zip(block).zip(prev) {
            *d = x ^ p;
        }
        c.encrypt_block(&mut b);
        prev.copy_from_slice(&b);
        out.extend_from_slice(&b);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_bits() {
        assert_eq!(Permissions::default().bits(), 0xFFFF_FFFC);
        let none = Permissions {
            print: false,
            print_high_quality: false,
            modify: false,
            copy: false,
            annotate: false,
            fill_forms: false,
            accessibility: false,
            assemble: false,
        };
        assert_eq!(none.bits(), 0xFFFF_F0C0);
    }

    #[test]
    fn pkcs7_pads_a_full_block_on_aligned_input() {
        let c = Aes128::new_from_slice(&[7; 16]).ok();
        let Some(c) = c else { return };
        assert_eq!(cbc_pkcs7(&c, [0; 16], &[1; 16]).len(), 48);
        assert_eq!(cbc_pkcs7(&c, [0; 16], &[1; 15]).len(), 32);
        assert_eq!(cbc_pkcs7(&c, [0; 16], &[]).len(), 32);
    }

    #[test]
    fn aes128_rejects_non_latin1_passwords() {
        let opts = Encryption {
            method: EncryptMethod::Aes128,
            user_password: "日本".into(),
            owner_password: None,
            permissions: Permissions::default(),
            seed: [1; 32],
        };
        assert!(Encrypter::new(&opts, None).is_err());
    }
}
