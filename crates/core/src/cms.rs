//! CMS detached signatures for PAdES (D38), written from RFC 5652 (CMS),
//! RFC 5035 (ESS signing-certificate-v2), RFC 3161 (timestamps) and
//! ETSI EN 319 142-1 (PAdES baseline).
//!
//! Quire never holds a private key. It builds the signed attributes, the
//! caller signs them (WebCrypto, an HSM, a server) and Quire wraps the raw
//! signature into `SignedData`.

use sha2::{Digest, Sha256, Sha384, Sha512};

use crate::der::{self, Tlv};
use crate::error::{Error, ErrorKind, Result};

/// Message digest for the document hash and the signed attributes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DigestAlgorithm {
    #[default]
    Sha256,
    Sha384,
    Sha512,
}

impl DigestAlgorithm {
    pub fn as_str(self) -> &'static str {
        match self {
            DigestAlgorithm::Sha256 => "SHA-256",
            DigestAlgorithm::Sha384 => "SHA-384",
            DigestAlgorithm::Sha512 => "SHA-512",
        }
    }

    pub(crate) fn digest(self, parts: &[&[u8]]) -> Vec<u8> {
        fn run<D: Digest>(parts: &[&[u8]]) -> Vec<u8> {
            let mut h = D::new();
            for p in parts {
                h.update(p);
            }
            h.finalize().to_vec()
        }
        match self {
            DigestAlgorithm::Sha256 => run::<Sha256>(parts),
            DigestAlgorithm::Sha384 => run::<Sha384>(parts),
            DigestAlgorithm::Sha512 => run::<Sha512>(parts),
        }
    }

    fn arcs(self) -> &'static [u64] {
        match self {
            DigestAlgorithm::Sha256 => &[2, 16, 840, 1, 101, 3, 4, 2, 1],
            DigestAlgorithm::Sha384 => &[2, 16, 840, 1, 101, 3, 4, 2, 2],
            DigestAlgorithm::Sha512 => &[2, 16, 840, 1, 101, 3, 4, 2, 3],
        }
    }

    /// `AlgorithmIdentifier` with parameters absent (RFC 5754 section 2).
    fn alg_id(self) -> Vec<u8> {
        der::seq(&[&der::oid(self.arcs())])
    }
}

/// The signer's key type, read from the certificate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyType {
    /// RSA, signed with PKCS#1 v1.5 (`RSASSA-PKCS1-v1_5` in WebCrypto).
    Rsa,
    /// ECDSA over a NIST curve.
    Ecdsa,
}

impl KeyType {
    pub fn as_str(self) -> &'static str {
        match self {
            KeyType::Rsa => "RSA",
            KeyType::Ecdsa => "ECDSA",
        }
    }
}

const OID_RSA: &[u64] = &[1, 2, 840, 113549, 1, 1, 1];
const OID_EC_PUBLIC_KEY: &[u64] = &[1, 2, 840, 10045, 2, 1];
const OID_DATA: &[u64] = &[1, 2, 840, 113549, 1, 7, 1];
const OID_SIGNED_DATA: &[u64] = &[1, 2, 840, 113549, 1, 7, 2];
const OID_CONTENT_TYPE: &[u64] = &[1, 2, 840, 113549, 1, 9, 3];
const OID_MESSAGE_DIGEST: &[u64] = &[1, 2, 840, 113549, 1, 9, 4];
const OID_SIGNING_CERT_V2: &[u64] = &[1, 2, 840, 113549, 1, 9, 16, 2, 47];
const OID_TIMESTAMP_TOKEN: &[u64] = &[1, 2, 840, 113549, 1, 9, 16, 2, 14];
const OID_TST_INFO: &[u64] = &[1, 2, 840, 113549, 1, 9, 16, 1, 4];
const OID_COMMON_NAME: &[u64] = &[2, 5, 4, 3];

fn invalid(m: impl Into<String>) -> Error {
    Error::new(ErrorKind::InvalidArgument, m.into())
}

