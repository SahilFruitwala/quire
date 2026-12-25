//! Reading CMS `SignedData` (RFC 5652), the ESS certificate attributes
//! (RFC 5035) and `TSTInfo` (RFC 3161). The input has been through
//! [`super::ber::normalise`].

use super::pubkey::Hash;
use super::{Fail, arcs, x509};
use crate::der::{self, Tlv};

/// Certificates taken from one blob.
const MAX_CERTS: usize = 64;

pub(crate) const DATA: &[u64] = &[1, 2, 840, 113549, 1, 7, 1];
pub(crate) const TST_INFO: &[u64] = &[1, 2, 840, 113549, 1, 9, 16, 1, 4];
const SIGNED_DATA: &[u64] = &[1, 2, 840, 113549, 1, 7, 2];
const CONTENT_TYPE: &[u64] = &[1, 2, 840, 113549, 1, 9, 3];
const MESSAGE_DIGEST: &[u64] = &[1, 2, 840, 113549, 1, 9, 4];
const SIGNING_CERT: &[u64] = &[1, 2, 840, 113549, 1, 9, 16, 2, 12];
const SIGNING_CERT_V2: &[u64] = &[1, 2, 840, 113549, 1, 9, 16, 2, 47];
const TIMESTAMP_TOKEN: &[u64] = &[1, 2, 840, 113549, 1, 9, 16, 2, 14];

pub(crate) enum SignerId<'a> {
    /// Issuer `Name` (whole TLV) and serial number (content).
    IssuerSerial(&'a [u8], &'a [u8]),
    KeyId(&'a [u8]),
}

pub(crate) struct SignerInfo<'a> {
    pub(crate) sid: SignerId<'a>,
    pub(crate) digest_algorithm: Tlv<'a>,
    /// The `[0] IMPLICIT` element as it sits in the blob.
    pub(crate) signed_attrs: Option<Tlv<'a>>,
    pub(crate) signature_algorithm: Tlv<'a>,
    pub(crate) signature: &'a [u8],
    unsigned_attrs: Option<Tlv<'a>>,
}

pub(crate) struct Signed<'a> {
    /// The `eContentType` OID's content.
    pub(crate) content_type: &'a [u8],
    pub(crate) content: Option<&'a [u8]>,
    pub(crate) certificates: Vec<&'a [u8]>,
    pub(crate) signer: SignerInfo<'a>,
}

struct Fields<'a>(std::vec::IntoIter<Tlv<'a>>);

impl<'a> Fields<'a> {
    fn of(content: &'a [u8]) -> Result<Self, Fail> {
        Ok(Fields(der::children(content)?.into_iter()))
    }

    fn next(&mut self, tag: u8) -> Result<Tlv<'a>, Fail> {
        self.0
            .next()
            .filter(|t| t.tag == tag)
            .ok_or_else(|| Fail::malformed("unexpected CMS structure"))
    }

    /// The next element if it has `tag`.
    fn optional(&mut self, tag: u8) -> Option<Tlv<'a>> {
        if self.0.as_slice().first().is_some_and(|t| t.tag == tag) {
            self.0.next()
        } else {
            None
        }
    }
}

/// Parse a `ContentInfo` holding `SignedData` with exactly one signer.
pub(crate) fn parse(blob: &[u8]) -> Result<Signed<'_>, Fail> {
    let (ci, _) = der::expect(blob, der::SEQUENCE)?;
    let mut ci = Fields::of(ci.content)?;
    if arcs(ci.next(der::OID)?.content)? != SIGNED_DATA {
        return Err(Fail::malformed("not a CMS SignedData"));
    }
    let (sd, _) = der::expect(ci.next(der::ctx(0))?.content, der::SEQUENCE)?;
    let mut sd = Fields::of(sd.content)?;
    sd.next(der::INTEGER)?;
    sd.next(der::SET)?;
    let mut encap = Fields::of(sd.next(der::SEQUENCE)?.content)?;
    let content_type = encap.next(der::OID)?.content;
    let content = match encap.optional(der::ctx(0)) {
        Some(c) => Some(der::expect(c.content, der::OCTET_STRING)?.0.content),
        None => None,
    };
    let certificates = match sd.optional(der::ctx(0)) {
        // Other certificate choices are tagged; only X.509 is a SEQUENCE.
        Some(set) => der::children(set.content)?
            .into_iter()
            .filter(|c| c.tag == der::SEQUENCE)
            .map(|c| c.raw)
            .take(MAX_CERTS)
            .collect(),
        None => Vec::new(),
    };
    sd.optional(der::ctx(1)); // CRLs: revocation is not checked
    let infos = der::children(sd.next(der::SET)?.content)?;
    let [info] = infos.as_slice() else {
        return Err(Fail::malformed("the CMS must have exactly one signer"));
    };
    let mut si = Fields::of(info.content)?;
    si.next(der::INTEGER)?;
    let sid = match si.optional(der::SEQUENCE) {
        Some(ias) => {
            let mut f = Fields::of(ias.content)?;
            let issuer = f.next(der::SEQUENCE)?.raw;
            SignerId::IssuerSerial(issuer, f.next(der::INTEGER)?.content)
        }
        None => SignerId::KeyId(si.next(0x80)?.content),
    };
    let digest_algorithm = si.next(der::SEQUENCE)?;
    let signed_attrs = si.optional(der::ctx(0));
    let signature_algorithm = si.next(der::SEQUENCE)?;
    let signature = si.next(der::OCTET_STRING)?.content;
    let unsigned_attrs = si.optional(der::ctx(1));
    Ok(Signed {
        content_type,
        content,
        certificates,
        signer: SignerInfo {
            sid,
            digest_algorithm,
            signed_attrs,
            signature_algorithm,
            signature,
            unsigned_attrs,
        },
    })
}

