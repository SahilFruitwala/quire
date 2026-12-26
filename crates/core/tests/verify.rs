//! Signature verification: the fixtures of scripts/gen-signature-fixtures.py
//! (signed by pyHanko or put together from the specs), signatures made by
//! Quire itself, and tampered copies built here.
#![cfg(feature = "signatures")]
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects
)]

use std::path::PathBuf;

use p256::ecdsa::signature::hazmat::PrehashSigner;
use quire_pdf::verify::{
    CertificationLevel, ChangeKind, IntegrityStatus, SignatureKind, SignatureReport, TrustStatus,
};
use quire_pdf::{
    AnnotKind, Annotation, Document, ErrorKind, FieldValue, LimitKind, OpenOptions, SaveOptions,
    SignOptions, VerifyOptions, signatures_to_json, verify_signatures,
};
use sha2::{Digest, Sha256};

/// 2027-01-01, inside every test certificate but the expired one.
const AT: i64 = 1_798_761_600;

fn corpus(name: &str) -> Vec<u8> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus")
        .join(name);
    std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn fixture(name: &str) -> Vec<u8> {
    corpus(&format!("sign/verify/{name}.pdf"))
}

fn options() -> VerifyOptions {
    VerifyOptions {
        roots: vec![corpus("sign/ca.pem"), corpus("sign/verify/root.pem")],
        at: Some(AT),
        ..VerifyOptions::default()
    }
}

fn verify(pdf: &[u8]) -> Vec<SignatureReport> {
    verify_signatures(pdf, &options()).unwrap()
}

/// The report of the only signature, or of the one in `field`.
fn of<'a>(reports: &'a [SignatureReport], field: &str) -> &'a SignatureReport {
    reports
        .iter()
        .find(|r| r.field == field)
        .unwrap_or_else(|| panic!("no {field} in {reports:#?}"))
}

fn one(pdf: &[u8]) -> SignatureReport {
    let mut all = verify(pdf);
    assert_eq!(all.len(), 1, "{all:#?}");
    all.remove(0)
}

fn assert_intact(r: &SignatureReport) {
    assert_eq!(r.integrity.status, IntegrityStatus::Intact, "{r:#?}");
    assert_eq!(r.integrity.problem, None);
}

fn assert_status(r: &SignatureReport, status: IntegrityStatus) {
    assert_eq!(r.integrity.status, status, "{:#?}", r.integrity);
    assert!(r.integrity.problem.is_some());
    // Whatever else happens, a broken signature is never trusted and its
    // later changes are never called known.
    assert_eq!(r.trust.status, TrustStatus::NotChecked);
    assert_eq!(
        r.trust.reason.as_deref(),
        Some("the signature is not intact")
    );
    assert_eq!(r.later_changes.kind, ChangeKind::Unknown);
    assert_ne!(r.later_changes.permitted, Some(true));
}

#[test]
fn every_format_is_intact_and_trusted() {
    const PADES: &str = "ETSI.CAdES.detached";
    for (name, sub_filter, algorithm, digest, weak) in [
        ("rsa", PADES, "RSA-PKCS1-v1_5", "SHA-256", false),
        ("pss", PADES, "RSA-PSS", "SHA-256", false),
        ("p256", PADES, "ECDSA-P256", "SHA-256", false),
        ("p384", PADES, "ECDSA-P384", "SHA-384", false),
        ("p521", PADES, "ECDSA-P521", "SHA-512", false),
        ("rsa1024", PADES, "RSA-PKCS1-v1_5", "SHA-256", true),
        (
            "pkcs7",
            "adbe.pkcs7.detached",
            "RSA-PKCS1-v1_5",
            "SHA-256",
            false,
        ),
        (
            "ber",
            "adbe.pkcs7.detached",
            "RSA-PKCS1-v1_5",
            "SHA-256",
            false,
        ),
        (
            "pkcs7-sha1",
            "adbe.pkcs7.sha1",
            "RSA-PKCS1-v1_5",
            "SHA-1",
            true,
        ),
        (
            "x509-rsa-sha1",
            "adbe.x509.rsa_sha1",
            "RSA-PKCS1-v1_5",
            "SHA-1",
            true,
        ),
        ("timestamp", PADES, "RSA-PKCS1-v1_5", "SHA-256", false),
        ("intermediate", PADES, "RSA-PKCS1-v1_5", "SHA-256", false),
        ("encrypted", PADES, "RSA-PKCS1-v1_5", "SHA-256", false),
    ] {
        let pdf = fixture(name);
        let opts = VerifyOptions {
            password: (name == "encrypted").then(|| "user".into()),
            ..options()
        };
        let all = verify_signatures(&pdf, &opts).unwrap();
        assert_eq!(all.len(), 1, "{name}");
        let r = &all[0];
        assert_intact(r);
        assert_eq!(r.field, "Sig1", "{name}");
        assert_eq!(r.kind, SignatureKind::Signature);
        assert_eq!(r.sub_filter.as_deref(), Some(sub_filter), "{name}");
        assert_eq!(r.signature_algorithm, Some(algorithm), "{name}");
        assert_eq!(r.digest_algorithm, Some(digest), "{name}");
        assert_eq!(r.weak, weak, "{name}");
        let coverage = r.coverage.unwrap();
        assert!(coverage.whole_file, "{name}");
        assert_eq!(coverage.length, pdf.len() as u64);
        assert_eq!(r.later_changes.kind, ChangeKind::None);
        assert_eq!(r.later_changes.permitted, None);
        assert_eq!(r.certification, None);
        assert_eq!(r.timestamp_time, None);
        assert_eq!(r.timestamp.is_some(), name == "timestamp");
        // A 1024-bit key is weak but the path is still sound.
        assert_eq!(
            r.trust.status,
            TrustStatus::Trusted,
            "{name}: {:?}",
            r.trust
        );
        let signer = r.signer.as_ref().unwrap();
        assert!(signer.not_before < AT && AT < signer.not_after);
        assert_eq!(signer.sha256.len(), 64);
    }
}

#[test]
fn signer_and_claims() {
    let r = one(&fixture("rsa"));
    assert_eq!(r.claims.name.as_deref(), Some("R. Signer"));
    assert_eq!(r.claims.reason.as_deref(), Some("Approved"));
    assert_eq!(r.claims.location.as_deref(), Some("Utrecht"));
    assert_eq!(
        r.claims.contact_info.as_deref(),
        Some("signer@example.test")
    );
    assert!(r.claims.time.unwrap().starts_with("D:"));
    let s = r.signer.unwrap();
    assert_eq!(s.subject, "CN=Test Signer RSA");
    assert_eq!(s.common_name.as_deref(), Some("Test Signer RSA"));
    assert_eq!(s.issuer, "CN=Quire Test CA");
    assert_eq!((s.key_type, s.key_bits), ("RSA", 2048));
    assert_eq!(s.certificate[0], 0x30);
    let s = one(&fixture("p384")).signer.unwrap();
    assert_eq!(s.subject, "CN=P384 Signer,O=Quire\\, Test,C=NL");
    assert_eq!((s.key_type, s.key_bits), ("ECDSA", 384));
}

#[test]
fn trust() {
    // Without roots nothing is claimed about the signer.
    let r = verify_signatures(&fixture("rsa"), &VerifyOptions::default()).unwrap();
    assert_intact(&r[0]);
    assert_eq!(r[0].trust.status, TrustStatus::NotChecked);
    assert_eq!(r[0].trust.reason, None);
    assert_eq!(r[0].trust.checked_at, None);

    let untrusted = |name: &str, opts: &VerifyOptions, why: &str| {
        let r = verify_signatures(&fixture(name), opts).unwrap().remove(0);
        assert_intact(&r);
        assert_eq!(r.trust.status, TrustStatus::Untrusted, "{name}");
        assert_eq!(r.trust.checked_at, opts.at);
        let reason = r.trust.reason.unwrap();
        assert!(reason.contains(why), "{name}: {reason}");
    };
    untrusted("expired", &options(), "expired");
    untrusted("non-ca", &options(), "is not a certificate authority");
    let other = VerifyOptions {
        roots: vec![corpus("sign/ca.pem")],
        ..options()
    };
    untrusted("p384", &other, "no path to a trusted root");
    let early = VerifyOptions {
        at: Some(0),
        ..options()
    };
    untrusted("rsa", &early, "not yet valid");

    // Valid while the certificate was.
    let then = VerifyOptions {
        at: Some(1_590_000_000),
        ..options()
    };
    let r = verify_signatures(&fixture("expired"), &then).unwrap();
    // The root was made with the same start, so this is the whole path.
    assert_eq!(r[0].trust.status, TrustStatus::Trusted, "{:?}", r[0].trust);

    // A signer that is itself supplied is trusted.
    let signer = one(&fixture("p384")).signer.unwrap().certificate;
    let direct = VerifyOptions {
        roots: vec![signer],
        ..options()
    };
    let r = verify_signatures(&fixture("p384"), &direct).unwrap();
    assert_eq!(r[0].trust.status, TrustStatus::Trusted);

    // The intermediate as an anchor, and as a supplied intermediate.
    let inter = VerifyOptions {
        roots: vec![corpus("sign/verify/intermediate.pem")],
        intermediates: vec![corpus("sign/verify/root.pem")],
        at: Some(AT),
        ..VerifyOptions::default()
    };
    let r = verify_signatures(&fixture("intermediate"), &inter).unwrap();
    assert_eq!(r[0].trust.status, TrustStatus::Trusted);

    let err = |o: VerifyOptions| verify_signatures(&fixture("rsa"), &o).unwrap_err();
    let no_time = VerifyOptions {
        at: None,
        ..options()
    };
    assert_eq!(err(no_time).kind, ErrorKind::InvalidArgument);
    for bad in [&b"hello"[..], b"-----BEGIN CERTIFICATE-----\nAAAA\n"] {
        let o = VerifyOptions {
            roots: vec![bad.to_vec()],
            ..options()
        };
        assert_eq!(err(o).kind, ErrorKind::InvalidArgument);
        let o = VerifyOptions {
            intermediates: vec![bad.to_vec()],
            ..options()
        };
        assert_eq!(err(o).kind, ErrorKind::InvalidArgument);
    }
}

#[test]
fn timestamps() {
    let r = one(&fixture("timestamp"));
    let t = r.timestamp.as_ref().unwrap();
    assert_eq!(t.integrity.status, IntegrityStatus::Intact);
    assert_eq!(t.trust.status, TrustStatus::Trusted, "{:?}", t.trust);
    assert_eq!(t.signer.as_ref().unwrap().subject, "CN=Test TSA");
    // The trusted timestamp's time dates the signature, not `at`.
    assert_eq!(r.trust.checked_at, t.time);
    assert_ne!(r.trust.checked_at, Some(AT));
    // It does so even when `at` is after everything expired.
    let late = VerifyOptions {
        at: Some(4_000_000_000),
        ..options()
    };
    let r = verify_signatures(&fixture("timestamp"), &late).unwrap();
    // The TSA's certificate is judged at `at`, so here it doesn't count.
    assert_eq!(
        r[0].timestamp.as_ref().unwrap().trust.status,
        TrustStatus::Untrusted
    );
    assert_eq!(r[0].trust.checked_at, Some(4_000_000_000));
    assert_eq!(r[0].trust.status, TrustStatus::Untrusted);

    let all = verify(&fixture("doc-timestamp"));
    assert_eq!(all.len(), 2);
    let sig = of(&all, "Sig1");
    assert_intact(sig);
    assert_eq!(sig.later_changes.kind, ChangeKind::Signatures, "{sig:#?}");
    assert_eq!(sig.later_changes.fields, ["DocTime"]);
    assert!(!sig.coverage.unwrap().whole_file);
    let ts = of(&all, "DocTime");
    assert_intact(ts);
    assert_eq!(ts.kind, SignatureKind::DocumentTimestamp);
    assert_eq!(ts.sub_filter.as_deref(), Some("ETSI.RFC3161"));
    assert!(ts.timestamp.is_none());
    assert!(ts.timestamp_time.unwrap() > 1_700_000_000);
    assert_eq!(ts.trust.status, TrustStatus::Trusted, "{:?}", ts.trust);
    assert_eq!(ts.later_changes.kind, ChangeKind::None);
}

#[test]
fn two_signatures() {
    let all = verify(&fixture("two"));
    assert_eq!(all.len(), 2);
    let first = of(&all, "Sig1");
    assert_intact(first);
    assert_eq!(
        first.later_changes.kind,
        ChangeKind::Signatures,
        "{first:#?}"
    );
    assert_eq!(first.later_changes.fields, ["Sig2"]);
    assert_eq!(first.later_changes.permitted, None);
    let second = of(&all, "Sig2");
    assert_intact(second);
    assert_eq!(second.later_changes.kind, ChangeKind::None);
}

// ---- changes after signing ----

fn save(doc: &mut Document) -> Vec<u8> {
    doc.save(&SaveOptions {
        incremental: true,
        ..SaveOptions::default()
    })
    .unwrap()
}

fn open(pdf: &[u8]) -> Document {
    Document::open(pdf.to_vec(), OpenOptions::default()).unwrap()
}

fn filled(pdf: &[u8]) -> Vec<u8> {
    let mut doc = open(pdf);
    doc.set_field("Name", FieldValue::Text("Mallory".into()))
        .unwrap();
    save(&mut doc)
}

fn annotated(pdf: &[u8]) -> Vec<u8> {
    let mut doc = open(pdf);
    let note = Annotation::new(AnnotKind::Square([10.0, 10.0, 90.0, 40.0]));
    doc.add_annotation(0, &note).unwrap();
    save(&mut doc)
}

/// The last offset named by `startxref`.
fn startxref(pdf: &[u8]) -> usize {
    let at = pdf.windows(9).rposition(|w| w == b"startxref").unwrap();
    std::str::from_utf8(&pdf[at + 9..])
        .unwrap()
        .split_ascii_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

/// The newest trailer's `/Size`.
fn last_size(pdf: &[u8]) -> u32 {
    let at = pdf.windows(6).rposition(|w| w == b"/Size ").unwrap();
    let digits = pdf[at + 6..].iter().take_while(|b| b.is_ascii_digit());
    digits.fold(0, |n, d| n * 10 + u32::from(d - b'0'))
}

/// An incremental update defining `objects`, with a classic table.
fn append(pdf: &[u8], objects: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut out = pdf.to_vec();
    let used = objects.iter().map(|(num, _)| *num + 1).max().unwrap_or(0);
    let size = last_size(pdf).max(used).max(200);
    let mut table = String::from("xref\n");
    for (num, body) in objects {
        table.push_str(&format!("{num} 1\n{:010} 00000 n \n", out.len()));
        out.extend_from_slice(format!("{num} 0 obj\n").as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }
    let at = out.len();
    out.extend_from_slice(table.as_bytes());
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {size} /Root 1 0 R /Prev {} >>\nstartxref\n{at}\n%%EOF\n",
            startxref(pdf)
        )
        .as_bytes(),
    );
    out
}

fn stream(text: &str) -> Vec<u8> {
    format!("<< /Length {} >>\nstream\n{text}\nendstream", text.len()).into_bytes()
}

const REPLACED: &str = "BT /F1 14 Tf 20 170 Td (Pay Mallory instead) Tj ET";

/// The first signature's kind of later change and whether it is permitted.
fn later(pdf: &[u8]) -> (ChangeKind, Option<bool>) {
    let all = verify(pdf);
    let r = of(&all, "Sig1");
    assert_intact(r);
    assert!(!r.coverage.unwrap().whole_file);
    (r.later_changes.kind, r.later_changes.permitted)
}

#[test]
fn doc_mdp() {
    use CertificationLevel as L;
    use ChangeKind::{Annotations, FormFilling, Other, Signatures};
    for (level, allows, fill_ok, annot_ok) in [
        (1, L::Nothing, false, false),
        (2, L::FormFilling, true, false),
        (3, L::Annotations, true, true),
    ] {
        let pdf = fixture(&format!("certified-p{level}"));
        let r = one(&pdf);
        assert_intact(&r);
        assert_eq!(r.certification.unwrap().allows, allows);
        assert_eq!(r.later_changes.kind, ChangeKind::None);
        assert_eq!(r.later_changes.permitted, Some(true));

        assert_eq!(
            later(&filled(&pdf)),
            (FormFilling, Some(fill_ok)),
            "P{level}"
        );
        assert_eq!(
            later(&annotated(&pdf)),
            (Annotations, Some(annot_ok)),
            "P{level}"
        );
        let replaced = append(&pdf, &[(4, stream(REPLACED))]);
        assert_eq!(later(&replaced), (Other, Some(false)), "P{level}");
    }
    // Validation data and a document timestamp are allowed even by P1.
    let ltv = fixture("certified-p1-ltv");
    assert_eq!(later(&ltv), (Signatures, Some(true)));
    // Another signature isn't, but P2 allows it.
    let signed = fixture("certified-p2-signed");
    assert_eq!(later(&signed), (Signatures, Some(true)));
    let by_quire = quire_sign(&fixture("certified-p1"));
    assert_eq!(later(&by_quire), (Signatures, Some(false)));
    // The second signature is no certification.
    let all = verify(&signed);
    assert_eq!(of(&all, "Sig2").certification, None);
    assert_eq!(of(&all, "Sig2").later_changes.permitted, Some(true));
}

#[test]
fn filled_fields_are_named() {
    let r = one(&filled(&fixture("rsa")));
    assert_eq!(r.later_changes.kind, ChangeKind::FormFilling);
    assert_eq!(r.later_changes.fields, ["Name"]);
    assert_eq!(r.later_changes.permitted, None);
}

#[test]
fn field_mdp() {
    let r = one(&fixture("fieldmdp"));
    assert_intact(&r);
    assert_eq!(r.field, "Lock");
    assert_eq!(r.later_changes.permitted, Some(true));
    let locked = one(&fixture("fieldmdp-locked-filled"));
    assert_intact(&locked);
    assert_eq!(locked.later_changes.permitted, Some(false), "{locked:#?}");
    assert_eq!(locked.later_changes.fields, ["Name"]);
    let other = one(&fixture("fieldmdp-other-filled"));
    assert_intact(&other);
    assert_eq!(other.later_changes.fields, ["Notes"]);
    assert_eq!(other.later_changes.kind, ChangeKind::FormFilling);
    assert_eq!(other.later_changes.permitted, Some(true), "{other:#?}");
    // Only the appearance of the locked field, rewritten in place.
    let repainted = append(
        &fixture("fieldmdp"),
        &[(
            9,
            b"<< /Type /XObject /Subtype /Form /BBox [0 0 180 20] /Length 0 >>\nstream\n\nendstream"
                .to_vec(),
        )],
    );
    let r = one(&repainted);
    assert_eq!(r.later_changes.kind, ChangeKind::FormFilling);
    assert_eq!(r.later_changes.permitted, Some(false));
}

/// Content streams an author listed as an annotation, and as the annotation
/// list, are still page content.
#[test]
fn page_content_in_disguise_is_other() {
    let base = fixture("base");
    let page = |contents: &str, annots: &str| {
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents {contents} /Resources << /Font << /F1 8 0 R >> >> /Annots {annots} >>"
        )
        .into_bytes()
    };
    let as_annot = quire_sign(&append(&base, &[(3, page("4 0 R", "[6 0 R 7 0 R 4 0 R]"))]));
    let r = one(&append(&as_annot, &[(4, stream(REPLACED))]));
    assert_intact(&r);
    assert_eq!(r.later_changes.kind, ChangeKind::Other);

    // One array is both /Contents and /Annots; the update adds to it.
    let shared = quire_sign(&append(
        &base,
        &[(3, page("20 0 R", "20 0 R")), (20, b"[4 0 R]".to_vec())],
    ));
    let r = one(&append(
        &shared,
        &[(20, b"[4 0 R 21 0 R]".to_vec()), (21, stream(REPLACED))],
    ));
    assert_intact(&r);
    assert_eq!(r.later_changes.kind, ChangeKind::Other);
}