/// The parts of an X.509 certificate a signature refers to.
#[derive(Debug, Clone)]
pub struct CertInfo {
    /// The whole certificate (DER).
    pub der: Vec<u8>,
    /// Issuer `Name` (DER).
    pub issuer: Vec<u8>,
    /// Serial number `INTEGER` (DER, whole TLV).
    pub serial: Vec<u8>,
    /// Subject common name, when present.
    pub common_name: Option<String>,
    pub key_type: KeyType,
}

/// Read a certificate (DER, or one PEM block).
pub fn parse_certificate(input: &[u8]) -> Result<CertInfo> {
    let der_bytes = pem_to_der(input)?;
    let bad = |m: &str| invalid(format!("not an X.509 certificate: {m}"));
    let (cert, _) = der::expect(&der_bytes, der::SEQUENCE).map_err(|_| bad("no outer SEQUENCE"))?;
    let (tbs, _) =
        der::expect(cert.content, der::SEQUENCE).map_err(|_| bad("no TBSCertificate"))?;
    let mut f = der::children(tbs.content).map_err(|_| bad("unreadable TBSCertificate"))?;
    if f.first().is_some_and(|t| t.tag == der::ctx(0)) {
        f.remove(0);
    }
    let field = |i: usize, tag: u8, what: &str| -> Result<Tlv<'_>> {
        f.get(i)
            .copied()
            .filter(|t| t.tag == tag)
            .ok_or_else(|| bad(what))
    };
    let serial = field(0, der::INTEGER, "no serial number")?.raw.to_vec();
    let issuer = field(2, der::SEQUENCE, "no issuer")?.raw.to_vec();
    let subject = field(4, der::SEQUENCE, "no subject")?;
    let spki = field(5, der::SEQUENCE, "no public key")?;
    let (alg, _) = der::expect(spki.content, der::SEQUENCE).map_err(|_| bad("no key algorithm"))?;
    let (alg_oid, _) = der::expect(alg.content, der::OID).map_err(|_| bad("no key algorithm"))?;
    let key_type = if alg_oid.raw == der::oid(OID_RSA) {
        KeyType::Rsa
    } else if alg_oid.raw == der::oid(OID_EC_PUBLIC_KEY) {
        KeyType::Ecdsa
    } else {
        return Err(Error::new(
            ErrorKind::Unsupported,
            "only RSA and ECDSA certificates can sign",
        ));
    };
    let common_name = common_name(subject.content);
    let der_owned = der_bytes.into_owned();
    Ok(CertInfo {
        der: der_owned,
        issuer,
        serial,
        common_name,
        key_type,
    })
}

/// The last common name in a `Name`.
fn common_name(name: &[u8]) -> Option<String> {
    let cn = der::oid(OID_COMMON_NAME);
    let mut found = None;
    for rdn in der::children(name).ok()? {
        for atv in der::children(rdn.content).ok()? {
            let parts = der::children(atv.content).ok()?;
            if let [t, v] = parts.as_slice()
                && t.raw == cn
            {
                found = match v.tag {
                    der::UTF8_STRING
                    | der::PRINTABLE_STRING
                    | der::IA5_STRING
                    | der::T61_STRING => Some(String::from_utf8_lossy(v.content).into_owned()),
                    der::BMP_STRING => {
                        let units: Vec<u16> = v
                            .content
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .map(|c| u16::from_be_bytes(*c))
                            .collect();
                        Some(String::from_utf16_lossy(&units))
                    }
                    _ => found,
                };
            }
        }
    }
    found
}

/// DER as is, or the first PEM block decoded.
fn pem_to_der(input: &[u8]) -> Result<std::borrow::Cow<'_, [u8]>> {
    let text = match std::str::from_utf8(input) {
        Ok(t) if t.trim_start().starts_with("-----BEGIN") => t,
        _ => return Ok(std::borrow::Cow::Borrowed(input)),
    };
    let body: String = text
        .lines()
        .skip_while(|l| !l.starts_with("-----BEGIN"))
        .skip(1)
        .take_while(|l| !l.starts_with("-----END"))
        .collect::<Vec<_>>()
        .concat();
    base64_decode(body.trim())
        .map(std::borrow::Cow::Owned)
        .ok_or_else(|| invalid("bad base64 in PEM certificate"))
}

