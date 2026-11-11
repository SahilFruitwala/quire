//! Xref loading against the generated corpus (scripts/gen-corpus.py).
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::arithmetic_side_effects
)]

use quire_pdf::xref::{self, XrefEntry};
use quire_pdf::{Diagnostics, ErrorKind, Limits, ObjId, Object, WarningCode, Xref};

fn corpus(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../tests/corpus/generated/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn load(name: &str) -> (quire_pdf::Result<Xref>, Diagnostics) {
    let mut diag = Diagnostics::default();
    let r = xref::load(&corpus(name), &Limits::default(), &mut diag);
    (r, diag)
}

fn codes(d: &Diagnostics) -> Vec<WarningCode> {
    d.warnings().iter().map(|w| w.code).collect()
}

/// Every in-use entry of the 3-page base file points at its `N G obj`.
fn assert_offsets_valid(name: &str, x: &Xref) {
    let data = corpus(name);
    for (num, e) in &x.entries {
        if let XrefEntry::InUse { offset, .. } = e {
            let at = &data[*offset..];
            assert!(
                at.starts_with(format!("{num} ").as_bytes()),
                "{name}: object {num} offset {offset} is wrong"
            );
        }
    }
}

#[test]
fn classic_table() {
    let (x, d) = load("classic.pdf");
    let x = x.unwrap();
    assert_eq!(x.root(), Some(ObjId::new(1, 0)));
    assert!(!x.reconstructed);
    assert_eq!(x.get(0), Some(XrefEntry::Free));
    assert_eq!(x.entries.len(), 10);
    assert_offsets_valid("classic.pdf", &x);
    assert!(d.warnings().is_empty());
}

#[test]
fn xref_stream_with_object_streams() {
    let (x, d) = load("objstm.pdf");
    let x = x.unwrap();
    assert!(!x.reconstructed);
    let compressed = x
        .entries
        .values()
        .filter(|e| matches!(e, XrefEntry::Compressed { .. }))
        .count();
    assert!(compressed > 0, "expected compressed entries");
    assert!(x.root().is_some());
    assert_offsets_valid("objstm.pdf", &x);
    assert!(d.warnings().is_empty(), "{:?}", d.warnings());
}

#[test]
fn linearized_reads_both_sections() {
    let (x, d) = load("linearized.pdf");
    let x = x.unwrap();
    assert!(!x.reconstructed);
    assert!(x.root().is_some());
    // All 3 pages' objects must be reachable from the merged table.
    let in_use = x
        .entries
        .values()
        .filter(|e| !matches!(e, XrefEntry::Free))
        .count();
    assert!(in_use >= 9, "only {in_use} objects");
    assert_offsets_valid("linearized.pdf", &x);
    assert!(d.warnings().is_empty(), "{:?}", d.warnings());
}

#[test]
fn incremental_update_newest_wins() {
    let data = corpus("incremental.pdf");
    let mut d = Diagnostics::default();
    let x = xref::load(&data, &Limits::default(), &mut d).unwrap();
    let Some(XrefEntry::InUse { offset, .. }) = x.get(1) else {
        panic!()
    };
    let body = &data[offset..offset + 80];
    assert!(
        body.windows(9).any(|w| w == b"/PageMode"),
        "object 1 should be the updated catalog"
    );
    assert!(matches!(x.get(10), Some(XrefEntry::InUse { .. })));
    assert_eq!(x.trailer.get(b"Size"), Some(&Object::Integer(11)));
    assert!(d.warnings().is_empty());
}

#[test]
fn encrypted_files_are_rejected_with_details() {
    for name in ["encrypted-aes128.pdf", "encrypted-aes256.pdf"] {
        let err = load(name).0.unwrap_err();
        assert_eq!(err.kind, ErrorKind::Encrypted, "{name}");
        assert!(
            err.message().contains("/Filter /Standard"),
            "{name}: {}",
            err.message()
        );
    }
}

#[test]
fn damaged_files_are_reconstructed() {
    for name in [
        "bad-startxref.pdf",
        "no-xref.pdf",
        "truncated-xref.pdf",
        "objstm-bad-startxref.pdf",
    ] {
        let (x, d) = load(name);
        let x = x.unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(x.reconstructed, "{name}");
        let expected_root = if name.starts_with("objstm") { 2 } else { 1 }; // qpdf renumbers
        assert_eq!(x.root(), Some(ObjId::new(expected_root, 0)), "{name}");
        assert!(
            codes(&d).contains(&WarningCode::XrefReconstructed),
            "{name}"
        );
        assert_offsets_valid(name, &x);
    }
    // Objects hidden in object streams are found by decoding them.
    let (x, _) = load("objstm-bad-startxref.pdf");
    assert!(
        x.unwrap()
            .entries
            .values()
            .any(|e| matches!(e, XrefEntry::Compressed { .. }))
    );
}

#[test]
fn strict_mode_refuses_to_reconstruct() {
    let mut d = Diagnostics::new(true, 100);
    let err = xref::load(&corpus("bad-startxref.pdf"), &Limits::default(), &mut d).unwrap_err();
    assert_eq!(err.code, Some(WarningCode::XrefReconstructed));
}

#[test]
fn junk_before_header() {
    let (x, d) = load("junk-before-header.pdf");
    let x = x.unwrap();
    assert_eq!(x.header_offset, 71);
    assert!(codes(&d).contains(&WarningCode::HeaderOffset));
    // Offsets in this file are relative to the header, so the table is either
    // rebuilt or offsets must be shifted by header_offset (document model's job).
    assert!(x.root().is_some());
}

#[test]
fn limits_apply() {
    let limits = Limits {
        max_file_size: 100,
        ..Limits::default()
    };
    let err = xref::load(&corpus("classic.pdf"), &limits, &mut Diagnostics::default()).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Limit(quire_pdf::LimitKind::FileSize));
}

#[test]
fn garbage_is_an_error_not_a_panic() {
    for input in [
        &b""[..],
        b"%PDF-1.7",
        b"not a pdf at all",
        b"%PDF-1.4\nstartxref\n0\n%%EOF",
    ] {
        let r = xref::load(input, &Limits::default(), &mut Diagnostics::default());
        assert!(r.is_err(), "{input:?}");
    }
}
