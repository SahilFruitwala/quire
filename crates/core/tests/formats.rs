//! Documents from comic book archives and images (#143, D145).
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::arithmetic_side_effects
)]

use quire_pdf::formats::{Format, detect, open, open_as};
use quire_pdf::{
    Document, ErrorKind, Limits, Object, OpenOptions, RenderOptions, SaveOptions, WarningCode,
};

fn data(name: &str) -> Vec<u8> {
    let path = format!("{}/tests/data/images/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// The filter of each page's image, in page order.
fn filters(doc: &Document) -> Vec<String> {
    doc.pages()
        .unwrap()
        .iter()
        .map(|p| {
            let Some(Object::Dict(res)) = p.dict.get(b"Resources") else {
                panic!("resources")
            };
            let Some(Object::Dict(xo)) = res.get(b"XObject") else {
                panic!("xobject")
            };
            let im = doc.resolve(xo.get(b"Im0").unwrap()).unwrap();
            let Object::Stream(s) = im else {
                panic!("stream")
            };
            match s.dict.get(b"Filter") {
                Some(Object::Name(n)) => String::from_utf8_lossy(n.as_bytes()).into_owned(),
                _ => panic!("filter"),
            }
        })
        .collect()
}

#[test]
fn detects_formats() {
    assert_eq!(detect(&data("comic.cbz")), Format::Zip);
    assert_eq!(detect(&data("comic.cbt")), Format::Tar);
    for f in ["rgb24.bmp", "pal.gif", "multi.tif", "lossy.webp"] {
        assert_eq!(detect(&data(f)), Format::Image, "{f}");
    }
    assert_eq!(detect(&data("lzw.pdf")), Format::Pdf);
}

#[test]
fn cbz_pages_in_reading_order() {
    let doc = open(data("comic.cbz"), OpenOptions::default()).unwrap();
    // P1.jpg, p2.gif, p10.png: names compared as numbers, case ignored;
    // ComicInfo.xml, the folder and the resource fork left out.
    assert_eq!(filters(&doc), ["DCTDecode", "FlateDecode", "FlateDecode"]);
    let w = doc.warnings();
    assert_eq!(w.len(), 1, "{w:?}");
    assert_eq!(w[0].code, WarningCode::UnreadableImage);
    assert!(w[0].msg.contains("broken.png"), "{}", w[0].msg);
}

#[test]
fn cbt_pages_with_long_names() {
    let doc = open(data("comic.cbt"), OpenOptions::default()).unwrap();
    // The fourth page has a GNU long name (over 100 bytes).
    assert_eq!(filters(&doc).len(), 4);
}

#[test]
fn strict_refuses_unreadable_members() {
    let opts = OpenOptions {
        strict: true,
        ..OpenOptions::default()
    };
    let e = open(data("comic.cbz"), opts).unwrap_err();
    assert!(e.to_string().contains("broken.png"), "{e}");
}

#[test]
fn image_documents_render_and_save() {
    for f in [
        "multi.tif",
        "rgba-lzw.tif",
        "trans-interlaced.gif",
        "lossless.webp",
        "rle8.bmp",
    ] {
        let doc = open(data(f), OpenOptions::default()).unwrap();
        let n = doc.pages().unwrap().len();
        assert_eq!(n, if f == "multi.tif" { 3 } else { 1 }, "{f}");
        let px = doc.render_page(0, &RenderOptions::default()).unwrap();
        assert!(px.width > 0 && px.height > 0, "{f}");
        let saved = doc.save(&SaveOptions::default()).unwrap();
        let strict = OpenOptions {
            strict: true,
            ..OpenOptions::default()
        };
        let back = Document::open(saved, strict).unwrap();
        assert_eq!(back.pages().unwrap().len(), n, "{f}");
    }
}

#[test]
fn pdf_stays_pdf() {
    let a = open(data("lzw.pdf"), OpenOptions::default()).unwrap();
    let b = Document::open(data("lzw.pdf"), OpenOptions::default()).unwrap();
    assert_eq!(
        a.save(&SaveOptions::default()).unwrap(),
        b.save(&SaveOptions::default()).unwrap()
    );
}

#[test]
fn limits_hold() {
    let small = OpenOptions {
        limits: Limits {
            max_stream_decoded: 1000,
            ..Limits::default()
        },
        ..OpenOptions::default()
    };
    // Every member is over the per-image limit: a limit error, not warnings.
    let e = open(data("comic.cbz"), small.clone()).unwrap_err();
    assert!(matches!(e.kind, ErrorKind::Limit(_)), "{e}");
    let e = open(data("multi.tif"), small).unwrap_err();
    assert!(matches!(e.kind, ErrorKind::Limit(_)), "{e}");
    let total = OpenOptions {
        limits: Limits {
            max_total_decoded: 2000,
            ..Limits::default()
        },
        ..OpenOptions::default()
    };
    let e = open(data("comic.cbz"), total).unwrap_err();
    assert!(matches!(e.kind, ErrorKind::Limit(_)), "{e}");
}

#[test]
fn archives_without_images_fail() {
    let e = open_as(
        b"PK\x05\x06\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0",
        Format::Zip,
        OpenOptions::default(),
    )
    .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Syntax);
    let e = open_as(b"not an image", Format::Image, OpenOptions::default()).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Unsupported);
}