pub(crate) fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len());
    let mut acc = 0u32;
    let mut bits = 0u32;
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c.wrapping_sub(b'A'),
            b'a'..=b'z' => c.wrapping_sub(b'a').wrapping_add(26),
            b'0'..=b'9' => c.wrapping_sub(b'0').wrapping_add(52),
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            b' ' | b'\t' | b'\r' | b'\n' => continue,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits = bits.wrapping_add(6);
        if bits >= 8 {
            bits = bits.wrapping_sub(8);
            out.push((acc >> bits) as u8);
            acc &= (1u32 << bits).wrapping_sub(1);
        }
    }
    Some(out)
}

/// The DER `SignedAttributes` (`SET OF Attribute`) the signer signs:
/// content-type, message-digest and signing-certificate-v2. PAdES forbids
/// the CMS signing-time attribute; the time is the signature
/// dictionary's `/M`.
pub(crate) fn signed_attributes(
    digest: DigestAlgorithm,
    document_digest: &[u8],
    signer: &CertInfo,
) -> Vec<u8> {
    let attr = |oid: &[u64], value: Vec<u8>| der::seq(&[&der::oid(oid), &der::set_of(vec![value])]);
    let content_type = attr(OID_CONTENT_TYPE, der::oid(OID_DATA));
    let message_digest = attr(OID_MESSAGE_DIGEST, der::octets(document_digest));
    // ESSCertIDv2: the hash algorithm defaults to SHA-256 and is then
    // omitted (DER leaves out default values).
    let cert_hash = digest.digest(&[&signer.der]);
    let general_names = der::seq(&[&der::cons(der::ctx(4), &[&signer.issuer])]);
    let issuer_serial = der::seq(&[&general_names, &signer.serial]);
    let ess_id = match digest {
        DigestAlgorithm::Sha256 => der::seq(&[&der::octets(&cert_hash), &issuer_serial]),
        other => der::seq(&[&other.alg_id(), &der::octets(&cert_hash), &issuer_serial]),
    };
    let signing_cert = attr(OID_SIGNING_CERT_V2, der::seq(&[&der::seq(&[&ess_id])]));
    der::set_of(vec![content_type, message_digest, signing_cert])
}

/// The `signatureAlgorithm` of the SignerInfo.
fn signature_alg_id(key: KeyType, digest: DigestAlgorithm) -> Vec<u8> {
    match key {
        // rsaEncryption with NULL parameters: the form PDF validators
        // accept most widely for PKCS#1 v1.5.
        KeyType::Rsa => der::seq(&[&der::oid(OID_RSA), &der::null()]),
        KeyType::Ecdsa => {
            let last = match digest {
                DigestAlgorithm::Sha256 => 2,
                DigestAlgorithm::Sha384 => 3,
                DigestAlgorithm::Sha512 => 4,
            };
            der::seq(&[&der::oid(&[1, 2, 840, 10045, 4, 3, last])])
        }
    }
}

/// Normalize an ECDSA signature to DER `Ecdsa-Sig-Value`. WebCrypto
/// returns raw `r || s` (IEEE P1363); DER input is passed through.
pub(crate) fn ecdsa_to_der(sig: &[u8]) -> Result<Vec<u8>> {
    if is_der_ecdsa(sig) {
        return Ok(sig.to_vec());
    }
    if sig.is_empty() || !sig.len().is_multiple_of(2) || sig.len() > 264 {
        return Err(invalid(
            "ECDSA signature must be raw r||s (as WebCrypto returns) or DER",
        ));
    }
    let (r, s) = sig.split_at(sig.len() / 2);
    Ok(der::seq(&[&der::uint(r), &der::uint(s)]))
}

