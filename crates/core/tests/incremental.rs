//! Incremental save (D29).
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::arithmetic_side_effects
)]

use quire_pdf::{Document, ErrorKind, FieldValue, OpenOptions, SaveOptions};

fn corpus(name: &str) -> Vec<u8> {
    std::fs::read(format!(
        "{}/../../tests/corpus/generated/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

/// A one-field form with a classic xref table.
fn form() -> Vec<u8> {
    let bodies = [
        "<</Type /Catalog /Pages 2 0 R /AcroForm <</Fields [4 0 R] /DA (/Helv 0 Tf 0 g)>>>>",
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 300]>>",
        "<</Type /Page /Parent 2 0 R /Annots [4 0 R]>>",
        "<</Type /Annot /Subtype /Widget /Rect [10 10 200 40] /P 3 0 R /FT /Tx /T (name)>>",
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::new();
    for (i, b) in bodies.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{b}\nendobj\n", i + 1).as_bytes());
    }
    let x = out.len();
    out.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", bodies.len() + 1).as_bytes(),
    );
    for o in offs {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<</Size 5 /Root 1 0 R /ID [<00112233445566778899aabbccddeeff> <00112233445566778899aabbccddeeff>]>>\nstartxref\n{x}\n%%EOF\n").as_bytes());
    out
}

fn incremental() -> SaveOptions {
    SaveOptions {
        incremental: true,
        ..SaveOptions::default()
    }
}

fn strict(b: Vec<u8>) -> Document {
    Document::open(
        b,
        OpenOptions {
            strict: true,
            ..OpenOptions::default()
        },
    )
    .unwrap()
}

fn value(doc: &Document) -> Vec<String> {
    doc.fields().unwrap().into_iter().next().unwrap().value
}

#[test]
fn appends_to_a_classic_file() {
    let orig = form();
    let mut doc = strict(orig.clone());
    doc.set_field("name", FieldValue::Text("Ada".into()))
        .unwrap();
    let out = doc.save(&incremental()).unwrap();
    assert!(out.starts_with(&orig), "original bytes kept");
    let tail = String::from_utf8_lossy(&out[orig.len()..]).into_owned();
    assert!(
        tail.contains("\nxref\n") && tail.contains("/Prev "),
        "{tail}"
    );
    assert!(
        tail.contains("<00112233445566778899AABBCCDDEEFF>"),
        "first /ID kept"
    );
    let back = strict(out.clone());
    assert_eq!(value(&back), ["Ada"]);
    // A second update chains onto the first.
    let mut doc = back;
    doc.set_field("name", FieldValue::Text("Grace".into()))
        .unwrap();
    let out2 = doc.save(&incremental()).unwrap();
    assert!(out2.starts_with(&out));
    assert_eq!(value(&strict(out2)), ["Grace"]);
}

#[test]
fn appends_an_xref_stream_to_an_xref_stream_file() {
    // A full save writes an xref stream; update that.
    let orig = strict(form()).save(&SaveOptions::default()).unwrap();
    let mut doc = strict(orig.clone());
    doc.set_field("name", FieldValue::Text("Ada".into()))
        .unwrap();
    let out = doc.save(&incremental()).unwrap();
    assert!(out.starts_with(&orig));
    let tail = String::from_utf8_lossy(&out[orig.len()..]).into_owned();
    assert!(
        tail.contains("/Type /XRef") && !tail.contains("\nxref\n"),
        "{tail}"
    );
    assert_eq!(value(&strict(out)), ["Ada"]);
}

#[test]
fn unchanged_document_is_returned_as_is() {
    let orig = corpus("objstm.pdf");
    let doc = strict(orig.clone());
    assert_eq!(doc.save(&incremental()).unwrap(), orig);
}

#[test]
fn refused_where_it_cannot_be_exact() {
    let doc = Document::open(
        corpus("encrypted-aes128.pdf"),
        OpenOptions {
            password: Some("user".into()),
            ..OpenOptions::default()
        },
    )
    .unwrap();
    assert_eq!(
        doc.save(&incremental()).unwrap_err().kind,
        ErrorKind::Unsupported
    );
    let doc = strict(form());
    let both = SaveOptions {
        compress: true,
        ..incremental()
    };
    assert_eq!(
        doc.save(&both).unwrap_err().kind,
        ErrorKind::InvalidArgument
    );
    let damaged = Document::open(corpus("no-xref.pdf"), OpenOptions::default()).unwrap();
    assert_eq!(
        damaged.save(&incremental()).unwrap_err().kind,
        ErrorKind::Unsupported
    );
}

/// `form()` plus an update whose xref section marks object 0 in use,
/// pointing at a `0 0 obj` (as one tier-C file's writer does, D57).
fn object_zero_update() -> Vec<u8> {
    let mut out = form();
    let text = String::from_utf8_lossy(&out).into_owned();
    let prev: usize = text
        .rsplit("startxref")
        .next()
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap();
    let zero = out.len();
    out.extend_from_slice(b"0 0 obj\n<</Size 5>>\nendobj\n");
    let x = out.len();
    out.extend_from_slice(
        format!(
            "xref\n0 1\n{zero:010} 00000 n \ntrailer\n<</Size 5 /Root 1 0 R /Prev {prev}>>\nstartxref\n{x}\n%%EOF\n"
        )
        .as_bytes(),
    );
    out
}

#[test]
fn refused_after_object_zero_in_use() {
    let bytes = object_zero_update();
    // Read leniently, object 0 as free, with a warning.
    let doc = Document::open(bytes.clone(), OpenOptions::default()).unwrap();
    assert_eq!(doc.page_tree().unwrap().pages.len(), 1);
    assert!(
        doc.warnings()
            .iter()
            .any(|w| w.code == quire_pdf::WarningCode::BadXrefEntry && w.msg.contains("object 0"))
    );
    // pdf.js would drop the section and everything older, so no update
    // is appended after it; a full save is fine.
    let err = doc.save(&incremental()).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Unsupported);
    assert!(err.to_string().contains("object 0"), "{err:?}");
    let full = doc.save(&SaveOptions::default()).unwrap();
    assert_eq!(strict(full).page_tree().unwrap().pages.len(), 1);
    // Strict mode rejects the file.
    assert!(
        Document::open(
            bytes,
            OpenOptions {
                strict: true,
                ..OpenOptions::default()
            }
        )
        .is_err()
    );
    // An ordinary update still saves incrementally.
    let mut ok = strict(form());
    ok.set_field("name", FieldValue::Text("x".into())).unwrap();
    assert!(ok.save(&incremental()).is_ok());
}

/// Run by hand: `QUIRE_INC_OUT=dir cargo test --test incremental -- --ignored`.
/// Edits the catalog of every tier-B file, saves incrementally into `dir`.
#[test]
#[ignore = "needs the fetched tier-B corpus"]
fn corpus_sweep() {
    use quire_pdf::{Name, Object, PdfString};
    let out_dir = std::env::var("QUIRE_INC_OUT").unwrap();
    let root = format!(
        "{}/../../tests/corpus/third-party",
        env!("CARGO_MANIFEST_DIR")
    );
    let mut stack = vec![std::path::PathBuf::from(root)];
    let (mut done, mut refused) = (0, 0);
    while let Some(p) = stack.pop() {
        if p.is_dir() {
            stack.extend(std::fs::read_dir(&p).unwrap().map(|e| e.unwrap().path()));
            continue;
        }
        if p.extension().is_none_or(|e| e != "pdf") {
            continue;
        }
        let bytes = std::fs::read(&p).unwrap();
        let Ok(mut doc) = Document::open(bytes.clone(), OpenOptions::default()) else {
            continue;
        };
        let Some(root) = doc.trailer().get(b"Root").and_then(Object::as_ref_id) else {
            continue;
        };
        let Ok(cat) = doc.catalog().cloned() else {
            continue;
        };
        let mut cat = cat;
        cat.insert(
            Name::from("Lang"),
            Object::String(PdfString {
                bytes: b"en-GB".to_vec(),
                hex: false,
            }),
        );
        doc.set(root, Object::Dict(cat));
        match doc.save(&incremental()) {
            Ok(out) => {
                assert!(out.starts_with(&bytes), "{}", p.display());
                let back = Document::open(out.clone(), OpenOptions::default()).unwrap();
                assert!(
                    back.catalog().unwrap().get(b"Lang").is_some(),
                    "{}",
                    p.display()
                );
                let name = p.file_name().unwrap().to_string_lossy().into_owned();
                std::fs::write(format!("{out_dir}/{done}-{name}"), out).unwrap();
                done += 1;
            }
            Err(e) => {
                assert_eq!(e.kind, ErrorKind::Unsupported, "{}: {e:?}", p.display());
                refused += 1;
            }
        }
    }
    println!("incremental: {done} written, {refused} refused");
}