#[test]
fn a_reference_filled_with_another_generation_is_not_benign() {
    let pdf = signed_variant("/XObject << /Later 190 0 R >>");
    let mut out = pdf.clone();
    let at = out.len();
    out.extend_from_slice(b"190 1 obj\n<< /Length 0 >>\nstream\n\nendstream\nendobj\n");
    let xref = out.len();
    out.extend_from_slice(
        format!(
            "xref\n190 1\n{at:010} 00001 n \ntrailer\n<< /Size 500 /Root 1 0 R /Prev {} >>\nstartxref\n{xref}\n%%EOF\n",
            startxref(&pdf)
        )
        .as_bytes(),
    );
    // The mismatch is also a guess the signed revision didn't need.
    assert_eq!(one(&out).later_changes.kind, ChangeKind::Unknown);
}

/// Field trees that share kids or nest names too far aren't compared.
#[test]
fn a_field_tree_too_large_to_compare_is_unknown() {
    let pdf = fixture("rsa");
    let kids = "31 0 R ".repeat(100_001);
    let r = one(&append(
        &pdf,
        &[
            (30, format!("<< /T (a) /Kids [{kids}] >>").into_bytes()),
            (31, b"<< /T (b) >>".to_vec()),
            (
                5,
                b"<< /Fields [6 0 R 7 0 R 12 0 R 30 0 R] /DA (/Helv 0 Tf 0 g) >>".to_vec(),
            ),
        ],
    ));
    assert_intact(&r);
    assert_eq!(r.later_changes.kind, ChangeKind::Unknown);
}

/// An update can't supply the certificate `/Cert` refers to.
#[test]
fn indirect_certificates_come_from_the_signed_revision() {
    let pdf = fixture("x509-rsa-sha1");
    assert_eq!(one(&pdf).integrity.status, IntegrityStatus::Intact);
    let r = one(&append(&pdf, &[(4, stream(REPLACED))]));
    assert_intact(&r);
    assert_eq!(r.later_changes.kind, ChangeKind::Other);
}

// ---- signatures made by Quire ----

/// The private scalar of the test EC key (PKCS#8).
fn ec_key() -> p256::ecdsa::SigningKey {
    let pem = String::from_utf8(corpus("sign/ec.key")).unwrap();
    let text: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
    let mut der = Vec::new();
    let (mut acc, mut bits) = (0u32, 0);
    for c in text.bytes().take_while(|c| *c != b'=') {
        const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        acc = (acc << 6) | A.iter().position(|a| *a == c).unwrap() as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            der.push((acc >> bits) as u8);
        }
    }
    let at = der.windows(2).position(|w| w == [0x04, 0x20]).unwrap() + 2;
    p256::ecdsa::SigningKey::from_slice(&der[at..at + 32]).unwrap()
}

fn sign_options(cert: &str) -> SignOptions {
    SignOptions {
        certificate: corpus(&format!("sign/{cert}.pem")),
        chain: vec![corpus("sign/ca.pem")],
        time: Some("D:20261225120000Z".into()),
        ..SignOptions::default()
    }
}

/// Sign with the test EC key, into the field Quire names.
fn quire_sign_with(pdf: &[u8], opts: &SignOptions) -> Vec<u8> {
    let mut doc = open(pdf);
    let prepared = doc.prepare_signature(opts).unwrap();
    let hash = Sha256::digest(prepared.signed_attributes());
    let signature: p256::ecdsa::Signature = ec_key().sign_prehash(&hash).unwrap();
    prepared.finish(&signature.to_bytes(), None).unwrap()
}

fn quire_sign(pdf: &[u8]) -> Vec<u8> {
    quire_sign_with(pdf, &sign_options("ec"))
}

#[test]
fn quire_signatures_verify() {
    for base in [
        "generated/classic.pdf",
        "generated/objstm.pdf",
        "sign/empty-sig-field.pdf",
    ] {
        let pdf = corpus(base);
        let mut o = sign_options("ec");
        if base == "sign/empty-sig-field.pdf" {
            o.field = Some("Approval".into());
        }
        let once = quire_sign_with(&pdf, &o);
        let r = one(&once);
        assert_intact(&r);
        assert_eq!(r.signature_algorithm, Some("ECDSA-P256"), "{base}");
        assert_eq!(r.trust.status, TrustStatus::Trusted, "{base}");
        assert_eq!(r.later_changes.kind, ChangeKind::None);

        if base == "sign/empty-sig-field.pdf" {
            continue;
        }
        let twice = quire_sign(&once);
        let all = verify(&twice);
        assert_eq!(all.len(), 2);
        assert!(all.iter().all(|r| {
            r.integrity.status == IntegrityStatus::Intact && r.trust.status == TrustStatus::Trusted
        }));
        let first = of(&all, "Signature1");
        assert_eq!(
            first.later_changes.kind,
            ChangeKind::Signatures,
            "{base}: {first:#?}"
        );
        assert_eq!(first.later_changes.fields, ["Signature2"]);
    }
}

#[test]
fn quire_timestamp_is_checked() {
    // The recorded TSA response covers a fixed, meaningless signature
    // (tests/sign.rs): the signature fails, the timestamp stands.
    let fake = [0x5a; 256];
    let mut doc = open(&corpus("generated/classic.pdf"));
    let mut o = sign_options("rsa");
    o.time = Some("D:20261112120000Z".into());
    o.reason = Some("Approved".into());
    o.timestamp = true;
    let mut p = doc.prepare_signature(&o).unwrap();
    p.timestamp_request(&fake).unwrap();
    let pdf = p
        .finish(&fake, Some(&corpus("sign/ts-response.der")))
        .unwrap();
    let r = one(&pdf);
    assert_status(&r, IntegrityStatus::Altered);
    let t = r.timestamp.unwrap();
    assert_eq!(t.integrity.status, IntegrityStatus::Intact, "{t:#?}");
    assert_eq!(t.trust.status, TrustStatus::Trusted, "{t:#?}");
    assert!(t.time.is_some());
}

// ---- tampering ----

/// `/ByteRange` of the first signature.
fn byte_range(pdf: &[u8]) -> [usize; 4] {
    let at = pdf.windows(10).position(|w| w == b"/ByteRange").unwrap();
    let rest = &pdf[at..];
    let open = rest.iter().position(|b| *b == b'[').unwrap();
    let close = rest.iter().position(|b| *b == b']').unwrap();
    let n: Vec<usize> = std::str::from_utf8(&rest[open + 1..close])
        .unwrap()
        .split_ascii_whitespace()
        .map(|n| n.parse().unwrap())
        .collect();
    [n[0], n[1], n[2], n[3]]
}

/// Rewrite the first `/ByteRange` in place.
fn set_byte_range(pdf: &[u8], range: [usize; 4]) -> Vec<u8> {
    let at = pdf.windows(10).position(|w| w == b"/ByteRange").unwrap();
    let open = at + pdf[at..].iter().position(|b| *b == b'[').unwrap();
    let close = at + pdf[at..].iter().position(|b| *b == b']').unwrap();
    let text = format!("{} {} {} {}", range[0], range[1], range[2], range[3]);
    let width = close - open - 1;
    assert!(text.len() <= width);
    let mut out = pdf.to_vec();
    out[open + 1..close].copy_from_slice(format!("{text:width$}").as_bytes());
    out
}

fn unhex(h: &[u8]) -> Vec<u8> {
    h.chunks(2)
        .map(|c| u8::from_str_radix(std::str::from_utf8(c).unwrap(), 16).unwrap())
        .collect()
}

/// The DER in the first signature's `/Contents`, without padding.
fn cms(pdf: &[u8]) -> Vec<u8> {
    let [_, b, c, _] = byte_range(pdf);
    let all = unhex(&pdf[b + 1..c - 1]);
    let len = usize::from(u16::from_be_bytes([all[2], all[3]]));
    assert_eq!(all[1], 0x82);
    all[..4 + len].to_vec()
}

/// Put `der` in the first signature's `/Contents`, which isn't covered.
fn set_cms(pdf: &[u8], der: &[u8]) -> Vec<u8> {
    let [_, b, c, _] = byte_range(pdf);
    let mut hex: String = der.iter().map(|x| format!("{x:02x}")).collect();
    assert!(hex.len() <= c - b - 2);
    while hex.len() < c - b - 2 {
        hex.push('0');
    }
    let mut out = pdf.to_vec();
    out[b + 1..c - 1].copy_from_slice(hex.as_bytes());
    out
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn replace(pdf: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    assert_eq!(from.len(), to.len());
    let at = find(pdf, from).unwrap();
    let mut out = pdf.to_vec();
    out[at..at + to.len()].copy_from_slice(to);
    out
}

#[test]
fn flipped_bytes_are_altered() {
    for name in ["rsa", "p256", "pss", "pkcs7", "pkcs7-sha1", "x509-rsa-sha1"] {
        let pdf = fixture(name);
        // A covered byte.
        let covered = replace(&pdf, b"Original page", b"Originbl page");
        assert_status(&one(&covered), IntegrityStatus::Altered);
        // The signature value is what the CMS ends with.
        let [_, b, c, _] = byte_range(&pdf);
        let all = unhex(&pdf[b + 1..c - 1]);
        let len = if all[1] == 0x82 {
            4 + usize::from(u16::from_be_bytes([all[2], all[3]]))
        } else {
            3 + usize::from(all[2])
        };
        let mut flipped = pdf.clone();
        let last = b + 1 + 2 * len - 1;
        flipped[last] = if flipped[last] == b'0' { b'1' } else { b'0' };
        assert_status(&one(&flipped), IntegrityStatus::Altered);
    }
    let token = fixture("doc-timestamp");
    let covered = replace(&token, b"Original page", b"Originbl page");
    let all = verify(&covered);
    assert_status(of(&all, "DocTime"), IntegrityStatus::Altered);
    assert_eq!(of(&all, "DocTime").trust.status, TrustStatus::NotChecked);
}

#[test]
fn byte_range_must_leave_out_exactly_contents() {
    let pdf = fixture("rsa");
    let [a, b, c, d] = byte_range(&pdf);
    for range in [
        [a, b - 1, c, d],
        [a, b + 1, c, d],
        [a, b, c + 1, d - 1],
        [a, b - 40, c, d],
        [a, b, c + 8, d - 8],
        [a, b, c, d + 1],
        [a, c, b, d],
        [1, b - 1, c, d],
        [a, b, b, d],
    ] {
        let r = one(&set_byte_range(&pdf, range));
        assert_status(&r, IntegrityStatus::Malformed);
    }
    // Stopping short of the file's end leaves the digest wrong.
    assert_status(
        &one(&set_byte_range(&pdf, [a, b, c, d - 1])),
        IntegrityStatus::Altered,
    );
    // Junk before the header moves every offset.
    let mut junk = b"junk\n".to_vec();
    junk.extend_from_slice(&pdf);
    let all = verify(&junk);
    assert_status(&all[0], IntegrityStatus::Malformed);
}

#[test]
fn replaced_contents() {
    let pdf = fixture("rsa");
    // Another signature's CMS.
    let swapped = set_cms(&pdf, &cms(&fixture("pkcs7")));
    assert_status(&one(&swapped), IntegrityStatus::Altered);
    // Nothing like one.
    assert_status(
        &one(&set_cms(&pdf, &[0x30, 0x03, 0x02, 0x01, 0x01])),
        IntegrityStatus::Malformed,
    );
    assert_status(&one(&set_cms(&pdf, &[])), IntegrityStatus::Malformed);
}

#[test]
fn swapped_signer_certificate() {
    // Same names and serial as the signer's, another key.
    let real = one(&fixture("rsa")).signer.unwrap().certificate;
    let fake = corpus("sign/verify/impostor.der");
    assert_eq!(fake.len(), real.len());
    for (name, status) in [
        // PAdES names its certificate in the signed attributes.
        ("rsa", IntegrityStatus::Malformed),
        ("x509-rsa-sha1", IntegrityStatus::Malformed),
        ("pkcs7-sha1", IntegrityStatus::Altered),
    ] {
        let pdf = fixture(name);
        if name == "x509-rsa-sha1" {
            // /Cert is covered: swapping it there breaks the digest.
            let hex = |d: &[u8]| -> Vec<u8> {
                d.iter()
                    .flat_map(|x| format!("{x:02x}").into_bytes())
                    .collect()
            };
            let r = one(&replace(&pdf, &hex(&real), &hex(&fake)));
            assert_status(&r, IntegrityStatus::Altered);
            continue;
        }
        let der = cms(&pdf);
        let r = one(&set_cms(&pdf, &replace(&der, &real, &fake)));
        assert_status(&r, status);
    }
}

#[test]
fn unsupported_algorithms() {
    let pdf = fixture("rsa");
    let der = cms(&pdf);
    // SHA-256 becomes SHA-224 wherever the CMS names it.
    let sha256 = [0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01];
    let mut other = der.clone();
    while let Some(at) = find(&other, &sha256) {
        other[at + 8] = 4;
    }
    assert_status(&one(&set_cms(&pdf, &other)), IntegrityStatus::Unsupported);
    // An unknown SubFilter.
    let odd = replace(&pdf, b"/ETSI.CAdES.detached", b"/ETSI.CAdES.detachex");
    assert_status(&one(&odd), IntegrityStatus::Unsupported);
}

#[test]
fn moved_signatures_are_refused() {
    let pdf = fixture("rsa");
    let text = String::from_utf8_lossy(&pdf).into_owned();
    // The signature dictionary and its number, as written.
    let at = find(&pdf, b"/ByteRange").unwrap();
    let head = pdf[..at]
        .windows(7)
        .rposition(|w| w == b" 0 obj\n")
        .unwrap();
    let line = pdf[..head].iter().rposition(|b| *b == b'\n').unwrap() + 1;
    let num: u32 = std::str::from_utf8(&pdf[line..head])
        .unwrap()
        .parse()
        .unwrap();
    let body_end = at + find(&pdf[at..], b"\nendobj").unwrap();
    let body = pdf[head + 7..body_end].to_vec();
    // The field that points at it, as last written.
    let marker = format!("/V {num} 0 R");
    let v = text.rfind(&marker).unwrap();
    let field_head = text[..v].rfind(" 0 obj").unwrap();
    let field_line = text[..field_head].rfind('\n').unwrap() + 1;
    let field: u32 = text[field_line..field_head].parse().unwrap();
    let field_at = find(&pdf, format!("\n{field} 0 obj\n").as_bytes()).unwrap() + 1;
    let field_at_end = field_at + find(&pdf[field_at..], b"\nendobj").unwrap();
    let field_body =
        String::from_utf8(pdf[field_at + format!("{field} 0 obj\n").len()..field_at_end].to_vec())
            .unwrap();

    // The same dictionary under a new number: the signed bytes don't hold
    // it there.
    let moved = append(
        &pdf,
        &[
            (150, body.clone()),
            (
                field,
                field_body.replace(&marker, "/V 150 0 R").into_bytes(),
            ),
        ],
    );
    let r = one(&moved);
    assert_status(&r, IntegrityStatus::Malformed);

    // A new dictionary whose range reaches over the update itself, the gap
    // widened to swallow what lies between.
    let [a, b, _, _] = byte_range(&pdf);
    let widened = set_byte_range(&body, [a, b, pdf.len() + 100, 20]);
    let mut wide = append(&pdf, &[(num, widened)]);
    wide.resize(wide.len() + 200, b' ');
    assert_status(&one(&wide), IntegrityStatus::Malformed);

    // The same number redefined, everything else alike: the signed bytes
    // hold another value.
    let edited = String::from_utf8_lossy(&body)
        .replace("(Approved)", "(Rejected)")
        .into_bytes();
    assert_ne!(edited, body);
    assert_status(
        &one(&append(&pdf, &[(num, edited)])),
        IntegrityStatus::Malformed,
    );
}

#[test]
fn replaced_page_content_is_other() {
    let pdf = fixture("rsa");
    let r = one(&append(&pdf, &[(4, stream(REPLACED))]));
    assert_intact(&r);
    assert_eq!(r.later_changes.kind, ChangeKind::Other);
    assert!(!r.coverage.unwrap().whole_file);
    // So are a font, the page itself, a freed object and a new page tree.
    let font = b"<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>".to_vec();
    assert_eq!(later(&append(&pdf, &[(8, font)])).0, ChangeKind::Other);
    let page = b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 900 900] /Contents 4 0 R /Resources << /Font << /F1 8 0 R >> >> /Annots [6 0 R 7 0 R] >>"
        .to_vec();
    assert_eq!(later(&append(&pdf, &[(3, page)])).0, ChangeKind::Other);
    let pages = b"<< /Type /Pages /Kids [3 0 R 3 0 R] /Count 2 >>".to_vec();
    assert_eq!(later(&append(&pdf, &[(2, pages)])).0, ChangeKind::Other);
    assert_eq!(
        later(&append(&pdf, &[(4, b"null".to_vec())])).0,
        ChangeKind::Other
    );
}

#[test]
fn appended_bytes() {
    let pdf = fixture("rsa");
    let with = |tail: &[u8]| {
        let mut out = pdf.clone();
        out.extend_from_slice(tail);
        later(&out).0
    };
    assert_eq!(with(b" \r\n\0\n"), ChangeKind::None);
    // An object the table doesn't list is one a rebuilding reader would take.
    assert_eq!(with(b"9 0 obj\n<<>>\nendobj\n"), ChangeKind::Unknown);
    // Bytes that are no revision of their own.
    assert_eq!(with(b"% nothing\n"), ChangeKind::Other);
    let back = format!("startxref\n{}\n%%EOF\n", startxref(&pdf));
    assert_eq!(with(back.as_bytes()), ChangeKind::Unknown);
}

/// `base.pdf` with the page's resources and annotations replaced, signed.
fn signed_variant(page_extra: &str) -> Vec<u8> {
    let base = fixture("base");
    let page = format!(
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R /Resources << /Font << /F1 8 0 R >> {page_extra} >> /Annots [6 0 R 7 0 R] >>"
    );
    quire_sign(&append(&base, &[(3, page.into_bytes())]))
}

#[test]
fn dangling_references_may_not_be_filled() {
    let pdf = signed_variant("/XObject << /Later 190 0 R >>");
    assert_eq!(one(&pdf).later_changes.kind, ChangeKind::None);
    let filled = append(&pdf, &[(190, stream(REPLACED))]);
    let r = one(&filled);
    assert_intact(&r);
    assert_eq!(r.later_changes.kind, ChangeKind::Other);
}

#[test]
fn shared_appearance_is_page_content() {
    let repaint = || {
        vec![(
            9,
            b"<< /Type /XObject /Subtype /Form /BBox [0 0 180 20] /Length 0 >>\nstream\n\nendstream"
                .to_vec(),
        )]
    };
    // Only a field's appearance.
    let own = append(&signed_variant(""), &repaint());
    assert_eq!(one(&own).later_changes.kind, ChangeKind::FormFilling);
    // Drawn by the page too.
    let shared = append(&signed_variant("/XObject << /S 9 0 R >>"), &repaint());
    let r = one(&shared);
    assert_intact(&r);
    assert_eq!(r.later_changes.kind, ChangeKind::Other);
    // Made an appearance only by the update: still page content.
    let relabelled = append(
        &signed_variant(""),
        &[
            (4, stream(REPLACED)),
            (
                6,
                b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (Name) /V (Alice) /F 4 /P 3 0 R /Rect [20 100 200 120] /DA (/Helv 10 Tf 0 g) /AP << /N 4 0 R >> >>"
                    .to_vec(),
            ),
        ],
    );
    assert_eq!(one(&relabelled).later_changes.kind, ChangeKind::Other);
}

#[test]
fn encrypted_files_need_the_password() {
    let pdf = fixture("encrypted");
    let err = verify_signatures(&pdf, &VerifyOptions::default()).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Password);
    let wrong = VerifyOptions {
        password: Some("nope".into()),
        ..options()
    };
    let err = verify_signatures(&pdf, &wrong).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Password);
}

