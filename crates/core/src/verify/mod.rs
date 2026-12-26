//! Signature verification (ISO 32000-2 12.8): for each signed signature
//! field, whether the covered bytes are intact, what changed afterwards
//! and, separately, whether the signer chains to a root the caller
//! supplied.
//!
//! There is deliberately no single "valid" flag. An intact signature says
//! nothing about who made it, a trusted signer nothing about what was
//! appended later, and revocation is never checked.

mod appended;
mod ber;
mod changes;
mod cms;
mod form;
mod json;
mod pubkey;
mod reach;
mod rescan;
mod settled;
mod walk;
mod x509;

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use changes::{Changes, Intact};
use pubkey::{Hash, Key, Scheme, signature_algorithm};
use x509::Cert;

use crate::der;
use crate::document::{Document, OpenOptions};
use crate::error::{Error, ErrorKind, LimitKind, Result};
use crate::fill::decode_text;
use crate::lexer::is_whitespace;
use crate::limits::Limits;
use crate::object::{Dict, ObjId, Object};
use crate::xref::XrefEntry;

pub use json::signatures_to_json;

/// Each signature hashes the file, so their number is capped.
const MAX_SIGNATURES: usize = 256;
/// Largest `/Contents` read.
const MAX_CONTENTS: usize = 16 << 20;
/// Certificates read from `/Cert`.
const MAX_CERTS: usize = 64;
/// Field names one lock may list.
const MAX_LOCK_FIELDS: usize = 1000;

/// Options for [`verify_signatures`].
#[derive(Debug, Clone, Default)]
pub struct VerifyOptions {
    /// Password for an encrypted document.
    pub password: Option<String>,
    pub limits: Limits,
    /// Trust anchors: DER certificates or PEM bundles. Without any, trust is
    /// not checked.
    pub roots: Vec<Vec<u8>>,
    /// Certificates that may complete a path, in the same forms.
    pub intermediates: Vec<Vec<u8>>,
    /// Unix seconds at which certificates must be valid; required with
    /// roots. A trusted signature timestamp takes its place for the signer.
    pub at: Option<i64>,
}

/// What [`verify_signatures`] says about one signed signature field.
#[derive(Debug, Clone, PartialEq)]
pub struct SignatureReport {
    /// Fully qualified field name.
    pub field: String,
    pub kind: SignatureKind,
    pub sub_filter: Option<String>,
    /// The signer's own statements, none of them verified.
    pub claims: Claims,
    pub integrity: Integrity,
    /// SHA-1 as a digest of the document or the attributes, or an RSA key
    /// under 2048 bits.
    pub weak: bool,
    pub digest_algorithm: Option<&'static str>,
    /// `RSA-PKCS1-v1_5`, `RSA-PSS`, `ECDSA-P256`, `ECDSA-P384` or
    /// `ECDSA-P521`.
    pub signature_algorithm: Option<&'static str>,
    /// Absent when `/ByteRange` is unusable.
    pub coverage: Option<Coverage>,
    pub later_changes: LaterChanges,
    /// Set when this signature is intact and certifies the document
    /// (DocMDP).
    pub certification: Option<Certification>,
    pub signer: Option<Signer>,
    pub trust: Trust,
    /// The signature timestamp; absent for a document timestamp.
    pub timestamp: Option<Timestamp>,
    /// A document timestamp's time (`genTime`), Unix seconds; absent unless
    /// it is intact.
    pub timestamp_time: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureKind {
    Signature,
    /// `/SubFilter /ETSI.RFC3161`: the token is the signature.
    DocumentTimestamp,
}

/// From the signature dictionary: what the signer says, unverified.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Claims {
    pub name: Option<String>,
    pub reason: Option<String>,
    pub location: Option<String>,
    pub contact_info: Option<String>,
    /// The `/M` string as written.
    pub time: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Integrity {
    pub status: IntegrityStatus,
    pub problem: Option<String>,
}

/// Whether the covered bytes are what was signed. `Intact` says nothing
/// about who signed: see [`Trust`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntegrityStatus {
    /// The byte range is sound, its digest matches and the signature
    /// verifies with the embedded certificate's key.
    Intact,
    /// The digest or the signature value doesn't match.
    Altered,
    /// The byte range, contents, CMS or certificate is unusable.
    Malformed,
    /// An algorithm, curve or SubFilter that can't be checked.
    Unsupported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Coverage {
    /// The byte range ends at the end of the file.
    pub whole_file: bool,
    /// Where the byte range ends.
    pub length: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LaterChanges {
    pub kind: ChangeKind,
    /// Whether the DocMDP and FieldMDP rules allow them; absent without
    /// such rules.
    pub permitted: Option<bool>,
    /// Fields whose value or appearance changed or that were added.
    pub fields: Vec<String>,
}

/// The greatest kind of change after the signed bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ChangeKind {
    None,
    /// Signatures, document timestamps and validation data.
    Signatures,
    FormFilling,
    Annotations,
    /// Anything no rule explains, page content included.
    Other,
    /// Not compared: the signature isn't intact, a revision needed repair
    /// or a limit was reached.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Certification {
    pub allows: CertificationLevel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CertificationLevel {
    Nothing,
    FormFilling,
    Annotations,
}

/// The certificate the signature verifies against. Its names are only as
/// good as [`Trust`] says.
#[derive(Debug, Clone, PartialEq)]
pub struct Signer {
    /// Readable, most specific part first (RFC 4514).
    pub subject: String,
    pub common_name: Option<String>,
    pub issuer: String,
    /// Hexadecimal.
    pub serial: String,
    /// Unix seconds.
    pub not_before: i64,
    pub not_after: i64,
    /// SHA-256 fingerprint of the certificate, hexadecimal.
    pub sha256: String,
    /// `RSA`, `ECDSA` or `unknown`.
    pub key_type: &'static str,
    pub key_bits: u32,
    /// DER.
    pub certificate: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Trust {
    pub status: TrustStatus,
    pub reason: Option<String>,
    /// The time certificates had to be valid at, Unix seconds.
    pub checked_at: Option<i64>,
    pub revocation: Revocation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrustStatus {
    /// No roots were given, or the signature isn't intact.
    NotChecked,
    /// The signer chains to a supplied root. Says nothing about revocation
    /// or later changes.
    Trusted,
    Untrusted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Revocation {
    NotChecked,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Timestamp {
    /// `genTime`, Unix seconds; absent unless the token is intact.
    pub time: Option<i64>,
    pub integrity: Integrity,
    /// SHA-1 as the imprint or a digest, or an RSA key under 2048 bits.
    /// Such a timestamp doesn't date the signer's certificate.
    pub weak: bool,
    pub trust: Trust,
    pub signer: Option<Signer>,
}

impl SignatureKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SignatureKind::Signature => "signature",
            SignatureKind::DocumentTimestamp => "document-timestamp",
        }
    }
}

impl IntegrityStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            IntegrityStatus::Intact => "intact",
            IntegrityStatus::Altered => "altered",
            IntegrityStatus::Malformed => "malformed",
            IntegrityStatus::Unsupported => "unsupported",
        }
    }
}

