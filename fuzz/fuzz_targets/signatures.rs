//! Signature verification on hostile files: the input as a PDF, as the
//! `/Contents` of each kind of signature (so the CMS, certificate and
//! timestamp parsers are reached), and as an update after a sound signature
//! (so revisions are compared).
#![no_main]

use std::io::Write;

use libfuzzer_sys::fuzz_target;
use quire_pdf::{VerifyOptions, signatures_to_json, verify_signatures};

const CA: &[u8] = include_bytes!("../../tests/corpus/sign/ca.pem");
const SIGNED: &[u8] = include_bytes!("../../tests/corpus/sign/verify/certified-p2.pdf");

fn check(pdf: &[u8]) {
    let options = VerifyOptions {
        roots: vec![CA.to_vec()],
        at: Some(1_798_761_600),
        ..VerifyOptions::default()
    };
    if let Ok(reports) = verify_signatures(pdf, &options) {
        signatures_to_json(&reports);
    }
}

/// A one-page file whose signature's `/Contents` is `contents` and whose
/// `/ByteRange` leaves out exactly that.
fn wrap(sub_filter: &str, contents: &[u8], certificate: &[u8]) -> Vec<u8> {
    let hex = |bytes: &[u8]| -> String { bytes.iter().map(|b| format!("{b:02x}")).collect() };
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    let mut gap = 0..0;
    let mut range = 0;
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] >> >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 9 9] /Annots [4 0 R] >>".to_owned(),
        "<< /Type /Annot /Subtype /Widget /FT /Sig /T (s) /V 5 0 R /Rect [0 0 0 0] >>".to_owned(),
    ];
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        let _ = writeln!(out, "{} 0 obj\n{body}\nendobj", i + 1);
    }
    offsets.push(out.len());
    let _ = write!(out, "5 0 obj\n<< /Type /Sig /SubFilter /{sub_filter} ");
    if !certificate.is_empty() {
        let _ = write!(out, "/Cert <{}> ", hex(certificate));
    }
    let _ = write!(out, "/ByteRange ");
    range += out.len();
    out.extend_from_slice(&[b' '; 48]);
    let _ = write!(out, " /Contents ");
    gap.start = out.len();
    let _ = write!(out, "<{}>", hex(contents));
    gap.end = out.len();
    let _ = write!(out, " >>\nendobj\n");
    let xref = out.len();
    let _ = write!(out, "xref\n0 6\n0000000000 65535 f \n");
    for offset in offsets {
        let _ = writeln!(out, "{offset:010} 00000 n ");
    }
    let _ = write!(
        out,
        "trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
    );
    let numbers = format!("[0 {} {} {}]", gap.start, gap.end, out.len() - gap.end);
    out[range..range + numbers.len()].copy_from_slice(numbers.as_bytes());
    out
}

fuzz_target!(|data: &[u8]| {
    check(data);
    if data.len() > 1 << 16 {
        return;
    }
    let mut update = SIGNED.to_vec();
    update.extend_from_slice(data);
    check(&update);
    for sub_filter in ["adbe.pkcs7.detached", "adbe.pkcs7.sha1", "ETSI.RFC3161"] {
        check(&wrap(sub_filter, data, &[]));
    }
    // The bare signature takes its certificate from `/Cert`.
    let (certificate, signature) = data.split_at(data.len() / 2);
    check(&wrap("adbe.x509.rsa_sha1", signature, certificate));
});