#[test]
fn unsigned_and_too_many() {
    assert!(verify(&corpus("generated/classic.pdf")).is_empty());
    assert!(verify(&corpus("sign/empty-sig-field.pdf")).is_empty());
    assert!(verify(&fixture("base")).is_empty());
    assert!(verify_signatures(b"not a pdf", &options()).is_err());

    let fields: String = (0..257).map(|i| format!("{} 0 R ", i + 20)).collect();
    let mut objects: Vec<(u32, Vec<u8>)> = (0..257)
        .map(|i| {
            let f = format!("<< /FT /Sig /T (s{i}) /V 19 0 R >>");
            (i + 20, f.into_bytes())
        })
        .collect();
    objects.push((19, b"<< /Type /Sig >>".to_vec()));
    objects.push((5, format!("<< /Fields [{fields}] >>").into_bytes()));
    let many = append(&fixture("base"), &objects);
    let err = verify_signatures(&many, &options()).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Limit(LimitKind::ObjectCount));
}

#[test]
fn json() {
    let out = signatures_to_json(&verify(&fixture("doc-timestamp")));
    assert!(out.starts_with("[{\"field\":\"Sig1\",\"kind\":\"signature\""));
    for part in [
        "\"subFilter\":\"ETSI.CAdES.detached\"",
        "\"claims\":{\"time\":\"D:",
        "\"integrity\":{\"status\":\"intact\"}",
        "\"weak\":false",
        "\"digestAlgorithm\":\"SHA-256\"",
        "\"signatureAlgorithm\":\"RSA-PKCS1-v1_5\"",
        "\"coverage\":{\"wholeFile\":false,\"length\":",
        "\"laterChanges\":{\"kind\":\"signatures\",\"fields\":[\"DocTime\"]}",
        "\"signer\":{\"subject\":\"CN=Test Signer RSA\",\"commonName\":",
        "\"certificate\":\"MII",
        "\"revocation\":\"not-checked\"",
        "\"kind\":\"document-timestamp\"",
        "\"timestampTime\":",
    ] {
        assert!(out.contains(part), "{part} not in {out}");
    }
    assert!(!out.contains("\"valid\""));
    let stamped = signatures_to_json(&verify(&fixture("timestamp")));
    assert!(stamped.contains("\"timestamp\":{\"time\":"));
    let certified = signatures_to_json(&verify(&fixture("certified-p2")));
    assert!(certified.contains("\"permitted\":true"));
    assert!(certified.contains("\"certification\":{\"allows\":\"form-filling\"}"));
    assert_eq!(signatures_to_json(&[]), "[]");
}

// ---- what an update can't pass off as benign ----

/// The last definition of object `num`, without `obj` and `endobj`.
fn body_of(pdf: &[u8], num: u32) -> String {
    let head = format!("\n{num} 0 obj");
    let at = pdf
        .windows(head.len())
        .rposition(|w| w == head.as_bytes())
        .unwrap()
        + head.len();
    let end = at + find(&pdf[at..], b"endobj").unwrap();
    String::from_utf8(pdf[at..end].to_vec())
        .unwrap()
        .trim()
        .to_owned()
}

/// `base.pdf` with `objects` replaced or added.
fn based(objects: &[(u32, &str)]) -> Vec<u8> {
    let objects: Vec<(u32, Vec<u8>)> = objects
        .iter()
        .map(|(n, b)| (*n, b.as_bytes().to_vec()))
        .collect();
    append(&fixture("base"), &objects)
}

/// An update of `pdf` with one string object each.
fn update(pdf: &[u8], objects: &[(u32, &str)]) -> Vec<u8> {
    let objects: Vec<(u32, Vec<u8>)> = objects
        .iter()
        .map(|(n, b)| (*n, b.as_bytes().to_vec()))
        .collect();
    append(pdf, &objects)
}

const PAGE: &str =
    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R /Annots [6 0 R 7 0 R]";

fn form_xobject(resources: &str, text: &str) -> String {
    let data = format!("BT /Helv 10 Tf 2 6 Td ({text}) Tj ET");
    format!(
        "<< /Type /XObject /Subtype /Form /BBox [0 0 180 20] {resources} /Length {} >>\nstream\n{data}\nendstream",
        data.len()
    )
}

/// A field's appearance that reaches what the page draws with makes those
/// objects page content.
#[test]
fn resources_shared_with_an_appearance_are_page_content() {
    let appearance = |res: &str| form_xobject(&format!("/Resources {res}"), "Alice");
    let helvetica = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>";
    let courier = "<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>";
    let body = form_xobject("", "Body");
    let evil = form_xobject("", "Mallory");
    // The page and the appearance share one /Resources dictionary, the
    // page's own or inherited; and a resource may be named `P`.
    for name in ["Body", "P", "Parent"] {
        let resources = format!("<< /Font << /Helv 8 0 R >> /XObject << /{name} 21 0 R >> >>");
        for inherited in [false, true] {
            let (page, pages) = if inherited {
                (
                    format!("{PAGE} >>"),
                    "<< /Type /Pages /Kids [3 0 R] /Count 1 /Resources 20 0 R >>",
                )
            } else {
                (
                    format!("{PAGE} /Resources 20 0 R >>"),
                    "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
                )
            };
            let signed = quire_sign(&based(&[
                (2, pages),
                (3, &page),
                (9, &appearance("20 0 R")),
                (20, &resources),
                (21, &body),
            ]));
            let r = one(&update(&signed, &[(21, &evil)]));
            assert_intact(&r);
            assert_eq!(
                r.later_changes.kind,
                ChangeKind::Other,
                "{name} {inherited}"
            );
        }
    }
    // Only the /Font subdictionary is shared.
    let page = format!("{PAGE} /Resources << /Font 22 0 R >> >>");
    let signed = quire_sign(&based(&[
        (3, &page),
        (9, &appearance("<< /Font 22 0 R >>")),
        (22, "<< /F1 23 0 R /Helv 8 0 R >>"),
        (23, helvetica),
    ]));
    let r = one(&update(&signed, &[(23, courier)]));
    assert_eq!(r.later_changes.kind, ChangeKind::Other);
}

#[test]
fn read_only_fields_and_push_buttons_are_not_filled() {
    let widget = |extra: &str| {
        format!(
            "<< /Type /Annot /Subtype /Widget {extra} /V (Alice) /F 4 /P 3 0 R /Rect [20 100 200 120] /DA (/Helv 10 Tf 0 g) /AP << /N 9 0 R >> >>"
        )
    };
    let repaint = form_xobject("", "1000000");
    let kind = |objects: &[(u32, &str)]| {
        let signed = quire_sign(&based(objects));
        let r = one(&update(&signed, &[(9, &repaint)]));
        assert_intact(&r);
        (r.later_changes.kind, r.later_changes.fields)
    };
    // Repainting alone names the field.
    let plain = widget("/FT /Tx /T (Name)");
    assert_eq!(
        kind(&[(6, &plain)]),
        (ChangeKind::FormFilling, vec!["Name".to_owned()])
    );
    for extra in ["/FT /Tx /T (Name) /Ff 1", "/FT /Btn /T (Name) /Ff 65536"] {
        assert_eq!(kind(&[(6, &widget(extra))]).0, ChangeKind::Other, "{extra}");
    }
    // Both inherited.
    for parent in ["/FT /Tx /Ff 1", "/FT /Btn /Ff 65536"] {
        let parent = format!("<< /T (g) {parent} /Kids [6 0 R] >>");
        let child = widget("/T (Name) /Parent 30 0 R");
        let form =
            "<< /Fields [30 0 R 7 0 R] /DR << /Font << /Helv 8 0 R >> >> /DA (/Helv 0 Tf 0 g) >>";
        assert_eq!(
            kind(&[(5, form), (6, &child), (30, &parent)]),
            (ChangeKind::Other, vec!["g.Name".to_owned()])
        );
    }
}

/// `base.pdf` with a third, empty signature field.
fn with_empty_field() -> Vec<u8> {
    based(&[
        (
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R /Resources << /Font << /F1 8 0 R >> >> /Annots [6 0 R 7 0 R 30 0 R] >>",
        ),
        (
            5,
            "<< /Fields [6 0 R 7 0 R 30 0 R] /DR << /Font << /Helv 8 0 R >> >> /DA (/Helv 0 Tf 0 g) >>",
        ),
        (
            30,
            "<< /Type /Annot /Subtype /Widget /FT /Sig /T (Empty) /P 3 0 R /Rect [0 0 0 0] >>",
        ),
    ])
}

#[test]
fn only_intact_signatures_count_as_signing() {
    let signed = quire_sign(&with_empty_field());
    // Really signed.
    let o = SignOptions {
        field: Some("Empty".into()),
        ..sign_options("ec")
    };
    let all = verify(&quire_sign_with(&signed, &o));
    let first = of(&all, "Signature1");
    assert_eq!(first.later_changes.kind, ChangeKind::Signatures);
    // A dictionary that signs nothing.
    let widget = body_of(&signed, 30).replace("/FT /Sig", "/FT /Sig /V << /Type /Sig >>");
    let all = verify(&update(&signed, &[(30, &widget)]));
    assert_eq!(of(&all, "Signature1").later_changes.kind, ChangeKind::Other);

    // A new signature field, unsigned or falsely signed, over the page.
    for level in ["certified-p1", "certified-p2", "certified-p3", "rsa"] {
        let pdf = fixture(level);
        for value in ["", "/V << /Type /DocTimeStamp /SubFilter /ETSI.RFC3161 >>"] {
            let annots = "/Annots [ 6 0 R 7 0 R 12 0 R 150 0 R ]";
            let page = body_of(&pdf, 3);
            let at = page.find("/Annots").unwrap();
            let end = at + page[at..].find(']').unwrap() + 1;
            let page = format!("{}{annots}{}", &page[..at], &page[end..]);
            let form = body_of(&pdf, 5);
            let at = form.find("/Fields").unwrap();
            let end = at + form[at..].find(']').unwrap();
            let form = format!("{} 150 0 R {}", &form[..end], &form[end..]);
            let field = format!(
                "<< /Type /Annot /Subtype /Widget /FT /Sig /T (Extra) /P 3 0 R /Rect [0 0 300 200] {value} >>"
            );
            let all = verify(&update(&pdf, &[(3, &page), (5, &form), (150, &field)]));
            let r = of(&all, "Sig1");
            assert_eq!(r.later_changes.kind, ChangeKind::Other, "{level} {value}");
            assert_ne!(r.later_changes.permitted, Some(true));
        }
    }
}

/// `body` with `entry` added to the array `key` holds.
fn listed(body: &str, key: &str, entry: &str) -> String {
    let at = body.find(key).unwrap();
    let end = at + body[at..].find(']').unwrap();
    format!("{} {entry} {}", &body[..end], &body[end..])
}

/// `pdf` with a document timestamp added, as field `Stamp` with a widget at
/// `rect` (objects 150 and 151).
fn timestamped(pdf: &[u8], rect: &str) -> Vec<u8> {
    const RANGE: &str = "[0000000000 0000000000 0000000000 0000000000]";
    const WIDTH: usize = 2 * 4096;
    let page = listed(&body_of(pdf, 3), "/Annots", "150 0 R");
    let form = listed(&body_of(pdf, 5), "/Fields", "150 0 R");
    let field = format!(
        "<< /Type /Annot /Subtype /Widget /FT /Sig /T (Stamp) /V 151 0 R /P 3 0 R /Rect {rect} >>"
    );
    let holder = "0".repeat(WIDTH);
    let value = format!(
        "<< /Type /DocTimeStamp /SubFilter /ETSI.RFC3161 /ByteRange {RANGE} /Contents <{holder}> >>"
    );
    let mut out = update(pdf, &[(3, &page), (5, &form), (150, &field), (151, &value)]);
    let gap = find(&out, format!("<{holder}>").as_bytes()).unwrap();
    let end = gap + WIDTH + 2;
    let numbers = format!("[0 {gap} {end} {}]", out.len() - end);
    let range = out
        .windows(RANGE.len())
        .rposition(|w| w == RANGE.as_bytes());
    let range = range.unwrap();
    out[range..range + RANGE.len()]
        .copy_from_slice(format!("{numbers:RANGE$}", RANGE = RANGE.len()).as_bytes());
    let covered = [&out[..gap], &out[end..]].concat();
    let token = token("tsa", SHA256, SHA256, &covered);
    let hex: String = token.iter().map(|b| format!("{b:02x}")).collect();
    out[gap + 1..gap + 1 + hex.len()].copy_from_slice(hex.as_bytes());
    out
}

/// P1 lets a document timestamp in only if it can't be seen.
#[test]
fn p1_refuses_a_visible_document_timestamp() {
    let certified = fixture("certified-p1");
    for (rect, permitted) in [
        ("[0 0 0 0]", true),
        ("[0 0 0 200]", true),
        ("[0 0 300 200]", false),
        ("5", false),
    ] {
        let all = verify(&timestamped(&certified, rect));
        assert_intact(of(&all, "Stamp"));
        let r = of(&all, "Sig1");
        assert_eq!(r.later_changes.kind, ChangeKind::Signatures, "{rect}");
        assert_eq!(r.later_changes.permitted, Some(permitted), "{rect}");
    }
}

#[test]
fn a_form_may_gain_a_default_appearance() {
    let form = "<< /Fields [6 0 R 7 0 R] /DR << /Font << /Helv 8 0 R >> >> >>";
    let signed = quire_sign(&based(&[(5, form)]));
    let now = body_of(&signed, 5);
    let at = now.rfind(">>").unwrap();
    let with = |da: &str| format!("{} /DA ({da}) >>", &now[..at]);
    let added = update(&signed, &[(5, &with("/Helv 0 Tf 0 g"))]);
    assert_eq!(one(&added).later_changes.kind, ChangeKind::Signatures);
    // Changing one there was is something else.
    let signed = fixture("rsa");
    let changed = body_of(&signed, 5).replace("0 g)", "1 g)");
    let r = one(&update(&signed, &[(5, &changed)]));
    assert_eq!(r.later_changes.kind, ChangeKind::Other);
}

/// A hybrid update: object 4 is replaced, listed only by the `/XRefStm`.
fn hybrid(pdf: &[u8], with_type: bool) -> Vec<u8> {
    let mut out = pdf.to_vec();
    let off = out.len();
    out.extend_from_slice(b"4 0 obj\n");
    out.extend_from_slice(&stream(REPLACED));
    out.extend_from_slice(b"\nendobj\n");
    let stm = out.len();
    let kind = if with_type { "/Type /XRef " } else { "" };
    out.extend_from_slice(
        format!("198 0 obj\n<< {kind}/W [1 4 2] /Index [4 1] /Size 500 /Length 7 >>\nstream\n")
            .as_bytes(),
    );
    out.push(1);
    out.extend_from_slice(&u32::try_from(off).unwrap().to_be_bytes());
    out.extend_from_slice(b"\0\0\nendstream\nendobj\n");
    let at = out.len();
    out.extend_from_slice(
        format!(
            "xref\n0 0\ntrailer\n<< /Size 500 /Root 1 0 R /Prev {} /XRefStm {stm} >>\nstartxref\n{at}\n%%EOF\n",
            startxref(pdf)
        )
        .as_bytes(),
    );
    out
}

/// An update by cross-reference stream: `body` as object `num` in an object
/// stream.
fn append_compressed(pdf: &[u8], num: u32, body: &str) -> Vec<u8> {
    append_stream(pdf, &format!("{num} 0 "), body)
}

