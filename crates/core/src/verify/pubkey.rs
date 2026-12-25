//! Public keys, signature algorithms and the verification itself. The
//! arithmetic is RustCrypto's; the structures are read here (RFC 8017,
//! RFC 3279, RFC 5758, RFC 4055, RFC 5480).

use p256::ecdsa::signature::hazmat::PrehashVerifier;
use rsa::{BoxedUint, Pkcs1v15Sign, Pss, PublicKey};

use super::{Fail, arcs};
use crate::cms::DigestAlgorithm;
use crate::der::{self, Tlv};

/// Salt lengths past this are refused.
const MAX_SALT: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Hash {
    Sha1,
    Sha256,
    Sha384,
    Sha512,
}

impl Hash {
    pub(crate) const ALL: [Hash; 4] = [Hash::Sha1, Hash::Sha256, Hash::Sha384, Hash::Sha512];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Hash::Sha1 => "SHA-1",
            Hash::Sha256 => "SHA-256",
            Hash::Sha384 => "SHA-384",
            Hash::Sha512 => "SHA-512",
        }
    }

    fn arcs(self) -> &'static [u64] {
        match self {
            Hash::Sha1 => &[1, 3, 14, 3, 2, 26],
            Hash::Sha256 => &[2, 16, 840, 1, 101, 3, 4, 2, 1],
            Hash::Sha384 => &[2, 16, 840, 1, 101, 3, 4, 2, 2],
            Hash::Sha512 => &[2, 16, 840, 1, 101, 3, 4, 2, 3],
        }
    }

    pub(crate) fn digest(self, parts: &[&[u8]]) -> Vec<u8> {
        match self {
            Hash::Sha1 => {
                use sha1::{Digest, Sha1};
                let mut h = Sha1::new();
                for p in parts {
                    h.update(p);
                }
                h.finalize().to_vec()
            }
            Hash::Sha256 => DigestAlgorithm::Sha256.digest(parts),
            Hash::Sha384 => DigestAlgorithm::Sha384.digest(parts),
            Hash::Sha512 => DigestAlgorithm::Sha512.digest(parts),
        }
    }

    /// The digest an `AlgorithmIdentifier` names.
    pub(crate) fn from_alg(alg: &Tlv<'_>) -> Result<Hash, Fail> {
        let (oid, _) = der::expect(alg.content, der::OID)?;
        let oid = arcs(oid.content)?;
        Hash::ALL
            .into_iter()
            .find(|h| h.arcs() == oid)
            .ok_or_else(|| match oid.as_slice() {
                [1, 2, 840, 113549, 2, 5] => Fail::unsupported("MD5 digests are not accepted"),
                [1, 2, 840, 113549, 2, 2] => Fail::unsupported("MD2 digests are not accepted"),
                _ => Fail::unsupported("unknown digest algorithm"),
            })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scheme {
    Pkcs1,
    Pss { salt: usize },
    Ecdsa,
}

/// The scheme and digest of a `signatureAlgorithm`. `digest` is the
/// SignerInfo's: `rsaEncryption` takes it, every other algorithm must agree
/// with it.
pub(crate) fn signature_algorithm(
    alg: &Tlv<'_>,
    digest: Option<Hash>,
) -> Result<(Scheme, Hash), Fail> {
    let (oid, params) = der::expect(alg.content, der::OID)?;
    let found = match arcs(oid.content)?.as_slice() {
        [1, 2, 840, 113549, 1, 1, 1] => (
            Scheme::Pkcs1,
            digest.ok_or_else(|| Fail::unsupported("rsaEncryption names no digest"))?,
        ),
        [1, 2, 840, 113549, 1, 1, 5] => (Scheme::Pkcs1, Hash::Sha1),
        [1, 2, 840, 113549, 1, 1, 11] => (Scheme::Pkcs1, Hash::Sha256),
        [1, 2, 840, 113549, 1, 1, 12] => (Scheme::Pkcs1, Hash::Sha384),
        [1, 2, 840, 113549, 1, 1, 13] => (Scheme::Pkcs1, Hash::Sha512),
        [1, 2, 840, 113549, 1, 1, 10] => pss_params(params)?,
        [1, 2, 840, 10045, 4, 1] => (Scheme::Ecdsa, Hash::Sha1),
        [1, 2, 840, 10045, 4, 3, 2] => (Scheme::Ecdsa, Hash::Sha256),
        [1, 2, 840, 10045, 4, 3, 3] => (Scheme::Ecdsa, Hash::Sha384),
        [1, 2, 840, 10045, 4, 3, 4] => (Scheme::Ecdsa, Hash::Sha512),
        [1, 2, 840, 113549, 1, 1, 2 | 4] => {
            return Err(Fail::unsupported("MD2 and MD5 signatures are not accepted"));
        }
        _ => return Err(Fail::unsupported("unknown signature algorithm")),
    };
    if digest.is_some_and(|d| d != found.1) {
        return Err(Fail::malformed(
            "the digest and signature algorithms disagree",
        ));
    }
    Ok(found)
}

/// `RSASSA-PSS-params` (RFC 4055): every field has a SHA-1 era default.
fn pss_params(params: &[u8]) -> Result<(Scheme, Hash), Fail> {
    let mut hash = Hash::Sha1;
    let mut mgf = Hash::Sha1;
    let mut salt = 20usize;
    if !params.is_empty() {
        let (seq, _) = der::expect(params, der::SEQUENCE)?;
        for field in der::children(seq.content)? {
            let (value, _) = der::read(field.content)?;
            match field.tag {
                0xa0 => hash = Hash::from_alg(&value)?,
                0xa1 => {
                    let (oid, inner) = der::expect(value.content, der::OID)?;
                    if arcs(oid.content)? != [1, 2, 840, 113549, 1, 1, 8] {
                        return Err(Fail::unsupported("unknown PSS mask function"));
                    }
                    let (inner, _) = der::expect(inner, der::SEQUENCE)?;
                    mgf = Hash::from_alg(&inner)?;
                }
                0xa2 => {
                    salt = small_uint(&value)
                        .filter(|n| *n <= MAX_SALT)
                        .ok_or_else(|| Fail::unsupported("PSS salt length out of range"))?;
                }
                0xa3 if small_uint(&value) == Some(1) => {}
                _ => return Err(Fail::unsupported("unknown PSS parameter")),
            }
        }
    }
    if mgf != hash {
        return Err(Fail::unsupported(
            "PSS with a different mask function digest",
        ));
    }
    Ok((Scheme::Pss { salt }, hash))
}

/// A small non-negative INTEGER.
pub(crate) fn small_uint(t: &Tlv<'_>) -> Option<usize> {
    if t.tag != der::INTEGER || t.content.first().is_none_or(|b| b & 0x80 != 0) {
        return None;
    }
    let m = der::int_magnitude(t.content);
    (m.len() <= 4).then(|| m.iter().fold(0usize, |a, b| (a << 8) | usize::from(*b)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Curve {
    P256,
    P384,
    P521,
}

#[derive(Debug, Clone)]
pub(crate) enum Key {
    Rsa {
        n: Vec<u8>,
        e: Vec<u8>,
        bits: u32,
        /// An `id-RSASSA-PSS` key signs only with PSS.
        pss_only: bool,
    },
    Ec {
        curve: Curve,
        point: Vec<u8>,
    },
    Unknown,
}

impl Key {
    /// Read a `SubjectPublicKeyInfo`. Keys that can't be used are
    /// [`Key::Unknown`].
    pub(crate) fn from_spki(spki: &[u8]) -> Key {
        Key::read(spki).unwrap_or(Key::Unknown)
    }

    fn read(spki: &[u8]) -> Result<Key, Fail> {
        let (spki, _) = der::expect(spki, der::SEQUENCE)?;
        let (alg, rest) = der::expect(spki.content, der::SEQUENCE)?;
        let (oid, params) = der::expect(alg.content, der::OID)?;
        let (bits, _) = der::expect(rest, 0x03)?;
        let Some((0, key)) = bits.content.split_first().map(|(a, b)| (*a, b)) else {
            return Ok(Key::Unknown);
        };
        Ok(match arcs(oid.content)?.as_slice() {
            [1, 2, 840, 113549, 1, 1, a @ (1 | 10)] => {
                let (seq, _) = der::expect(key, der::SEQUENCE)?;
                let (n, rest) = der::expect(seq.content, der::INTEGER)?;
                let (e, _) = der::expect(rest, der::INTEGER)?;
                let n = der::int_magnitude(n.content);
                let top = n.first().copied().unwrap_or(0);
                let bits = u32::try_from(n.len())
                    .unwrap_or(u32::MAX)
                    .saturating_mul(8)
                    .saturating_sub(top.leading_zeros());
                Key::Rsa {
                    n: n.to_vec(),
                    e: der::int_magnitude(e.content).to_vec(),
                    bits,
                    pss_only: *a == 10,
                }
            }
            [1, 2, 840, 10045, 2, 1] => {
                let (curve, _) = der::expect(params, der::OID)?;
                let curve = match arcs(curve.content)?.as_slice() {
                    [1, 2, 840, 10045, 3, 1, 7] => Curve::P256,
                    [1, 3, 132, 0, 34] => Curve::P384,
                    [1, 3, 132, 0, 35] => Curve::P521,
                    _ => return Ok(Key::Unknown),
                };
                Key::Ec {
                    curve,
                    point: key.to_vec(),
                }
            }
            _ => Key::Unknown,
        })
    }

    pub(crate) fn type_name(&self) -> &'static str {
        match self {
            Key::Rsa { .. } => "RSA",
            Key::Ec { .. } => "ECDSA",
            Key::Unknown => "unknown",
        }
    }

    pub(crate) fn bits(&self) -> u32 {
        match self {
            Key::Rsa { bits, .. } => *bits,
            Key::Ec { curve, .. } => match curve {
                Curve::P256 => 256,
                Curve::P384 => 384,
                Curve::P521 => 521,
            },
            Key::Unknown => 0,
        }
    }

    pub(crate) fn is_weak(&self) -> bool {
        matches!(self, Key::Rsa { bits, .. } if *bits < 2048)
    }

    /// The reported `signatureAlgorithm`.
    pub(crate) fn algorithm_name(&self, scheme: Scheme) -> Option<&'static str> {
        Some(match (self, scheme) {
            (Key::Rsa { .. }, Scheme::Pkcs1) => "RSA-PKCS1-v1_5",
            (Key::Rsa { .. }, Scheme::Pss { .. }) => "RSA-PSS",
            (Key::Ec { curve, .. }, Scheme::Ecdsa) => match curve {
                Curve::P256 => "ECDSA-P256",
                Curve::P384 => "ECDSA-P384",
                Curve::P521 => "ECDSA-P521",
            },
            _ => return None,
        })
    }

    /// Whether `signature` over `digest` is this key's. An `Err` means the
    /// question can't be answered.
    pub(crate) fn verify(
        &self,
        scheme: Scheme,
        hash: Hash,
        digest: &[u8],
        signature: &[u8],
    ) -> Result<bool, Fail> {
        match self {
            Key::Rsa {
                n,
                e,
                bits,
                pss_only,
            } => {
                if !(1024..=8192).contains(bits) {
                    return Err(Fail::unsupported(format!(
                        "RSA keys of {bits} bits are not accepted"
                    )));
                }
                let key = PublicKey::new_with_size_limits(
                    BoxedUint::from_be_slice_vartime(n),
                    BoxedUint::from_be_slice_vartime(e),
                    1024..=8192,
                )
                .map_err(|_| Fail::unsupported("unusable RSA public key"))?;
                match scheme {
                    Scheme::Pkcs1 if !*pss_only => Ok(pkcs1(&key, hash, digest, signature)),
                    Scheme::Pss { salt } => Ok(pss(&key, hash, salt, digest, signature)),
                    _ => Err(Fail::malformed(
                        "the signature algorithm does not fit the key",
                    )),
                }
            }
            Key::Ec { curve, point } => {
                if scheme != Scheme::Ecdsa {
                    return Err(Fail::malformed(
                        "the signature algorithm does not fit the key",
                    ));
                }
                macro_rules! ecdsa {
                    ($c:ident) => {{
                        let key = $c::ecdsa::VerifyingKey::from_sec1_bytes(point)
                            .map_err(|_| Fail::unsupported("unusable EC public key"))?;
                        Ok($c::ecdsa::Signature::from_der(signature)
                            .is_ok_and(|s| key.verify_prehash(digest, &s).is_ok()))
                    }};
                }
                match curve {
                    Curve::P256 => ecdsa!(p256),
                    Curve::P384 => ecdsa!(p384),
                    Curve::P521 => ecdsa!(p521),
                }
            }
            Key::Unknown => Err(Fail::unsupported("unsupported public key or curve")),
        }
    }
}

/// RSASSA-PKCS1-v1_5: the `DigestInfo` is compared whole, with NULL
/// parameters or without (RFC 8017 9.2).
fn pkcs1(key: &PublicKey, hash: Hash, digest: &[u8], signature: &[u8]) -> bool {
    let oid = der::oid(hash.arcs());
    [der::null(), Vec::new()].iter().any(|params| {
        let info = der::seq(&[&der::seq(&[&oid, params]), &der::octets(digest)]);
        key.verify(Pkcs1v15Sign::new_unprefixed(), &info, signature)
            .is_ok()
    })
}

fn pss(key: &PublicKey, hash: Hash, salt: usize, digest: &[u8], signature: &[u8]) -> bool {
    match hash {
        Hash::Sha1 => key.verify(Pss::<sha1::Sha1>::new_with_salt(salt), digest, signature),
        Hash::Sha256 => key.verify(
            Pss::<sha2_11::Sha256>::new_with_salt(salt),
            digest,
            signature,
        ),
        Hash::Sha384 => key.verify(
            Pss::<sha2_11::Sha384>::new_with_salt(salt),
            digest,
            signature,
        ),
        Hash::Sha512 => key.verify(
            Pss::<sha2_11::Sha512>::new_with_salt(salt),
            digest,
            signature,
        ),
    }
    .is_ok()
}