fn is_der_ecdsa(sig: &[u8]) -> bool {
    let Ok((outer, rest)) = der::expect(sig, der::SEQUENCE) else {
        return false;
    };
    if !rest.is_empty() {
        return false;
    }
    matches!(
        der::children(outer.content).as_deref(),
        Ok([a, b]) if a.tag == der::INTEGER && b.tag == der::INTEGER
    )
}

/// The final `ContentInfo` holding `SignedData`.
pub(crate) fn signed_data(
    digest: DigestAlgorithm,
    signer: &CertInfo,
    chain: &[Vec<u8>],
    signed_attrs: &[u8],
    signature: &[u8],
    timestamp_token: Option<&[u8]>,
) -> Result<Vec<u8>> {
    let sig_value = match signer.key_type {
        KeyType::Rsa => signature.to_vec(),
        KeyType::Ecdsa => ecdsa_to_der(signature)?,
    };
    if sig_value.is_empty() {
        return Err(invalid("the signer returned an empty signature"));
    }
    // [0] IMPLICIT: the SET tag of the signed attributes becomes 0xA0.
    let mut attrs_implicit = signed_attrs.to_vec();
    if let Some(t) = attrs_implicit.first_mut() {
        *t = der::ctx(0);
    }
    let sid = der::seq(&[&signer.issuer, &signer.serial]);
    let mut si_parts: Vec<Vec<u8>> = vec![
        der::small_int(1),
        sid,
        digest.alg_id(),
        attrs_implicit,
        signature_alg_id(signer.key_type, digest),
        der::octets(&sig_value),
    ];
    if let Some(token) = timestamp_token {
        let attr = der::seq(&[
            &der::oid(OID_TIMESTAMP_TOKEN),
            &der::set_of(vec![token.to_vec()]),
        ]);
        si_parts.push(der::tlv(der::ctx(1), &attr));
    }
    let signer_info = der::tlv(der::SEQUENCE, &si_parts.concat());
    let mut certs = vec![signer.der.clone()];
    for c in chain {
        let d = pem_to_der(c)?.into_owned();
        if !certs.contains(&d) {
            certs.push(d);
        }
    }
    let sd = der::seq(&[
        &der::small_int(1),
        &der::set_of(vec![digest.alg_id()]),
        &der::seq(&[&der::oid(OID_DATA)]),
        &der::tlv(der::ctx(0), &certs.concat()),
        &der::set_of(vec![signer_info]),
    ]);
    Ok(der::seq(&[
        &der::oid(OID_SIGNED_DATA),
        &der::tlv(der::ctx(0), &sd),
    ]))
}

/// The signature value as it will sit in the SignerInfo: what a
/// timestamp covers.
pub(crate) fn signature_value(key: KeyType, signature: &[u8]) -> Result<Vec<u8>> {
    match key {
        KeyType::Rsa => Ok(signature.to_vec()),
        KeyType::Ecdsa => ecdsa_to_der(signature),
    }
}

/// An RFC 3161 `TimeStampReq` over `sig_value`, asking for the TSA's
/// certificate. Returns the request and the message imprint and nonce to
/// check the response against.
pub(crate) fn timestamp_request(digest: DigestAlgorithm, sig_value: &[u8]) -> TimestampRequest {
    let hash = digest.digest(&[sig_value]);
    let imprint = der::seq(&[&digest.alg_id(), &der::octets(&hash)]);
    // No clock or RNG in WASM: the nonce is derived from the signature,
    // which is unique per signing.
    let mut nonce = DigestAlgorithm::Sha256.digest(&[b"quire-tsa-nonce", sig_value]);
    nonce.truncate(8);
    let nonce_int = der::uint(&nonce);
    let request = der::seq(&[
        &der::small_int(1),
        &imprint,
        &nonce_int,
        &der::tlv(der::BOOLEAN, &[0xff]),
    ]);
    TimestampRequest {
        request,
        imprint,
        nonce: nonce_int,
    }
}