impl ChangeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ChangeKind::None => "none",
            ChangeKind::Signatures => "signatures",
            ChangeKind::FormFilling => "form-filling",
            ChangeKind::Annotations => "annotations",
            ChangeKind::Other => "other",
            ChangeKind::Unknown => "unknown",
        }
    }
}

impl CertificationLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            CertificationLevel::Nothing => "nothing",
            CertificationLevel::FormFilling => "form-filling",
            CertificationLevel::Annotations => "annotations",
        }
    }
}

impl TrustStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            TrustStatus::NotChecked => "not-checked",
            TrustStatus::Trusted => "trusted",
            TrustStatus::Untrusted => "untrusted",
        }
    }
}

impl Revocation {
    pub fn as_str(self) -> &'static str {
        match self {
            Revocation::NotChecked => "not-checked",
        }
    }
}

/// Why integrity isn't [`IntegrityStatus::Intact`].
#[derive(Debug, Clone)]
struct Fail {
    status: IntegrityStatus,
    problem: String,
}

impl Fail {
    fn new(status: IntegrityStatus, problem: impl Into<String>) -> Self {
        Fail {
            status,
            problem: problem.into(),
        }
    }

    fn altered(problem: impl Into<String>) -> Self {
        Fail::new(IntegrityStatus::Altered, problem)
    }

    fn malformed(problem: impl Into<String>) -> Self {
        Fail::new(IntegrityStatus::Malformed, problem)
    }

    fn unsupported(problem: impl Into<String>) -> Self {
        Fail::new(IntegrityStatus::Unsupported, problem)
    }
}

impl From<Error> for Fail {
    fn from(e: Error) -> Self {
        Fail::malformed(e.message())
    }
}

impl From<std::result::Result<(), Fail>> for Integrity {
    fn from(r: std::result::Result<(), Fail>) -> Self {
        match r {
            Ok(()) => Integrity {
                status: IntegrityStatus::Intact,
                problem: None,
            },
            Err(f) => Integrity {
                status: f.status,
                problem: Some(f.problem),
            },
        }
    }
}

/// The arcs of an object identifier's content.
fn arcs(content: &[u8]) -> std::result::Result<Vec<u64>, Fail> {
    let bad = || Fail::malformed("unreadable object identifier");
    let mut out = Vec::new();
    let mut value = 0u64;
    for (i, b) in content.iter().enumerate() {
        value = value.checked_mul(128).ok_or_else(bad)? | u64::from(b & 0x7f);
        if b & 0x80 != 0 {
            if i.saturating_add(1) == content.len() {
                return Err(bad());
            }
            continue;
        }
        if out.is_empty() {
            let first = (value / 40).min(2);
            out.push(first);
            out.push(value.saturating_sub(first.saturating_mul(40)));
        } else if out.len() < 32 {
            out.push(value);
        } else {
            return Err(bad());
        }
        value = 0;
    }
    if out.is_empty() {
        return Err(bad());
    }
    Ok(out)
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    for b in bytes {
        for d in [b >> 4, b & 15] {
            out.push(char::from_digit(u32::from(d), 16).unwrap_or('0'));
        }
    }
    out
}

fn invalid(m: &str) -> Error {
    Error::new(ErrorKind::InvalidArgument, m)
}