/// [`append_compressed`] with the object stream's header given, listing
/// every member it names.
fn append_stream(pdf: &[u8], header: &str, body: &str) -> Vec<u8> {
    let mut out = pdf.to_vec();
    let data = format!("{header}{body}");
    let numbers: Vec<u32> = header
        .split_ascii_whitespace()
        .filter_map(|n| n.parse().ok())
        .collect();
    let objects = out.len();
    out.extend_from_slice(
        format!(
            "197 0 obj\n<< /Type /ObjStm /N {} /First {} /Length {} >>\nstream\n{data}\nendstream\nendobj\n",
            numbers.len() / 2,
            header.len(),
            data.len()
        )
        .as_bytes(),
    );
    let xref = out.len();
    let mut rows = Vec::new();
    let mut index = String::new();
    for (i, pair) in numbers.chunks(2).enumerate() {
        index.push_str(&format!("{} 1 ", pair[0]));
        rows.extend_from_slice(&[2, 0, 0, 0, 197, 0, u8::try_from(i).unwrap()]);
    }
    for field in [objects, xref] {
        rows.push(1);
        rows.extend_from_slice(&u32::try_from(field).unwrap().to_be_bytes());
        rows.extend_from_slice(&[0, 0]);
    }
    out.extend_from_slice(
        format!(
            "198 0 obj\n<< /Type /XRef /W [1 4 2] /Index [{index}197 2] /Size 500 /Root 1 0 R /Prev {} /Length {} >>\nstream\n",
            startxref(pdf),
            rows.len()
        )
        .as_bytes(),
    );
    out.extend_from_slice(&rows);
    out.extend_from_slice(format!("\nendstream\nendobj\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    out
}

#[test]
fn guesses_in_an_update_make_it_unknown() {
    let pdf = fixture("certified-p2");
    let kind = |pdf: &[u8]| later(pdf).0;
    // A hybrid update shows other objects to a reader without
    // cross-reference streams.
    assert_eq!(kind(&hybrid(&pdf, true)), ChangeKind::Unknown);
    assert_eq!(kind(&hybrid(&pdf, false)), ChangeKind::Unknown);

    // A key given twice, where readers may take either.
    let page = body_of(&pdf, 3).replace("/Contents", "/Contents 90 0 R /Contents");
    let dup = update(&pdf, &[(3, &page), (90, "null")]);
    assert_eq!(kind(&dup), ChangeKind::Unknown);
    // In an object nothing refers to, too.
    let unused = update(&pdf, &[(150, "<< /A 1 /A 2 >>")]);
    assert_eq!(kind(&unused), ChangeKind::Unknown);
    assert_eq!(kind(&update(&pdf, &[(150, "[1")])), ChangeKind::Unknown);

    // Through an object stream.
    let widget = body_of(&pdf, 6);
    let filled = widget.replace("(Alice)", "(Bob)");
    assert_eq!(
        kind(&append_compressed(&pdf, 6, &filled)),
        ChangeKind::FormFilling
    );
    let twice = widget.replace("(Alice)", "(Bob) /V (Alice)");
    assert_eq!(
        kind(&append_compressed(&pdf, 6, &twice)),
        ChangeKind::Unknown
    );

    // Two entries for the same bytes.
    let mut shared = update(&pdf, &[(150, "null"), (151, "null")]);
    let entry = |pdf: &[u8], num: u32| {
        let head = format!("\n{num} 1\n");
        let at = pdf
            .windows(head.len())
            .rposition(|w| w == head.as_bytes())
            .unwrap();
        at + head.len()
    };
    let (from, to) = (entry(&shared, 150), entry(&shared, 151));
    shared.copy_within(from..from + 10, to);
    assert_eq!(kind(&shared), ChangeKind::Unknown);
}

/// An update whose own cross-reference sections list an object twice.
#[test]
fn an_update_listing_an_object_twice_is_unknown() {
    let pdf = fixture("certified-p2");
    let good = find(&pdf, b"\n4 0 obj").unwrap() + 1;
    let prev = startxref(&pdf);

    // Two subsections of a classic table: one reader keeps the signed page
    // content, another the new one.
    let mut out = pdf.clone();
    let off = out.len();
    out.extend_from_slice(b"4 0 obj\n");
    out.extend_from_slice(&stream(REPLACED));
    out.extend_from_slice(b"\nendobj\n");
    let at = out.len();
    out.extend_from_slice(
        format!(
            "xref\n4 1\n{good:010} 00000 n \n4 1\n{off:010} 00000 n \ntrailer\n<< /Size 500 /Root 1 0 R /Prev {prev} >>\nstartxref\n{at}\n%%EOF\n"
        )
        .as_bytes(),
    );
    assert_eq!(later(&out), (ChangeKind::Unknown, Some(false)));
    // Under a newer update too.
    let under = update(&out, &[(150, "null")]);
    assert_eq!(later(&under).0, ChangeKind::Unknown);

    // Two ranges of an xref stream's `/Index`.
    let stream_update = |index: &str, offsets: &[usize]| {
        let mut out = pdf.clone();
        let at = out.len();
        let mut rows = Vec::new();
        for &offset in offsets.iter().chain([&at]) {
            rows.push(1);
            rows.extend_from_slice(&u32::try_from(offset).unwrap().to_be_bytes());
            rows.extend_from_slice(&[0, 0]);
        }
        out.extend_from_slice(
            format!(
                "198 0 obj\n<< /Type /XRef /W [1 4 2] /Index [{index} 198 1] /Size 500 /Root 1 0 R /Prev {prev} /Length {} >>\nstream\n",
                rows.len()
            )
            .as_bytes(),
        );
        out.extend_from_slice(&rows);
        out.extend_from_slice(format!("\nendstream\nendobj\nstartxref\n{at}\n%%EOF\n").as_bytes());
        out
    };
    assert_eq!(later(&stream_update("4 1", &[good])).0, ChangeKind::None);
    assert_eq!(
        later(&stream_update("4 1 4 1", &[good, good])).0,
        ChangeKind::Unknown
    );
}

/// What the signed revision already had neither hides a new guess nor counts
/// against an update.
#[test]
fn guesses_the_signed_revision_had_do_not_count() {
    let page = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R /Resources << /Font << /F1 8 0 R >> >> /Annots [6 0 R 7 0 R] /X 1 /X 2 >>";
    let signed = quire_sign(&based(&[(3, page)]));
    assert_eq!(one(&signed).later_changes.kind, ChangeKind::None);
    assert_eq!(
        one(&filled(&signed)).later_changes.kind,
        ChangeKind::FormFilling
    );
    // The same warning, on another object and on a replacement of that one.
    let other = update(&signed, &[(150, "<< /A 1 /A 2 >>")]);
    assert_eq!(one(&other).later_changes.kind, ChangeKind::Unknown);
    let again = update(
        &signed,
        &[(3, &body_of(&signed, 3).replace("/X 2", "/X 3 /X 2"))],
    );
    assert_eq!(one(&again).later_changes.kind, ChangeKind::Unknown);
}

/// Lists and values that many share are read once: a budget far below
/// pages times entries is enough.
#[test]
fn shared_lists_are_read_once() {
    let (pages, entries) = (200, 500);
    let kids: String = (0..pages).map(|i| format!("{} 0 R ", 1000 + i)).collect();
    let tree = format!(
        "<< /Type /Pages /Kids [3 0 R {kids}] /Count {} >>",
        pages + 1
    );
    let list = format!("[{}]", "31 0 R ".repeat(entries));
    let names: String = (0..entries).map(|i| format!("/N{i} 8 0 R ")).collect();
    let resources = format!("<< /Font << {names}>> >>");
    let inherited = format!(
        "<< /Type /Pages /Kids [3 0 R {kids}] /Count {} /Resources {resources} >>",
        pages + 1
    );
    let value = format!(
        "<< /FT /Ch /T (p) /V [{}] /Kids [{kids}] >>",
        "(x) ".repeat(entries)
    );
    let form = "<< /Fields [6 0 R 7 0 R 30 0 R] /DA (/Helv 0 Tf 0 g) >>";
    let options = VerifyOptions {
        limits: quire_pdf::Limits {
            max_objects: 20_000,
            ..quire_pdf::Limits::default()
        },
        ..options()
    };
    let annot = "<< /Type /Annot /Subtype /Square /Rect [0 0 1 1] >>";
    for (tree, page_key, field) in [
        (&tree, "/Annots 30 0 R", false),
        (&tree, "/Contents 30 0 R", false),
        (&inherited, "", false),
        (&tree, "", true),
    ] {
        let mut objects: Vec<(u32, Vec<u8>)> = vec![
            (2, tree.clone().into_bytes()),
            (31, annot.as_bytes().to_vec()),
        ];
        if field {
            objects.push((5, form.as_bytes().to_vec()));
            objects.push((30, value.clone().into_bytes()));
        } else {
            objects.push((30, list.clone().into_bytes()));
        }
        for i in 0..pages {
            let body = if field {
                format!("<< /Type /Page /Parent 2 0 R /T (k{i}) >>")
            } else {
                format!("<< /Type /Page /Parent 2 0 R {page_key} >>")
            };
            objects.push((1000 + i as u32, body.into_bytes()));
        }
        let base = append(&fixture("base"), &objects);
        let signed = quire_sign(&base);
        let changed = update(&signed, &[(150, "null")]);
        let all = verify_signatures(&changed, &options).unwrap();
        assert_eq!(
            all[0].later_changes.kind,
            ChangeKind::None,
            "{page_key} {field}"
        );
    }
    // Entries read do count: one list longer than the budget stops it.
    let long = format!("[{}]", "31 0 R ".repeat(30_000));
    let signed = quire_sign(&based(&[
        (
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Annots 30 0 R >>",
        ),
        (30, &long),
        (31, annot),
    ]));
    let all = verify_signatures(&update(&signed, &[(150, "null")]), &options).unwrap();
    assert_eq!(all[0].later_changes.kind, ChangeKind::Unknown);
}

// ---- CMS put together here ----

/// The DER inside a PEM file of the test PKI.
fn pem_der(name: &str) -> Vec<u8> {
    let pem = String::from_utf8(corpus(name)).unwrap();
    let text: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
    let (mut out, mut acc, mut bits) = (Vec::new(), 0u32, 0);
    for c in text.bytes().take_while(|c| *c != b'=') {
        const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        acc = (acc << 6) | A.iter().position(|a| *a == c).unwrap() as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}

fn tlv(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
    let content = parts.concat();
    let mut out = vec![tag];
    if content.len() < 0x80 {
        out.push(content.len() as u8);
    } else {
        let len = content.len().to_be_bytes();
        let skip = len.iter().take_while(|b| **b == 0).count();
        out.push(0x80 | (len.len() - skip) as u8);
        out.extend_from_slice(&len[skip..]);
    }
    out.extend(content);
    out
}

/// The content of the element `raw`.
fn content(raw: &[u8]) -> &[u8] {
    match raw[1] {
        n @ 0x81.. => &raw[2 + usize::from(n & 0x7f)..],
        _ => &raw[2..],
    }
}

/// The elements inside `raw`, each as encoded.
fn children(raw: &[u8]) -> Vec<&[u8]> {
    let mut rest = content(raw);
    let mut out = Vec::new();
    while !rest.is_empty() {
        let len = match rest[1] {
            n @ 0x81.. => {
                let digits = usize::from(n & 0x7f);
                let len = rest[2..2 + digits]
                    .iter()
                    .fold(0, |a, b| (a << 8) | usize::from(*b));
                2 + digits + len
            }
            n => 2 + usize::from(n),
        };
        out.push(&rest[..len]);
        rest = &rest[len..];
    }
    out
}

/// `whole` with `part`, a slice of it, replaced by bytes of the same length.
fn patched(whole: &[u8], part: &[u8], new: &[u8]) -> Vec<u8> {
    let at = part.as_ptr() as usize - whole.as_ptr() as usize;
    assert_eq!(part.len(), new.len());
    let mut out = whole.to_vec();
    out[at..at + new.len()].copy_from_slice(new);
    out
}

/// The `SignerInfo`'s elements.
fn signer_info(cms: &[u8]) -> Vec<&[u8]> {
    let signed = children(children(children(cms)[1])[0]);
    children(children(signed[signed.len() - 1])[0])
}

const SHA1: &[u8] = &[0x2b, 0x0e, 0x03, 0x02, 0x1a];
const SHA256: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01];
const PKCS1: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01];
const PKCS7: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07];
const PKCS9: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09];

fn oid(arcs: &[u8], last: &[u8]) -> Vec<u8> {
    tlv(6, &[arcs, last])
}

fn digest(hash: &[u8], data: &[u8]) -> Vec<u8> {
    if hash == SHA1 {
        use sha1::Digest as _;
        sha1::Sha1::digest(data).to_vec()
    } else {
        Sha256::digest(data).to_vec()
    }
}

/// An RSASSA-PKCS1-v1_5 signature of `data` by the test key `name`.
fn rsa_sign(name: &str, hash: &[u8], data: &[u8]) -> Vec<u8> {
    let der = pem_der(&format!("sign/{name}.key"));
    let inner = content(children(&der)[2]).to_vec();
    let parts: Vec<rsa::BoxedUint> = children(&inner)
        .iter()
        .map(|p| {
            let n = content(p);
            rsa::BoxedUint::from_be_slice_vartime(&n[usize::from(n[0] == 0)..])
        })
        .collect();
    let [_, n, e, d, p, q, ..] = parts.as_slice() else {
        panic!("not an RSA key");
    };
    let key = rsa::PrivateKey::from_components(
        n.clone(),
        e.clone(),
        d.clone(),
        vec![p.clone(), q.clone()],
    )
    .unwrap();
    let algorithm = tlv(0x30, &[&tlv(6, &[hash]), &[5, 0]]);
    let info = tlv(0x30, &[&algorithm, &tlv(4, &[&digest(hash, data)])]);
    key.sign(rsa::Pkcs1v15Sign::new_unprefixed(), &info)
        .unwrap()
}

/// An RFC 3161 token by the test key `name` over `data`, dated 2026-01-01.
fn token(name: &str, imprint: &[u8], hash: &[u8], data: &[u8]) -> Vec<u8> {
    let algorithm = |h: &[u8]| tlv(0x30, &[&tlv(6, &[h])]);
    let tst = tlv(
        0x30,
        &[
            &[2, 1, 1],
            &tlv(6, &[&[0x2a, 0x03]]),
            &tlv(
                0x30,
                &[&algorithm(imprint), &tlv(4, &[&digest(imprint, data)])],
            ),
            &[2, 1, 7],
            &tlv(0x18, &[b"20260101000000Z"]),
        ],
    );
    let tst_type = oid(PKCS9, &[0x10, 0x01, 0x04]);
    let attribute =
        |last: u8, value: &[u8]| tlv(0x30, &[&oid(PKCS9, &[last]), &tlv(0x31, &[value])]);
    let attributes = [
        attribute(3, &tst_type),
        attribute(4, &tlv(4, &[&digest(hash, &tst)])),
    ]
    .concat();
    let certificate = pem_der(&format!("sign/{name}.pem"));
    // version, serialNumber, signature, issuer
    let tbs = children(children(&certificate)[0]);
    let signature = rsa_sign(name, hash, &tlv(0x31, &[&attributes]));
    let signer = tlv(
        0x30,
        &[
            &[2, 1, 1],
            &tlv(0x30, &[tbs[3], tbs[1]]),
            &algorithm(hash),
            &tlv(0xa0, &[&attributes]),
            &tlv(0x30, &[&oid(PKCS1, &[1]), &[5, 0]]),
            &tlv(4, &[&signature]),
        ],
    );
    let data = tlv(
        0x30,
        &[
            &[2, 1, 3],
            &tlv(0x31, &[&algorithm(hash)]),
            &tlv(0x30, &[&tst_type, &tlv(0xa0, &[&tlv(4, &[&tst])])]),
            &tlv(0xa0, &[&certificate]),
            &tlv(0x31, &[&signer]),
        ],
    );
    tlv(0x30, &[&oid(PKCS7, &[2]), &tlv(0xa0, &[&data])])
}

/// The signature timestamp of `timestamp.pdf` replaced by the one `make`
/// gives for the signature value.
fn restamped(make: impl Fn(&[u8]) -> Vec<u8>) -> Vec<u8> {
    let pdf = fixture("timestamp");
    let blob = cms(&pdf);
    let outer = children(&blob);
    let signed = children(children(outer[1])[0]);
    let (info_set, signed) = signed.split_last().unwrap();
    let info = children(children(info_set)[0]);
    let (old, info) = info.split_last().unwrap();
    assert_eq!(old[0], 0xa1);
    let value = content(info.last().unwrap());
    let attribute = tlv(
        0x30,
        &[
            &oid(PKCS9, &[0x10, 0x02, 0x0e]),
            &tlv(0x31, &[&make(value)]),
        ],
    );
    let info = tlv(0x30, &[&info.concat(), &tlv(0xa1, &[&attribute])]);
    let data = tlv(0x30, &[&signed.concat(), &tlv(0x31, &[&info])]);
    let blob = tlv(0x30, &[outer[0], &tlv(0xa0, &[&data])]);
    set_cms(&pdf, &blob)
}

#[test]
fn a_weak_or_broken_timestamp_dates_nothing() {
    const THEN: i64 = 1_767_225_600;
    let report = |pdf: &[u8]| {
        let r = one(pdf);
        assert_intact(&r);
        r
    };
    let r = report(&restamped(|v| token("tsa", SHA256, SHA256, v)));
    let t = r.timestamp.unwrap();
    assert_eq!(t.trust.status, TrustStatus::Trusted, "{t:#?}");
    assert_eq!((t.weak, t.time), (false, Some(THEN)));
    assert_eq!(r.trust.checked_at, Some(THEN));

    for (imprint, hash) in [(SHA1, SHA256), (SHA256, SHA1)] {
        let r = report(&restamped(|v| token("tsa", imprint, hash, v)));
        assert!(!r.weak);
        let t = r.timestamp.unwrap();
        assert_eq!(t.integrity.status, IntegrityStatus::Intact, "{t:#?}");
        assert!(t.weak);
        assert_eq!(t.time, Some(THEN));
        assert_eq!(r.trust.checked_at, Some(AT));
    }
    let r = report(&restamped(|_| token("tsa", SHA256, SHA256, b"other")));
    let t = r.timestamp.unwrap();
    assert_eq!(t.integrity.status, IntegrityStatus::Altered);
    assert_eq!(t.time, None);
    assert_eq!(r.trust.checked_at, Some(AT));

    // A supplied root that signs a timestamp still has to be allowed to.
    let pdf = restamped(|v| token("rsa", SHA256, SHA256, v));
    let pinned = VerifyOptions {
        roots: vec![corpus("sign/ca.pem"), corpus("sign/rsa.pem")],
        ..options()
    };
    let r = verify_signatures(&pdf, &pinned).unwrap().remove(0);
    let t = r.timestamp.unwrap();
    assert_eq!(t.trust.status, TrustStatus::Untrusted);
    assert!(t.trust.reason.unwrap().contains("timestamping"));
    assert_eq!(r.trust.checked_at, Some(AT));
}

#[test]
fn a_broken_signature_states_no_time_or_certification() {
    let pdf = fixture("doc-timestamp");
    let all = verify(&replace(&pdf, b"Original page", b"Originbl page"));
    assert_eq!(of(&all, "DocTime").timestamp_time, None);
    let pdf = fixture("certified-p2");
    let r = one(&replace(&pdf, b"Original page", b"Originbl page"));
    assert_status(&r, IntegrityStatus::Altered);
    assert_eq!(r.certification, None);
}

/// Sign `objects` as `adbe.x509.rsa_sha1` with the test RSA key; object 5 is
/// the signature, with `entries` in it.
fn x509_signed(entries: &str, objects: &[(u32, &str)]) -> Vec<u8> {
    const RANGE: usize = 48;
    let hex = |d: &[u8]| -> String { d.iter().map(|b| format!("{b:02x}")).collect() };
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = std::collections::BTreeMap::new();
    let fixed = [
        (
            1,
            "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] >> >>",
        ),
        (2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>"),
        (
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 9 9] /Annots [4 0 R] >>",
        ),
        (
            4,
            "<< /Type /Annot /Subtype /Widget /FT /Sig /T (Sig1) /V 5 0 R /Rect [0 0 0 0] >>",
        ),
    ];
    for &(num, body) in fixed.iter().chain(objects) {
        offsets.insert(num, out.len());
        out.extend_from_slice(format!("{num} 0 obj\n{body}\nendobj\n").as_bytes());
    }
    offsets.insert(5, out.len());
    let certificate = hex(&pem_der("sign/rsa.pem"));
    out.extend_from_slice(
        format!("5 0 obj\n<< /Type /Sig {entries} /Cert <{certificate}> /ByteRange ").as_bytes(),
    );
    let range = out.len();
    out.extend_from_slice(&[b' '; RANGE]);
    out.extend_from_slice(b" /Contents ");
    let gap = out.len();
    let width = 2 * 260;
    out.extend_from_slice(format!("<{}>", "0".repeat(width)).as_bytes());
    out.extend_from_slice(b" >>\nendobj\n");
    let xref = out.len();
    out.extend_from_slice(b"xref\n0 1\n0000000000 65535 f \n");
    for (num, offset) in &offsets {
        out.extend_from_slice(format!("{num} 1\n{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!("trailer\n<< /Size 20 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
    );
    let end = gap + width + 2;
    let numbers = format!("[0 {gap} {end} {}]", out.len() - end);
    out[range..range + numbers.len()].copy_from_slice(numbers.as_bytes());
    let covered = [&out[..gap], &out[end..]].concat();
    let value = hex(&tlv(4, &[&rsa_sign("rsa", SHA256, &covered)]));
    out[gap + 1..gap + 1 + value.len()].copy_from_slice(value.as_bytes());
    out
}

/// Indirect claims and `/SubFilter` are what the signer saw.
#[test]
fn an_update_cannot_change_what_the_signature_says() {
    let pdf = x509_signed(
        "/SubFilter 6 0 R /Reason 7 0 R",
        &[(6, "/adbe.x509.rsa_sha1"), (7, "(Approved)")],
    );
    assert_intact(&one(&pdf));
    let changed = update(&pdf, &[(6, "/ETSI.RFC3161"), (7, "(Refused)")]);
    let r = one(&changed);
    assert_intact(&r);
    assert_eq!(r.sub_filter.as_deref(), Some("adbe.x509.rsa_sha1"));
    assert_eq!(r.kind, SignatureKind::Signature);
    assert_eq!(r.claims.reason.as_deref(), Some("Approved"));
    assert_eq!(r.later_changes.kind, ChangeKind::Other);
}

#[test]
fn a_detached_signature_signs_data() {
    let pdf = fixture("rsa");
    let data = oid(PKCS7, &[1]);
    let digested = oid(PKCS7, &[5]);
    // In the content and in the signed attribute that must match it.
    let mut other = cms(&pdf);
    let mut found = 0;
    while let Some(at) = find(&other, &data) {
        other[at..at + digested.len()].copy_from_slice(&digested);
        found += 1;
    }
    assert_eq!(found, 2);
    let r = one(&set_cms(&pdf, &other));
    assert_status(&r, IntegrityStatus::Malformed);
    assert!(r.integrity.problem.unwrap().contains("is not data"));
}

/// Signers that name one hash and digest with another.
#[test]
fn pkcs1_may_name_another_hash() {
    let pdf = fixture("rsa");
    let der = cms(&pdf);
    let info = signer_info(&der);
    let [.., attributes, algorithm, value] = info.as_slice() else {
        panic!("unexpected SignerInfo");
    };
    let set = tlv(0x31, &[content(attributes)]);
    let resigned = |named: u8, hash: &[u8]| {
        let mut other = algorithm.to_vec();
        let at = find(&other, PKCS1).unwrap() + PKCS1.len();
        other[at] = named;
        let blob = patched(&der, algorithm, &other);
        let signature = rsa_sign("rsa", hash, &set);
        assert_eq!(content(value).len(), signature.len());
        let old = content(signer_info(&blob).pop().unwrap());
        set_cms(&pdf, &patched(&blob, old, &signature))
    };
    const SHA512: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x03];
    // sha1WithRSA over a SHA-256 digest, with either DigestInfo.
    for hash in [SHA1, SHA256] {
        let r = one(&resigned(5, hash));
        assert_intact(&r);
        assert_eq!(r.digest_algorithm, Some("SHA-256"));
        assert!(r.weak);
    }
    // sha384WithRSA, signed with the digest algorithm.
    let r = one(&resigned(12, SHA256));
    assert_intact(&r);
    assert!(!r.weak);
    // A DigestInfo with neither.
    assert_status(&one(&resigned(5, SHA512)), IntegrityStatus::Altered);

    // ECDSA and PSS must agree: name SHA-384 where the digest is SHA-256.
    for (name, from, to) in [
        (
            "p256",
            &[0x3d, 0x04, 0x03, 2][..],
            &[0x3d, 0x04, 0x03, 3][..],
        ),
        (
            "pss",
            SHA256,
            &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x02],
        ),
    ] {
        let pdf = fixture(name);
        let der = cms(&pdf);
        let info = signer_info(&der);
        let algorithm = info[info.len() - 2];
        let mut other = algorithm.to_vec();
        while let Some(at) = find(&other, from) {
            other[at..at + to.len()].copy_from_slice(to);
        }
        let r = one(&set_cms(&pdf, &patched(&der, algorithm, &other)));
        assert_status(&r, IntegrityStatus::Malformed);
        assert!(r.integrity.problem.unwrap().contains("disagree"), "{name}");
    }
}