/// The values of every attribute of type `oid` in an attribute set.
fn values<'a>(set: &'a [u8], oid: &[u64]) -> Result<Vec<Vec<Tlv<'a>>>, Fail> {
    let mut out = Vec::new();
    for attr in der::children(set)? {
        let mut f = Fields::of(attr.content)?;
        let found = arcs(f.next(der::OID)?.content)?;
        let values = f.next(der::SET)?;
        if found == oid {
            out.push(der::children(values.content)?);
        }
    }
    Ok(out)
}

/// The one value of an attribute that must appear exactly once.
fn single<'a>(set: &'a [u8], oid: &[u64], what: &str) -> Result<Tlv<'a>, Fail> {
    match values(set, oid)?.as_slice() {
        [one] => match one.as_slice() {
            [v] => Ok(*v),
            _ => Err(Fail::malformed(format!("{what} must have one value"))),
        },
        _ => Err(Fail::malformed(format!(
            "signed attributes need exactly one {what}"
        ))),
    }
}

/// The `eContentType` and `messageDigest` the signed attributes claim.
pub(crate) fn attribute_claims(set: &[u8]) -> Result<(&[u8], &[u8]), Fail> {
    let ct = single(set, CONTENT_TYPE, "content-type")?;
    let md = single(set, MESSAGE_DIGEST, "message-digest")?;
    if ct.tag != der::OID || md.tag != der::OCTET_STRING {
        return Err(Fail::malformed("unexpected signed attribute value"));
    }
    Ok((ct.content, md.content))
}

/// A signing-certificate attribute, when present, must name the signer's
/// certificate first. There is at most one of each version, with one value
/// (RFC 5035), so the certificate is hashed at most twice.
pub(crate) fn check_signing_certificate(set: &[u8], cert: &x509::Cert) -> Result<(), Fail> {
    for (oid, v2) in [(SIGNING_CERT, false), (SIGNING_CERT_V2, true)] {
        let attrs = values(set, oid)?;
        if attrs.is_empty() {
            continue;
        }
        let [attr] = attrs.as_slice() else {
            return Err(Fail::malformed(
                "more than one signing-certificate attribute",
            ));
        };
        let [value] = attr.as_slice() else {
            return Err(Fail::malformed(
                "the signing-certificate attribute must have one value",
            ));
        };
        let (certs, _) = der::expect(value.content, der::SEQUENCE)?;
        let (id, _) = der::expect(certs.content, der::SEQUENCE)?;
        let mut f = Fields::of(id.content)?;
        let hash = match f.optional(der::SEQUENCE) {
            Some(alg) => Hash::from_alg(&alg)?,
            None if v2 => Hash::Sha256,
            None => Hash::Sha1,
        };
        if f.next(der::OCTET_STRING)?.content != hash.digest(&[&cert.der]) {
            return Err(Fail::malformed(
                "the signing-certificate attribute names another certificate",
            ));
        }
    }
    Ok(())
}

impl<'a> SignerInfo<'a> {
    /// The first signature timestamp token (RFC 3161 Appendix A).
    pub(crate) fn timestamp_token(&self) -> Result<Option<&'a [u8]>, Fail> {
        let Some(attrs) = self.unsigned_attrs else {
            return Ok(None);
        };
        Ok(values(attrs.content, TIMESTAMP_TOKEN)?
            .first()
            .and_then(|v| v.first())
            .map(|t| t.raw))
    }
}

pub(crate) struct TstInfo<'a> {
    pub(crate) imprint_algorithm: Tlv<'a>,
    pub(crate) imprint: &'a [u8],
    pub(crate) time: i64,
}

pub(crate) fn tst_info(content: &[u8]) -> Result<TstInfo<'_>, Fail> {
    let (tst, _) = der::expect(content, der::SEQUENCE)?;
    let mut f = Fields::of(tst.content)?;
    f.next(der::INTEGER)?; // version
    f.next(der::OID)?; // policy
    let mut imprint = Fields::of(f.next(der::SEQUENCE)?.content)?;
    let imprint_algorithm = imprint.next(der::SEQUENCE)?;
    let imprint = imprint.next(der::OCTET_STRING)?.content;
    f.next(der::INTEGER)?; // serial number
    let time = f.next(x509::GENERALIZED_TIME)?;
    let time = x509::parse_time(time.tag, time.content)
        .ok_or_else(|| Fail::malformed("unreadable genTime"))?;
    Ok(TstInfo {
        imprint_algorithm,
        imprint,
        time,
    })
}
