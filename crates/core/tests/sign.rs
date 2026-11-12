//! Signing (D38): structure of the update, placeholders and the CMS blob.
//! Cryptographic validity is checked against pyHanko by
//! `crates/wasm/test/sign.test.mjs` (real WebCrypto keys).
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects
)]

use std::path::PathBuf;

use quire_pdf::{Document, ErrorKind, FieldKind, OpenOptions, SignOptions};
use sha2::{Digest, Sha256};

fn corpus(name: &str) -> Vec<u8> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus")
        .join(name);
    std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn opts(cert: &str) -> SignOptions {
    SignOptions {
        certificate: corpus(&format!("sign/{cert}.pem")),
        chain: vec![corpus("sign/ca.pem")],
        time: Some("D:20261112120000Z".into()),
        reason: Some("Approved".into()),
        ..SignOptions::default()
    }
}

/// A stand-in RSA signature (the bytes are never verified here).
const FAKE_RSA: [u8; 256] = [0x5a; 256];

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn byte_range(pdf: &[u8]) -> [usize; 4] {
    let at = pdf
        .windows(10)
        .rposition(|w| w == b"/ByteRange")
        .expect("ByteRange");
    let rest = &pdf[at..];
    let open = find(rest, b"[").unwrap();
    let close = find(rest, b"]").unwrap();
    let nums: Vec<usize> = std::str::from_utf8(&rest[open + 1..close])
        .unwrap()
        .split_ascii_whitespace()
        .map(|n| n.parse().unwrap())
        .collect();
    [nums[0], nums[1], nums[2], nums[3]]
}

#[test]
fn update_layout_and_digest() {
    let original = corpus("generated/classic.pdf");
    let mut doc = Document::open(original.clone(), OpenOptions::default()).unwrap();
    let prep = doc.prepare_signature(&opts("rsa")).unwrap();
    assert!(doc.overlay().is_empty(), "the document is left unchanged");
    let attrs = prep.signed_attributes().to_vec();
    let signed = prep.finish(&FAKE_RSA, None).unwrap();

    assert!(signed.starts_with(&original), "original bytes are kept");
    let [a, b, c, d] = byte_range(&signed);
    assert_eq!(a, 0);
    assert_eq!(signed[b], b'<');
    assert_eq!(signed[c - 1], b'>');
    assert_eq!(c + d, signed.len());
    // The signed attributes hold the hash of exactly the covered bytes.
    let mut h = Sha256::new();
    h.update(&signed[..b]);
    h.update(&signed[c..]);
    let digest = h.finalize();
    assert!(
        find(&attrs, &digest).is_some(),
        "messageDigest covers the byte range"
    );
    // The CMS blob is written as hex and padded with zeros.
    let hex = std::str::from_utf8(&signed[b + 1..c - 1]).unwrap();
    assert!(hex.starts_with("30"));
    assert!(hex.ends_with("00"));
    let sig_hex: String = FAKE_RSA.iter().map(|x| format!("{x:02X}")).collect();
    assert!(hex.contains(&sig_hex), "signature value embedded");

    let back = Document::open(signed, OpenOptions::default()).unwrap();
    let fields = back.fields().unwrap();
    assert_eq!(fields.len(), 1);
    assert_eq!(fields[0].name, "Signature1");
    assert_eq!(fields[0].kind, FieldKind::Signature);
    let cat = back.catalog().unwrap();
    let acro = back.get_key(cat, b"AcroForm").unwrap().as_dict().unwrap();
    assert_eq!(
        back.get_key(acro, b"SigFlags").unwrap().as_integer(),
        Some(3)
    );
}

#[test]
fn deterministic() {
    let sign = || {
        let mut doc =
            Document::open(corpus("generated/objstm.pdf"), OpenOptions::default()).unwrap();
        let p = doc.prepare_signature(&opts("rsa")).unwrap();
        p.finish(&FAKE_RSA, None).unwrap()
    };
    assert_eq!(sign(), sign());
}

#[test]
fn second_signature_keeps_the_first_range() {
    let mut doc = Document::open(corpus("generated/objstm.pdf"), OpenOptions::default()).unwrap();
    let once = doc
        .prepare_signature(&opts("rsa"))
        .unwrap()
        .finish(&FAKE_RSA, None)
        .unwrap();
    let first = byte_range(&once);
    let mut doc2 = Document::open(once.clone(), OpenOptions::default()).unwrap();
    let mut o = opts("ec");
    o.rect = Some([20.0, 20.0, 220.0, 80.0]);
    let twice = doc2
        .prepare_signature(&o)
        .unwrap()
        .finish(&[0x11; 64], None)
        .unwrap();
    assert!(twice.starts_with(&once));
    assert_eq!(first[2] + first[3], once.len());
    let names: Vec<String> = Document::open(twice, OpenOptions::default())
        .unwrap()
        .fields()
        .unwrap()
        .into_iter()
        .map(|f| f.name)
        .collect();
    assert_eq!(names, ["Signature1", "Signature2"]);
}