/// The same leniency needs signed attributes.
#[test]
fn a_mismatch_without_signed_attributes_is_malformed() {
    let pdf = fixture("rsa");
    let der = cms(&pdf);
    let outer = children(&der);
    let signed = children(children(outer[1])[0]);
    let info = signer_info(&der);
    // version, sid, digestAlgorithm, then no attributes.
    let sha1_rsa = tlv(0x30, &[&oid(PKCS1, &[5]), &[5, 0]]);
    let signature = tlv(4, &[&[0; 256]]);
    let info = tlv(0x30, &[info[0], info[1], info[2], &sha1_rsa, &signature]);
    let kept = signed[..signed.len() - 1].concat();
    let data = tlv(0x30, &[&kept, &tlv(0x31, &[&info])]);
    let blob = tlv(0x30, &[outer[0], &tlv(0xa0, &[&data])]);
    let r = one(&set_cms(&pdf, &blob));
    assert_status(&r, IntegrityStatus::Malformed);
    assert!(r.integrity.problem.unwrap().contains("disagree"));
}

// ---- what an update may hide behind ----

/// The number of the last object whose body holds `text`.
fn object_with(pdf: &[u8], text: &str) -> u32 {
    let at = pdf
        .windows(text.len())
        .rposition(|w| w == text.as_bytes())
        .unwrap();
    let head = pdf[..at].windows(6).rposition(|w| w == b" 0 obj").unwrap();
    let digits = pdf[..head].iter().rev().take_while(|b| b.is_ascii_digit());
    let from = head - digits.count();
    std::str::from_utf8(&pdf[from..head])
        .unwrap()
        .parse()
        .unwrap()
}

/// The later changes of the only signature.
fn after(pdf: &[u8]) -> ChangeKind {
    one(pdf).later_changes.kind
}

const CATALOG: &str = "/Type /Catalog /Pages 2 0 R /AcroForm 5 0 R";
const SHEET: &str = "/Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R /Resources << /Font << /F1 8 0 R >> >>";

/// `/Type /XRef` on an ordinary dictionary hides nothing it refers to.
#[test]
fn xref_typed_objects_hide_nothing() {
    let form = form_xobject("", "Pay 100");
    let resources = "<< /Type /XRef /Font << /F1 8 0 R >> /XObject << /X 151 0 R >> >>";
    let page = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R /Resources 150 0 R /Annots [6 0 R 7 0 R] >>";
    let signed = quire_sign(&based(&[(3, page), (150, resources), (151, &form)]));
    assert_eq!(after(&signed), ChangeKind::None);
    let paid = form_xobject("", "Pay 999");
    assert_eq!(after(&update(&signed, &[(151, &paid)])), ChangeKind::Other);

    // Referred to by nothing a page draws with.
    let page = format!("<< {SHEET} /Annots [6 0 R 7 0 R] /AA 150 0 R >>");
    let signed = quire_sign(&based(&[
        (3, &page),
        (150, "<< /Type /XRef /O 151 0 R >>"),
        (151, "<< /S /JavaScript /JS (1) >>"),
    ]));
    let changed = update(&signed, &[(151, "<< /S /JavaScript /JS (2) >>")]);
    assert_eq!(after(&changed), ChangeKind::Other);
}

/// The bytes of an update can make an object of the signed revision read
/// differently, though its cross-reference entry stays.
#[test]
fn an_unmoved_object_that_reads_differently_is_noticed() {
    let signed = |length: &str, extra: &[(u32, &str)]| {
        let body = format!("<< /Length {length} >>\nstream\nBT (Pay 100) ET\nendstream");
        let mut objects = vec![(6, body.as_str())];
        objects.extend_from_slice(extra);
        x509_signed("/SubFilter /adbe.x509.rsa_sha1 /X 6 0 R", &objects)
    };
    let note = |pdf: &[u8]| update(pdf, &[(150, "null")]);
    // Past the signed end: readers differ on which end they believe.
    for pdf in [signed("100000", &[]), signed("7 0 R", &[(7, "100000")])] {
        assert_intact(&one(&pdf));
        assert_eq!(after(&pdf), ChangeKind::None);
        assert_eq!(after(&[&pdf[..], b"\n"].concat()), ChangeKind::Unknown);
        assert_eq!(after(&note(&pdf)), ChangeKind::Unknown);
    }
    // Exactly to the signed end, where an update can put `endstream`.
    let draft = signed("000000", &[]);
    let data = find(&draft, b"stream\n").unwrap() + 7;
    let pdf = signed(&format!("{:06}", draft.len() - data), &[]);
    assert_eq!(pdf.len(), draft.len());
    assert_intact(&one(&pdf));
    assert_eq!(after(&[&pdf[..], b"\n"].concat()), ChangeKind::Unknown);
    let longer = [&pdf[..], b"\nendstream\n"].concat();
    assert_eq!(after(&note(&longer)), ChangeKind::Unknown);
}

/// Naming something visible as validation data, say, lets no update change it.
#[test]
fn what_is_shown_stays_so_whatever_else_it_is() {
    let layers = "<< /OCGs [] /D << /OFF [] >> >>";
    let other = "<< /OCGs [] /D << /ON [] >> >>";
    for also in ["DSS", "Metadata"] {
        let catalog = format!("<< {CATALOG} /OCProperties 150 0 R /{also} 150 0 R >>");
        let signed = quire_sign(&based(&[(1, &catalog), (150, layers)]));
        assert_eq!(after(&signed), ChangeKind::None);
        let changed = update(&signed, &[(150, other)]);
        assert_eq!(after(&changed), ChangeKind::Other, "{also}");
    }
    // `/Perms` itself.
    let catalog = format!("<< {CATALOG} /Perms 150 0 R /DSS 150 0 R >>");
    let signed = quire_sign(&based(&[(1, &catalog), (150, "<< >>")]));
    let changed = update(&signed, &[(150, "<< /UR3 2 0 R >>")]);
    assert_eq!(after(&changed), ChangeKind::Other);

    // An annotation that the catalog shows too.
    let square = "<< /Type /Annot /Subtype /Square /Rect [0 0 10 10] >>";
    let moved = "<< /Type /Annot /Subtype /Square /Rect [0 0 300 200] >>";
    let page = format!("<< {SHEET} /Annots [6 0 R 7 0 R 150 0 R] >>");
    for (extra, kind) in [
        ("", ChangeKind::Annotations),
        ("/PieceInfo << /X 150 0 R >>", ChangeKind::Other),
    ] {
        let catalog = format!("<< {CATALOG} {extra} >>");
        let signed = quire_sign(&based(&[(1, &catalog), (3, &page), (150, square)]));
        assert_eq!(after(&update(&signed, &[(150, moved)])), kind, "{extra}");
    }
}

/// The structure tree names fields and annotations, which may still be filled
/// in; a field that is its root may not.
#[test]
fn a_structure_tree_does_not_fix_the_fields_it_names() {
    let catalog = format!("<< {CATALOG} /StructTreeRoot 150 0 R /Outlines 151 0 R >>");
    let element =
        "<< /Type /StructElem /S /Form /P 150 0 R /K << /Type /OBJR /Obj 6 0 R /Pg 3 0 R >> >>";
    let signed = quire_sign(&based(&[
        (1, &catalog),
        (150, "<< /Type /StructTreeRoot /K 152 0 R >>"),
        (151, "<< /Type /Outlines /First 153 0 R >>"),
        (152, element),
        // An outline item may lead back into the tree.
        (153, "<< /Title (a) /Parent 151 0 R /SE 152 0 R >>"),
    ]));
    assert_eq!(after(&filled(&signed)), ChangeKind::FormFilling);
    let retagged = element.replace("/Form", "/Figure");
    assert_eq!(
        after(&update(&signed, &[(152, &retagged)])),
        ChangeKind::Other
    );

    let catalog = format!("<< {CATALOG} /StructTreeRoot 6 0 R >>");
    let signed = quire_sign(&based(&[(1, &catalog)]));
    assert_eq!(after(&filled(&signed)), ChangeKind::Other);
}

#[test]
fn one_signing_certificate_attribute_with_one_value() {
    let pdf = fixture("rsa");
    let der = cms(&pdf);
    let outer = children(&der);
    let signed = children(children(outer[1])[0]);
    let info = signer_info(&der);
    let attributes = children(info[3]);
    let v2 = oid(PKCS9, &[0x10, 0x02, 0x2f]);
    let at = attributes
        .iter()
        .position(|a| children(a)[0] == v2)
        .unwrap();
    let value = children(children(attributes[at])[1])[0];
    let resigned = |attributes: Vec<u8>| {
        let signature = rsa_sign("rsa", SHA256, &tlv(0x31, &[&attributes]));
        let info = tlv(
            0x30,
            &[
                info[0],
                info[1],
                info[2],
                &tlv(0xa0, &[&attributes]),
                info[4],
                &tlv(4, &[&signature]),
            ],
        );
        let kept = signed[..signed.len() - 1].concat();
        let data = tlv(0x30, &[&kept, &tlv(0x31, &[&info])]);
        let blob = tlv(0x30, &[outer[0], &tlv(0xa0, &[&data])]);
        set_cms(&pdf, &blob)
    };
    assert_intact(&one(&resigned(attributes.concat())));
    let twice = [attributes.concat(), attributes[at].to_vec()].concat();
    let r = one(&resigned(twice));
    assert_status(&r, IntegrityStatus::Malformed);
    assert!(r.integrity.problem.unwrap().contains("more than one"));
    let mut two = attributes.clone();
    let doubled = tlv(0x30, &[&v2, &tlv(0x31, &[value, value])]);
    two[at] = &doubled;
    let r = one(&resigned(two.concat()));
    assert_status(&r, IntegrityStatus::Malformed);
    assert!(r.integrity.problem.unwrap().contains("one value"));
}

/// A lock many fields share is read once, and reading them all is bounded:
/// without the budget for it, everything is locked.
#[test]
fn locks_are_read_within_the_budget() {
    let fields = 40;
    let names: String = (0..1000).map(|i| format!("(x{i}) ")).collect();
    let names = format!("[{names}]");
    let ids: String = (0..fields).map(|i| format!("{} 0 R ", 200 + i)).collect();
    let form = format!("<< /Fields [6 0 R 7 0 R {ids}] /DA (/Helv 0 Tf 0 g) >>");
    let options = VerifyOptions {
        limits: quire_pdf::Limits {
            max_objects: 20_000,
            ..quire_pdf::Limits::default()
        },
        ..options()
    };
    for (lock, kind, permitted) in [
        ("170 0 R", ChangeKind::FormFilling, true),
        (
            "<< /Action /Include /Fields 171 0 R >>",
            ChangeKind::Unknown,
            false,
        ),
    ] {
        let mut objects = vec![
            (5, form.clone()),
            (160, "<< /Type /Sig >>".to_owned()),
            (170, "<< /Action /Include /Fields 171 0 R >>".to_owned()),
            (171, names.clone()),
        ];
        for i in 0..fields {
            let field = format!("<< /FT /Sig /T (S{i}) /V 160 0 R /Lock {lock} >>");
            objects.push((200 + i, field));
        }
        let objects: Vec<(u32, &str)> = objects.iter().map(|(n, b)| (*n, b.as_str())).collect();
        let base = based(&objects);
        let pdf = filled(&quire_sign(&base));
        let all = verify_signatures(&pdf, &options).unwrap();
        let later = &of(&all, "Signature1").later_changes;
        assert_eq!(
            (later.kind, later.permitted),
            (kind, Some(permitted)),
            "{lock}"
        );
    }
}

/// What changed after a later signature changed after an earlier one too.
#[test]
fn a_change_after_a_later_signature_counts_for_the_earlier_one() {
    let pdf = fixture("certified-p2-signed");
    let num = object_with(&pdf, "/T (Sig2)");
    let widget = body_of(&pdf, num);
    let shown = widget.replace("/Rect [ 0 0 0 0 ]", "/Rect [ 0 0 300 200 ]");
    assert_ne!(shown, widget);
    let all = verify(&update(&pdf, &[(num, &shown)]));
    for field in ["Sig2", "Sig1"] {
        let later = &of(&all, field).later_changes;
        assert_eq!(later.kind, ChangeKind::Other, "{field}");
        assert_eq!(later.permitted, Some(false), "{field}");
    }

    // With a document timestamp, P1's answer too.
    let stamped = timestamped(&fixture("certified-p1"), "[0 0 0 0]");
    let widget = body_of(&stamped, 150).replace("[0 0 0 0]", "[0 0 300 200]");
    let all = verify(&update(&stamped, &[(150, &widget)]));
    let later = &of(&all, "Sig1").later_changes;
    assert_eq!(
        (later.kind, later.permitted),
        (ChangeKind::Other, Some(false))
    );
}

/// `pdf` with `/Info` in the trailer of its last update.
fn with_info(pdf: &[u8], info: &str) -> Vec<u8> {
    let mut out = update(pdf, &[(160, info)]);
    let at = out
        .windows(14)
        .rposition(|w| w == b"/Root 1 0 R /P")
        .unwrap()
        + 12;
    out.splice(at..at, *b"/Info 160 0 R ");
    out
}

/// P1 lets in validation data and invisible document timestamps, and what has
/// to come with them.
#[test]
fn level_1_permits_validation_data_and_no_more() {
    let pdf = fixture("certified-p1");
    let catalog = body_of(&pdf, 1);
    let form = body_of(&pdf, 5);
    let added = |body: &str, entry: &str| format!("<< {entry} {}", &body[2..]);
    let check = |pdf: Vec<u8>, permitted: bool, what: &str| {
        assert_eq!(
            later(&pdf),
            (ChangeKind::Signatures, Some(permitted)),
            "{what}"
        );
    };
    for (entry, permitted) in [
        ("/Version /1.7", true),
        ("/Version /2.0", false),
        ("/Metadata 160 0 R", false),
    ] {
        let now = added(&catalog, entry);
        let xmp = "<< /Type /Metadata /Subtype /XML /Length 4 >>\nstream\n<x/>\nendstream";
        check(update(&pdf, &[(1, &now), (160, xmp)]), permitted, entry);
    }
    let font = form.replace("/Helv 8 0 R", "/Helv 8 0 R /New 8 0 R");
    check(update(&pdf, &[(5, &font)]), false, "/DR");
    let flags = form.replace("/SigFlags 3", "/SigFlags 1");
    check(update(&pdf, &[(5, &flags)]), false, "/SigFlags");
    let written = "<< /ModDate (D:20261225120000Z) /Producer (w) >>";
    check(with_info(&pdf, written), true, "/Info");
    check(with_info(&pdf, "<< /Title (Pay 999) >>"), false, "/Title");
}

/// pyHanko rewrites the XMP dates and producer with its validation data.
#[test]
fn level_1_lets_metadata_say_when_it_was_written() {
    let xmp = |date: &str, title: &str| {
        let text = format!(
            "<x xmp:ModifyDate=\"{date}\"><pdf:Producer>{date}</pdf:Producer><dc:title>{title}</dc:title></x>"
        );
        format!(
            "<< /Type /Metadata /Subtype /XML /Length {} >>\nstream\n{text}\nendstream",
            text.len()
        )
    };
    let catalog = "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] >> /Metadata 6 0 R /Perms << /DocMDP 5 0 R >> >>";
    let entries = "/SubFilter /adbe.x509.rsa_sha1 /Reference [<< /TransformMethod /DocMDP /TransformParams << /P 1 >> >>]";
    let pdf = x509_signed(entries, &[(1, catalog), (6, &xmp("2026", "Bill"))]);
    assert_eq!(one(&pdf).later_changes.permitted, Some(true));
    for (date, title, permitted) in [
        ("2027-01-01", "Bill", true),
        ("2026", "Paid", false),
        ("2026\"><y a=\"", "Bill", false),
    ] {
        let now = update(&pdf, &[(6, &xmp(date, title))]);
        let later = one(&now).later_changes;
        assert_eq!(later.kind, ChangeKind::Signatures, "{date} {title}");
        assert_eq!(later.permitted, Some(permitted), "{date} {title}");
    }
}

#[test]
fn a_read_only_field_does_not_take_a_new_value_from_its_parent() {
    let form = "<< /Fields [6 0 R 7 0 R 150 0 R] /DA (/Helv 0 Tf 0 g) >>";
    for (flags, kind) in [("/Ff 1", ChangeKind::Other), ("", ChangeKind::FormFilling)] {
        let kid = format!("<< /Parent 150 0 R /T (kid) {flags} >>");
        let signed = quire_sign(&based(&[
            (5, form),
            (150, "<< /FT /Tx /T (p) /V (100) /Kids [151 0 R] >>"),
            (151, &kid),
        ]));
        let raised = "<< /FT /Tx /T (p) /V (999) /Kids [151 0 R] >>";
        assert_eq!(after(&update(&signed, &[(150, raised)])), kind, "{flags}");
    }
}

/// Added fields count as signatures only down to intact ones.
#[test]
fn added_fields_that_lead_in_a_circle_are_not_signatures() {
    let signed = quire_sign(&fixture("base"));
    let form = listed(&body_of(&signed, 5), "/Fields", "150 0 R");
    let fake = "/FT /Sig /V << /Type /Sig >>";
    let own = format!("<< {fake} /T (a) /Kids [150 0 R] >>");
    let first = format!("<< {fake} /T (a) /Kids [151 0 R] >>");
    for objects in [
        vec![(150, own.as_str())],
        vec![(150, first.as_str()), (151, "<< /Kids [150 0 R] >>")],
    ] {
        let mut all = vec![(5, form.as_str())];
        all.extend(objects);
        let all = verify(&update(&signed, &all));
        let later = &of(&all, "Signature1").later_changes;
        assert_eq!(later.kind, ChangeKind::Other);
    }
}

/// Matching annotations written in place takes one list times the other.
#[test]
fn direct_annotations_cost_what_comparing_them_takes() {
    let annots: Vec<String> = (0..200)
        .map(|i| format!("<< /Type /Annot /Subtype /Square /Rect [0 0 {i} 9] >>"))
        .collect();
    let page = |annots: &[String], rest: &str| {
        format!(
            "<< {SHEET} /Annots [6 0 R 7 0 R {} {rest}] >>",
            annots.join(" ")
        )
    };
    let signed = quire_sign(&based(&[(3, &page(&annots, ""))]));
    let widget = format!("{} 0 R", object_with(&signed, "(Signature1)"));
    let mut reversed = annots.clone();
    reversed.reverse();
    let changed = update(&signed, &[(3, &page(&reversed, &widget))]);
    assert_eq!(after(&changed), ChangeKind::Annotations);
    let options = VerifyOptions {
        limits: quire_pdf::Limits {
            max_objects: 20_000,
            ..quire_pdf::Limits::default()
        },
        ..options()
    };
    let all = verify_signatures(&changed, &options).unwrap();
    assert_eq!(all[0].later_changes.kind, ChangeKind::Unknown);
}

#[test]
fn only_form_fields_are_filled_in() {
    let form = "<< /Fields [6 0 R 7 0 R 150 0 R] /DA (/Helv 0 Tf 0 g) >>";
    let changed = |before: &str, after_: &str| {
        let signed = quire_sign(&based(&[(5, form), (150, before)]));
        after(&update(&signed, &[(150, after_)]))
    };
    // A node without a type is no field.
    assert_eq!(
        changed("<< /T (u) /V (1) >>", "<< /T (u) /V (2) >>"),
        ChangeKind::Other
    );
    // List boxes scroll.
    for (kind, expected) in [("Ch", ChangeKind::FormFilling), ("Tx", ChangeKind::Other)] {
        let before = format!("<< /FT /{kind} /T (l) /V (a) >>");
        let now = format!("<< /FT /{kind} /T (l) /V (b) /TI 1 >>");
        assert_eq!(changed(&before, &now), expected, "{kind}");
    }
}