/// Verify every signed signature field of a PDF file, in field order. An
/// unsigned document gives an empty list.
///
/// A report has no single "valid" answer: read `integrity`,
/// `later_changes` and `trust` separately.
pub fn verify_signatures(bytes: &[u8], opts: &VerifyOptions) -> Result<Vec<SignatureReport>> {
    if !opts.roots.is_empty() && opts.at.is_none() {
        return Err(invalid(
            "checking trust needs a time: give `at` with the roots",
        ));
    }
    let roots = x509::load(&opts.roots).ok_or_else(|| invalid("unreadable root certificate"))?;
    let intermediates = x509::load(&opts.intermediates)
        .ok_or_else(|| invalid("unreadable intermediate certificate"))?;
    let doc = open(bytes, opts)?;
    let _op = doc.operation();
    let fields = signature_fields(&doc)?;
    if fields.len() > MAX_SIGNATURES {
        return Err(Error::limit(
            LimitKind::ObjectCount,
            format!("more than {MAX_SIGNATURES} signatures"),
        ));
    }
    let mut run = Run {
        data: bytes,
        doc: &doc,
        opts,
        roots,
        intermediates,
        budget: opts.limits.max_objects,
        rules: BTreeMap::new(),
        scan: None,
        paths: x509::Checks::default(),
    };
    // Every signature is checked before any revisions are compared: a
    // signature an update added counts as one only if it is intact.
    let checked = fields
        .iter()
        .map(|f| run.examine(f))
        .collect::<Result<Vec<_>>>()?;
    let intact: Intact = checked
        .iter()
        .filter(|c| c.integrity.status == IntegrityStatus::Intact)
        .map(|c| (c.sig.id.num, c.kind() == SignatureKind::DocumentTimestamp))
        .collect();
    let changes = run.changes(&checked, &intact)?;
    checked
        .into_iter()
        .map(|c| {
            let changes = match (c.signed_to, c.integrity.status) {
                (Some(end), IntegrityStatus::Intact) => changes.get(&end).cloned(),
                _ => None,
            };
            run.report(
                c,
                changes.unwrap_or_else(|| Changes::of(ChangeKind::Unknown)),
            )
        })
        .collect()
}

/// Take `n` from the budget; false when it doesn't hold that many.
fn charge(budget: &mut u64, n: usize) -> bool {
    let n = u64::try_from(n).unwrap_or(u64::MAX);
    let left = *budget >= n;
    *budget = budget.saturating_sub(n);
    left
}

fn open(bytes: &[u8], opts: &VerifyOptions) -> Result<Document> {
    Document::open(
        bytes.to_vec(),
        OpenOptions {
            password: opts.password.clone(),
            limits: opts.limits.clone(),
            ..OpenOptions::default()
        },
    )
}

/// A signed signature field.
struct SigField {
    id: ObjId,
    name: String,
    /// `/V` as written.
    value: Object,
    /// The signature dictionary; empty when it is unreadable.
    dict: Rc<Dict>,
}

/// `id`'s entry `key` as written, looked up through `/Parent`.
fn inherited_entry(doc: &Document, id: ObjId, key: &[u8]) -> Result<Option<Object>> {
    let mut at = id;
    for _ in 0..64 {
        let Some(d) = doc.get(at)?.as_dict() else {
            break;
        };
        match d.get(key) {
            Some(v) if *v != Object::Null => return Ok(Some(v.clone())),
            _ => {}
        }
        let Some(parent) = d.get(b"Parent").and_then(Object::as_ref_id) else {
            break;
        };
        at = parent;
    }
    Ok(None)
}

fn signature_fields(doc: &Document) -> Result<Vec<SigField>> {
    let mut out = Vec::new();
    // Fields can share a signature dictionary, and its /Contents may be large.
    let mut shared: BTreeMap<ObjId, Rc<Dict>> = BTreeMap::new();
    for f in doc.locate_fields().iter() {
        if !matches!(doc.inherited(f.id, b"FT"), Some(Object::Name(n)) if n.as_bytes() == b"Sig") {
            continue;
        }
        let Some(value) = inherited_entry(doc, f.id, b"V")? else {
            continue;
        };
        // A reference to nothing leaves the field unsigned.
        if let Object::Ref(r) = value
            && matches!(doc.xref().get(r.num), None | Some(XrefEntry::Free))
            && !doc.overlay().contains_key(&r.num)
        {
            continue;
        }
        let known = value.as_ref_id().and_then(|id| shared.get(&id).cloned());
        let dict = match known {
            Some(dict) => dict,
            None => Rc::new(doc.resolve(&value)?.as_dict().cloned().unwrap_or_default()),
        };
        if let Some(id) = value.as_ref_id() {
            shared.entry(id).or_insert_with(|| Rc::clone(&dict));
        }
        out.push(SigField {
            id: f.id,
            name: f.name.clone(),
            value,
            dict,
        });
        if out.len() > MAX_SIGNATURES {
            break;
        }
    }
    Ok(out)
}

/// A sound `/ByteRange` `[0 gap_start gap_end end-gap_end]`.
#[derive(Debug, Clone, Copy)]
struct Range {
    gap_start: usize,
    gap_end: usize,
    end: usize,
}

impl Range {
    fn parts<'a>(&self, data: &'a [u8]) -> [&'a [u8]; 2] {
        [
            data.get(..self.gap_start).unwrap_or(&[]),
            data.get(self.gap_end..self.end).unwrap_or(&[]),
        ]
    }
}

