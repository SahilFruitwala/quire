//! Font subsetting on compress (D41). Font programs are checked with
//! fontTools (black box) by `scripts/check-subset-fonts.py` and rendering by
//! the corpus gate; these tests cover what the engine decides.
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::arithmetic_side_effects
)]

use quire_pdf::{Document, Object, OpenOptions, SaveOptions};

fn corpus(name: &str) -> Vec<u8> {
    let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus/generated")
        .join(name);
    std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn compress(data: Vec<u8>, subset: bool) -> Vec<u8> {
    let doc = Document::open(data, OpenOptions::default()).unwrap();
    doc.save(&SaveOptions {
        compress: true,
        subset_fonts: subset,
        ..SaveOptions::default()
    })
    .unwrap()
}

/// (FontName, decoded program length, /Length1) of every TrueType program.
fn programs(pdf: &[u8]) -> Vec<(String, usize, Option<i64>)> {
    let doc = Document::open(pdf.to_vec(), OpenOptions::default()).unwrap();
    let mut out = Vec::new();
    for id in doc.object_ids() {
        let Ok(Object::Dict(d)) = doc.get(id) else {
            continue;
        };
        let Ok(Object::Stream(s)) = doc.get_key(d, b"FontFile2") else {
            continue;
        };
        let name = match d.get(b"FontName") {
            Some(Object::Name(n)) => String::from_utf8_lossy(n.as_bytes()).into_owned(),
            _ => String::new(),
        };
        let len1 = match s.dict.get(b"Length1") {
            Some(Object::Integer(i)) => Some(*i),
            _ => None,
        };
        out.push((name, doc.decoded(s).unwrap().len(), len1));
    }
    out
}

fn base_fonts(pdf: &[u8]) -> Vec<String> {
    let doc = Document::open(pdf.to_vec(), OpenOptions::default()).unwrap();
    let mut out: Vec<String> = doc
        .object_ids()
        .into_iter()
        .filter_map(|id| match doc.get(id) {
            Ok(Object::Dict(d)) => match d.get(b"BaseFont") {
                Some(Object::Name(n)) => Some(String::from_utf8_lossy(n.as_bytes()).into_owned()),
                _ => None,
            },
            _ => None,
        })
        .collect();
    out.sort();
    out
}

#[test]
fn shrinks_simple_type0_and_differences_fonts() {
    for name in [
        "fonts-truetype-simple.pdf",
        "fonts-truetype-type0.pdf",
        "fonts-truetype-differences.pdf",
    ] {
        let input = corpus(name);
        let before = programs(&input);
        let off = compress(input.clone(), false);
        let on = compress(input, true);
        assert!(
            on.len() * 2 < off.len(),
            "{name}: {} vs {}",
            on.len(),
            off.len()
        );
        let after = programs(&on);
        assert_eq!(before.len(), after.len());
        for ((bn, b, _), (n, a, l1)) in before.iter().zip(&after) {
            assert!(a * 2 < *b, "{name}: program {b} -> {a}");
            assert_eq!(*l1, Some(*a as i64), "{name}: /Length1 is the new length");
            // Names are kept: pdf.js groups extracted text by font name.
            assert_eq!(bn, n, "{name}: FontName unchanged");
        }
        assert_eq!(
            base_fonts(&on),
            base_fonts(&off),
            "{name}: BaseFont unchanged"
        );
        // Subsetting again changes nothing: the glyphs are already minimal.
        let again = compress(on.clone(), true);
        assert_eq!(programs(&again)[0].1, after[0].1, "{name}: idempotent");
    }
}

#[test]
fn leaves_fonts_a_form_field_may_draw_with() {
    let input = corpus("fonts-truetype-acroform.pdf");
    assert_eq!(compress(input.clone(), true), compress(input, false));
}

#[test]
fn off_by_default_without_compress_and_when_disabled() {
    let input = corpus("fonts-truetype-simple.pdf");
    let doc = Document::open(input.clone(), OpenOptions::default()).unwrap();
    let plain = doc.save(&SaveOptions::default()).unwrap();
    assert_eq!(programs(&plain), programs(&input));
    assert_eq!(programs(&compress(input.clone(), false)), programs(&input));
}

#[test]
fn split_output_keeps_only_its_pages_glyphs() {
    // Page 2 of the simple file draws fewer glyphs than the whole document.
    let input = corpus("fonts-truetype-simple.pdf");
    let doc = Document::open(input, OpenOptions::default()).unwrap();
    let whole = compress(doc.save(&SaveOptions::default()).unwrap(), true);
    let one = quire_pdf::merge(&[quire_pdf::MergeInput {
        doc: &doc,
        pages: Some(&[1]),
    }])
    .unwrap()
    .save(&SaveOptions::default())
    .unwrap();
    let page2 = compress(one, true);
    assert!(programs(&page2)[0].1 < programs(&whole)[0].1);
}

/// Subsetting is opt-in: a default compress keeps every font program.
#[test]
fn compress_default_keeps_fonts() {
    assert!(!SaveOptions::default().subset_fonts);
    let data = corpus("fonts-truetype-simple.pdf");
    let doc = Document::open(data.clone(), OpenOptions::default()).unwrap();
    let default = doc
        .save(&SaveOptions {
            compress: true,
            ..SaveOptions::default()
        })
        .unwrap();
    assert_eq!(default, compress(data.clone(), false));
    assert!(compress(data, true).len() * 2 < default.len());
}