/// Signing may lock fields, by the read-only bit.
#[test]
fn locking_a_field_is_filling_it_in() {
    let pdf = fixture("fieldmdp");
    let locked = |num: u32, flags: &str| {
        let body = body_of(&pdf, num);
        let at = body.rfind(">>").unwrap();
        let now = format!("{} {flags} >>", &body[..at]);
        later_of(&update(&pdf, &[(num, &now)]), "Lock")
    };
    // `Name` is one the lock covers.
    assert_eq!(locked(6, "/Ff 1"), (ChangeKind::FormFilling, Some(false)));
    assert_eq!(locked(7, "/Ff 1"), (ChangeKind::FormFilling, Some(true)));
    assert_eq!(locked(7, "/Ff 2"), (ChangeKind::Other, Some(false)));
}

fn later_of(pdf: &[u8], field: &str) -> (ChangeKind, Option<bool>) {
    let all = verify(pdf);
    let later = &of(&all, field).later_changes;
    (later.kind, later.permitted)
}

#[test]
fn sign_fill_sign_again_and_add_a_note() {
    let filled_once = filled(&quire_sign(&fixture("base")));
    let twice = quire_sign(&filled_once);
    let all = verify(&twice);
    assert!(
        all.iter()
            .all(|r| r.integrity.status == IntegrityStatus::Intact)
    );
    assert_eq!(
        of(&all, "Signature1").later_changes.kind,
        ChangeKind::FormFilling
    );
    assert_eq!(of(&all, "Signature2").later_changes.kind, ChangeKind::None);

    let all = verify(&annotated(&twice));
    for field in ["Signature1", "Signature2"] {
        let later = &of(&all, field).later_changes;
        assert_eq!(later.kind, ChangeKind::Annotations, "{field}");
    }
}

// ---- an object used in two places is judged in both ----

/// The parts of a small document that can be made to use object 150.
#[derive(Clone, Copy, PartialEq)]
enum Slot {
    Catalog,
    Tree,
    Kids,
    Page,
    Resources,
    Form,
    Fields,
    Fonts,
    Dr,
    Annots,
    /// A fillable field.
    Name,
    /// Another, without a value.
    Notes,
    /// A read-only field.
    Total,
    /// A square annotation.
    Square,
    Trailer,
}

#[derive(Clone, Copy)]
struct Place {
    name: &'static str,
    /// What a change of the object is, seen from there alone.
    kind: ChangeKind,
    uses: &'static [(Slot, &'static str)],
    /// Entries a dictionary needs to be used there.
    keys: &'static [&'static str],
}

const fn place(
    name: &'static str,
    kind: ChangeKind,
    uses: &'static [(Slot, &'static str)],
) -> Place {
    Place {
        name,
        kind,
        uses,
        keys: &[],
    }
}

const fn keyed(mut place: Place, keys: &'static [&'static str]) -> Place {
    place.keys = keys;
    place
}

/// A document using `shared` as object 150 in every one of `places`, signed.
/// Numbers 1 and 3 in place of 150 make the catalog and the page the shared
/// object.
fn placed(places: &[Place], shared: &str, num: u32) -> Vec<u8> {
    let at = |slot: Slot| -> String {
        places
            .iter()
            .flat_map(|p| p.uses)
            .filter(|(s, _)| *s == slot)
            .map(|(_, text)| text.replace("150 0 R", &format!("{num} 0 R")) + " ")
            .collect()
    };
    let widget = "/Type /Annot /Subtype /Widget /FT /Tx /F 4 /P 3 0 R";
    let square = "/Type /Annot /Subtype /Square /Rect [0 0 9 9]";
    let mut objects = vec![
        (1, format!("<< {CATALOG} {} >>", at(Slot::Catalog))),
        (
            2,
            format!(
                "<< /Type /Pages /Kids [3 0 R {}] /Count 1 {} >>",
                at(Slot::Kids),
                at(Slot::Tree)
            ),
        ),
        (
            3,
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Resources << /Font << /F1 8 0 R >> {} >> /Annots [6 0 R 7 0 R 160 0 R 161 0 R {}] {} >>",
                at(Slot::Resources),
                at(Slot::Annots),
                at(Slot::Page)
            ),
        ),
        (
            5,
            format!(
                "<< /Fields [6 0 R 7 0 R 160 0 R {}] /DR << /Font << /Helv 8 0 R {} >> {} >> /DA (/Helv 0 Tf 0 g) {} >>",
                at(Slot::Fields),
                at(Slot::Fonts),
                at(Slot::Dr),
                at(Slot::Form)
            ),
        ),
        (
            6,
            format!(
                "<< {widget} /T (Name) /V (x) /Rect [20 100 200 120] {} >>",
                at(Slot::Name)
            ),
        ),
        (
            7,
            format!(
                "<< {widget} /T (Notes) /Rect [20 60 200 80] {} >>",
                at(Slot::Notes)
            ),
        ),
        (10, "<< /Type /Page /Parent 2 0 R /Annots 150 0 R >>".into()),
        (
            152,
            "<< /FT /Tx /T (locked) /Ff 1 /Kids [150 0 R] >>".into(),
        ),
        (155, format!("<< {square} >>")),
        (156, format!("<< {square} /C [1 0 0] >>")),
        (
            160,
            format!(
                "<< {widget} /Ff 1 /T (Total) /V (1) /Rect [20 20 200 40] {} >>",
                at(Slot::Total)
            ),
        ),
        (161, format!("<< {square} {} >>", at(Slot::Square))),
        (
            170,
            "<< /Type /Pages /Parent 2 0 R /Kids 150 0 R /Count 1 >>".into(),
        ),
    ];
    if num == 150 {
        objects.push((150, shared.into()));
    }
    let objects: Vec<(u32, &str)> = objects.iter().map(|(n, b)| (*n, b.as_str())).collect();
    let mut base = based(&objects);
    let trailer = at(Slot::Trailer);
    let prev = base.windows(5).rposition(|w| w == b"/Prev").unwrap();
    base.splice(prev..prev, trailer.bytes());
    quire_sign(&base)
}

/// Pair every place with every other, and require the stronger kind of the
/// two: `other` whenever one of them allows nothing.
fn every_pair(places: &[Place], shared: &str, change: fn(&str) -> String) {
    let run = |used: &[Place]| {
        let mut entries: Vec<&str> = used.iter().flat_map(|p| p.keys).copied().collect();
        entries.sort_unstable();
        entries.dedup();
        let key = |e: &str| e.split(' ').next().unwrap().to_owned();
        if entries.windows(2).any(|w| key(w[0]) == key(w[1])) {
            return None;
        }
        let shared = shared.replace("KEYS", &entries.join(" "));
        let signed = placed(used, &shared, 150);
        let now = change(&body_of(&signed, 150));
        Some(after(&update(&signed, &[(150, &now)])))
    };
    let mut wrong = Vec::new();
    for (i, a) in places.iter().enumerate() {
        let alone = run(&[*a]).unwrap();
        if alone != a.kind {
            wrong.push(format!("{}: {alone:?}", a.name));
        }
        for b in &places[i + 1..] {
            // `unknown` sorts after `other`, but says nothing was compared.
            if let Some(kind) = run(&[*a, *b])
                && (kind < a.kind.max(b.kind) || kind == ChangeKind::Unknown)
            {
                wrong.push(format!("{} and {}: {kind:?}", a.name, b.name));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

use ChangeKind::{Annotations, FormFilling, Other, Signatures};

/// Strict places that read all they refer to.
const DEEP: [Place; 9] = [
    place("layers", Other, &[(Slot::Catalog, "/OCProperties 150 0 R")]),
    place("form key", Other, &[(Slot::Form, "/Q 150 0 R")]),
    place("xfa", Other, &[(Slot::Form, "/XFA 150 0 R")]),
    place("font", Other, &[(Slot::Fonts, "/S 150 0 R")]),
    place("page key", Other, &[(Slot::Page, "/X 150 0 R")]),
    place("page tree key", Other, &[(Slot::Tree, "/Y 150 0 R")]),
    place(
        "properties",
        Other,
        &[(Slot::Resources, "/Properties << /P 150 0 R >>")],
    ),
    place("widget key", Other, &[(Slot::Name, "/MK 150 0 R")]),
    place(
        "read-only appearance",
        Other,
        &[(Slot::Total, "/AP << /N 150 0 R >>")],
    ),
];

#[test]
fn a_dictionary_used_twice_is_judged_twice() {
    const SQUARE: [&str; 3] = ["/Type /Annot", "/Subtype /Square", "/Rect [0 0 1 1]"];
    const WIDGET: [&str; 5] = [
        "/Type /Annot",
        "/Subtype /Widget",
        "/FT /Tx",
        "/T (f)",
        "/Rect [1 1 2 2]",
    ];
    let mut places = vec![
        // Where an update may change something.
        keyed(
            place("field", FormFilling, &[(Slot::Fields, "150 0 R")]),
            &["/FT /Tx", "/T (f)"],
        ),
        keyed(
            place(
                "widget",
                FormFilling,
                &[(Slot::Fields, "150 0 R"), (Slot::Annots, "150 0 R")],
            ),
            &WIDGET,
        ),
        place("field value", FormFilling, &[(Slot::Notes, "/V 150 0 R")]),
        place(
            "appearance",
            FormFilling,
            &[(Slot::Name, "/AP << /N 150 0 R >>")],
        ),
        keyed(
            place("annotation", Annotations, &[(Slot::Annots, "150 0 R")]),
            &SQUARE,
        ),
        place(
            "annotation key",
            Annotations,
            &[(Slot::Square, "/BS 150 0 R")],
        ),
        place(
            "annotation appearance",
            Annotations,
            &[(Slot::Square, "/AP << /N 150 0 R >>")],
        ),
        place("popup", Annotations, &[(Slot::Square, "/Popup 150 0 R")]),
        place("dss", Signatures, &[(Slot::Catalog, "/DSS 150 0 R")]),
        place(
            "extensions",
            Signatures,
            &[(Slot::Catalog, "/Extensions 150 0 R")],
        ),
        place(
            "metadata",
            Signatures,
            &[(Slot::Catalog, "/Metadata 150 0 R")],
        ),
        place("info", Signatures, &[(Slot::Trailer, "/Info 150 0 R")]),
        // Where it may not.
        place(
            "catalog key",
            Other,
            &[(Slot::Catalog, "/PieceInfo << /X 150 0 R >>")],
        ),
        place(
            "open action",
            Other,
            &[(Slot::Catalog, "/OpenAction 150 0 R")],
        ),
        place(
            "names",
            Other,
            &[(Slot::Catalog, "/Names << /X 150 0 R >>")],
        ),
        place(
            "outlines",
            Other,
            &[(Slot::Catalog, "/Outlines << /First 150 0 R >>")],
        ),
        place(
            "structure tree",
            Other,
            &[(Slot::Catalog, "/StructTreeRoot << /K 150 0 R >>")],
        ),
        place(
            "perms",
            Other,
            &[(Slot::Catalog, "/Perms << /X 150 0 R >>")],
        ),
        place("dr category", Other, &[(Slot::Dr, "/Pattern 150 0 R")]),
        place("page action", Other, &[(Slot::Page, "/AA 150 0 R")]),
        place("trailer key", Other, &[(Slot::Trailer, "/Z 150 0 R")]),
        place("widget action", Other, &[(Slot::Name, "/A 150 0 R")]),
        place("read-only value", Other, &[(Slot::Total, "/RV 150 0 R")]),
        keyed(
            place("read-only kid", Other, &[(Slot::Fields, "152 0 R")]),
            &["/Parent 152 0 R"],
        ),
    ];
    places.extend(DEEP);
    every_pair(&places, "<< /V (a) KEYS >>", |body| {
        body.replace("(a)", "(b)")
    });
}

#[test]
fn a_stream_used_twice_is_judged_twice() {
    let places = [
        place(
            "appearance",
            FormFilling,
            &[(Slot::Name, "/AP << /N 150 0 R >>")],
        ),
        place("rich value", FormFilling, &[(Slot::Notes, "/RV 150 0 R")]),
        place(
            "annotation appearance",
            Annotations,
            &[(Slot::Square, "/AP << /N 150 0 R >>")],
        ),
        place(
            "validation data",
            Signatures,
            &[(Slot::Catalog, "/DSS << /Certs [150 0 R] >>")],
        ),
        place(
            "metadata",
            Signatures,
            &[(Slot::Catalog, "/Metadata 150 0 R")],
        ),
        place("contents", Other, &[(Slot::Page, "/Contents 150 0 R")]),
        place("thumbnail", Other, &[(Slot::Page, "/Thumb 150 0 R")]),
        place(
            "xobject",
            Other,
            &[(Slot::Resources, "/XObject << /X 150 0 R >>")],
        ),
        place(
            "inherited",
            Other,
            &[(Slot::Tree, "/Resources << /XObject << /Y 150 0 R >> >>")],
        ),
        place(
            "dr xobject",
            Other,
            &[(Slot::Dr, "/XObject << /X 150 0 R >>")],
        ),
        place("xfa", Other, &[(Slot::Form, "/XFA 150 0 R")]),
        place(
            "read-only appearance",
            Other,
            &[(Slot::Total, "/AP << /N 150 0 R >>")],
        ),
        place(
            "catalog key",
            Other,
            &[(Slot::Catalog, "/Names << /X 150 0 R >>")],
        ),
    ];
    let shared = "<< /Length 4 >>\nstream\naaaa\nendstream";
    every_pair(&places, shared, |body| body.replace("aaaa", "bbbb"));
}

#[test]
fn an_array_used_twice_is_judged_twice() {
    let places = [
        place("annotation list", Annotations, &[(Slot::Kids, "10 0 R")]),
        place("field value", FormFilling, &[(Slot::Notes, "/V 150 0 R")]),
        place(
            "validation data",
            Signatures,
            &[(Slot::Catalog, "/DSS << /X 150 0 R >>")],
        ),
        place("crop box", Other, &[(Slot::Page, "/CropBox 150 0 R")]),
        place("contents", Other, &[(Slot::Page, "/Contents 150 0 R")]),
        place("form key", Other, &[(Slot::Form, "/X 150 0 R")]),
        place("calculation order", Other, &[(Slot::Form, "/CO 150 0 R")]),
        place("procset", Other, &[(Slot::Resources, "/ProcSet 150 0 R")]),
        place("field kids", Other, &[(Slot::Total, "/Kids 150 0 R")]),
        place("page tree kids", Other, &[(Slot::Kids, "170 0 R")]),
        place(
            "catalog key",
            Other,
            &[(Slot::Catalog, "/PieceInfo << /X 150 0 R >>")],
        ),
    ];
    every_pair(&places, "[155 0 R]", |body| {
        body.replace("155 0 R", "155 0 R 156 0 R")
    });
}

/// The catalog and a page change in ways an update may, and are used where
/// that shows.
#[test]
fn a_catalog_or_page_used_elsewhere_is_judged_there_too() {
    let dss = |body: &str| format!("<< /DSS << >> {}", &body[2..]);
    let note = |body: &str| listed(body, "/Annots", "156 0 R");
    for (num, change, alone) in [
        (1, &dss as &dyn Fn(&str) -> String, Signatures),
        (3, &note, Annotations),
    ] {
        let run = |places: &[Place]| {
            let signed = placed(places, "", num);
            let now = change(&body_of(&signed, num));
            after(&update(&signed, &[(num, &now)]))
        };
        assert_eq!(run(&[]), alone);
        // A link or a destination to either is fine, so only places that
        // read what they are given.
        for p in DEEP {
            assert_eq!(run(&[p]), Other, "{num} {}", p.name);
        }
    }
}

// ---- files that once read as harmless ----

/// `base.pdf` with `objects`, signed.
fn signed(objects: &[(u32, &str)]) -> Vec<u8> {
    quire_sign(&based(objects))
}

const WIDGET: &str = "/Type /Annot /Subtype /Widget /FT /Tx /F 4 /P 3 0 R";

fn form(entries: &str) -> String {
    format!("<< /Fields [6 0 R 7 0 R] /DR << /Font << /Helv 8 0 R >> >> {entries} >>")
}

/// The annotation list of a second page is also its box.
#[test]
fn an_annotation_list_that_is_also_a_page_box() {
    let tree = "<< /Type /Pages /Kids [3 0 R 10 0 R] /Count 2 >>";
    for key in ["/CropBox", "/MediaBox"] {
        let page =
            format!("<< /Type /Page /Parent 2 0 R {key} 20 0 R /Annots 20 0 R /Contents 4 0 R >>");
        let pdf = signed(&[(2, tree), (10, &page), (20, "[0 40 300 200]")]);
        let now = body_of(&pdf, 10).replace("/Annots 20 0 R", "/Annots 21 0 R");
        let changed = update(
            &pdf,
            &[(10, &now), (20, "[0 0 300 200]"), (21, "[0 40 300 200]")],
        );
        assert_eq!(after(&changed), Other, "{key}");
    }
}

/// The catalog and a page as a page's `/XObject` dictionary, so that the
/// entries an update may change name what is drawn.
#[test]
fn a_catalog_or_page_used_as_resources() {
    let text = |t: &str| form_xobject("", t);
    let page = |x: &str| format!("{PAGE} /Resources << /XObject {x} >> >>");
    let catalog = format!("<< {CATALOG} /DSS 40 0 R >>");
    let pdf = signed(&[(1, &catalog), (3, &page("1 0 R")), (40, &text("100"))]);
    let now = body_of(&pdf, 1).replace("40 0 R", "41 0 R");
    let changed = update(&pdf, &[(1, &now), (41, &text("999"))]);
    assert_eq!(after(&changed), Other);

    let tree = "<< /Type /Pages /Kids [3 0 R 10 0 R] /Count 2 >>";
    let other = "<< /Type /Page /Parent 2 0 R /Annots 40 0 R >>";
    let pdf = signed(&[
        (2, tree),
        (3, &page("10 0 R")),
        (10, other),
        (40, &text("100")),
    ]);
    let now = body_of(&pdf, 10).replace("40 0 R", "41 0 R");
    let changed = update(&pdf, &[(10, &now), (41, &text("999"))]);
    assert_eq!(after(&changed), Other);
}

/// A page that is a stream, and so another page's content.
#[test]
fn a_page_that_is_also_page_content() {
    let tree = "<< /Type /Pages /Kids [3 0 R 10 0 R] /Count 2 >>";
    let page = "<< /Type /Page /Parent 2 0 R /Contents 10 0 R >>";
    let other = "<< /Type /Page /Parent 2 0 R /Length 7 >>\nstream\nPay 100\nendstream";
    let pdf = signed(&[(2, tree), (3, page), (10, other)]);
    let changed = update(&pdf, &[(10, &other.replace("100", "999"))]);
    assert_eq!(after(&changed), Other);
}

/// A read-only field's appearance draws through a resource named `P`, or
/// takes its rectangle from an object a fillable field names too.
#[test]
fn what_a_read_only_field_shows_through_a_fillable_one() {
    let total = |extra: &str| {
        format!("<< {WIDGET} /Ff 1 /T (Total) /V (100) {extra} /AP << /N 9 0 R >> >>")
    };
    let name = |ap: &str| format!("<< {WIDGET} /T (Name) /Rect [20 60 200 80] /AP << {ap} >> >>");
    let drawn = form_xobject("/Resources << /XObject << /P 20 0 R >> >>", "x");
    let shared = form_xobject("/Resources << /XObject << /Z 20 0 R >> >>", "Alice");
    let pdf = signed(&[
        (6, &total("/Rect [20 100 200 120]")),
        (7, &name("/N 21 0 R")),
        (9, &drawn),
        (20, &form_xobject("", "100")),
        (21, &shared),
    ]);
    let changed = update(&pdf, &[(20, &form_xobject("", "999"))]);
    assert_eq!(after(&changed), Other);

    let pdf = signed(&[
        (6, &total("/Rect 30 0 R")),
        (7, &name("/N 10 0 R /Z 30 0 R")),
        (30, "[20 100 200 120]"),
    ]);
    let changed = update(&pdf, &[(30, "[20 1000 200 1020]")]);
    assert_eq!(after(&changed), Other);
}

/// The form moves to a copy, and the old dictionary, an annotation's border
/// style too, changes: the annotation did.
#[test]
fn a_form_dictionary_left_behind_is_still_what_else_it_was() {
    let square = "<< /Type /Annot /Subtype /Square /Rect [20 60 280 140] /C [1 1 1] /BS 5 0 R >>";
    let page = "<< /Type /Page /Parent 2 0 R /Annots [31 0 R] >>";
    let pdf = signed(&[(3, page), (5, "<< /Fields [] /W 0 >>"), (31, square)]);
    let catalog = body_of(&pdf, 1).replace("5 0 R", "50 0 R");
    let old = body_of(&pdf, 5);
    let wide = old.replace("/W 0", "/W 80");
    let changed = update(&pdf, &[(1, &catalog), (50, &old), (5, &wide)]);
    assert_eq!(after(&changed), Annotations);
}

/// A kid of a read-only field that `/Fields` lists directly too.
#[test]
fn a_kid_of_a_read_only_field_listed_on_its_own() {
    let kid = format!("<< {WIDGET} /T (Total) /V (100) /Parent 30 0 R >>");
    let parent = "<< /FT /Tx /T (locked) /Ff 1 /Kids [6 0 R] >>";
    let pdf = signed(&[
        (5, "<< /Fields [6 0 R 7 0 R 30 0 R] >>"),
        (6, &kid),
        (30, parent),
    ]);
    let now = body_of(&pdf, 6).replace("(100)", "(999)");
    assert_eq!(after(&update(&pdf, &[(6, &now)])), Other);
}

/// What changes how a viewer draws a field nobody may fill in.
#[test]
fn a_viewer_may_not_redraw_a_read_only_field() {
    let total = |extra: &str| {
        format!("<< {WIDGET} /Ff 1 /T (Total) /V (100) /Rect [20 100 200 120] {extra} >>")
    };
    let font = "<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>";
    let added = |pdf: &[u8], entry: &str| {
        let now = body_of(pdf, 5);
        let now = format!("<< {entry} {}", &now[2..]);
        after(&update(pdf, &[(5, &now), (60, font)]))
    };
    let more_fonts = |pdf: &[u8]| {
        let now = body_of(pdf, 5).replace("/Helv 8 0 R", "/Helv 8 0 R /Money 60 0 R");
        after(&update(pdf, &[(5, &now), (60, font)]))
    };
    let drawn = form("/NeedAppearances true");
    let pdf = signed(&[(5, &drawn), (6, &total("/DA (/Money 12 Tf 0 g)"))]);
    assert_eq!(more_fonts(&pdf), Other);
    assert_eq!(added(&pdf, "/DA (/Helv 12 Tf 1 g)"), Other);

    // Shown from its signed appearance until the viewer is told otherwise.
    let pdf = signed(&[(6, &total("/AP << /N 9 0 R >>"))]);
    assert_eq!(more_fonts(&pdf), Signatures);
    assert_eq!(added(&pdf, "/NeedAppearances true"), Other);

    // A fillable field drawn from its value counts as filled.
    let name = format!("<< {WIDGET} /T (Name) /V (a) /Rect [20 100 200 120] >>");
    let pdf = signed(&[(6, &name)]);
    assert_eq!(more_fonts(&pdf), FormFilling);
    assert_eq!(added(&pdf, "/NeedAppearances true"), FormFilling);
}

/// The page tree's root is the form too, until the update moves the form
/// away and replaces the pages.
#[test]
fn a_page_tree_root_that_is_also_the_form() {
    let catalog = "<< /Type /Catalog /Pages 2 0 R /AcroForm 2 0 R >>";
    let node = "<< /Type /Pages /Kids [3 0 R] /Count 1 /Fields [] >>";
    let pdf = signed(&[(1, catalog), (2, node)]);
    let catalog = body_of(&pdf, 1).replace("/AcroForm 2 0 R", "/AcroForm 50 0 R");
    let node = body_of(&pdf, 2);
    let moved = node.replace("3 0 R", "60 0 R");
    let page = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] >>";
    let changed = update(&pdf, &[(1, &catalog), (50, &node), (2, &moved), (60, page)]);
    assert_eq!(after(&changed), Other);
}

/// Entries at different places that all read one large value.
#[test]
fn entries_that_read_the_same_bytes_are_unknown() {
    let pdf = signed(&[]);
    let mut out = pdf.clone();
    let mut table = String::from("xref\n");
    for num in 100..160 {
        table.push_str(&format!("{num} 1\n{:010} 00000 n \n", out.len()));
        out.extend_from_slice(format!("{num} 0 obj %").as_bytes());
    }
    out.extend_from_slice(format!("\n[{}]\nendobj\n", "0 ".repeat(20_000)).as_bytes());
    let at = out.len();
    out.extend_from_slice(table.as_bytes());
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size 500 /Root 1 0 R /Prev {} >>\nstartxref\n{at}\n%%EOF\n",
            startxref(&pdf)
        )
        .as_bytes(),
    );
    assert_eq!(after(&out), ChangeKind::Unknown);
}

/// Reset and hide actions name fields, which may still be filled in.
#[test]
fn a_reset_button_does_not_stop_filling_in() {
    for (action, kind) in [
        ("/S /ResetForm /Fields [6 0 R]", FormFilling),
        ("/S /SubmitForm /F (u) /Fields [6 0 R]", FormFilling),
        ("/S /Hide /T 6 0 R", FormFilling),
        ("/S /GoTo /D [6 0 R /Fit]", Other),
    ] {
        let button = format!(
            "<< /FT /Btn /Ff 65536 /T (Reset) /Subtype /Widget /Rect [0 0 9 9] /A << {action} >> >>"
        );
        let pdf = signed(&[
            (5, "<< /Fields [6 0 R 7 0 R 30 0 R] /DA (/Helv 0 Tf 0 g) >>"),
            (30, &button),
        ]);
        assert_eq!(after(&filled(&pdf)), kind, "{action}");
    }
}

/// A link to a page leads there, not to what is on it: annotating or signing
/// that page doesn't change the link.
#[test]
fn a_link_to_a_page_does_not_change_with_it() {
    let link = "<< /Type /Annot /Subtype /Link /Rect [0 0 9 9] /Dest [3 0 R /Fit] >>";
    let page = "<< /Type /Page /Parent 2 0 R /Annots [6 0 R 7 0 R 30 0 R] >>";
    let pdf = signed(&[(3, page), (30, link)]);
    let twice = quire_sign(&pdf);
    assert_eq!(later_of(&twice, "Signature1").0, Signatures);
}

// ---- what a reader that rebuilds the file would see ----

/// An update of `pdf` by one object, `150 0 obj null` unless given, as its
/// parts: what goes before the object, between it and its table, the table, the trailer's entries, the
/// `startxref` value's prefix and what follows `%%EOF`.
#[derive(Default)]
struct Parts<'a> {
    before: &'a str,
    object: Option<&'a str>,
    between: &'a str,
    table: Option<&'a str>,
    trailer: Option<&'a str>,
    prefix: &'a str,
    comment: &'a str,
    after: &'a str,
}