/// The range must leave out exactly the hex string that is `/Contents`, so
/// that no other byte goes uncovered.
fn byte_range(dict: &Dict, data: &[u8]) -> std::result::Result<Range, Fail> {
    let bad = Fail::malformed;
    let Some(Object::Array(a)) = dict.get(b"ByteRange") else {
        return Err(bad("no /ByteRange array"));
    };
    let numbers: Vec<usize> = a
        .iter()
        .filter_map(|o| usize::try_from(o.as_integer()?).ok())
        .collect();
    let (&[0, gap_start, gap_end, rest], 4) = (numbers.as_slice(), a.len()) else {
        return Err(bad("/ByteRange is not four numbers starting at 0"));
    };
    let end = gap_end
        .checked_add(rest)
        .filter(|end| *end <= data.len() && gap_start < gap_end)
        .ok_or_else(|| bad("/ByteRange does not fit the file"))?;
    let Some(Object::String(contents)) = dict.get(b"Contents") else {
        return Err(bad("no /Contents string"));
    };
    if contents.bytes.len() > MAX_CONTENTS {
        return Err(bad("/Contents is too large"));
    }
    let gap = data
        .get(gap_start..gap_end)
        .and_then(|g| g.strip_prefix(b"<")?.strip_suffix(b">"))
        .ok_or_else(|| bad("the gap in /ByteRange is not a hex string"))?;
    let mut decoded = Vec::with_capacity(contents.bytes.len().saturating_add(1));
    let mut high = None;
    for &b in gap {
        if is_whitespace(b) {
            continue;
        }
        let digit = char::from(b)
            .to_digit(16)
            .ok_or_else(|| bad("the gap in /ByteRange is not a hex string"))?
            as u8;
        match high.take() {
            None => high = Some(digit),
            Some(h) => decoded.push((h << 4) | digit),
        }
    }
    if let Some(h) = high {
        decoded.push(h << 4);
    }
    if decoded != contents.bytes {
        return Err(bad("the gap in /ByteRange is not the /Contents value"));
    }
    Ok(Range {
        gap_start,
        gap_end,
        end,
    })
}

/// What a signature's cryptography says, filled in as far as it got.
#[derive(Default)]
struct Outcome {
    weak: bool,
    digest_algorithm: Option<&'static str>,
    signature_algorithm: Option<&'static str>,
    signer: Option<Cert>,
    embedded: Vec<Cert>,
    /// A signature timestamp token and the signature value it covers.
    token: Option<(Vec<u8>, Vec<u8>)>,
    /// A token's `genTime`.
    time: Option<i64>,
}

/// Check the one SignerInfo of `signed` over `parts`.
fn check_signer(
    signed: &cms::Signed<'_>,
    parts: &[&[u8]],
    out: &mut Outcome,
) -> std::result::Result<(), Fail> {
    let info = &signed.signer;
    // Unreadable certificates only matter if one is the signer's.
    out.embedded = signed
        .certificates
        .iter()
        .filter_map(|c| Cert::parse(c).ok())
        .collect();
    let cert = out
        .embedded
        .iter()
        .find(|c| match info.sid {
            cms::SignerId::IssuerSerial(issuer, serial) => {
                c.issuer == issuer && c.serial == der::int_magnitude(serial)
            }
            cms::SignerId::KeyId(id) => c.key_id.as_deref() == Some(id),
        })
        .ok_or_else(|| Fail::malformed("the signer's certificate is missing or unreadable"))?;
    out.signer = Some(cert.clone());

    let digest = Hash::from_alg(&info.digest_algorithm)?;
    out.digest_algorithm = Some(digest.name());
    out.weak |= digest == Hash::Sha1 || cert.key.is_weak();
    let (scheme, hash) = signature_algorithm(&info.signature_algorithm, Some(digest))?;
    // Some signers name one hash for the signature and digest with another.
    // With PKCS#1 v1.5 the signature says which it used; over signed
    // attributes that is enough.
    let stated = scheme == Scheme::Pkcs1 && info.signed_attrs.is_some();
    if hash != digest && !stated {
        return Err(Fail::malformed(
            "the digest and signature algorithms disagree",
        ));
    }
    out.weak |= hash == Hash::Sha1;
    out.signature_algorithm = cert.key.algorithm_name(scheme);
    let content_digest = digest.digest(parts);

    let verified = match info.signed_attrs {
        None if arcs(signed.content_type)? == cms::TST_INFO => {
            return Err(Fail::malformed("a timestamp token needs signed attributes"));
        }
        None => cert
            .key
            .verify(scheme, hash, &content_digest, info.signature)?,
        Some(attrs) => {
            let (content_type, message_digest) = cms::attribute_claims(attrs.content)?;
            if content_type != signed.content_type {
                return Err(Fail::malformed("the signed content type does not match"));
            }
            cms::check_signing_certificate(attrs.content, cert)?;
            if message_digest != content_digest {
                return Err(Fail::altered(
                    "the digest of the signed bytes does not match",
                ));
            }
            let verify = |hash| {
                verify_attributes(
                    &cert.key,
                    scheme,
                    hash,
                    attrs.raw,
                    attrs.content,
                    info.signature,
                )
            };
            verify(hash)? || (hash != digest && verify(digest)?)
        }
    };
    if verified {
        Ok(())
    } else {
        Err(Fail::altered("the signature value does not verify"))
    }
}

/// The signature covers the attributes as a `SET`: as encoded, or for
/// signers that sorted only the bytes they signed, in DER order.
fn verify_attributes(
    key: &Key,
    scheme: Scheme,
    hash: Hash,
    raw: &[u8],
    content: &[u8],
    signature: &[u8],
) -> std::result::Result<bool, Fail> {
    let mut set = raw.to_vec();
    if let Some(tag) = set.first_mut() {
        *tag = der::SET;
    }
    if key.verify(scheme, hash, &hash.digest(&[&set]), signature)? {
        return Ok(true);
    }
    let mut parts: Vec<&[u8]> = der::children(content)?.iter().map(|t| t.raw).collect();
    parts.sort_unstable();
    let sorted = der::tlv(der::SET, &parts.concat());
    if sorted == set {
        return Ok(false);
    }
    key.verify(scheme, hash, &hash.digest(&[&sorted]), signature)
}