#[derive(Debug)]
pub(crate) struct TimestampRequest {
    pub(crate) request: Vec<u8>,
    imprint: Vec<u8>,
    nonce: Vec<u8>,
}

impl TimestampRequest {
    /// The `TimeStampToken` from a `TimeStampResp`, after checking the
    /// status, the message imprint and the nonce.
    pub(crate) fn token(&self, response: &[u8]) -> Result<Vec<u8>> {
        let bad = |m: &str| invalid(format!("timestamp response: {m}"));
        let (resp, _) =
            der::expect(response, der::SEQUENCE).map_err(|_| bad("not a TimeStampResp"))?;
        let parts = der::children(resp.content).map_err(|_| bad("unreadable"))?;
        let status = parts.first().ok_or_else(|| bad("no status"))?;
        let (code, _) = der::expect(status.content, der::INTEGER).map_err(|_| bad("no status"))?;
        let code = der::int_magnitude(code.content);
        if !matches!(code, [0] | [1]) {
            return Err(bad(&format!(
                "the TSA refused the request (status {})",
                code.first().copied().unwrap_or(0)
            )));
        }
        let token = parts.get(1).ok_or_else(|| bad("no token"))?;
        // ContentInfo → [0] SignedData → encapContentInfo → [0] OCTET STRING → TSTInfo
        let ci = der::children(token.content).map_err(|_| bad("unreadable token"))?;
        let sd = ci
            .get(1)
            .filter(|t| t.tag == der::ctx(0))
            .ok_or_else(|| bad("token has no SignedData"))?;
        let (sd, _) =
            der::expect(sd.content, der::SEQUENCE).map_err(|_| bad("unreadable SignedData"))?;
        let sdf = der::children(sd.content).map_err(|_| bad("unreadable SignedData"))?;
        let encap = sdf.get(2).ok_or_else(|| bad("no encapsulated content"))?;
        let ef = der::children(encap.content).map_err(|_| bad("unreadable content"))?;
        if ef.first().map(|t| t.raw) != Some(&der::oid(OID_TST_INFO)[..]) {
            return Err(bad("token content is not TSTInfo"));
        }
        let wrapped = ef.get(1).ok_or_else(|| bad("no TSTInfo"))?;
        let (os, _) =
            der::expect(wrapped.content, der::OCTET_STRING).map_err(|_| bad("no TSTInfo"))?;
        let (tst, _) =
            der::expect(os.content, der::SEQUENCE).map_err(|_| bad("unreadable TSTInfo"))?;
        let tf = der::children(tst.content).map_err(|_| bad("unreadable TSTInfo"))?;
        // version, policy, messageImprint, serialNumber, genTime, ...
        if tf.get(2).map(|t| t.raw) != Some(&self.imprint[..]) {
            return Err(bad("the token covers different data"));
        }
        let nonce = tf.iter().skip(5).find(|t| t.tag == der::INTEGER);
        if let Some(n) = nonce
            && n.raw != &self.nonce[..]
        {
            return Err(bad("nonce mismatch"));
        }
        Ok(token.raw.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ecdsa_raw_to_der() {
        let mut raw = vec![0x80u8; 32];
        raw.extend_from_slice(&[0x01; 32]);
        let d = ecdsa_to_der(&raw).unwrap();
        assert_eq!(d[0], 0x30);
        // r gains a sign byte (33), s does not (32)
        assert_eq!(d.len(), 2 + 2 + 33 + 2 + 32);
        assert_eq!(ecdsa_to_der(&d).unwrap(), d);
        assert!(ecdsa_to_der(&[1, 2, 3]).is_err());
    }

    #[test]
    fn base64() {
        assert_eq!(base64_decode("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(base64_decode("aGVs\nbG8h").unwrap(), b"hello!");
    }

    #[test]
    fn rejects_garbage_certificates() {
        assert!(parse_certificate(b"nope").is_err());
        assert!(parse_certificate(&[0x30, 0x03, 0x02, 0x01, 0x01]).is_err());
    }
}
