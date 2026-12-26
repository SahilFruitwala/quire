//! X.509 certificates (RFC 5280): what a signature report shows, and the
//! path from a signer to a root the caller supplied.
//!
//! The path check is strict where it is simple: names compare byte for
//! byte, name constraints and unknown critical extensions are refused
//! rather than processed, and revocation is not checked at all.

use std::cell::OnceCell;

use super::pubkey::{Hash, Key, signature_algorithm, small_uint};
use super::{Fail, arcs};
use crate::cms::DigestAlgorithm;
use crate::der::{self, Tlv};

pub(crate) const UTC_TIME: u8 = 0x17;
pub(crate) const GENERALIZED_TIME: u8 = 0x18;
const BIT_STRING: u8 = 0x03;

/// Most certificates between signer and root, both included.
const MAX_PATH: usize = 10;
/// Bytes in a certificate, and in a name in one. A report holds both for
/// every signature, and many can share one certificate.
const MAX_CERT: usize = 64 << 10;
const MAX_NAME: usize = 8 << 10;
/// Most certificate signatures checked in one path search.
const MAX_CHECKS: usize = 100;
/// Most public-key operations for all the paths of one report.
const MAX_RUN_CHECKS: usize = 4000;

/// Certificate signatures checked so far, by the SHA-256 of the certificate
/// and then of the issuer: signatures mostly share their paths.
#[derive(Default)]
pub(crate) struct Checks(Vec<(Vec<u8>, Result<(), String>)>);

const KU_DIGITAL_SIGNATURE: u16 = 1 << 0;
const KU_NON_REPUDIATION: u16 = 1 << 1;
const KU_KEY_CERT_SIGN: u16 = 1 << 5;
const EKU_TIME_STAMPING: &[u64] = &[1, 3, 6, 1, 5, 5, 7, 3, 8];

#[derive(Debug, Clone)]
pub(crate) struct Cert {
    pub(crate) der: Vec<u8>,
    pub(crate) sha256: Vec<u8>,
    tbs: Vec<u8>,
    /// Outer `signatureAlgorithm`, equal to the one inside the TBS.
    signature_algorithm: Vec<u8>,
    signature: Vec<u8>,
    /// Serial number content.
    pub(crate) serial: Vec<u8>,
    /// Issuer and subject `Name`s as encoded.
    pub(crate) issuer: Vec<u8>,
    pub(crate) subject: Vec<u8>,
    pub(crate) not_before: i64,
    pub(crate) not_after: i64,
    pub(crate) key: Key,
    spki: Vec<u8>,
    v1: bool,
    /// `basicConstraints`: cA and pathLenConstraint.
    basic: Option<(bool, Option<usize>)>,
    key_usage: Option<u16>,
    time_stamping: bool,
    pub(crate) key_id: Option<Vec<u8>>,
    name_constraints: bool,
    unhandled_critical: bool,
}

fn bad() -> Fail {
    Fail::malformed("not an X.509 certificate")
}