/// Check an RFC 3161 token whose imprint should be the digest of `parts`.
fn check_token(token: &[u8], parts: &[&[u8]], out: &mut Outcome) -> std::result::Result<(), Fail> {
    let blob = ber::normalise(token)?;
    let signed = cms::parse(&blob)?;
    if arcs(signed.content_type)? != cms::TST_INFO {
        return Err(Fail::malformed("not a timestamp token"));
    }
    let content = signed
        .content
        .ok_or_else(|| Fail::malformed("the timestamp token is empty"))?;
    let info = cms::tst_info(content)?;
    out.time = Some(info.time);
    check_signer(&signed, &[content], out)?;
    let hash = Hash::from_alg(&info.imprint_algorithm)?;
    out.weak |= hash == Hash::Sha1;
    if info.imprint != hash.digest(parts) {
        return Err(Fail::altered("the timestamp covers other data"));
    }
    Ok(())
}

/// `adbe.x509.rsa_sha1`: certificates in `/Cert`, a bare PKCS#1 signature in
/// `/Contents`.
fn check_x509(
    doc: &Document,
    dict: &Dict,
    contents: &[u8],
    parts: &[&[u8]],
    out: &mut Outcome,
) -> std::result::Result<(), Fail> {
    let items = match doc.get_key(dict, b"Cert")? {
        Object::Array(a) => a.iter().take(MAX_CERTS).collect(),
        other => vec![other],
    };
    for (i, item) in items.into_iter().enumerate() {
        let Object::String(s) = doc.resolve(item)? else {
            return Err(Fail::malformed("/Cert is not a string"));
        };
        match Cert::parse(&s.bytes) {
            Ok(c) => out.embedded.push(c),
            Err(e) if i == 0 => return Err(e),
            Err(_) => {}
        }
    }
    let cert = out
        .embedded
        .first()
        .ok_or_else(|| Fail::malformed("no certificate in /Cert"))?;
    out.signer = Some(cert.clone());
    if !matches!(cert.key, Key::Rsa { .. }) {
        return Err(Fail::unsupported("adbe.x509.rsa_sha1 needs an RSA key"));
    }
    out.signature_algorithm = cert.key.algorithm_name(Scheme::Pkcs1);
    out.weak |= cert.key.is_weak();
    let (value, _) = der::expect(contents, der::OCTET_STRING)?;
    // The name says SHA-1, but the DigestInfo inside may be any of these.
    for hash in Hash::ALL {
        let digest = hash.digest(parts);
        if cert
            .key
            .verify(Scheme::Pkcs1, hash, &digest, value.content)?
        {
            out.digest_algorithm = Some(hash.name());
            out.weak |= hash == Hash::Sha1;
            return Ok(());
        }
    }
    Err(Fail::altered("the signature value does not verify"))
}

/// The revision a signature covers.
enum Revision {
    /// The byte range reaches the end of the file.
    Whole,
    Prefix(Box<Document>),
}

/// What a signed revision allows later, read once for all the signatures that
/// cover it.
#[derive(Default)]
struct Rules {
    /// The signature `/Perms /DocMDP` names: as written, and resolved.
    certifying: Option<(Object, Dict)>,
    /// The DocMDP permission, 1 to 3.
    doc_mdp: Option<u8>,
    locks: BTreeSet<Lock>,
}

/// A FieldMDP transform or a field's `/Lock`.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Lock {
    action: Vec<u8>,
    fields: BTreeSet<String>,
}

impl Lock {
    fn everything() -> Self {
        Lock {
            action: b"All".to_vec(),
            fields: BTreeSet::new(),
        }
    }

    fn covers(&self, field: &str) -> bool {
        // A name covers its descendants.
        let listed = self.fields.contains(field)
            || field
                .match_indices('.')
                .any(|(at, _)| field.get(..at).is_some_and(|p| self.fields.contains(p)));
        match self.action.as_slice() {
            b"Include" => listed,
            b"Exclude" => !listed,
            _ => true,
        }
    }
}

/// `None` when the budget for the names listed is spent.
fn lock_of(doc: &Document, d: &Dict, budget: &mut u64) -> Result<Option<Lock>> {
    let mut action = doc.get_key(d, b"Action")?.as_name().unwrap_or(b"All");
    let mut fields = BTreeSet::new();
    if let Object::Array(a) = doc.get_key(d, b"Fields")? {
        // Too many names to read: lock everything.
        if a.len() > MAX_LOCK_FIELDS {
            action = b"All";
        } else {
            for o in a {
                let name = doc.resolve(o)?;
                // A long name costs more to read.
                let size = match name {
                    Object::String(s) => s.bytes.len() / 64,
                    _ => 0,
                };
                if !charge(budget, size.saturating_add(1)) {
                    return Ok(None);
                }
                if let Object::String(s) = name {
                    fields.insert(decode_text(&s.bytes));
                }
            }
        }
    }
    Ok(Some(Lock {
        action: action.to_vec(),
        fields,
    }))
}

/// The `/TransformParams` of the signature's references using `method`.
fn transforms<'a>(
    doc: &'a Document,
    sig: &'a Dict,
    method: &[u8],
) -> Result<Vec<Option<&'a Dict>>> {
    let mut out = Vec::new();
    if let Object::Array(refs) = doc.get_key(sig, b"Reference")? {
        for r in refs.iter().take(16) {
            let Some(r) = doc.resolve(r)?.as_dict() else {
                continue;
            };
            if doc.get_key(r, b"TransformMethod")?.as_name() == Some(method) {
                out.push(doc.get_key(r, b"TransformParams")?.as_dict());
            }
        }
    }
    Ok(out)
}