#[test]
fn signs_an_existing_empty_field_once() {
    let mut doc =
        Document::open(corpus("sign/empty-sig-field.pdf"), OpenOptions::default()).unwrap();
    let mut o = opts("rsa");
    o.field = Some("Approval".into());
    let signed = doc
        .prepare_signature(&o)
        .unwrap()
        .finish(&FAKE_RSA, None)
        .unwrap();
    let mut back = Document::open(signed, OpenOptions::default()).unwrap();
    assert_eq!(back.fields().unwrap().len(), 1, "no new field");
    let err = back.prepare_signature(&o).unwrap_err();
    assert_eq!(err.kind, ErrorKind::InvalidArgument);
    assert!(err.to_string().contains("already signed"));

    let mut o2 = opts("rsa");
    o2.field = Some("Nope".into());
    assert!(doc.prepare_signature(&o2).is_err());
}

#[test]
fn ecdsa_raw_signatures_become_der() {
    let mut doc = Document::open(corpus("generated/classic.pdf"), OpenOptions::default()).unwrap();
    let mut raw = vec![0x81u8; 32];
    raw.extend_from_slice(&[0x22; 32]);
    let signed = doc
        .prepare_signature(&opts("ec"))
        .unwrap()
        .finish(&raw, None)
        .unwrap();
    let [_, b, c, _] = byte_range(&signed);
    let hex = std::str::from_utf8(&signed[b + 1..c - 1]).unwrap();
    // SEQUENCE { INTEGER 00 81.., INTEGER 22.. }
    let want = format!("3045022100{}0220{}", "81".repeat(32), "22".repeat(32));
    assert!(hex.contains(&want));
}

#[test]
fn errors() {
    // Too little room reserved.
    let mut doc = Document::open(corpus("generated/classic.pdf"), OpenOptions::default()).unwrap();
    let mut o = opts("rsa");
    o.contents_size = Some(64);
    let err = doc
        .prepare_signature(&o)
        .unwrap()
        .finish(&FAKE_RSA, None)
        .unwrap_err();
    assert!(err.to_string().contains("reserved"));
    // Not a certificate.
    let mut o = opts("rsa");
    o.certificate = b"hello".to_vec();
    assert_eq!(
        doc.prepare_signature(&o).unwrap_err().kind,
        ErrorKind::InvalidArgument
    );
    // Bad date.
    let mut o = opts("rsa");
    o.time = Some("yesterday".into());
    assert!(doc.prepare_signature(&o).is_err());
    // Encrypted files cannot be updated incrementally.
    let enc_opts = OpenOptions {
        password: Some("user".into()),
        ..OpenOptions::default()
    };
    let mut enc = Document::open(corpus("generated/encrypted-aes128.pdf"), enc_opts).unwrap();
    assert_eq!(
        enc.prepare_signature(&opts("rsa")).unwrap_err().kind,
        ErrorKind::Unsupported
    );
    // A timestamp response without a request.
    let p = doc.prepare_signature(&opts("rsa")).unwrap();
    assert!(p.finish(&FAKE_RSA, Some(b"x")).is_err());
}

#[test]
fn timestamp_token_is_checked_and_embedded() {
    let mut doc = Document::open(corpus("generated/classic.pdf"), OpenOptions::default()).unwrap();
    let mut o = opts("rsa");
    o.timestamp = true;
    let mut p = doc.prepare_signature(&o).unwrap();
    let req = p.timestamp_request(&FAKE_RSA).unwrap();
    // The request depends only on the signature value.
    assert_eq!(req, corpus("sign/ts-request.der"));
    let resp = corpus("sign/ts-response.der");
    let signed = p.finish(&FAKE_RSA, Some(&resp)).unwrap();
    let [_, b, c, _] = byte_range(&signed);
    let hex = std::str::from_utf8(&signed[b + 1..c - 1]).unwrap();
    // id-aa-signatureTimeStampToken
    assert!(hex.contains("060B2A864886F70D010910020E"));

    // A response for a different signature is refused.
    let mut p = doc.prepare_signature(&o).unwrap();
    p.timestamp_request(&[0x33; 256]).unwrap();
    assert!(p.finish(&[0x33; 256], Some(&resp)).is_err());
    // A request for one signature cannot finish another.
    let mut p = doc.prepare_signature(&o).unwrap();
    p.timestamp_request(&FAKE_RSA).unwrap();
    assert!(p.finish(&[0x44; 256], Some(&resp)).is_err());
    // Garbage and refusals.
    let mut p = doc.prepare_signature(&o).unwrap();
    p.timestamp_request(&FAKE_RSA).unwrap();
    assert!(
        p.finish(&FAKE_RSA, Some(&[0x30, 0x03, 0x30, 0x01, 0x02]))
            .is_err()
    );
    let mut p = doc.prepare_signature(&o).unwrap();
    p.timestamp_request(&FAKE_RSA).unwrap();
    let refused = [0x30, 0x05, 0x30, 0x03, 0x02, 0x01, 0x02];
    let err = p.finish(&FAKE_RSA, Some(&refused)).unwrap_err();
    assert!(err.to_string().contains("refused"));
}

/// Writes `ts-request.der` when the fixture needs regenerating:
/// `cargo test -p quire-pdf --test sign -- --ignored write_ts_request`.
#[test]
#[ignore]
fn write_ts_request() {
    let mut doc = Document::open(corpus("generated/classic.pdf"), OpenOptions::default()).unwrap();
    let mut p = doc.prepare_signature(&opts("rsa")).unwrap();
    let req = p.timestamp_request(&FAKE_RSA).unwrap();
    let out =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/sign/ts-request.der");
    std::fs::write(out, req).unwrap();
}