impl Cert {
    pub(crate) fn parse(input: &[u8]) -> Result<Cert, Fail> {
        if input.len() > MAX_CERT {
            return Err(Fail::malformed("a certificate is too large"));
        }
        let (cert, rest) = der::expect(input, der::SEQUENCE)?;
        if !rest.is_empty() {
            return Err(bad());
        }
        let [tbs, alg, signature] =
            <[Tlv; 3]>::try_from(der::children(cert.content)?).map_err(|_: Vec<Tlv>| bad())?;
        if tbs.tag != der::SEQUENCE || alg.tag != der::SEQUENCE || signature.tag != BIT_STRING {
            return Err(bad());
        }
        let signature = match signature.content.split_first() {
            Some((0, s)) => s.to_vec(),
            _ => return Err(bad()),
        };
        let mut f = der::children(tbs.content)?.into_iter().peekable();
        let version = match f.next_if(|t| t.tag == der::ctx(0)) {
            Some(v) => small_uint(&der::read(v.content)?.0).ok_or_else(bad)?,
            None => 0,
        };
        let mut next = |tag: u8| f.next().filter(|t| t.tag == tag).ok_or_else(bad);
        let serial = der::int_magnitude(next(der::INTEGER)?.content).to_vec();
        if next(der::SEQUENCE)?.raw != alg.raw {
            return Err(bad());
        }
        let issuer = next(der::SEQUENCE)?.raw.to_vec();
        let validity = der::children(next(der::SEQUENCE)?.content)?;
        let [from, to] = validity.as_slice() else {
            return Err(bad());
        };
        let not_before = parse_time(from.tag, from.content).ok_or_else(bad)?;
        let not_after = parse_time(to.tag, to.content).ok_or_else(bad)?;
        let subject = next(der::SEQUENCE)?.raw.to_vec();
        if issuer.len().max(subject.len()) > MAX_NAME {
            return Err(Fail::malformed("a name in a certificate is too long"));
        }
        let spki = next(der::SEQUENCE)?.raw.to_vec();
        let mut c = Cert {
            der: input.to_vec(),
            sha256: DigestAlgorithm::Sha256.digest(&[input]),
            tbs: tbs.raw.to_vec(),
            signature_algorithm: alg.raw.to_vec(),
            signature,
            serial,
            issuer,
            subject,
            not_before,
            not_after,
            key: Key::from_spki(&spki),
            spki,
            v1: version == 0,
            basic: None,
            key_usage: None,
            time_stamping: false,
            key_id: None,
            name_constraints: false,
            unhandled_critical: false,
        };
        if let Some(ext) = f.find(|t| t.tag == der::ctx(3)) {
            let (list, _) = der::expect(ext.content, der::SEQUENCE)?;
            let mut seen = std::collections::BTreeSet::new();
            for e in der::children(list.content)? {
                let parts = der::children(e.content)?;
                let (oid, critical, value) = match parts.as_slice() {
                    [o, v] => (o, false, v),
                    [o, c, v] if c.tag == der::BOOLEAN => (o, c.content != [0], v),
                    _ => return Err(bad()),
                };
                if oid.tag != der::OID || value.tag != der::OCTET_STRING {
                    return Err(bad());
                }
                if !seen.insert(oid.content) {
                    return Err(Fail::malformed("certificate repeats an extension"));
                }
                c.extension(&arcs(oid.content)?, critical, value.content)?;
            }
        }
        Ok(c)
    }

    fn extension(&mut self, oid: &[u64], critical: bool, value: &[u8]) -> Result<(), Fail> {
        match oid {
            [2, 5, 29, 19] => {
                let (seq, _) = der::expect(value, der::SEQUENCE)?;
                let mut ca = false;
                let mut len = None;
                for t in der::children(seq.content)? {
                    match t.tag {
                        der::BOOLEAN => ca = t.content != [0],
                        der::INTEGER => len = Some(small_uint(&t).ok_or_else(bad)?),
                        _ => return Err(bad()),
                    }
                }
                self.basic = Some((ca, len));
            }
            [2, 5, 29, 15] => {
                let (bits, _) = der::expect(value, BIT_STRING)?;
                let bytes = bits.content.get(1..).unwrap_or(&[]);
                let mut usage = 0u16;
                for i in 0..16u16 {
                    let byte = bytes.get(usize::from(i / 8)).copied().unwrap_or(0);
                    if byte & (0x80 >> (i % 8)) != 0 {
                        usage |= 1 << i;
                    }
                }
                self.key_usage = Some(usage);
            }
            [2, 5, 29, 37] => {
                let (seq, _) = der::expect(value, der::SEQUENCE)?;
                for t in der::children(seq.content)? {
                    self.time_stamping |= arcs(t.content)? == EKU_TIME_STAMPING;
                }
            }
            [2, 5, 29, 14] => {
                self.key_id = Some(der::expect(value, der::OCTET_STRING)?.0.content.to_vec());
            }
            [2, 5, 29, 30] => self.name_constraints = true,
            // Alternative names and the authority key id restrict nothing.
            [2, 5, 29, 17 | 35] => {}
            _ => self.unhandled_critical |= critical,
        }
        Ok(())
    }