/// The DocMDP certification and field locks in force in `doc`. Everything is
/// locked if the budget runs out while reading them.
fn rules(doc: &Document, budget: &mut u64) -> Result<Rules> {
    let mut out = Rules::default();
    let perms = doc.get_key(doc.catalog()?, b"Perms")?;
    if let Some(entry) = perms.as_dict().and_then(|p| p.get(b"DocMDP"))
        && let Some(certifying) = doc.resolve(entry)?.as_dict()
        && let Some(params) = transforms(doc, certifying, b"DocMDP")?.first()
    {
        let level = match params.map(|d| doc.get_key(d, b"P")).transpose()? {
            None | Some(Object::Null) => 2,
            Some(Object::Integer(p @ 1..=3)) => *p as u8,
            _ => 1,
        };
        out.doc_mdp = Some(level);
        out.certifying = Some((entry.clone(), certifying.clone()));
    }
    // Fields share signature dictionaries and locks: each is read once.
    let (mut values, mut locks) = (BTreeSet::new(), BTreeSet::new());
    for field in signature_fields(doc)? {
        let mut found = Vec::new();
        if field.value.as_ref_id().is_none_or(|id| values.insert(id)) {
            found = transforms(doc, &field.dict, b"FieldMDP")?;
        }
        let lock = inherited_entry(doc, field.id, b"Lock")?;
        if let Some(lock) = &lock
            && lock.as_ref_id().is_none_or(|id| locks.insert(id))
            && let Some(d) = doc.resolve(lock)?.as_dict()
        {
            found.push(Some(d));
        }
        for d in found {
            let Some(lock) = lock_of(doc, d.unwrap_or(&Dict::new()), budget)? else {
                out.locks.insert(Lock::everything());
                return Ok(out);
            };
            out.locks.insert(lock);
        }
    }
    Ok(out)
}

impl Rules {
    /// The certification, if `sig` is the certifying signature.
    fn certification(&self, sig: &SigField) -> Option<Certification> {
        let (entry, certifying) = self.certifying.as_ref()?;
        let this = match (entry, &sig.value) {
            (Object::Ref(a), Object::Ref(b)) => a == b,
            _ => *certifying == *sig.dict,
        };
        this.then_some(Certification {
            allows: match self.doc_mdp? {
                1 => CertificationLevel::Nothing,
                2 => CertificationLevel::FormFilling,
                _ => CertificationLevel::Annotations,
            },
        })
    }

    fn permitted(&self, changes: &Changes, budget: &mut u64) -> Option<bool> {
        if self.doc_mdp.is_none() && self.locks.is_empty() {
            return None;
        }
        let kind = changes.kind;
        if kind >= ChangeKind::Other {
            return Some(false);
        }
        let certified = match self.doc_mdp {
            Some(1) => {
                kind == ChangeKind::None || (kind == ChangeKind::Signatures && changes.ltv_only)
            }
            Some(2) => kind <= ChangeKind::FormFilling,
            _ => true,
        };
        // Every field is tried against every lock, under each name it
        // descends from, which costs its length again. Without the budget for
        // that, any field counts as locked.
        let lookups = changes.touched.iter().fold(0usize, |sum, f| {
            let names = f.bytes().filter(|&b| b == b'.').count().saturating_add(1);
            sum.saturating_add((f.len() / 64).saturating_add(1).saturating_mul(names))
        });
        let locked = if charge(budget, lookups.saturating_mul(self.locks.len())) {
            changes
                .touched
                .iter()
                .any(|f| self.locks.iter().any(|l| l.covers(f)))
        } else {
            !changes.touched.is_empty()
        };
        Some(certified && !locked)
    }
}

/// What one signature says for itself.
struct Checked<'s> {
    sig: &'s SigField,
    /// As the signed revision has it, like the claims.
    sub_filter: Option<Vec<u8>>,
    claims: Claims,
    out: Outcome,
    integrity: Integrity,
    coverage: Option<Coverage>,
    rules: Rc<Rules>,
    /// Where the signed bytes end, if the revision there holds this
    /// signature.
    signed_to: Option<usize>,
}

impl Checked<'_> {
    fn kind(&self) -> SignatureKind {
        if self.sub_filter.as_deref() == Some(b"ETSI.RFC3161") {
            SignatureKind::DocumentTimestamp
        } else {
            SignatureKind::Signature
        }
    }
}

struct Run<'a> {
    data: &'a [u8],
    doc: &'a Document,
    opts: &'a VerifyOptions,
    roots: Vec<Cert>,
    intermediates: Vec<Cert>,
    /// Object visits left for reading locks and comparing revisions.
    budget: u64,
    /// By where the signed revision ends.
    rules: BTreeMap<usize, Rc<Rules>>,
    /// The whole file, scanned when first needed.
    scan: Option<Option<rescan::Scan>>,
    /// Certificate signatures checked so far.
    paths: x509::Checks,
}

fn text(doc: &Document, d: &Dict, key: &[u8]) -> Option<String> {
    match doc.get_key(d, key) {
        Ok(Object::String(s)) => Some(decode_text(&s.bytes)),
        _ => None,
    }
}

fn signer(c: &Cert) -> Signer {
    Signer {
        subject: x509::name_string(&c.subject),
        common_name: x509::common_name(&c.subject),
        issuer: x509::name_string(&c.issuer),
        serial: hex(&c.serial),
        not_before: c.not_before,
        not_after: c.not_after,
        sha256: hex(&c.sha256),
        key_type: c.key.type_name(),
        key_bits: c.key.bits(),
        certificate: c.der.clone(),
    }
}