fn parts(pdf: &[u8], p: &Parts<'_>) -> Vec<u8> {
    let mut out = pdf.to_vec();
    out.extend_from_slice(p.before.as_bytes());
    let object = out.len();
    let null = "150 0 obj\nnull\nendobj\n";
    out.extend_from_slice(p.object.unwrap_or(null).as_bytes());
    out.extend_from_slice(p.between.as_bytes());
    let at = out.len();
    let entry = format!("xref\n150 1\n{object:010} 00000 n \n");
    let table = p
        .table
        .map_or(entry, |t| t.replace("OFFSET", &format!("{object:010}")));
    let entries = p.trailer.unwrap_or("/Size 500");
    out.extend_from_slice(
        format!(
            "{table}trailer\n<< {entries} /Root 1 0 R /Prev {} >>\n{}startxref\n{}{at}\n%%EOF\n{}",
            startxref(pdf),
            p.comment,
            p.prefix,
            p.after
        )
        .as_bytes(),
    );
    out
}

/// A reader ignores objects past the newest `/Size`, signed ones too.
#[test]
fn a_size_below_a_signed_object_is_unknown() {
    let signed = quire_sign(&append(&fixture("base"), &[(300, b"null".to_vec())]));
    for (size, kind) in [
        ("/Size 151", ChangeKind::Unknown),
        ("/Size 500", ChangeKind::None),
    ] {
        let parts = parts(
            &signed,
            &Parts {
                trailer: Some(size),
                ..Parts::default()
            },
        );
        assert_eq!(one(&parts).later_changes.kind, kind, "{size}");
    }
}