    fn self_issued(&self) -> bool {
        self.subject == self.issuer
    }

    /// The common name, or the whole subject, for messages.
    fn label(&self) -> String {
        common_name(&self.subject).unwrap_or_else(|| name_string(&self.subject))
    }

    fn valid_at(&self, at: i64) -> Result<(), String> {
        if at < self.not_before {
            Err(format!(
                "the certificate \"{}\" was not yet valid at the check time",
                self.label()
            ))
        } else if at > self.not_after {
            Err(format!(
                "the certificate \"{}\" expired before the check time",
                self.label()
            ))
        } else {
            Ok(())
        }
    }

    fn check_extensions(&self) -> Result<(), String> {
        if self.name_constraints {
            return Err(format!(
                "the certificate \"{}\" has name constraints, which are not supported",
                self.label()
            ));
        }
        if self.unhandled_critical {
            return Err(format!(
                "the certificate \"{}\" has an unsupported critical extension",
                self.label()
            ));
        }
        Ok(())
    }

    /// Whether `issuer` signed this certificate with an acceptable digest.
    /// `digest` keeps the hash of this certificate between candidates.
    fn signed_by(&self, issuer: &Cert, digest: &OnceCell<Vec<u8>>) -> Result<(), String> {
        let why = |m: &str| format!("the certificate \"{}\" {m}", self.label());
        let (alg, _) = der::read(&self.signature_algorithm).map_err(|_| why("is unreadable"))?;
        let (scheme, hash) = signature_algorithm(&alg, None)
            .map_err(|_| why("is signed with an unsupported algorithm"))?;
        if hash == Hash::Sha1 {
            return Err(why("is signed with SHA-1"));
        }
        let digest = digest.get_or_init(|| hash.digest(&[&self.tbs]));
        match issuer.key.verify(scheme, hash, digest, &self.signature) {
            Ok(true) => Ok(()),
            _ => Err(why("has a signature that does not verify")),
        }
    }
}

struct Search<'a> {
    roots: &'a [Cert],
    pool: &'a [Cert],
    at: i64,
    checks: usize,
    done: &'a mut Checks,
    /// The first specific thing that went wrong.
    reason: Option<String>,
}

impl<'a> Search<'a> {
    fn fail(&mut self, why: String) {
        self.reason.get_or_insert(why);
    }

    /// Whether some issuer of the last certificate of `path` leads to a
    /// root.
    fn extend(&mut self, path: &mut Vec<&'a Cert>) -> bool {
        let Some(&child) = path.last() else {
            return false;
        };
        if path.len() >= MAX_PATH {
            self.fail("the certificate path is too long".into());
            return false;
        }
        // Certificates below the issuer that count against pathLen.
        let below = path.iter().skip(1).filter(|c| !c.self_issued()).count();
        let (roots, pool) = (self.roots, self.pool);
        let digest = OnceCell::new();
        let candidates = roots
            .iter()
            .map(|c| (c, true))
            .chain(pool.iter().map(|c| (c, false)));
        for (issuer, is_root) in candidates {
            if issuer.subject != child.issuer
                || path
                    .iter()
                    .any(|c| c.subject == issuer.subject && c.spki == issuer.spki)
            {
                continue;
            }
            if let Err(why) = may_issue(issuer, is_root, below, self.at) {
                self.fail(why);
                continue;
            }
            if self.checks >= MAX_CHECKS {
                self.fail("too many candidate certificates".into());
                return false;
            }
            self.checks = self.checks.saturating_add(1);
            let pair = [child.sha256.as_slice(), &issuer.sha256].concat();
            let verified = match self.done.0.iter().find(|done| done.0 == pair) {
                Some((_, known)) => known.clone(),
                None if self.done.0.len() >= MAX_RUN_CHECKS => {
                    self.reason = Some("too many certificate signatures in this file".into());
                    return false;
                }
                None => {
                    let found = child.signed_by(issuer, &digest);
                    self.done.0.push((pair, found.clone()));
                    found
                }
            };
            if let Err(why) = verified {
                self.fail(why);
                continue;
            }
            if is_root {
                return true;
            }
            path.push(issuer);
            let found = self.extend(path);
            path.pop();
            if found {
                return true;
            }
        }
        false
    }
}

