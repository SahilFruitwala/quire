//! `Document::place_image` into page content, checked by rendering.
#![allow(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::panic
)]

use quire_pdf::content::Op;
use quire_pdf::{
    Dict, Document, ImageFit, ImageStamp, Name, Object, OpenOptions, Rect, RenderOptions,
    SaveOptions, Stream, StreamData,
};

fn blank() -> Document {
    let mut doc = Document::empty(OpenOptions::default());
    doc.insert_blank_page(0, Some((300.0, 200.0))).unwrap();
    doc
}

fn reopen(doc: &Document) -> Document {
    let bytes = doc.save(&SaveOptions::default()).unwrap();
    Document::open(
        bytes,
        OpenOptions {
            strict: true,
            ..OpenOptions::default()
        },
    )
    .unwrap()
}

/// An opaque black RGB PNG, `w × h` (CRCs aren't checked).
fn black_png(w: u32, h: u32) -> Vec<u8> {
    let mut raw = Vec::new();
    for _ in 0..h {
        raw.push(0);
        raw.extend(std::iter::repeat_n(0u8, (w * 3) as usize));
    }
    let chunk = |o: &mut Vec<u8>, k: &[u8], b: &[u8]| {
        o.extend_from_slice(&(b.len() as u32).to_be_bytes());
        o.extend_from_slice(k);
        o.extend_from_slice(b);
        o.extend_from_slice(&[0; 4]);
    };
    let mut o = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = w.to_be_bytes().to_vec();
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(&mut o, b"IHDR", &ihdr);
    chunk(&mut o, b"IDAT", &quire_pdf::flate::deflate_zlib(&raw));
    chunk(&mut o, b"IEND", &[]);
    o
}

/// Dark pixels in `r` (displayed, top-left origin) at 72 dpi.
fn dark(doc: &Document, r: Rect) -> usize {
    let px = doc.render_page(0, &RenderOptions::default()).unwrap();
    let mut n = 0;
    for y in r.y0 as u32..r.y1 as u32 {
        for x in r.x0 as u32..r.x1 as u32 {
            let at = y as usize * px.stride + x as usize * 4;
            if px.data[at] < 128 {
                n += 1;
            }
        }
    }
    n
}

/// Place a black image filling (20, 30)–(120, 90) over page content `ops`.
fn placed_over(ops: &[Op]) -> Document {
    let mut doc = blank();
    let page = doc.page_tree().unwrap().pages[0].clone();
    doc.set_page_ops(page.id, ops).unwrap();
    doc.place_image(
        0,
        &black_png(10, 6),
        Rect::new(20.0, 30.0, 120.0, 90.0),
        &ImageStamp {
            fit: ImageFit::Fill,
            ..ImageStamp::default()
        },
    )
    .unwrap();
    reopen(&doc)
}

fn assert_in_box(doc: &Document) {
    // The 100 × 60 box is (nearly) all dark; nothing outside it is.
    assert!(dark(doc, Rect::new(21.0, 31.0, 119.0, 89.0)) >= 98 * 58);
    let all = dark(doc, Rect::new(0.0, 0.0, 300.0, 200.0));
    let inside = dark(doc, Rect::new(19.0, 29.0, 121.0, 91.0));
    assert_eq!(all, inside);
}

#[test]
fn a_cm_left_open_by_the_page_does_not_move_the_image() {
    // As Google Docs and pdfkit write: a transform outside any q.
    let doc = placed_over(&[Op::new(
        b"cm",
        [0.5, 0.0, 0.0, 0.5, 150.0, 0.0].map(Object::Real).to_vec(),
    )]);
    assert_in_box(&doc);
}

#[test]
fn a_clip_left_open_by_the_page_does_not_hide_the_image() {
    let n = |v: f64| Object::Real(v);
    let doc = placed_over(&[
        Op::new(b"re", vec![n(250.0), n(0.0), n(10.0), n(10.0)]),
        Op::new(b"W", vec![]),
        Op::new(b"n", vec![]),
    ]);
    assert_in_box(&doc);
}

#[test]
fn an_unbalanced_q_and_open_text_object_are_closed() {
    let n = |v: f64| Object::Real(v);
    let doc = placed_over(&[
        Op::new(b"cm", vec![n(2.0), n(0.0), n(0.0), n(2.0), n(0.0), n(0.0)]),
        Op::new(b"q", vec![]),
        Op::new(b"cm", vec![n(0.5), n(0.0), n(0.0), n(0.5), n(0.0), n(0.0)]),
        Op::new(b"BT", vec![]),
    ]);
    assert_in_box(&doc);
}

/// A 300 × 200 page whose content opens marked content for a hidden
/// optional content group, fills the page inside it, and never closes it.
fn hidden_layer_left_open() -> Document {
    let body = "/OC /oc1 BDC 0 0 300 200 re f";
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R] /D << /OFF [5 0 R] >> >> >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R /Resources << /Properties << /oc1 5 0 R >> >> >>".to_string(),
        format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()),
        "<< /Type /OCG /Name (hidden) >>".to_string(),
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(b"xref\n0 6\n0000000000 65535 f \n");
    for off in offsets {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!("trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
    );
    Document::open(out, OpenOptions::default()).unwrap()
}

#[test]
fn a_hidden_layer_left_open_by_the_page_does_not_hide_the_image() {
    let mut doc = hidden_layer_left_open();
    // The layer is off: the page draws nothing.
    assert_eq!(dark(&doc, Rect::new(0.0, 0.0, 300.0, 200.0)), 0);
    doc.place_image(
        0,
        &black_png(10, 6),
        Rect::new(20.0, 30.0, 120.0, 90.0),
        &ImageStamp {
            fit: ImageFit::Fill,
            ..ImageStamp::default()
        },
    )
    .unwrap();
    assert_in_box(&reopen(&doc));
}