/// Whatever would show a reader that scans the file, or that gives up on its
/// cross-reference table, other objects is not judged.
#[test]
fn what_a_rebuilding_reader_would_see_otherwise_is_unknown() {
    let pdf = fixture("certified-p2");
    let hidden = format!("4 0 obj\n{}\nendobj\n", stream(REPLACED).escape_ascii());
    let in_comment = "% 4 0 obj << >>\n";
    let split_by_comments = "4 % a\n0 %\n obj null\n";
    let in_stream = "151 0 obj\n<< /Length 9 >>\nstream\n4 0 obj 1\nendstream\nendobj\n";
    let long = " ".repeat(1001);
    let near = " ".repeat(900);
    let d = Parts::default;
    let plain = [
        ("as it is", d()),
        (
            "a comment",
            Parts {
                between: "% 4 0 R stays\n",
                ..d()
            },
        ),
        (
            "a comment before startxref",
            Parts {
                comment: "%iText-5.5.8\n",
                ..d()
            },
        ),
        (
            "some padding",
            Parts {
                after: &near,
                ..d()
            },
        ),
        (
            "two subsections",
            Parts {
                table: Some("xref\r\n0 1\r\n0000000000 65535 f\r\n150 1\r\nOFFSET 00000 n\r\n"),
                ..d()
            },
        ),
    ];
    let odd = [
        (
            "an object between objects",
            Parts {
                before: &hidden,
                ..d()
            },
        ),
        (
            "a header in a comment",
            Parts {
                between: in_comment,
                ..d()
            },
        ),
        (
            "a header split by comments",
            Parts {
                between: split_by_comments,
                ..d()
            },
        ),
        (
            "a header in stream data",
            Parts {
                before: in_stream,
                ..d()
            },
        ),
        ("a sign in startxref", Parts { prefix: "+", ..d() }),
        (
            "no /Size",
            Parts {
                trailer: Some(""),
                ..d()
            },
        ),
        (
            "a /Size too small",
            Parts {
                trailer: Some("/Size 150"),
                ..d()
            },
        ),
        (
            "short entries",
            Parts {
                table: Some("xref\n150 1\nOFFSET 00000 n\n"),
                ..d()
            },
        ),
        (
            "tabs",
            Parts {
                table: Some("xref\n150 1\nOFFSET\t00000\tn\r\n"),
                ..d()
            },
        ),
        (
            "a comment in the table",
            Parts {
                table: Some("xref\n%\n150 1\nOFFSET 00000 n \n"),
                ..d()
            },
        ),
        (
            "padding",
            Parts {
                after: &long,
                ..d()
            },
        ),
        ("text after the end", Parts { after: "x", ..d() }),
        (
            "a second trailer",
            Parts {
                between: "trailer\n<< /Root 2 0 R >>\n",
                ..d()
            },
        ),
        (
            "a second file header",
            Parts {
                between: "%PDF-1.7\n",
                ..d()
            },
        ),
    ];
    let good = parts(&pdf, &d());
    let prev = startxref(&pdf);
    let at = startxref(&good);
    // Each row on its own, so that one failing hides no other.
    let mut rows: Vec<(String, Vec<u8>, ChangeKind)> = Vec::new();
    let mut row = |what: &str, out: Vec<u8>, kind| rows.push((what.to_owned(), out, kind));
    for (what, p) in plain {
        row(what, parts(&pdf, &p), ChangeKind::None);
    }
    for (what, p) in odd {
        row(what, parts(&pdf, &p), ChangeKind::Unknown);
    }
    // The last `from` in the update, written as `to`.
    let swap = |from: &str, to: &str| {
        let i = good
            .windows(from.len())
            .rposition(|w| w == from.as_bytes())
            .unwrap();
        [&good[..i], to.as_bytes(), &good[i + from.len()..]].concat()
    };
    for (from, to) in [
        // Syntax a strict reader gives up on, and then scans.
        ("xref\n150", "\0xref\n150"),
        ("xref\n150", "xxref\n150"),
        ("xref\n150", "xref\x00150"),
        ("150 1\n", "150\x0c1\n"),
        ("150 1\n", "0150 1\n"),
        ("150 1\n", "150 +1\n"),
        ("150 1\n", "1 1\n0000000000 65535 f \n150 1\n"),
        ("trailer\n", "trailer\x00"),
        ("/Size 500", "/Size\x00500"),
        ("/Size 500", "/Size\x0c500"),
        ("/Size 500", "/Size 0500"),
        ("/Size 500", "/Size +500"),
        ("/Size 500", "/Size 00000000500"),
        ("/Size 500", "/Size 9000000"),
        ("/Size 500", "/Size 500 /Size 500"),
        ("/Root 1 0 R", "/Root 1 0 R /Root 1 0 R"),
        ("/Root 1 0 R", ""),
        ("xref\n150 1\n", "xref 150 1\n"),
        ("xref\n150 1\n", "xref\n150\t1\n"),
        ("xref\n150 1\n", "xref\n150  1\n"),
        ("xref\n150 1\n", "xref\n150 1 "),
        ("startxref\n", "startxref\x00"),
        ("startxref\n", "startxref\x0c"),
        ("startxref\n", "startxref "),
        ("startxref\n", "startxref\n0"),
        ("\n%%EOF", "\x00%%EOF"),
        ("\n%%EOF", " %%EOF"),
    ] {
        row(to, swap(from, to), ChangeKind::Unknown);
    }
    // Too far from the end for some to find.
    let far = format!("{}%%EOF", "\n".repeat(1000));
    row("far", swap("\n%%EOF", &far), ChangeKind::Unknown);
    for (from, to) in [
        (format!("/Prev {prev}"), format!("/Prev {}", prev - 1)),
        (format!("/Prev {prev}"), format!("/Prev {}", prev + 1)),
        (format!("/Prev {prev}"), String::new()),
        (format!("\n{at}\n"), format!("\n{}\n", at - 1)),
        (format!("\n{at}\n"), format!("\n{}\n", at + 1)),
    ] {
        row(&to, swap(&from, &to), ChangeKind::Unknown);
    }
    // Objects written so that a reader may not find them, or may find more.
    for object in [
        "150  0 obj\nnull\nendobj\n",
        "0150 0 obj\nnull\nendobj\n",
        "150 0 obj\nnull\n",
        "150 0 obj\n<< /Length 1 >>\nstream\nx\nendobj\n",
        "150 0 obj\n<< /Length 9 >>\nstream\nx\nendstream\nendobj\n",
        "150 0 obj\n<< /Length 1 >>\nstream\nxyz\nendstream\nendobj\n",
        "150 0 obj\n<< /Length 11 >>\nstream\nendstream (\nendstream\nendobj\n",
        "150 0 obj\n<< /Length 8 >>\nstream\n4\x0b0 obj\n\nendstream\nendobj\n",
        "150 0 obj\n<< /Length 9 >>\nstream\n\n4 0 obj1\nendstream\nendobj\n",
        "150 0 obj\n% 4 0 obj\nnull\nendobj\n",
    ] {
        let p = Parts {
            object: Some(object),
            ..d()
        };
        row(object, parts(&pdf, &p), ChangeKind::Unknown);
    }
    for (what, p) in [
        (
            "an object in the middle of a line",
            Parts { before: " ", ..d() },
        ),
        (
            "a string left open between objects",
            Parts {
                before: "(\n",
                between: ")\n",
                ..d()
            },
        ),
    ] {
        row(what, parts(&pdf, &p), ChangeKind::Unknown);
    }
    // The listed copy sits in a comment, so scanners take the one before.
    let forged = format!("4 0 obj\n{}\nendobj\n% ", stream(REPLACED).escape_ascii());
    let commented = Parts {
        before: &forged,
        object: Some("4 0 obj\nnull\nendobj\n"),
        table: Some("xref\n4 1\nOFFSET 00000 n \n"),
        ..d()
    };
    row(
        "the listed one in a comment",
        parts(&pdf, &commented),
        ChangeKind::Unknown,
    );
    // A cross-reference stream no section uses is a trailer to some readers.
    for (root, kind) in [(1, ChangeKind::None), (2, ChangeKind::Unknown)] {
        let spare = format!(
            "150 0 obj\n<< /Type /XRef /Root {root} 0 R /W [1 1 1] /Index [0 0] /Length 0 >>\nstream\n\nendstream\nendobj\n"
        );
        let p = Parts {
            object: Some(&spare),
            ..d()
        };
        row(&spare, parts(&pdf, &p), kind);
    }
    // A scanner may take the catalog from any trailer, replaced ones too.
    let other_root = swap("/Root 1 0 R", "/Root 2 0 R");
    row(
        "an earlier trailer with another catalog",
        parts(&other_root, &d()),
        ChangeKind::Unknown,
    );
    // Rewriting an object in the normal way changes nothing about this.
    row(
        "the same object twice",
        parts(&good, &d()),
        ChangeKind::None,
    );
    let other_generation = Parts {
        object: Some("150 1 obj\nnull\nendobj\n"),
        table: Some("xref\n150 1\nOFFSET 00001 n \n"),
        ..d()
    };
    row(
        "an earlier generation",
        parts(&parts(&pdf, &other_generation), &d()),
        ChangeKind::Unknown,
    );
    // A field filled twice, directly and through object streams.
    let alice = body_of(&pdf, 6);
    let bob = alice.replace("(Alice)", "(Bob)");
    let carol = alice.replace("(Alice)", "(Carol)");
    let twice = update(&update(&pdf, &[(6, &bob)]), &[(6, &carol)]);
    row("filled twice", twice, ChangeKind::FormFilling);
    let once = append_compressed(&pdf, 6, &bob);
    let twice = append_compressed(&once, 6, &carol);
    row("filled twice in streams", twice, ChangeKind::FormFilling);
    // Some readers keep the direct copy and never look into the stream.
    let direct = update(&pdf, &[(6, &bob)]);
    let then_packed = append_compressed(&direct, 6, &carol);
    row("direct, then in a stream", then_packed, ChangeKind::Unknown);
    let commented = append_stream(&pdf, "6 %\n0 ", &bob);
    row(
        "a comment in a stream's header",
        commented,
        ChangeKind::Unknown,
    );
    // PDF.js reads each member up to where the next one starts.
    for (header, body) in [
        ("6 8 151 0 ", format!("<< >>   {bob}")),
        ("6 0 151 4 ", format!("{bob}<< >>")),
    ] {
        let out = append_stream(&pdf, header, &body);
        row(header, out, ChangeKind::Unknown);
    }
    // A cross-reference stream whose entry types take two bytes, which not
    // every reader takes alike.
    for (width, kind) in [(1, ChangeKind::None), (2, ChangeKind::Unknown)] {
        let mut out = pdf.clone();
        let object = out.len();
        out.extend_from_slice(b"150 0 obj\nnull\nendobj\n");
        let xref = out.len();
        let mut entries = Vec::new();
        for offset in [object, xref] {
            entries.extend_from_slice(&1u16.to_be_bytes()[2 - width..]);
            entries.extend_from_slice(&u32::try_from(offset).unwrap().to_be_bytes());
            entries.push(0);
        }
        out.extend_from_slice(
            format!(
                "198 0 obj\n<< /Type /XRef /W [{width} 4 1] /Index [150 1 198 1] /Size 500 /Root 1 0 R /Prev {prev} /Length {} >>\nstream\n",
                entries.len()
            )
            .as_bytes(),
        );
        out.extend_from_slice(&entries);
        out.extend_from_slice(
            format!("\nendstream\nendobj\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
        );
        row(&format!("types of {width} bytes"), out, kind);
    }

    let wrong: Vec<String> = rows
        .iter()
        .filter_map(|(what, out, kind)| {
            let got = later(out).0;
            (got != *kind).then(|| format!("{what:?}: {got:?}, not {kind:?}"))
        })
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
    // White space alone is held to the same length.
    let spaced = |n| [pdf.clone(), vec![b' '; n]].concat();
    assert_eq!(after(&spaced(900)), ChangeKind::None);
    assert_eq!(after(&spaced(1001)), ChangeKind::Unknown);
}

/// With junk before `%PDF-`, Quire reads an offset from byte 0 if an object
/// is there, and other readers always from the header.
#[test]
fn junk_before_the_header_hides_no_second_copy() {
    let junk = format!("{}\n", "J".repeat(199));
    let mut pdf = format!("{junk}%PDF-1.7\n").into_bytes();
    let mut table = String::from("xref\n0 5\n0000000000 65535 f \n");
    for (i, body) in [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R >>",
        "<< /Length 0 >>\nstream\n\nendstream",
    ]
    .iter()
    .enumerate()
    {
        table.push_str(&format!("{:010} 00000 n \n", pdf.len()));
        pdf.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", i + 1).as_bytes());
    }
    let at = pdf.len();
    pdf.extend_from_slice(
        format!("{table}trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{at}\n%%EOF\n").as_bytes(),
    );
    let pdf = quire_sign(&pdf);
    assert_eq!(after(&parts(&pdf, &Parts::default())), ChangeKind::None);

    // As many bytes apart as the junk is long.
    let first = "4 0 obj\nnull\nendobj\n";
    let gap = "x".repeat(junk.len() - first.len() - 2);
    let two = format!("{first}%{gap}\n4 0 obj\n(other)\nendobj\n");
    let p = Parts {
        object: Some(&two),
        table: Some("xref\n4 1\nOFFSET 00000 n \n"),
        ..Parts::default()
    };
    assert_eq!(after(&parts(&pdf, &p)), ChangeKind::Unknown);
}

/// The same for objects the signed revision refers to: what was put there
/// before signing shows once anything follows.
#[test]
fn a_header_hidden_before_signing_is_noticed_once_anything_follows() {
    let spaced = |pdf: &[u8]| after(&[pdf, b" \n"].concat());
    let second = stream("4 0 obj null");
    let second = std::str::from_utf8(&second).unwrap();
    for (body, kind) in [
        ("(4)", ChangeKind::None),
        ("(4 0 obj)", ChangeKind::Unknown),
        ("(4 +0 obj)", ChangeKind::Unknown),
        ("(4.0 0 obj)", ChangeKind::Unknown),
        ("(4 0.0 obj)", ChangeKind::Unknown),
        ("(4 0e0 obj)", ChangeKind::Unknown),
        ("(4 -\n0 obj)", ChangeKind::Unknown),
        ("(4.0 -1 5 obj)", ChangeKind::Unknown),
        ("(-1 0 rg 1.5 0 0)", ChangeKind::None),
        ("% 4 0 obj\nnull", ChangeKind::Unknown),
        (second, ChangeKind::Unknown),
    ] {
        let pdf = signed(&[(150, body)]);
        assert_eq!(after(&pdf), ChangeKind::None);
        assert_eq!(spaced(&pdf), kind, "{body}");
    }
    // A number nothing refers to was deleted, for all a reader can tell.
    assert_eq!(spaced(&signed(&[(150, "(151 0 obj 1)")])), ChangeKind::None);

    // Failing to load a listed object is what sets some readers scanning.
    let gone = based(&[(150, "[151 0 R]"), (151, "null")]);
    let entry = format!("{:010} 00000 n", find(&gone, b"151 0 obj").unwrap());
    let gone = replace(&gone, entry.as_bytes(), b"0000000003 00000 n");
    let gone = replace(&gone, b"151 0 obj", b"%51 0 obj");
    let gone = quire_sign(&gone);
    assert_eq!(after(&gone), ChangeKind::None);
    assert_eq!(spaced(&gone), ChangeKind::Unknown);

    // So does a generation no object has.
    let gone = based(&[(150, "[8 0 R]")]);
    let entry = format!("{:010} 00000 n", find(&gone, b"150 0 obj").unwrap());
    let gone = replace(
        &gone,
        entry.as_bytes(),
        &[&entry.as_bytes()[..11], b"99999 n"].concat(),
    );
    let gone = quire_sign(&gone);
    assert_eq!(after(&gone), ChangeKind::None);
    assert_eq!(spaced(&gone), ChangeKind::Unknown);

    // A listed object in stream data, where some don't look.
    let inner = stream("\n151 0 obj\nnull\nendobj");
    let inside = based(&[
        (150, "[151 0 R]"),
        (151, "null"),
        (152, std::str::from_utf8(&inner).unwrap()),
    ]);
    let entry = |at: Option<usize>| format!("{:010} 00000 n", at.unwrap());
    let whole = entry(find(&inside, b"\n151 0 obj").map(|at| at + 1));
    let last = inside.windows(9).rposition(|w| w == b"151 0 obj");
    let inside = quire_sign(&replace(&inside, whole.as_bytes(), entry(last).as_bytes()));
    assert_eq!(after(&inside), ChangeKind::None);
    assert_eq!(spaced(&inside), ChangeKind::Unknown);

    // Signed at the length it says, the section after it not the last one.
    let length = signed(&[(150, "<< /Linearized 1 /L 10000 >>")]).len();
    let body = format!("<< /Linearized 1 /L {length:<5} >>");
    let whole = signed(&[(150, &body)]);
    assert_eq!(whole.len(), length);
    assert_eq!(after(&whole), ChangeKind::None);
    assert_eq!(spaced(&whole), ChangeKind::Unknown);

    // Those of an attached PDF count: a scan doesn't tell them apart.
    let inner = "%PDF-1.7\n4 0 obj\nnull\nendobj\n%%EOF";
    // Object streams, trailers and catalogs show a scan more than a header.
    let member = "4 0 null";
    let of = |kind: &str, data: &str| {
        format!(
            "<< {kind} /Length {} >>\nstream\n{data}\nendstream",
            data.len()
        )
    };
    let hidden = |object: &str| object.replace("<<", "null\nendobj\n152 0 obj\n<<");
    for (body, kind) in [
        (of("/Type /EmbeddedFile", inner), ChangeKind::Unknown),
        (of("/Type /EmbeddedFile", "%PDF-1.7\n"), ChangeKind::None),
        (
            of("/Type /ObjStm /N 1 /First 4", member),
            ChangeKind::Unknown,
        ),
        (
            hidden(&of("/Type /Obj#53tm /N 1 /First 4", member)),
            ChangeKind::Unknown,
        ),
        (
            of("/Type /ObjStm /N 1 /First 6", "151 0 null"),
            ChangeKind::None,
        ),
        ("(trailer << /Root 9 0 R >>)".into(), ChangeKind::Unknown),
        ("(trailer << /Root 1 0 R >>)".into(), ChangeKind::None),
        (hidden("<< /Type /Catalog >>"), ChangeKind::Unknown),
        (hidden("<< /Type /XRef /Root 9 0 R >>"), ChangeKind::Unknown),
        // However it says it is one, and whatever Quire can't read of it.
        (of("/Type 9 0 R /N 1 /First 4", member), ChangeKind::Unknown),
        (of("/N 1 /First 4", member), ChangeKind::Unknown),
        (
            of("/Type /ObjStm /N 2 /First 11", "151 0 4.0 0 null"),
            ChangeKind::Unknown,
        ),
        ("(152 65536 obj null)".into(), ChangeKind::Unknown),
        // Unpacked by Quire otherwise than by some.
        (
            of("/Type /ObjStm /N 1 /First 4 /F /AHx", member),
            ChangeKind::Unknown,
        ),
        (
            of(
                "/Type /ObjStm /N 1 /First 6 /DecodeParms 9 0 R",
                "151 0 null",
            ),
            ChangeKind::Unknown,
        ),
        (
            of(
                "/Type /ObjStm /N 1 /First 6 /DecodeParms << /Predictor 12.0 >>",
                "151 0 null",
            ),
            ChangeKind::Unknown,
        ),
        // Nested too deep for Quire.
        (
            format!("(trailer << /A {}", "[".repeat(600)),
            ChangeKind::Unknown,
        ),
        // A row for an object Quire takes for a free one.
        (
            of(
                "/Type /XRef /Root 1 0 R /W [1 1 4] /Size 1",
                "\x01\x09\0\0\0\0",
            ),
            ChangeKind::None,
        ),
        (
            of(
                "/Type /XRef /Root 1 0 R /W [1 1 4] /Size 1",
                "\x01\x09\0\x01\0\0",
            ),
            ChangeKind::Unknown,
        ),
        // Not the length of the file, whatever is appended.
        ("<< /Linearized 1 /L 99 >>".into(), ChangeKind::None),
        ("<< /Linearized 1 /L 99999 >>".into(), ChangeKind::Unknown),
        ("<< /Linearized 1 /L 99.0 >>".into(), ChangeKind::Unknown),
        ("<< /Linearized 1 >>".into(), ChangeKind::Unknown),
        // Names end at a NUL for some.
        ("<< /Linearized#00 1 /L 99 >>".into(), ChangeKind::Unknown),
        ("[<< /A /B#00 >>]".into(), ChangeKind::Unknown),
        // Open brackets, which hide what follows from some.
        ("null\nendobj\n(\n".into(), ChangeKind::Unknown),
        ("null\nendobj\n<< /A (\n".into(), ChangeKind::Unknown),
        ("(trailer << /Encrypt 9 0 R >>)".into(), ChangeKind::Unknown),
    ] {
        let pdf = signed(&[(150, &body)]);
        assert_eq!(after(&pdf), ChangeKind::None);
        assert_eq!(spaced(&pdf), kind, "{body}");
    }
}

/// Streams without a `/Length` share one `endstream`, listed or not.
#[test]
fn ends_that_are_missing_are_searched_for_a_bounded_number_of_times() {
    let start = std::time::Instant::now();
    let many = "151 0 obj<<>>stream\n".repeat(50_000);
    let hidden = signed(&[(150, std::str::from_utf8(&stream(&many)).unwrap())]);
    let listed: Vec<_> = (150..15_000).map(|n| (n, "<<>>stream\n")).collect();
    // Strings with no end, each looked for to the end of the file.
    let open = "151 0 obj[1(\nendobj\n".repeat(10_000) + &"a".repeat(700_000);
    let open = signed(&[(150, std::str::from_utf8(&stream(&open)).unwrap())]);
    // Comments, read again from every object in them.
    let line = signed(&[(150, &format!("({})", "151 0 obj[]%".repeat(80_000)))]);
    for pdf in [hidden, open, line, signed(&listed)] {
        assert_eq!(after(&[&pdf[..], b"\n"].concat()), ChangeKind::Unknown);
    }
    assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
}

/// An object stream an update appends shows a rebuilding reader all it holds.
#[test]
fn an_appended_object_stream_holds_nothing_unlisted() {
    let pdf = fixture("certified-p2");
    let filled = body_of(&pdf, 6).replace("(Alice)", "(Bob)");
    let listed = append_compressed(&pdf, 6, &filled);
    assert_eq!(after(&listed), ChangeKind::FormFilling);
    // An entry of a type that doesn't exist makes some readers scan.
    let strange = replace(&listed, &[2, 0, 0, 0, 197, 0, 0], &[3, 0, 0, 0, 197, 0, 0]);
    assert_eq!(after(&strange), ChangeKind::Unknown);
    // The same, with a page dictionary the table doesn't list.
    let at = find(&listed, b"/N 1 /First 4 /Length ").unwrap();
    let data = format!("6 0 3 {} {filled}<< >>", filled.len());
    let stream = format!(
        "/N 2 /First {} /Length {} >>\nstream\n{data}\nendstream\nendobj\n",
        data.len() - filled.len() - 5,
        data.len()
    );
    let start = find(&listed, b"198 0 obj").unwrap();
    let mut hidden = [&listed[..at], stream.as_bytes()].concat();
    let moved = hidden.len();
    hidden.extend_from_slice(&listed[start..]);
    // Put the cross-reference stream's own entry and `startxref` right.
    let row = [&[1], &u32::try_from(start).unwrap().to_be_bytes()[..]].concat();
    let row_at = find(&hidden, &row).unwrap();
    hidden[row_at + 1..row_at + 5].copy_from_slice(&u32::try_from(moved).unwrap().to_be_bytes());
    let hidden = replace(
        &hidden,
        format!("startxref\n{start}\n").as_bytes(),
        format!("startxref\n{moved}\n").as_bytes(),
    );
    assert_eq!(after(&hidden), ChangeKind::Unknown);
}

/// What readers disagree about is nobody's to fill in.
#[test]
fn what_readers_differ_on_is_not_filled_in() {
    let filled = |objects: &[(u32, &str)], num: u32, from: &str| {
        let pdf = signed(objects);
        let to = body_of(&pdf, num).replace(from, &from.replace("Alice", "Bob"));
        after(&update(&pdf, &[(num, &to)]))
    };
    let kid = |entries: &str| {
        format!("<< /Parent 30 0 R /V (Alice) {WIDGET} {entries} >>").replace("/FT /Tx ", "")
    };
    let parent = |entries: &str| format!("<< /T (Name) /Kids [6 0 R] {entries} >>");
    let top = "<< /Fields [30 0 R 7 0 R] /DA (/Helv 0 Tf 0 g) >>";
    for (above, entries, kind) in [
        ("/FT /Tx", "", ChangeKind::FormFilling),
        ("/FT /Tx", "/Ff 0", ChangeKind::FormFilling),
        ("/FT /Tx /Ff 1", "/Ff 0", ChangeKind::Other),
        ("/FT /Tx", "/FT /Btn", ChangeKind::Other),
        ("/FT /Tx", "/Ff 1.0", ChangeKind::Other),
        ("/FT /Tx /Ff 1.0", "", ChangeKind::Other),
        // A parent the form doesn't reach, with a read-only one above.
        ("/FT /Tx /Parent 31 0 R", "", ChangeKind::Other),
    ] {
        let objects = [
            (5, top),
            (6, &kid(entries)[..]),
            (30, &parent(above)),
            (31, "<< /T (locked) /Ff 1 >>"),
        ];
        assert_eq!(filled(&objects, 6, "(Alice)"), kind, "{above}; {entries}");
    }
}

/// A writer may put 20 for 20.0 where only a real number is meant.
#[test]
fn a_whole_real_may_be_written_as_an_integer() {
    // On the page tree node, which signing leaves as it is.
    let tree = |entries: &str| format!("<< /Type /Pages /Kids [3 0 R] /Count 1 {entries} >>");
    for (before, now, kind) in [
        (
            "/CropBox [0 0 300 200]",
            "/CropBox [0.0 0.0 300.0 200.0]",
            ChangeKind::None,
        ),
        ("/UserUnit 2", "/UserUnit 2.0", ChangeKind::None),
        ("/X << /CA 1 >>", "/X << /CA 1.0 >>", ChangeKind::None),
        (
            "/CropBox [0 0 300 200]",
            "/CropBox [0.5 0 300 200]",
            ChangeKind::Other,
        ),
        ("/UserUnit 2", "/UserUnit 2.5", ChangeKind::Other),
        ("/Rotate 90", "/Rotate 90.0", ChangeKind::Other),
    ] {
        let pdf = signed(&[(2, &tree(before))]);
        let changed = update(&pdf, &[(2, &tree(now))]);
        assert_eq!(after(&changed), kind, "{before} to {now}");
    }
    // Quire's own note on a page it writes back without the `.0`, which
    // signing left alone.
    let second = "<< /Type /Page /Parent 2 0 R /MediaBox [0.0 0.0 612.0 792.0] >>";
    let pdf = signed(&[
        (2, "<< /Type /Pages /Kids [3 0 R 10 0 R] /Count 2 >>"),
        (10, second),
    ]);
    let mut doc = open(&pdf);
    let note = Annotation::new(AnnotKind::Square([10.0, 10.0, 90.0, 40.0]));
    doc.add_annotation(1, &note).unwrap();
    let noted = save(&mut doc);
    assert!(body_of(&noted, 10).contains("612 792"));
    assert_eq!(after(&noted), ChangeKind::Annotations);
}

/// ISO/TS 32004 puts a MAC over each revision in its trailer.
#[test]
fn a_new_auth_code_is_no_change() {
    let pdf = signed(&[]);
    let out = parts(
        &pdf,
        &Parts {
            trailer: Some("/Size 500 /AuthCode << /MACLocation /AttachedToSig >>"),
            ..Parts::default()
        },
    );
    assert_eq!(after(&out), ChangeKind::None);
}

// ---- work that shared references multiply ----

/// A value many refer to is compared once.
#[test]
fn values_behind_many_references_are_compared_once() {
    let value = format!("[[{}]]", "1 ".repeat(30_000));
    // As /DR categories, and as the /Kids of many fields.
    let categories: String = (0..100).map(|i| format!("/C{i} 40 0 R ")).collect();
    let resources = form(&format!("/DR << /Font << /Helv 8 0 R >> {categories}>>"))
        .replace("/DR << /Font << /Helv 8 0 R >> >> ", "");
    let kids = (0..100).map(|i| 100 + i).collect::<Vec<u32>>();
    let fields: String = kids.iter().map(|n| format!("{n} 0 R ")).collect();
    let many = format!("<< /Fields [6 0 R 7 0 R {fields}] >>");
    let limited = |max_objects| VerifyOptions {
        limits: quire_pdf::Limits {
            max_objects,
            ..quire_pdf::Limits::default()
        },
        ..options()
    };
    let shared = kids
        .iter()
        .map(|&n| (n, "<< /T (k) /Kids 40 0 R >>"))
        .collect::<Vec<_>>();
    for (i, (acro, fields)) in [(&resources, &[][..]), (&many, &shared[..])]
        .into_iter()
        .enumerate()
    {
        let mut objects = vec![(5, &acro[..]), (40, &value[..])];
        objects.extend_from_slice(fields);
        let pdf = signed(&objects);
        let changed = update(&pdf, &[(41, "null")]);
        // Once is within the first limit, and every value of it counts
        // against the second.
        for (max, kind) in [(200_000, ChangeKind::None), (40_000, ChangeKind::Unknown)] {
            let all = verify_signatures(&changed, &limited(max)).unwrap();
            assert_eq!(all[0].later_changes.kind, kind, "{i} {max}");
        }
    }
}

/// Looking a field up in every lock costs more the longer and deeper its name.
#[test]
fn locks_are_charged_by_the_names_looked_up() {
    let deep = ".".repeat(900);
    let lock = "/Lock << /Action /Include /Fields [(Other)] >>";
    let field = "<< /Fields [6 0 R 7 0 R 30 0 R 31 0 R] /DA (/Helv 0 Tf 0 g) >>";
    for (name, permitted) in [("Name2", true), (&deep[..], false)] {
        let value = format!("<< /T ({name}) {WIDGET} /V (Alice) /Rect [0 0 9 9] >>");
        // A lock is read where its field is signed, if only in name.
        let locked = format!(
            "<< /FT /Sig /T (Locker) /V << /Type /Sig >> /Subtype /Widget /Rect [0 0 0 0] {lock} >>"
        );
        let pdf = signed(&[(5, field), (30, &value), (31, &locked)]);
        let changed = update(&pdf, &[(30, &value.replace("Alice", "Bob"))]);
        let options = VerifyOptions {
            limits: quire_pdf::Limits {
                max_objects: 10_000,
                ..quire_pdf::Limits::default()
            },
            ..options()
        };
        let all = verify_signatures(&changed, &options).unwrap();
        let later = &of(&all, "Signature1").later_changes;
        assert_eq!(later.kind, ChangeKind::FormFilling);
        assert_eq!(later.permitted, Some(permitted), "{}", name.len());
    }
}