/// Whether `ca` may have issued a certificate with `below` intermediates
/// under it.
fn may_issue(ca: &Cert, is_root: bool, below: usize, at: i64) -> Result<(), String> {
    let why = |m: &str| Err(format!("the certificate \"{}\" {m}", ca.label()));
    match ca.basic {
        Some((true, len)) => {
            if len.is_some_and(|max| below > max) {
                return why("does not allow a path this long");
            }
        }
        // A version 1 root has no extensions to say what it is.
        None if is_root && ca.v1 => {}
        _ => return why("is not a certificate authority"),
    }
    if ca.key_usage.is_some_and(|u| u & KU_KEY_CERT_SIGN == 0) {
        return why("may not sign certificates");
    }
    if !is_root && ca.key.is_weak() {
        return why("has an RSA key under 2048 bits");
    }
    ca.valid_at(at)?;
    ca.check_extensions()
}

/// Check the path from `leaf` to one of `roots` at time `at`; `pool` holds
/// possible intermediates. `tsa` asks for a timestamping certificate. The
/// error says what failed.
pub(crate) fn check_path(
    leaf: &Cert,
    roots: &[Cert],
    pool: &[Cert],
    at: i64,
    tsa: bool,
    done: &mut Checks,
) -> Result<(), String> {
    let why = |m: &str| Err(format!("the certificate \"{}\" {m}", leaf.label()));
    let not_tsa = tsa && !leaf.time_stamping;
    // The caller trusts this very certificate, though not to say the time
    // unless it may.
    if roots.iter().any(|r| r.der == leaf.der) {
        if not_tsa {
            return why("is not a timestamping certificate");
        }
        return leaf.valid_at(at);
    }
    leaf.valid_at(at)?;
    leaf.check_extensions()?;
    if leaf
        .key_usage
        .is_some_and(|u| u & (KU_DIGITAL_SIGNATURE | KU_NON_REPUDIATION) == 0)
    {
        return why("may not be used for signatures");
    }
    if not_tsa {
        return why("is not a timestamping certificate");
    }
    let mut search = Search {
        roots,
        pool,
        at,
        checks: 0,
        done,
        reason: None,
    };
    if search.extend(&mut vec![leaf]) {
        Ok(())
    } else {
        Err(search
            .reason
            .unwrap_or_else(|| "no path to a trusted root".into()))
    }
}

/// `UTCTime` (years 1950–2049) or `GeneralizedTime` in UTC, as Unix seconds.
pub(crate) fn parse_time(tag: u8, content: &[u8]) -> Option<i64> {
    let s = content.strip_suffix(b"Z")?;
    let digits = s.iter().take_while(|b| b.is_ascii_digit()).count();
    let (s, fraction) = s.split_at_checked(digits)?;
    let num = |from: usize, len: usize| -> Option<i64> {
        s.get(from..from.checked_add(len)?)?
            .iter()
            .try_fold(0i64, |a, b| {
                a.checked_mul(10)?
                    .checked_add(i64::from(b.checked_sub(b'0')?))
            })
    };
    let (year, rest) = match tag {
        UTC_TIME if matches!(s.len(), 10 | 12) && fraction.is_empty() => {
            let y = num(0, 2)?;
            (y.checked_add(if y >= 50 { 1900 } else { 2000 })?, 2)
        }
        GENERALIZED_TIME if s.len() == 14 => {
            let ok = match fraction.split_first() {
                None => true,
                Some((b'.' | b',', d)) => !d.is_empty() && d.iter().all(u8::is_ascii_digit),
                Some(_) => false,
            };
            if !ok {
                return None;
            }
            (num(0, 4)?, 4)
        }
        _ => return None,
    };
    let part = |i: usize| num(i.saturating_add(rest), 2);
    let (month, day, hour, minute) = (part(0)?, part(2)?, part(4)?, part(6)?);
    let second = if s.len() > rest.saturating_add(8) {
        part(8)?
    } else {
        0
    };
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    };
    if !(1..=days_in_month).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    Some(unix_seconds(year, month, day, [hour, minute, second]))
}

