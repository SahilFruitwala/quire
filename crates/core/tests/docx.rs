//! `Document::to_docx` and `DocxWriter` as callers see them. What goes into
//! the document is tested on the model, in `src/docx/tests`.

#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
#![cfg(feature = "docx")]

use quire_pdf::draw::{DrawMode, Drawing};
use quire_pdf::render::VectorOptions;
use quire_pdf::{
    Document, DocxLayout, DocxOptions, DocxPage, DocxWriter, DrawFont, ErrorKind, Metadata,
    OpenOptions, TextOptions,
};

fn two_pages() -> Document {
    let mut doc = Document::empty(OpenOptions::default());
    for i in 0..2 {
        doc.insert_blank_page(i, Some((300.0, 400.0))).unwrap();
        let mut d = Drawing::new();
        let font = DrawFont::Standard("Helvetica".to_owned());
        d.text(40.0, 60.0, "Words on a page", font, 11.0);
        doc.draw(i, &d, DrawMode::Append).unwrap();
    }
    doc
}

#[test]
fn pages_are_chosen_and_checked() {
    let doc = two_pages();
    let chosen = |pages: Vec<usize>| {
        doc.to_docx(&DocxOptions {
            pages: Some(pages),
            ..DocxOptions::default()
        })
    };
    assert!(
        doc.to_docx(&DocxOptions::default())
            .unwrap()
            .warnings
            .is_empty()
    );
    assert!(chosen(vec![1, 0, 1]).unwrap().warnings.is_empty());
    assert_eq!(
        chosen(vec![2]).unwrap_err().kind,
        ErrorKind::InvalidArgument
    );
}

#[test]
fn the_writer_takes_pages_one_at_a_time() {
    let doc = two_pages();
    let mut writer = DocxWriter::new(DocxLayout::default()).unwrap();
    let svg = doc.render_page_svg(0, &VectorOptions::default()).unwrap();
    let regions = writer
        .add_page(DocxPage {
            text: doc.page_text(0, &TextOptions::default()).unwrap(),
            svg: &svg,
            links: Vec::new(),
        })
        .unwrap();
    assert!(regions.is_empty());
    writer.skip_page(300.0, 400.0, "not read");
    let docx = writer.finish(&Metadata::default(), &[]).unwrap();
    assert_eq!(docx.warnings.len(), 1);
    assert_eq!(
        (docx.warnings[0].code, docx.warnings[0].page),
        ("page-failed", 1)
    );
}

#[test]
fn the_file_holds_the_words_of_the_page() {
    let docx = two_pages().to_docx(&DocxOptions::default()).unwrap();
    let data = docx.data;
    assert_eq!(&data[..4], b"PK\x03\x04");
    // The members by their local headers: the sizes and the name give where
    // the next one starts.
    let number = |at: usize, len: usize| {
        data[at..at + len]
            .iter()
            .rev()
            .fold(0usize, |n, &b| (n << 8) | usize::from(b))
    };
    let mut at = 0;
    let mut members = Vec::new();
    while data[at..].starts_with(b"PK\x03\x04") {
        let (method, packed, name_len) =
            (number(at + 8, 2), number(at + 18, 4), number(at + 26, 2));
        let name = String::from_utf8(data[at + 30..at + 30 + name_len].to_vec()).unwrap();
        let body = &data[at + 30 + name_len..][..packed];
        let body = match method {
            8 => quire_pdf::flate::inflate_raw_capped(body, 1 << 20).0,
            _ => body.to_vec(),
        };
        members.push((name, body));
        at += 30 + name_len + packed;
    }
    assert_eq!(members[0].0, "[Content_Types].xml");
    let document = members
        .iter()
        .find(|m| m.0 == "word/document.xml")
        .map(|m| String::from_utf8(m.1.clone()).unwrap())
        .unwrap();
    assert!(document.contains("Words on a page"), "{document}");
}
