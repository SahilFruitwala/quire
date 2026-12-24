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

#[test]
fn webp_needs_a_decoder() {
    use quire_pdf::Codecs;
    let without = OpenOptions {
        codecs: Codecs::default().without_webp(),
        ..OpenOptions::default()
    };
    let e = open(data("lossless.webp"), without.clone()).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Unsupported);
    // In an archive, a WebP page is an unreadable member like any other.
    let doc = open(data("comic.cbz"), without).unwrap();
    assert_eq!(doc.pages().unwrap().len(), 3);
    // A decoder supplied by the caller is used, and what it returns is
    // checked against the file's size.
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = std::sync::Arc::clone(&calls);
    let codecs = Codecs::none().with_webp(move |_, _| {
        seen.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Some(quire_pdf::JpxImage {
            width: 2,
            height: 1,
            channels: 3,
            alpha: false,
            space: quire_pdf::JpxSpace::Rgb,
            data: vec![255, 0, 0, 0, 0, 255],
        })
    });
    let opts = OpenOptions {
        codecs,
        ..OpenOptions::default()
    };
    let doc = open(data("lossless.webp"), opts).unwrap();
    assert_eq!(doc.pages().unwrap().len(), 1);
    assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 1);
}

/// A little-endian TIFF of one `size`×`size` gray page (0 is black), `bits`
/// a sample, in one tile of `tile` whose compressed bytes are `data`.
fn tiled_tiff(size: u32, bits: u32, tile: (u32, u32), comp: u32, data: &[u8]) -> Vec<u8> {
    let tags = [
        (256u16, size),
        (257, size),
        (258, bits),
        (259, comp),
        (262, 1),
        (277, 1),
        (322, tile.0),
        (323, tile.1),
        (324, 8),
        (325, data.len() as u32),
    ];
    let mut out = b"II*\0".to_vec();
    out.extend_from_slice(&(8 + data.len() as u32).to_le_bytes());
    out.extend_from_slice(data);
    out.extend_from_slice(&(tags.len() as u16).to_le_bytes());
    for (tag, value) in tags {
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&4u16.to_le_bytes()); // LONG
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&value.to_le_bytes());
    }
    out.extend_from_slice(&[0; 4]);
    out
}

#[test]
fn huge_tiff_tiles_are_a_limit_error() {
    // Both aborted or took 2 GB for an 8×8 page (#300).
    for tile in [(1 << 20, 0xFFFF_FFF0), (1 << 20, 16_000)] {
        for comp in [1, 4, 8] {
            let tiff = tiled_tiff(8, 1, tile, comp, &[0, 1, 0, 1]);
            let e = open(tiff, OpenOptions::default()).unwrap_err();
            assert!(
                matches!(e.kind, ErrorKind::Limit(_)),
                "{tile:?}, compression {comp}: {e}"
            );
        }
    }
    // A JPEG makes 8 bits a sample whatever the tags say, so one bit a
    // sample is refused before it is decoded at eight times the size.
    let e = open(
        tiled_tiff(8, 1, (40_000, 40_000), 7, &[]),
        OpenOptions::default(),
    )
    .unwrap_err();
    assert!(e.to_string().contains("not 8-bit"), "{e}");
}

#[test]
fn tiff_tile_larger_than_its_image_decodes() {
    // An 8×8 page in a 256×256 tile: left half white, right half black.
    let mut plain = Vec::new();
    for _ in 0..8 {
        plain.push(0xF0);
        plain.resize(plain.len() + 31, 0);
    }
    let flate = miniz_oxide::deflate::compress_to_vec_zlib(&plain, 6);
    // Group 4: a first row of 0 white and 4 black, then seven the same.
    let bits = format!("001{}{}1{}", "00110101", "011", "111".repeat(7));
    let fax: Vec<u8> = bits
        .as_bytes()
        .chunks(8)
        .map(|c| {
            let byte = c.iter().fold(0u8, |b, bit| (b << 1) | (bit - b'0'));
            byte << (8 - c.len())
        })
        .collect();
    for (comp, data) in [(1, &plain), (4, &fax), (8, &flate)] {
        let tiff = tiled_tiff(8, 1, (256, 256), comp, data);
        let doc = open(tiff, OpenOptions::default()).unwrap();
        let p = doc.render_page(0, &RenderOptions::default()).unwrap();
        let (w, h) = (p.width as usize, p.height as usize);
        for y in [h / 8, h * 7 / 8] {
            for (x, v) in [(w / 4, 255), (w * 3 / 4, 0)] {
                assert_eq!(p.data[y * p.stride + x * 4], v, "compression {comp}");
            }
        }
    }
}