/// Days from the civil date (the usual era arithmetic) plus the time of
/// day. The arguments are range-checked, at most four digits.
#[allow(clippy::arithmetic_side_effects)]
fn unix_seconds(year: i64, month: i64, day: i64, [hour, minute, second]: [i64; 3]) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    (era * 146_097 + doe - 719_468) * 86_400 + hour * 3600 + minute * 60 + second
}

/// The text of a directory string.
fn string_value(t: &Tlv<'_>) -> Option<String> {
    Some(match t.tag {
        der::UTF8_STRING => String::from_utf8_lossy(t.content).into_owned(),
        // PrintableString, IA5String, NumericString, VisibleString and (as
        // Latin-1) T61String.
        der::PRINTABLE_STRING | der::IA5_STRING | der::T61_STRING | 0x12 | 0x1a => {
            t.content.iter().map(|b| char::from(*b)).collect()
        }
        der::BMP_STRING => {
            let units: Vec<u16> = t
                .content
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_be_bytes(*c))
                .collect();
            String::from_utf16_lossy(&units)
        }
        0x1c => t
            .content
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| char::from_u32(u32::from_be_bytes(*c)).unwrap_or('\u{fffd}'))
            .collect(),
        _ => return None,
    })
}

/// (type, value) pairs of each RDN, in the order encoded.
fn rdns(name: &[u8]) -> Vec<Vec<(Vec<u64>, String)>> {
    let Ok((name, _)) = der::expect(name, der::SEQUENCE) else {
        return Vec::new();
    };
    der::children(name.content)
        .unwrap_or_default()
        .iter()
        .map(|rdn| {
            der::children(rdn.content)
                .unwrap_or_default()
                .iter()
                .filter_map(|atv| {
                    let parts = der::children(atv.content).ok()?;
                    let [t, v] = parts.as_slice() else {
                        return None;
                    };
                    let value =
                        string_value(v).unwrap_or_else(|| format!("#{}", super::hex(v.raw)));
                    Some((arcs(t.content).ok()?, value))
                })
                .collect()
        })
        .collect()
}

/// A readable form of a `Name`, most specific part first (RFC 4514).
pub(crate) fn name_string(name: &[u8]) -> String {
    let parts: Vec<String> = rdns(name)
        .iter()
        .rev()
        .map(|rdn| {
            rdn.iter()
                .map(|(t, v)| {
                    let key = match t.as_slice() {
                        [2, 5, 4, 3] => "CN",
                        [2, 5, 4, 4] => "SN",
                        [2, 5, 4, 5] => "SERIALNUMBER",
                        [2, 5, 4, 6] => "C",
                        [2, 5, 4, 7] => "L",
                        [2, 5, 4, 8] => "ST",
                        [2, 5, 4, 9] => "STREET",
                        [2, 5, 4, 10] => "O",
                        [2, 5, 4, 11] => "OU",
                        [2, 5, 4, 12] => "T",
                        [2, 5, 4, 42] => "GN",
                        [1, 2, 840, 113549, 1, 9, 1] => "E",
                        [0, 9, 2342, 19200300, 100, 1, 25] => "DC",
                        [0, 9, 2342, 19200300, 100, 1, 1] => "UID",
                        _ => "",
                    };
                    let key = if key.is_empty() {
                        t.iter().map(u64::to_string).collect::<Vec<_>>().join(".")
                    } else {
                        key.to_owned()
                    };
                    format!("{key}={}", escape(v))
                })
                .collect::<Vec<_>>()
                .join("+")
        })
        .collect();
    parts.join(",")
}

