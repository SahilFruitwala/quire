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

/// An incremental update defining `objects`, with a classic table.
fn append(pdf: &[u8], objects: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut out = pdf.to_vec();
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
            "trailer\n<< /Size 200 /Root 1 0 R /Prev {} >>\nstartxref\n{at}\n%%EOF\n",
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
            "xref\n190 1\n{at:010} 00001 n \ntrailer\n<< /Size 200 /Root 1 0 R /Prev {} >>\nstartxref\n{xref}\n%%EOF\n",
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
    // Bytes that are no revision of their own.
    assert_eq!(with(b"9 0 obj\n<<>>\nendobj\n"), ChangeKind::Other);
    let back = format!("startxref\n{}\n%%EOF\n", startxref(&pdf));
    assert_eq!(with(back.as_bytes()), ChangeKind::Other);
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
