//! Inserting blank pages and copying pages, from another document or
//! within one (#133, D119).
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects
)]

use quire_pdf::{
    AnnotKind, Annotation, Document, ErrorKind, Object, OpenOptions, OutlineTarget, SaveOptions,
    TextOptions, View, WarningCode,
};

fn open(name: &str) -> Document {
    let path = format!(
        "{}/../../tests/corpus/generated/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    Document::open(std::fs::read(&path).unwrap(), OpenOptions::default()).unwrap()
}

fn texts(doc: &Document) -> Vec<String> {
    (0..doc.page_tree().unwrap().pages.len())
        .map(|i| doc.page_text(i, &TextOptions::default()).unwrap().text())
        .collect()
}

/// Save (full or incremental), reopen strictly, and return the reopened document.
fn round_trip(doc: &Document, incremental: bool) -> Document {
    let bytes = doc
        .save(&SaveOptions {
            incremental,
            ..SaveOptions::default()
        })
        .unwrap();
    Document::open(
        bytes,
        OpenOptions {
            strict: true,
            ..OpenOptions::default()
        },
    )
    .unwrap()
}

fn page_dict(doc: &Document, i: usize) -> quire_pdf::Dict {
    doc.page_tree().unwrap().pages[i].dict.clone()
}

fn fit() -> View {
    View::Fit
}

#[test]
fn blank_pages_at_the_start_middle_and_end() {
    let mut doc = open("classic.pdf");
    let before = texts(&doc);
    let n = before.len();
    doc.insert_blank_page(0, Some((200.0, 300.0))).unwrap();
    doc.insert_blank_page(2, None).unwrap();
    doc.insert_blank_page(n + 2, Some((842.0, 595.0))).unwrap();
    for incremental in [false, true] {
        let back = round_trip(&doc, incremental);
        let got = texts(&back);
        assert_eq!(got.len(), n + 3);
        assert_eq!(got[0], "");
        assert_eq!(got[1], before[0]);
        assert_eq!(got[2], "");
        assert_eq!(&got[3..n + 2], &before[1..]);
        assert_eq!(got[n + 2], "");
        let size = |i| {
            let p = back.page_info(i).unwrap();
            (p.width, p.height)
        };
        assert_eq!(size(0), (200.0, 300.0));
        // The default is the size of the page it goes before.
        assert_eq!(size(2), size(3));
        assert_eq!(size(n + 2), (842.0, 595.0));
    }
}

#[test]
fn blank_page_errors() {
    let mut doc = open("classic.pdf");
    let n = doc.page_tree().unwrap().pages.len();
    for (at, size) in [
        (n + 1, None),
        (0, Some((0.0, 100.0))),
        (0, Some((100.0, f64::NAN))),
        (0, Some((100.0, 20_000.0))),
    ] {
        let e = doc.insert_blank_page(at, size).unwrap_err();
        assert_eq!(e.kind, ErrorKind::InvalidArgument, "{at} {size:?}");
    }
    assert_eq!(doc.page_tree().unwrap().pages.len(), n);
}

#[test]
fn pages_from_another_document_bring_their_content_once() {
    let mut doc = open("classic.pdf");
    let src = open("fonts-truetype-simple.pdf");
    let before = texts(&doc);
    let from = texts(&src);
    assert!(!from[0].is_empty());
    // Page 1 of the source twice, then page 2, after the first page.
    doc.insert_pages_from(1, &src, &[0, 0, 1]).unwrap();
    let got = texts(&doc);
    assert_eq!(got.len(), before.len() + 3);
    assert_eq!(got[0], before[0]);
    assert_eq!(
        &got[1..4],
        &[from[0].clone(), from[0].clone(), from[1].clone()]
    );
    assert_eq!(&got[4..], &before[1..]);
    // The two copies of one page share its resources and content.
    let (a, b) = (page_dict(&doc, 1), page_dict(&doc, 2));
    assert_eq!(a.get(b"Contents"), b.get(b"Contents"));
    assert_eq!(a.get(b"Resources"), b.get(b"Resources"));
    for incremental in [false, true] {
        assert_eq!(texts(&round_trip(&doc, incremental)), got);
    }
}

#[test]
fn links_between_copied_pages_follow_them_and_others_are_dropped() {
    let mut src = open("fonts-truetype-simple.pdf");
    let to_second = OutlineTarget::Page {
        page: 1,
        view: fit(),
    };
    let to_first = OutlineTarget::Page {
        page: 0,
        view: fit(),
    };
    src.add_link(0, [10.0, 10.0, 50.0, 50.0], &to_second)
        .unwrap();
    src.add_link(0, [60.0, 10.0, 90.0, 50.0], &to_first)
        .unwrap();
    src.add_link(
        0,
        [10.0, 60.0, 50.0, 90.0],
        &OutlineTarget::Uri("https://example.com/".into()),
    )
    .unwrap();
    let mut doc = open("classic.pdf");
    doc.insert_pages_from(0, &src, &[0]).unwrap();
    let links = doc.links(0).unwrap();
    // The link to the source's second page is gone; the one to itself now
    // leads to its copy (page 0 here), and the URI is kept.
    assert_eq!(links.len(), 2);
    assert!(
        links
            .iter()
            .any(|l| matches!(l.target, OutlineTarget::Page { page: 0, .. }))
    );
    assert!(
        links
            .iter()
            .any(|l| matches!(&l.target, OutlineTarget::Uri(u) if u == "https://example.com/"))
    );
    assert!(
        doc.warnings()
            .iter()
            .any(|w| w.code == WarningCode::DroppedLinks)
    );
    // Links of the target document still lead to the same pages.
    let back = round_trip(&doc, false);
    assert_eq!(back.links(0).unwrap().len(), 2);
}

#[test]
fn widgets_are_not_copied_between_documents() {
    let src = open("fonts-truetype-acroform.pdf");
    let mut doc = open("classic.pdf");
    doc.insert_pages_from(0, &src, &[0]).unwrap();
    let annots = page_dict(&doc, 0).get(b"Annots").cloned();
    let widgets = match annots.as_ref().map(|a| doc.resolve(a).unwrap()) {
        Some(Object::Array(a)) => a
            .iter()
            .filter(|x| {
                doc.resolve(x)
                    .unwrap()
                    .as_dict()
                    .and_then(|d| d.get(b"Subtype"))
                    .and_then(Object::as_name)
                    == Some(b"Widget")
            })
            .count(),
        _ => 0,
    };
    assert_eq!(widgets, 0);
    assert!(
        doc.warnings()
            .iter()
            .any(|w| w.code == WarningCode::DroppedAcroform)
    );
    round_trip(&doc, false);
}

#[test]
fn annotations_belong_to_each_copy() {
    let mut src = open("fonts-truetype-simple.pdf");
    let mut note = Annotation::new(AnnotKind::Note((20.0, 20.0)));
    note.contents = Some("hello".into());
    src.add_annotation(0, &note).unwrap();
    let mut doc = open("classic.pdf");
    doc.insert_pages_from(0, &src, &[0, 0]).unwrap();
    let mut owners = Vec::new();
    for i in 0..2 {
        let page_id = doc.page_tree().unwrap().pages[i].id;
        let Some(Object::Array(a)) = page_dict(&doc, i).get(b"Annots").cloned() else {
            panic!("copy {i} has no annotations");
        };
        assert_eq!(a.len(), 1);
        let Object::Ref(id) = a[0] else { panic!() };
        let d = doc.get(id).unwrap().as_dict().unwrap();
        assert_eq!(d.get(b"P"), Some(&Object::Ref(page_id)));
        owners.push(id);
    }
    assert_ne!(owners[0], owners[1]);
}

#[test]
fn copies_within_a_document_share_content_and_get_their_own_annotations() {
    let mut doc = open("classic.pdf");
    let mut note = Annotation::new(AnnotKind::Note((20.0, 20.0)));
    note.contents = Some("hello".into());
    let original = doc.add_annotation(0, &note).unwrap();
    let before = texts(&doc);
    let n = before.len();
    // Page 1 copied to the end, page 2 copied to the front.
    doc.copy_pages(n, &[0]).unwrap();
    doc.copy_pages(0, &[1]).unwrap();
    let got = texts(&doc);
    assert_eq!(got.len(), n + 2);
    assert_eq!(got[0], before[1]);
    assert_eq!(&got[1..=n], &before[..]);
    assert_eq!(got[n + 1], before[0]);
    let (orig, copy) = (page_dict(&doc, 1), page_dict(&doc, n + 1));
    assert_eq!(orig.get(b"Contents"), copy.get(b"Contents"));
    let annot = |d: &quire_pdf::Dict| match d.get(b"Annots") {
        Some(Object::Array(a)) => a[0].as_ref_id().unwrap(),
        other => panic!("{other:?}"),
    };
    assert_eq!(annot(&orig), original);
    let copied = annot(&copy);
    assert_ne!(copied, original);
    let copy_id = doc.page_tree().unwrap().pages[n + 1].id;
    assert_eq!(
        doc.get(copied).unwrap().as_dict().unwrap().get(b"P"),
        Some(&Object::Ref(copy_id))
    );
    for incremental in [false, true] {
        assert_eq!(texts(&round_trip(&doc, incremental)), got);
    }
}

#[test]
fn copy_errors() {
    let mut doc = open("classic.pdf");
    let src = open("image.pdf");
    let n = doc.page_tree().unwrap().pages.len();
    for e in [
        doc.insert_pages_from(n + 1, &src, &[0]).unwrap_err(),
        doc.insert_pages_from(0, &src, &[5]).unwrap_err(),
        doc.insert_pages_from(0, &src, &[]).unwrap_err(),
        doc.copy_pages(0, &[n]).unwrap_err(),
        doc.copy_pages(n + 1, &[0]).unwrap_err(),
        doc.copy_pages(0, &[]).unwrap_err(),
    ] {
        assert_eq!(e.kind, ErrorKind::InvalidArgument);
    }
    assert_eq!(doc.page_tree().unwrap().pages.len(), n);
}

#[test]
fn merge_gives_each_copy_of_a_page_its_own_annotations() {
    let mut src = open("fonts-truetype-simple.pdf");
    let note = Annotation::new(AnnotKind::Note((20.0, 20.0)));
    src.add_annotation(0, &note).unwrap();
    let out = quire_pdf::merge(&[quire_pdf::MergeInput {
        doc: &src,
        pages: Some(&[0, 0]),
    }])
    .unwrap();
    let mut owners = Vec::new();
    for i in 0..2 {
        let page_id = out.page_tree().unwrap().pages[i].id;
        let Some(Object::Array(a)) = page_dict(&out, i).get(b"Annots").cloned() else {
            panic!("copy {i} has no annotations");
        };
        let Object::Ref(id) = a[0] else { panic!() };
        let p = out.get(id).unwrap().as_dict().unwrap().get(b"P").cloned();
        assert_eq!(p, Some(Object::Ref(page_id)), "copy {i}");
        owners.push(id);
    }
    assert_ne!(owners[0], owners[1]);
}