#[test]
fn the_page_keeps_its_content_stream() {
    let mut doc = blank();
    let body = quire_pdf::flate::deflate_zlib(b"0 0 10 10 re f");
    let mut dict = Dict::new();
    dict.insert(
        Name::from("Filter"),
        Object::Name(Name::from("FlateDecode")),
    );
    let original = doc
        .add(Object::Stream(Box::new(Stream {
            dict,
            data: StreamData::Owned {
                bytes: body.clone(),
                encoded: true,
            },
        })))
        .unwrap();
    let page = doc.pages().unwrap()[0].clone();
    let mut pd = page.dict.clone();
    pd.insert(Name::from("Contents"), Object::Ref(original));
    doc.set(page.id, Object::Dict(pd));
    doc.place_image(
        0,
        &black_png(10, 6),
        Rect::new(20.0, 30.0, 120.0, 90.0),
        &ImageStamp::default(),
    )
    .unwrap();

    // The same object, and after a save the same encoded bytes.
    for (doc, same_ids) in [(&doc, true), (&reopen(&doc), false)] {
        let page = doc.pages().unwrap()[0].clone();
        let Some(Object::Array(contents)) = page.dict.get(b"Contents") else {
            panic!("{:?}", page.dict.get(b"Contents"));
        };
        assert_eq!(contents.len(), 3);
        if same_ids {
            assert_eq!(contents[1], Object::Ref(original));
        }
        let Ok(Object::Stream(s)) = doc.resolve(&contents[1]) else {
            panic!("not a stream");
        };
        assert_eq!(doc.raw(s).unwrap(), body);
    }
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!(
        "{}/tests/data/images/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

/// The RGB pixel at displayed (x, y), 72 dpi.
fn px(doc: &Document, x: usize, y: usize) -> [u8; 3] {
    let p = doc.render_page(0, &RenderOptions::default()).unwrap();
    let at = y * p.stride + x * 4;
    [p.data[at], p.data[at + 1], p.data[at + 2]]
}

/// Each image dictionary drawn on page 0 (after a strict reopen).
fn placed_images(doc: &Document) -> Vec<quire_pdf::Dict> {
    let page = doc.page_tree().unwrap().pages[0].clone();
    let res = doc.resolve(page.dict.get(b"Resources").unwrap()).unwrap();
    let xo = doc
        .resolve(res.as_dict().unwrap().get(b"XObject").unwrap())
        .unwrap()
        .as_dict()
        .unwrap()
        .clone();
    xo.iter()
        .map(|(_, v)| match doc.resolve(v).unwrap() {
            Object::Stream(s) => s.dict.clone(),
            _ => panic!("not a stream"),
        })
        .collect()
}

fn close(a: [u8; 3], b: [u8; 3]) -> bool {
    a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 8)
}

#[test]
fn gif_with_transparency_and_tiff_are_placed() {
    // D229: the formats `images_to_pdf` reads, written as Flate. Both
    // fixtures are 37 × 23; drawn 1 pt per pixel at the page's top left.
    let mut doc = blank();
    let at = |x: f64| Rect::new(x, 0.0, x + 37.0, 23.0);
    let opts = ImageStamp {
        fit: ImageFit::Fill,
        ..ImageStamp::default()
    };
    doc.place_image(0, &fixture("trans-interlaced.gif"), at(0.0), &opts)
        .unwrap();
    doc.place_image(0, &fixture("rgb-lzw.tif"), at(100.0), &opts)
        .unwrap();
    let doc = reopen(&doc);
    let dicts = placed_images(&doc);
    assert_eq!(dicts.len(), 2);
    for d in &dicts {
        assert_eq!(
            d.get(b"Filter"),
            Some(&Object::Name(quire_pdf::Name::from("FlateDecode")))
        );
    }
    assert_eq!(
        dicts.iter().filter(|d| d.get(b"SMask").is_some()).count(),
        1
    );
    // GIF: an opaque corner pixel, and a transparent one showing the page.
    assert!(close(px(&doc, 0, 0), [28, 6, 2]), "{:?}", px(&doc, 0, 0));
    assert!(
        close(px(&doc, 25, 14), [255, 255, 255]),
        "{:?}",
        px(&doc, 25, 14)
    );
    // TIFF: its middle pixel.
    assert!(
        close(px(&doc, 118, 11), [127, 127, 198]),
        "{:?}",
        px(&doc, 118, 11)
    );
}

#[test]
fn image_info_reads_what_place_image_places() {
    use quire_pdf::{ImageFormat, image_info};
    for (f, format) in [
        ("trans-interlaced.gif", ImageFormat::Gif),
        ("rgb-lzw.tif", ImageFormat::Tiff),
        ("multi.tif", ImageFormat::Tiff),
        ("rgb24.bmp", ImageFormat::Bmp),
        ("lossless.webp", ImageFormat::Webp),
    ] {
        let i = image_info(&fixture(f)).unwrap();
        assert_eq!((i.format, i.orientation), (format, 1), "{f}");
        let mut doc = blank();
        doc.place_image(
            0,
            &fixture(f),
            Rect::new(0.0, 0.0, 300.0, 200.0),
            &ImageStamp::default(),
        )
        .unwrap();
        let d = &placed_images(&reopen(&doc))[0];
        let n = |k: &[u8]| d.get(k).and_then(Object::as_integer).unwrap() as u32;
        assert_eq!((i.width, i.height), (n(b"Width"), n(b"Height")), "{f}");
    }
}