impl Run<'_> {
    /// Everything about one signature but what came after it.
    fn examine<'s>(&mut self, sig: &'s SigField) -> Result<Checked<'s>> {
        let mut coverage = None;
        let found = match byte_range(&sig.dict, self.data) {
            Err(f) => Err(f),
            Ok(range) => {
                coverage = Some(Coverage {
                    whole_file: range.end == self.data.len(),
                    length: range.end as u64,
                });
                self.signed_revision(sig, range)?.map(|r| (r, range))
            }
        };
        // What the signer saw, so that no update rewrites what a reference
        // in the signature dictionary says.
        let signed = match &found {
            Ok((Revision::Prefix(d), _)) => d,
            _ => self.doc,
        };
        let sub_filter = signed
            .get_key(&sig.dict, b"SubFilter")?
            .as_name()
            .map(<[u8]>::to_vec);
        let claims = Claims {
            name: text(signed, &sig.dict, b"Name"),
            reason: text(signed, &sig.dict, b"Reason"),
            location: text(signed, &sig.dict, b"Location"),
            contact_info: text(signed, &sig.dict, b"ContactInfo"),
            time: match signed.get_key(&sig.dict, b"M")? {
                Object::String(s) => Some(String::from_utf8_lossy(&s.bytes).into_owned()),
                _ => None,
            },
        };
        let mut out = Outcome::default();
        let (verdict, rules, signed_to) = match &found {
            Err(f) => (Err(f.clone()), Rc::default(), None),
            Ok((_, range)) => (
                self.check(signed, sig, sub_filter.as_deref(), *range, &mut out),
                match self.rules.get(&range.end) {
                    Some(known) => Rc::clone(known),
                    None => {
                        let read = Rc::new(rules(signed, &mut self.budget)?);
                        self.rules.insert(range.end, Rc::clone(&read));
                        read
                    }
                },
                Some(range.end),
            ),
        };
        Ok(Checked {
            sig,
            sub_filter,
            claims,
            out,
            integrity: Integrity::from(verdict),
            coverage,
            rules,
            signed_to,
        })
    }

    /// What followed each revision an intact signature covers, by where it
    /// ends. What changed after a later signature changed after an earlier one
    /// too, so no revision reports less than a later one.
    fn changes(
        &mut self,
        checked: &[Checked<'_>],
        intact: &Intact,
    ) -> Result<BTreeMap<usize, Changes>> {
        let ends: BTreeSet<usize> = checked
            .iter()
            .filter(|c| c.integrity.status == IntegrityStatus::Intact)
            .filter_map(|c| c.signed_to)
            .collect();
        let mut out = BTreeMap::new();
        let (mut later, mut ltv_only) = (ChangeKind::None, true);
        // Latest first: the budget then runs out on the earlier ones alone.
        for end in ends.into_iter().rev() {
            // Nothing would make an earlier one's better than unknown.
            let mut changes = if later == ChangeKind::Unknown {
                Changes::of(later)
            } else {
                self.compare(end, intact)?
            };
            later = later.max(changes.kind);
            ltv_only &= changes.ltv_only;
            (changes.kind, changes.ltv_only) = (later, ltv_only);
            out.insert(end, changes);
        }
        Ok(out)
    }

    /// What follows the first `end` bytes.
    fn compare(&mut self, end: usize, intact: &Intact) -> Result<Changes> {
        let appended = self.data.get(end..).unwrap_or(&[]);
        if appended.is_empty() {
            return Ok(Changes::of(ChangeKind::None));
        }
        let old = open(self.data.get(..end).unwrap_or(self.data), self.opts)?;
        let unknown = Changes::of(ChangeKind::Unknown);
        let max = self.opts.limits.max_objects;
        let scan = self
            .scan
            .get_or_insert_with(|| rescan::Scan::new(self.data, max));
        let Some(scan) = scan else {
            return Ok(unknown);
        };
        if appended.iter().all(|b| is_whitespace(*b)) {
            let none = appended::Appended::default();
            let same = settled::unchanged(&old, self.doc, &mut self.budget).and_then(|same| {
                Ok(same
                    && rescan::same_objects(scan, &old, self.doc, end, &none, &mut self.budget)?)
            });
            return Ok(match same {
                Ok(true) => Changes::of(ChangeKind::None),
                _ => unknown,
            });
        }
        Ok(changes::compare(
            &old,
            self.doc,
            end,
            scan,
            intact,
            &self.opts.limits,
            &mut self.budget,
        ))
    }

    fn report(&mut self, checked: Checked<'_>, changes: Changes) -> Result<SignatureReport> {
        let kind = checked.kind();
        let Checked {
            sig,
            sub_filter,
            claims,
            mut out,
            integrity,
            coverage,
            rules,
            signed_to: _,
        } = checked;
        let is_intact = integrity.status == IntegrityStatus::Intact;
        let permitted = rules.permitted(&changes, &mut self.budget);

        let timestamp = out.token.take().map(|(token, value)| {
            let mut t = Outcome::default();
            let integrity = Integrity::from(check_token(&token, &[&value], &mut t));
            let trust = self.trust(&t, &integrity, self.opts.at, true);
            let sound = integrity.status == IntegrityStatus::Intact;
            Timestamp {
                time: t.time.filter(|_| sound),
                integrity,
                weak: t.weak,
                trust,
                signer: t.signer.as_ref().map(signer),
            }
        });
        // A timestamp that is itself intact, trusted and not weak dates the
        // signature.
        let at = timestamp
            .as_ref()
            .filter(|t| t.trust.status == TrustStatus::Trusted && !t.weak)
            .and_then(|t| t.time)
            .or(self.opts.at);
        let document_timestamp = kind == SignatureKind::DocumentTimestamp;
        let trust = self.trust(&out, &integrity, at, document_timestamp);

        Ok(SignatureReport {
            field: sig.name.clone(),
            kind,
            sub_filter: sub_filter.map(|s| String::from_utf8_lossy(&s).into_owned()),
            claims,
            integrity,
            weak: out.weak,
            digest_algorithm: out.digest_algorithm,
            signature_algorithm: out.signature_algorithm,
            coverage,
            later_changes: LaterChanges {
                kind: changes.kind,
                permitted,
                fields: changes.fields,
            },
            certification: rules.certification(sig).filter(|_| is_intact),
            signer: out.signer.as_ref().map(signer),
            trust,
            timestamp,
            timestamp_time: out.time.filter(|_| document_timestamp && is_intact),
        })
    }

    /// The bytes up to the end of the range must be a document of their own
    /// holding the same signature at the same field, so the signature
    /// can't have been moved somewhere it covers less.
    fn signed_revision(
        &self,
        sig: &SigField,
        range: Range,
    ) -> Result<std::result::Result<Revision, Fail>> {
        let repaired = || Fail::malformed("the signed revision needed its cross-reference rebuilt");
        if range.end == self.data.len() {
            return Ok(if self.doc.xref().reconstructed {
                Err(repaired())
            } else {
                Ok(Revision::Whole)
            });
        }
        let prefix = self.data.get(..range.end).unwrap_or(self.data);
        let old = match open(prefix, self.opts) {
            Ok(d) => d,
            Err(e) if matches!(e.kind, ErrorKind::Limit(_)) => return Err(e),
            Err(e) => {
                return Ok(Err(Fail::malformed(format!(
                    "the signed revision does not open: {}",
                    e.message()
                ))));
            }
        };
        if old.xref().reconstructed {
            return Ok(Err(repaired()));
        }
        let there = signature_fields(&old)?.into_iter().any(|f| {
            f.id == sig.id
                && f.name == sig.name
                && f.value.as_ref_id() == sig.value.as_ref_id()
                && changes::same_dict(&old, &f.dict, self.doc, &sig.dict)
        });
        Ok(if there {
            Ok(Revision::Prefix(Box::new(old)))
        } else {
            Err(Fail::malformed(
                "the signed revision does not hold this signature",
            ))
        })
    }

    /// The cryptographic check, by SubFilter. `signed` is the signed
    /// revision, so an update can't supply what `/Cert` refers to.
    fn check(
        &self,
        signed: &Document,
        sig: &SigField,
        sub_filter: Option<&[u8]>,
        range: Range,
        out: &mut Outcome,
    ) -> std::result::Result<(), Fail> {
        let contents = match sig.dict.get(b"Contents") {
            Some(Object::String(s)) => s.bytes.as_slice(),
            _ => &[],
        };
        let parts = range.parts(self.data);
        match sub_filter {
            Some(b"adbe.pkcs7.detached" | b"ETSI.CAdES.detached") => {
                let blob = ber::normalise(contents)?;
                let signed = cms::parse(&blob)?;
                keep_token(&signed, out)?;
                if signed.content.is_some() {
                    return Err(Fail::malformed("the CMS is not detached"));
                }
                if arcs(signed.content_type)? != cms::DATA {
                    return Err(Fail::malformed("the signed content type is not data"));
                }
                check_signer(&signed, &parts, out)
            }
            Some(b"adbe.pkcs7.sha1") => {
                out.weak = true;
                let blob = ber::normalise(contents)?;
                let signed = cms::parse(&blob)?;
                keep_token(&signed, out)?;
                let content = signed
                    .content
                    .ok_or_else(|| Fail::malformed("the CMS holds no digest"))?;
                check_signer(&signed, &[content], out)?;
                if content != Hash::Sha1.digest(&parts) {
                    return Err(Fail::altered(
                        "the digest of the signed bytes does not match",
                    ));
                }
                Ok(())
            }
            Some(b"ETSI.RFC3161") => check_token(contents, &parts, out),
            Some(b"adbe.x509.rsa_sha1") => check_x509(signed, &sig.dict, contents, &parts, out),
            _ => Err(Fail::unsupported("unsupported SubFilter")),
        }
    }

    fn trust(&mut self, out: &Outcome, integrity: &Integrity, at: Option<i64>, tsa: bool) -> Trust {
        let trust = |status, reason: Option<String>, checked_at| Trust {
            status,
            reason,
            checked_at,
            revocation: Revocation::NotChecked,
        };
        let (Some(at), false) = (at, self.roots.is_empty()) else {
            return trust(TrustStatus::NotChecked, None, None);
        };
        let intact = integrity.status == IntegrityStatus::Intact;
        let (Some(cert), true) = (&out.signer, intact) else {
            let why = "the signature is not intact".to_owned();
            return trust(TrustStatus::NotChecked, Some(why), None);
        };
        let mut pool = self.intermediates.clone();
        pool.extend(out.embedded.iter().cloned());
        match x509::check_path(cert, &self.roots, &pool, at, tsa, &mut self.paths) {
            Ok(()) => trust(TrustStatus::Trusted, None, Some(at)),
            Err(why) => trust(TrustStatus::Untrusted, Some(why), Some(at)),
        }
    }
}

/// Note a signature timestamp for checking; it covers the signature value
/// whatever the signature itself turns out to be.
fn keep_token(signed: &cms::Signed<'_>, out: &mut Outcome) -> std::result::Result<(), Fail> {
    out.token = signed
        .signer
        .timestamp_token()?
        .map(|t| (t.to_vec(), signed.signer.signature.to_vec()));
    Ok(())
}