fn escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    let mut first = true;
    while let Some(c) = chars.next() {
        let special = matches!(c, ',' | '+' | '"' | '\\' | '<' | '>' | ';')
            || (first && matches!(c, ' ' | '#'))
            || (c == ' ' && chars.peek().is_none());
        if special {
            out.push('\\');
        }
        if c.is_control() {
            out.push_str(&format!("\\{:02X}", u32::from(c)));
        } else {
            out.push(c);
        }
        first = false;
    }
    out
}

/// The last common name of a `Name`.
pub(crate) fn common_name(name: &[u8]) -> Option<String> {
    rdns(name)
        .into_iter()
        .flatten()
        .filter(|(t, _)| t == &[2, 5, 4, 3])
        .map(|(_, v)| v)
        .next_back()
}

/// Certificates the caller supplied: each item is one DER certificate or a
/// PEM bundle.
pub(crate) fn load(items: &[Vec<u8>]) -> Option<Vec<Cert>> {
    let mut out = Vec::new();
    for item in items {
        let text = std::str::from_utf8(item).ok().map(str::trim_start);
        let Some(text) = text.filter(|t| t.contains("-----BEGIN")) else {
            out.push(Cert::parse(item).ok()?);
            continue;
        };
        let before = out.len();
        for block in text.split("-----BEGIN CERTIFICATE-----").skip(1) {
            let (body, _) = block.split_once("-----END CERTIFICATE-----")?;
            let der = crate::cms::base64_decode(body)?;
            out.push(Cert::parse(&der).ok()?);
        }
        if out.len() == before {
            return None;
        }
    }
    Some(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    /// The D38 test PKI.
    fn test_cert(pem: &[u8]) -> Cert {
        load(&[pem.to_vec()]).unwrap().remove(0)
    }

    fn root() -> Cert {
        test_cert(include_bytes!("../../../../tests/corpus/sign/ca.pem"))
    }

    fn leaf() -> Cert {
        test_cert(include_bytes!("../../../../tests/corpus/sign/rsa.pem"))
    }

    fn tsa() -> Cert {
        test_cert(include_bytes!("../../../../tests/corpus/sign/tsa.pem"))
    }

    /// 2027-01-01.
    const AT: i64 = 1_798_761_600;

    #[test]
    fn times() {
        let utc = |s: &str| parse_time(UTC_TIME, s.as_bytes());
        let gen_ = |s: &str| parse_time(GENERALIZED_TIME, s.as_bytes());
        assert_eq!(utc("700101000000Z"), Some(0));
        assert_eq!(utc("7001010000Z"), Some(0));
        // The 50-year window.
        assert_eq!(utc("491231235959Z"), gen_("20491231235959Z"));
        assert_eq!(utc("500101000000Z"), gen_("19500101000000Z"));
        assert_eq!(gen_("20270101000000Z"), Some(AT));
        assert_eq!(gen_("20270101000000.123Z"), Some(AT));
        assert_eq!(gen_("20240229120000Z"), Some(1_709_208_000));
        for bad in [
            "20270101000000",
            "20270229000000Z",
            "20271301000000Z",
            "20270100000000Z",
            "20270101240000Z",
            "202701010000Z",
            "20270101000000.Z",
            "2027010100000aZ",
            "",
        ] {
            assert_eq!(gen_(bad), None, "{bad}");
        }
        assert_eq!(utc("20270101000000Z"), None);
    }

    #[test]
    fn reads_the_test_certificates() {
        let c = leaf();
        assert_eq!(name_string(&c.subject), "CN=Test Signer RSA");
        assert_eq!(common_name(&c.issuer).as_deref(), Some("Quire Test CA"));
        assert_eq!((c.key.type_name(), c.key.bits()), ("RSA", 2048));
        assert!(c.key_id.is_some() && !c.time_stamping);
        assert!(tsa().time_stamping);
        assert!(load(&[b"-----BEGIN PRIVATE KEY-----\nAAAA".to_vec()]).is_none());
        assert!(load(&[vec![0x30, 0]]).is_none());
        // A bundle holds several.
        let mut bundle = include_bytes!("../../../../tests/corpus/sign/ca.pem").to_vec();
        bundle.extend_from_slice(include_bytes!("../../../../tests/corpus/sign/ec.pem"));
        assert_eq!(load(&[bundle]).unwrap().len(), 2);
    }

    #[test]
    fn paths() {
        let (root, leaf, tsa) = (root(), leaf(), tsa());
        let roots = std::slice::from_ref(&root);
        check_path(&leaf, roots, &[], AT, false, &mut Checks::default()).unwrap();
        check_path(&tsa, roots, &[], AT, true, &mut Checks::default()).unwrap();
        // A supplied root that signs itself.
        check_path(
            &leaf,
            std::slice::from_ref(&leaf),
            &[],
            AT,
            false,
            &mut Checks::default(),
        )
        .unwrap();
        let err = |r: Result<(), String>| r.unwrap_err();
        assert!(
            err(check_path(
                &leaf,
                roots,
                &[],
                0,
                false,
                &mut Checks::default()
            ))
            .contains("not yet valid")
        );
        assert!(
            err(check_path(
                &leaf,
                roots,
                &[],
                i64::MAX,
                false,
                &mut Checks::default()
            ))
            .contains("expired")
        );
        assert!(
            err(check_path(
                &leaf,
                roots,
                &[],
                AT,
                true,
                &mut Checks::default()
            ))
            .contains("timestamping")
        );
        assert_eq!(
            err(check_path(
                &leaf,
                &[],
                &[],
                AT,
                false,
                &mut Checks::default()
            )),
            "no path to a trusted root"
        );
        // An intermediate is not an anchor, and a signer is not a CA.
        assert!(check_path(&leaf, &[], roots, AT, false, &mut Checks::default()).is_err());
        assert!(
            check_path(
                &tsa,
                std::slice::from_ref(&leaf),
                roots,
                AT,
                false,
                &mut Checks::default()
            )
            .is_err()
        );
        // A certificate repeated many times neither loops nor helps.
        let pool = vec![root.clone(); 500];
        assert!(check_path(&leaf, &[], &pool, AT, false, &mut Checks::default()).is_err());
        // A damaged certificate signature is refused.
        let mut forged = leaf.clone();
        forged.signature[10] ^= 1;
        assert!(
            err(check_path(
                &forged,
                roots,
                &[],
                AT,
                false,
                &mut Checks::default()
            ))
            .contains("does not verify")
        );
    }

    #[test]
    fn a_certificate_or_name_too_large_to_report_for_every_signature() {
        let mut der = root().der;
        der.resize(MAX_CERT + 1, 0);
        assert!(Cert::parse(&der).is_err_and(|f| f.problem.contains("too large")));
    }

    #[test]
    fn weak_issuers_and_the_limit_of_a_run() {
        let (mut weak, leaf) = (root(), leaf());
        let Key::Rsa { bits, .. } = &mut weak.key else {
            panic!("an RSA root");
        };
        *bits = 1024;
        // Only a supplied root may issue with such a key.
        may_issue(&weak, true, 0, AT).unwrap();
        let why = may_issue(&weak, false, 0, AT).unwrap_err();
        assert!(why.contains("under 2048 bits"), "{why}");

        let root = root();
        let roots = std::slice::from_ref(&root);
        let check = |done: &mut Checks| check_path(&leaf, roots, &[], AT, false, done);
        // A check made before is not made again, whatever it found.
        let pair = [leaf.sha256.as_slice(), &root.sha256].concat();
        let mut done = Checks(vec![(pair, Err("seen".into()))]);
        assert_eq!(check(&mut done), Err("seen".into()));
        // A run makes only so many.
        let mut done = Checks(vec![(Vec::new(), Ok(())); MAX_RUN_CHECKS]);
        let why = check(&mut done).unwrap_err();
        assert!(why.contains("too many certificate signatures"), "{why}");
    }
}
