//! The drawing API (#139): paths, colours, line style, clipping,
//! transparency, images and text into page content.
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]

use quire_pdf::{
    AnnotFlatten, Color, Dict, Document, DrawFont, DrawMode, Drawing, ErrorKind, FillRule,
    FlattenOptions, ImageFit, ImageStamp, Name, ObjId, Object, OpenOptions, Pixmap, Rect,
    RenderOptions, SaveOptions, SearchOptions, StampMode, Stream, StreamData, TextOptions,
};

fn font(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/data/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// A document with one blank 300 × 200 page.
fn blank() -> Document {
    let mut doc = Document::empty(OpenOptions::default());
    doc.insert_blank_page(0, Some((300.0, 200.0))).unwrap();
    doc
}

/// A one-page document whose content is `body`, with page dictionary
/// extras `extra`.
fn with_content(body: &str, extra: &str) -> Document {
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R {extra} >>"),
        format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()),
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(b"xref\n0 5\n0000000000 65535 f \n");
    for off in offsets {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!("trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
    );
    Document::open(out, OpenOptions::default()).unwrap()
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

fn render(doc: &Document) -> Pixmap {
    doc.render_page(0, &RenderOptions::default()).unwrap()
}

/// RGB at displayed pixel (`x`, `y`) at 72 dpi.
fn at(px: &Pixmap, x: u32, y: u32) -> [u8; 3] {
    let i = y as usize * px.stride + x as usize * 4;
    [px.data[i], px.data[i + 1], px.data[i + 2]]
}

fn near(a: [u8; 3], b: [u8; 3]) -> bool {
    a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 8)
}

const RED: Color = Color::Rgb(1.0, 0.0, 0.0);
const WHITE: [u8; 3] = [255, 255, 255];

#[test]
fn rect_is_drawn_y_down_from_the_top_left() {
    let mut doc = blank();
    let mut d = Drawing::new();
    d.fill_color(RED)
        .rect(10.0, 20.0, 50.0, 30.0)
        .fill(FillRule::NonZero);
    doc.draw(0, &d, DrawMode::Append).unwrap();
    let px = render(&reopen(&doc));
    assert!(near(at(&px, 30, 30), [255, 0, 0]));
    assert!(near(at(&px, 30, 15), WHITE));
    assert!(near(at(&px, 30, 55), WHITE));
    // Bottom half of the page is untouched.
    assert!(near(at(&px, 30, 180), WHITE));
}

#[test]
fn upright_on_a_rotated_page() {
    // Displayed 200 wide × 300 tall.
    let mut doc = with_content("", "/Rotate 90");
    let mut d = Drawing::new();
    d.fill_color(RED)
        .rect(0.0, 0.0, 40.0, 20.0)
        .fill(FillRule::NonZero);
    doc.draw(0, &d, DrawMode::Append).unwrap();
    let px = render(&doc);
    assert_eq!((px.width, px.height), (200, 300));
    assert!(near(at(&px, 35, 5), [255, 0, 0]));
    assert!(near(at(&px, 5, 35), WHITE));
}

#[test]
fn a_cm_the_page_leaves_open_does_not_move_the_drawing() {
    let mut doc = with_content("0.5 0 0 0.5 0 0 cm 0 0 1 rg 0 0 10 10 re f", "");
    let mut d = Drawing::new();
    d.fill_color(RED)
        .rect(100.0, 100.0, 50.0, 50.0)
        .fill(FillRule::NonZero);
    doc.draw(0, &d, DrawMode::Append).unwrap();
    let px = render(&doc);
    assert!(near(at(&px, 125, 125), [255, 0, 0]));
}

#[test]
fn modes_append_behind_replace() {
    let body = "0 0 1 rg 0 0 300 200 re f";
    // Append: on top of the blue page.
    let mut d = Drawing::new();
    d.fill_color(RED)
        .rect(10.0, 10.0, 20.0, 20.0)
        .fill(FillRule::NonZero);
    let mut a = with_content(body, "");
    a.draw(0, &d, DrawMode::Append).unwrap();
    assert!(near(at(&render(&a), 20, 20), [255, 0, 0]));
    // Behind: hidden under the blue page.
    let mut b = with_content(body, "");
    b.draw(0, &d, DrawMode::Behind).unwrap();
    assert!(near(at(&render(&b), 20, 20), [0, 0, 255]));
    // Replace: the blue is gone.
    let mut r = with_content(body, "");
    r.draw(0, &d, DrawMode::Replace).unwrap();
    let px = render(&reopen(&r));
    assert!(near(at(&px, 20, 20), [255, 0, 0]));
    assert!(near(at(&px, 100, 100), WHITE));
}

#[test]
fn stroke_style_clip_and_even_odd() {
    let mut doc = blank();
    let mut d = Drawing::new();
    // A thick stroked line across the top.
    d.stroke_color(Color::Gray(0.0))
        .line_width(10.0)
        .line_cap(2)
        .line_join(1)
        .miter_limit(4.0)
        .dash(&[], 0.0)
        .move_to(20.0, 20.0)
        .line_to(120.0, 20.0)
        .stroke();
    // Clipped to the left half of a square.
    d.save()
        .rect(150.0, 10.0, 25.0, 50.0)
        .clip(FillRule::NonZero)
        .fill_color(RED)
        .rect(150.0, 10.0, 50.0, 50.0)
        .fill(FillRule::NonZero)
        .restore();
    // Even-odd: a square with a hole.
    d.fill_color(Color::Cmyk(0.0, 0.0, 0.0, 1.0))
        .rect(20.0, 100.0, 60.0, 60.0)
        .rect(40.0, 120.0, 20.0, 20.0)
        .fill(FillRule::EvenOdd);
    doc.draw(0, &d, DrawMode::Append).unwrap();
    let px = render(&reopen(&doc));
    assert!(at(&px, 70, 20)[0] < 40);
    assert!(at(&px, 70, 30)[0] > 200);
    assert!(near(at(&px, 160, 30), [255, 0, 0]));
    assert!(near(at(&px, 190, 30), WHITE));
    assert!(at(&px, 25, 105)[0] < 60);
    assert!(near(at(&px, 50, 130), WHITE));
}

#[test]
fn curves_and_transforms() {
    let mut doc = blank();
    let mut d = Drawing::new();
    // A circle-ish shape of radius 20 at (50, 50), drawn at the origin and
    // translated.
    let k = 0.552_284_7 * 20.0;
    d.save()
        .transform([1.0, 0.0, 0.0, 1.0, 50.0, 50.0])
        .fill_color(Color::Rgb(0.0, 0.5, 0.0))
        .move_to(20.0, 0.0)
        .curve_to(20.0, k, k, 20.0, 0.0, 20.0)
        .curve_to(-k, 20.0, -20.0, k, -20.0, 0.0)
        .curve_to(-20.0, -k, -k, -20.0, 0.0, -20.0)
        .curve_to(k, -20.0, 20.0, -k, 20.0, 0.0)
        .close()
        .fill(FillRule::NonZero)
        .restore();
    doc.draw(0, &d, DrawMode::Append).unwrap();
    let px = render(&doc);
    assert!(near(at(&px, 50, 50), [0, 128, 0]));
    assert!(near(at(&px, 50, 35), [0, 128, 0]));
    assert!(near(at(&px, 34, 34), WHITE));
}

#[test]
fn opacity_and_blend_mode_add_graphics_states() {
    let mut doc = blank();
    let mut d = Drawing::new();
    d.opacity(0.5, 1.0)
        .fill_color(Color::Gray(0.0))
        .rect(10.0, 10.0, 50.0, 50.0)
        .fill(FillRule::NonZero)
        .blend_mode("Multiply")
        .opacity(0.5, 1.0);
    doc.draw(0, &d, DrawMode::Append).unwrap();
    let px = render(&doc);
    let g = at(&px, 30, 30)[0];
    assert!((110..=145).contains(&g), "{g}");
    let page = doc.pages().unwrap()[0].clone();
    let res = doc
        .get_key(&page.dict, b"Resources")
        .unwrap()
        .as_dict()
        .unwrap()
        .clone();
    let gs = doc
        .get_key(&res, b"ExtGState")
        .unwrap()
        .as_dict()
        .unwrap()
        .clone();
    // The two identical opacity states are one resource.
    assert_eq!(gs.len(), 2);
}

#[test]
fn text_in_standard_and_embedded_fonts() {
    let mut doc = blank();
    let f = doc.add_font(&font("text-latin.ttf"), 0).unwrap();
    let mut d = Drawing::new();
    d.fill_color(Color::Gray(0.0))
        .text(10.0, 40.0, "Hello", DrawFont::default(), 24.0)
        .text(10.0, 100.0, "Привет\nмир", DrawFont::Embedded(f), 24.0);
    let r = doc.draw(0, &d, DrawMode::Append).unwrap();
    assert_eq!(r.missing, 0);
    let doc = reopen(&doc);
    let t = doc.page_text(0, &TextOptions::default()).unwrap().text();
    assert!(t.contains("Hello"), "{t}");
    assert!(t.contains("Привет мир"), "{t}");
    // Upright: ink above the embedded line's baseline, none below its
    // descent (Helvetica isn't drawn without substitute fonts).
    let px = render(&doc);
    let ink = |y0: u32, y1: u32| {
        (y0..y1)
            .flat_map(|y| (10..80).map(move |x| (x, y)))
            .filter(|&(x, y)| at(&px, x, y)[0] < 128)
            .count()
    };
    assert!(ink(82, 100) > 50);
    assert_eq!(ink(106, 120), 0);
}

#[test]
fn text_reports_missing_characters() {
    let mut doc = blank();
    let mut d = Drawing::new();
    d.text(10.0, 40.0, "a→b", DrawFont::default(), 12.0);
    assert_eq!(doc.draw(0, &d, DrawMode::Append).unwrap().missing, 1);
}

/// An opaque RGB PNG, `w × h`, red on the left half (CRCs aren't checked).
fn png(w: u32, h: u32) -> Vec<u8> {
    let mut raw = Vec::new();
    for _ in 0..h {
        raw.extend([0]);
        for x in 0..w {
            raw.extend_from_slice(if x < w / 2 {
                &[255, 0, 0]
            } else {
                &[0, 0, 255]
            });
        }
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
    chunk(&mut o, b"IDAT", &zlib(&raw));
    chunk(&mut o, b"IEND", &[]);
    o
}

/// Stored (uncompressed) zlib.
fn zlib(data: &[u8]) -> Vec<u8> {
    let mut o = vec![0x78, 0x01];
    let chunks: Vec<&[u8]> = data.chunks(65_535).collect();
    for (i, c) in chunks.iter().enumerate() {
        o.push(u8::from(i + 1 == chunks.len()));
        let n = c.len() as u16;
        o.extend_from_slice(&n.to_le_bytes());
        o.extend_from_slice(&(!n).to_le_bytes());
        o.extend_from_slice(c);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &x in data {
        a = (a + u32::from(x)) % 65_521;
        b = (b + a) % 65_521;
    }
    o.extend_from_slice(&((b << 16) | a).to_be_bytes());
    o
}

#[test]
fn images_are_upright_and_stored_once() {
    let mut doc = blank();
    let img = png(20, 10);
    let mut d = Drawing::new();
    d.image(&img, Rect::new(10.0, 10.0, 90.0, 50.0), ImageFit::Fill)
        .image(&img, Rect::new(110.0, 10.0, 190.0, 50.0), ImageFit::Contain);
    doc.draw(0, &d, DrawMode::Append).unwrap();
    let doc = reopen(&doc);
    let px = render(&doc);
    assert!(near(at(&px, 20, 30), [255, 0, 0]));
    assert!(near(at(&px, 80, 30), [0, 0, 255]));
    assert!(near(at(&px, 30, 5), WHITE));
    let images = doc
        .object_ids()
        .into_iter()
        .filter(|&id| {
            matches!(doc.get(id), Ok(Object::Stream(s))
                if matches!(s.dict.get(b"Subtype"), Some(Object::Name(n)) if n.as_bytes() == b"Image"))
        })
        .count();
    assert_eq!(images, 1);
}

#[test]
fn unbalanced_saves_are_closed() {
    let mut doc = blank();
    let mut d = Drawing::new();
    d.save().save().fill_color(RED);
    doc.draw(0, &d, DrawMode::Append).unwrap();
    let mut d = Drawing::new();
    d.rect(0.0, 0.0, 10.0, 10.0).fill(FillRule::NonZero);
    doc.draw(0, &d, DrawMode::Append).unwrap();
    // The second drawing isn't red: the first one's state was closed.
    assert!(near(at(&render(&doc), 5, 5), [0, 0, 0]));
}

type Case = Box<dyn Fn(&mut Drawing)>;

#[test]
fn bad_drawings_are_refused() {
    let cases: Vec<Case> = vec![
        Box::new(|d| {
            d.fill(FillRule::NonZero);
        }),
        Box::new(|d| {
            d.line_to(1.0, 1.0).stroke();
        }),
        Box::new(|d| {
            d.move_to(0.0, 0.0).fill_color(RED);
        }),
        Box::new(|d| {
            d.rect(0.0, 0.0, 1.0, 1.0);
        }),
        Box::new(|d| {
            d.restore();
        }),
        Box::new(|d| {
            d.fill_color(Color::Rgb(2.0, 0.0, 0.0));
        }),
        Box::new(|d| {
            d.blend_mode("Plus");
        }),
        Box::new(|d| {
            d.opacity(1.5, 1.0);
        }),
        Box::new(|d| {
            d.line_width(-1.0);
        }),
        Box::new(|d| {
            d.line_cap(3);
        }),
        Box::new(|d| {
            d.miter_limit(0.5);
        }),
        Box::new(|d| {
            d.dash(&[0.0, 0.0], 0.0);
        }),
        Box::new(|d| {
            d.move_to(f64::NAN, 0.0);
        }),
        Box::new(|d| {
            d.text(0.0, 0.0, "x", DrawFont::default(), 0.0);
        }),
        Box::new(|d| {
            d.text(0.0, 0.0, "x", DrawFont::Standard("Arial".into()), 12.0);
        }),
        Box::new(|d| {
            d.image(
                b"not an image",
                Rect::new(0.0, 0.0, 10.0, 10.0),
                ImageFit::Fill,
            );
        }),
        // A good image, then a bad one: the first isn't left behind.
        Box::new(|d| {
            d.image(&png(4, 4), Rect::new(0.0, 0.0, 10.0, 10.0), ImageFit::Fill)
                .text(0.0, 50.0, "x", DrawFont::default(), 12.0)
                .image(
                    b"not an image",
                    Rect::new(0.0, 0.0, 10.0, 10.0),
                    ImageFit::Fill,
                );
        }),
        Box::new(|d| {
            for _ in 0..29 {
                d.save();
            }
        }),
    ];
    for (i, f) in cases.iter().enumerate() {
        let mut doc = blank();
        let before = doc.save(&SaveOptions::default()).unwrap();
        let mut d = Drawing::new();
        f(&mut d);
        let e = doc.draw(0, &d, DrawMode::Append).unwrap_err();
        assert!(
            matches!(e.kind, ErrorKind::InvalidArgument | ErrorKind::Unsupported),
            "case {i}: {e:?}"
        );
        // Nothing changed.
        assert_eq!(
            doc.save(&SaveOptions::default()).unwrap(),
            before,
            "case {i}"
        );
    }
    assert!(blank().draw(1, &Drawing::new(), DrawMode::Append).is_err());
}

fn stream(dict: Dict, bytes: Vec<u8>, encoded: bool) -> Object {
    Object::Stream(Box::new(Stream {
        dict,
        data: StreamData::Owned { bytes, encoded },
    }))
}

fn add_stream(doc: &mut Document, body: &str) -> ObjId {
    doc.add(stream(Dict::new(), body.into(), false)).unwrap()
}

fn set_contents(doc: &mut Document, index: usize, contents: Object) {
    let page = doc.pages().unwrap()[index].id;
    let mut dict = doc.get(page).unwrap().as_dict().unwrap().clone();
    dict.insert(Name::from("Contents"), contents);
    doc.set(page, Object::Dict(dict));
}

/// The references in the `/Contents` array of page `index`.
fn content_ids(doc: &Document, index: usize) -> Vec<ObjId> {
    let page = doc.pages().unwrap()[index].clone();
    let Some(Object::Array(a)) = page.dict.get(b"Contents") else {
        panic!("{:?}", page.dict.get(b"Contents"));
    };
    a.iter().map(|o| o.as_ref_id().unwrap()).collect()
}

fn raw(doc: &Document, id: ObjId) -> Vec<u8> {
    let Ok(Object::Stream(s)) = doc.get(id) else {
        panic!("{id:?} is not a stream");
    };
    doc.raw(s).unwrap().to_vec()
}

/// A red 50 × 50 square at (100, 100).
fn red_square() -> Drawing {
    let mut d = Drawing::new();
    d.fill_color(RED)
        .rect(100.0, 100.0, 50.0, 50.0)
        .fill(FillRule::NonZero);
    d
}

/// The red square is where it was asked for, and not around it.
fn assert_red_square(px: &Pixmap) {
    for (x, y) in [(102, 102), (125, 125), (147, 147)] {
        assert!(near(at(px, x, y), [255, 0, 0]), "{x},{y}");
    }
    for (x, y) in [(97, 125), (153, 125), (125, 97), (125, 153)] {
        assert!(near(at(px, x, y), WHITE), "{x},{y}");
    }
}

#[test]
fn append_keeps_the_original_content_stream() {
    let mut doc = blank();
    let packed = quire_pdf::flate::deflate_zlib(b"0 0 1 rg 0 0 40 40 re f");
    let mut dict = Dict::new();
    dict.insert(
        Name::from("Filter"),
        Object::Name(Name::from("FlateDecode")),
    );
    let original = doc.add(stream(dict, packed.clone(), true)).unwrap();
    set_contents(&mut doc, 0, Object::Ref(original));
    doc.draw(0, &red_square(), DrawMode::Append).unwrap();

    let ids = content_ids(&doc, 0);
    assert_eq!(ids.len(), 3);
    assert_eq!(ids[1], original);
    assert_eq!(raw(&doc, original), packed);
    // A save copies it, still encoded.
    let saved = reopen(&doc);
    let ids = content_ids(&saved, 0);
    assert_eq!(ids.len(), 3);
    assert_eq!(raw(&saved, ids[1]), packed);
    let px = render(&saved);
    assert_red_square(&px);
    assert!(near(at(&px, 20, 180), [0, 0, 255]));
}

#[test]
fn split_content_is_kept_in_order_and_closed() {
    let mut doc = blank();
    // A bare cm, an unbalanced q and an open text object, one per stream.
    let parts = [
        "0.5 0 0 0.5 0 0 cm 0 0 1 rg 0 0 40 40 re f",
        "q 1 0 0 1 40 40 cm",
        "BT",
    ]
    .map(|body| add_stream(&mut doc, body));
    set_contents(&mut doc, 0, Object::Array(parts.map(Object::Ref).to_vec()));
    doc.draw(0, &red_square(), DrawMode::Append).unwrap();
    let ids = content_ids(&doc, 0);
    assert_eq!(ids.len(), 5);
    assert_eq!(ids[1..4], parts);
    let px = render(&reopen(&doc));
    assert_red_square(&px);
    assert!(near(at(&px, 10, 190), [0, 0, 255]));
}

#[test]
fn content_that_would_take_in_the_drawing_is_rewritten() {
    for body in [
        // An unterminated string, also after a Q of the content's own.
        "0 0 1 rg (abc",
        "q Q (abc",
        "0 0 1 rg <41",
        "0 0 1 rg [1 2",
        "<< /A 1",
        "BI /W 1 /H 1 /CS /G /BPC 8 ID x",
        // Operands left over.
        "0.5 0 0 0.5 0 0 cm 5 5",
    ] {
        let mut doc = with_content(body, "");
        doc.draw(0, &red_square(), DrawMode::Append).unwrap();
        let page = doc.pages().unwrap()[0].clone();
        assert!(
            matches!(page.dict.get(b"Contents"), Some(Object::Ref(_))),
            "{body}"
        );
        assert_red_square(&render(&reopen(&doc)));
    }
}

#[test]
fn a_shared_contents_array_is_not_changed() {
    let mut doc = blank();
    doc.insert_blank_page(1, Some((300.0, 200.0))).unwrap();
    let square = add_stream(&mut doc, "0 0 1 rg 0 0 40 40 re f");
    let array = Object::Array(vec![Object::Ref(square)]);
    let shared = doc.add(array.clone()).unwrap();
    set_contents(&mut doc, 0, Object::Ref(shared));
    set_contents(&mut doc, 1, Object::Ref(shared));
    doc.draw(0, &red_square(), DrawMode::Append).unwrap();

    assert_eq!(content_ids(&doc, 0)[1], square);
    assert_eq!(doc.get(shared).unwrap(), &array);
    let pages = doc.pages().unwrap();
    assert_eq!(pages[1].dict.get(b"Contents"), Some(&Object::Ref(shared)));
    assert_eq!(raw(&doc, square), b"0 0 1 rg 0 0 40 40 re f");
    let saved = reopen(&doc);
    assert_red_square(&render(&saved));
    let other = saved.render_page(1, &RenderOptions::default()).unwrap();
    assert!(near(at(&other, 125, 125), WHITE));
    assert!(near(at(&other, 20, 180), [0, 0, 255]));
}

#[test]
fn drawing_twice_shows_both() {
    let mut doc = with_content("0 0 1 rg 0 0 40 40 re f", "");
    doc.draw(0, &red_square(), DrawMode::Append).unwrap();
    let mut d = Drawing::new();
    d.fill_color(Color::Gray(0.0))
        .rect(200.0, 20.0, 30.0, 30.0)
        .fill(FillRule::NonZero);
    doc.draw(0, &d, DrawMode::Append).unwrap();
    let px = render(&reopen(&doc));
    assert_red_square(&px);
    assert!(near(at(&px, 215, 35), [0, 0, 0]));
    assert!(near(at(&px, 20, 180), [0, 0, 255]));
}

#[test]
fn redacting_after_drawing_removes_the_text_from_the_saved_file() {
    let mut doc = with_content(
        "BT /F1 12 Tf 20 180 Td (SECRETWORD) Tj ET",
        "/Resources << /Font << /F1 << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> >>",
    );
    doc.draw(0, &red_square(), DrawMode::Append).unwrap();
    // The text is still in the page's own stream, unencoded.
    assert!(raw(&doc, content_ids(&doc, 0)[1]).ends_with(b"(SECRETWORD) Tj ET"));
    let secret = |b: &[u8]| b.windows(10).any(|w| w == b"SECRETWORD");
    assert!(secret(&doc.save(&SaveOptions::default()).unwrap()));
    doc.redact(0, &[Rect::new(0.0, 5.0, 200.0, 30.0)]).unwrap();

    let bytes = doc.save(&SaveOptions::default()).unwrap();
    assert!(!secret(&bytes));
    let saved = Document::open(bytes, OpenOptions::default()).unwrap();
    for id in saved.object_ids() {
        if let Ok(Object::Stream(s)) = saved.get(id) {
            assert!(!secret(&saved.decoded(s).unwrap()), "{id:?}");
        }
    }
    assert_red_square(&render(&saved));
}

#[test]
fn flattening_after_drawing_keeps_both() {
    let mut doc = with_content("0 g 0 0 10 10 re f", "");
    let mut stamp = ImageStamp {
        fit: ImageFit::Fill,
        ..ImageStamp::default()
    };
    let image = png(4, 4);
    doc.place_image(0, &image, Rect::new(20.0, 20.0, 60.0, 60.0), &stamp)
        .unwrap();
    doc.place_image(0, &image, Rect::new(100.0, 20.0, 140.0, 60.0), &stamp)
        .unwrap();
    stamp.mode = StampMode::Annotation;
    doc.place_image(0, &image, Rect::new(180.0, 20.0, 220.0, 60.0), &stamp)
        .unwrap();
    let mut opts = FlattenOptions::default();
    opts.annotations = AnnotFlatten::All;
    doc.flatten_with(&opts).unwrap();
    // The flatten joins the drawing's wrap rather than wrapping again.
    assert_eq!(content_ids(&doc, 0).len(), 3);
    let px = render(&reopen(&doc));
    for x in [40, 120, 200] {
        assert!(near(at(&px, x - 10, 40), [255, 0, 0]), "{x}");
        assert!(near(at(&px, x + 10, 40), [0, 0, 255]), "{x}");
    }
    assert!(near(at(&px, 80, 40), WHITE));
    assert!(near(at(&px, 40, 100), WHITE));
}

#[test]
fn a_refused_append_leaves_the_page_as_it_was() {
    // A page object that is a stream: its dictionary reads as a page.
    let mut doc = with_content("0 0 10 10 re f", "");
    let page = doc.pages().unwrap()[0].clone();
    doc.set(page.id, stream(page.dict.clone(), Vec::new(), false));
    let objects = doc.object_ids().len();
    let e = doc.draw(0, &red_square(), DrawMode::Append).unwrap_err();
    assert_eq!(e.kind, ErrorKind::InvalidArgument);
    assert!(
        e.to_string().contains("page object is not a dictionary"),
        "{e}"
    );
    assert!(matches!(doc.get(page.id), Ok(Object::Stream(_))));
    assert_eq!(doc.object_ids().len(), objects);

    // Content that can't be decoded.
    let mut doc = blank();
    let mut dict = Dict::new();
    dict.insert(Name::from("Filter"), Object::Name(Name::from("NoSuch")));
    let bad = doc.add(stream(dict, b"x".to_vec(), true)).unwrap();
    set_contents(&mut doc, 0, Object::Ref(bad));
    assert!(doc.draw(0, &red_square(), DrawMode::Append).is_err());
    let page = doc.pages().unwrap()[0].clone();
    assert_eq!(page.dict.get(b"Contents"), Some(&Object::Ref(bad)));
}

#[test]
fn many_draws_on_a_page_share_one_stream() {
    let mut doc = blank();
    let packed = quire_pdf::flate::deflate_zlib(b"0 0 1 rg 0 0 40 40 re f");
    let mut dict = Dict::new();
    dict.insert(
        Name::from("Filter"),
        Object::Name(Name::from("FlateDecode")),
    );
    let original = doc.add(stream(dict, packed.clone(), true)).unwrap();
    set_contents(&mut doc, 0, Object::Ref(original));
    // Black 8 × 8 squares, ten to a row.
    let corner = |i: u32| (10 + 20 * (i % 10), 10 + 20 * (i / 10));
    for i in 0..20 {
        let (x, y) = corner(i);
        let mut d = Drawing::new();
        d.fill_color(Color::Gray(0.0))
            .rect(f64::from(x), f64::from(y), 8.0, 8.0)
            .fill(FillRule::NonZero);
        doc.draw(0, &d, DrawMode::Append).unwrap();
    }
    let ids = content_ids(&doc, 0);
    assert_eq!(ids.len(), 3);
    assert_eq!(ids[1], original);
    assert_eq!(raw(&doc, original), packed);
    let saved = reopen(&doc);
    let ids = content_ids(&saved, 0);
    assert_eq!(ids.len(), 3);
    assert_eq!(raw(&saved, ids[1]), packed);
    let px = render(&saved);
    for i in 0..20 {
        let (x, y) = corner(i);
        assert!(near(at(&px, x + 4, y + 4), [0, 0, 0]), "square {i}");
        assert!(near(at(&px, x + 14, y + 4), WHITE), "after square {i}");
    }
    assert!(near(at(&px, 20, 180), [0, 0, 255]));
}

#[test]
fn balanced_content_is_not_wrapped() {
    let mut doc = with_content("q 0.5 0 0 0.5 0 0 cm 0 0 1 rg 0 0 40 40 re f Q", "");
    let original = ObjId::new(4, 0);
    let before = raw(&doc, original);
    doc.draw(0, &red_square(), DrawMode::Append).unwrap();
    let ids = content_ids(&doc, 0);
    assert_eq!(ids.len(), 2);
    assert_eq!(ids[0], original);
    assert_eq!(raw(&doc, original), before);
    let px = render(&reopen(&doc));
    assert_red_square(&px);
    assert!(near(at(&px, 10, 190), [0, 0, 255]));
}

#[test]
fn content_that_changes_the_state_is_wrapped() {
    for body in [
        "q Q 0.5 0 0 0.5 0 0 cm",
        "Q q Q",
        "q BT Q",
        "/OC /X BDC q Q",
    ] {
        let mut doc = with_content(body, "");
        doc.draw(0, &red_square(), DrawMode::Append).unwrap();
        let ids = content_ids(&doc, 0);
        assert_eq!(ids.len(), 3, "{body}");
        assert_eq!(raw(&doc, ids[0]), b"q\n", "{body}");
        assert_red_square(&render(&reopen(&doc)));
    }
}

#[test]
fn a_stream_shared_by_two_pages_is_not_added_to() {
    let mut doc = blank();
    doc.insert_blank_page(1, Some((300.0, 200.0))).unwrap();
    // Balanced and not saved yet, so a draw merges it with its own.
    let body = "q 0 0 1 rg 0 0 40 40 re f Q";
    let square = add_stream(&mut doc, body);
    set_contents(&mut doc, 0, Object::Ref(square));
    set_contents(&mut doc, 1, Object::Ref(square));
    doc.draw(0, &red_square(), DrawMode::Append).unwrap();

    let ids = content_ids(&doc, 0);
    assert_eq!(ids.len(), 1);
    assert_ne!(ids[0], square);
    assert_eq!(raw(&doc, square), body.as_bytes());
    let pages = doc.pages().unwrap();
    assert_eq!(pages[1].dict.get(b"Contents"), Some(&Object::Ref(square)));
    let saved = reopen(&doc);
    let px = render(&saved);
    assert_red_square(&px);
    assert!(near(at(&px, 20, 180), [0, 0, 255]));
    let other = saved.render_page(1, &RenderOptions::default()).unwrap();
    assert!(near(at(&other, 125, 125), WHITE));
    assert!(near(at(&other, 20, 180), [0, 0, 255]));
}

/// Content that ends with a path under construction, or with a clip
/// waiting for its paint operator, as one stream or two (D243).
const OPEN_PATHS: [&[&str]; 6] = [
    &["40 40 m 200 40 l 200 100 l"],
    &["40 40 100 100 re W"],
    &["q 1 0 0 RG 40 40 m 200 40 l"],
    &["/P BMC q BT ET 40 40 m 200 40 l"],
    &["40 40 m 200 40 l", "200 100 l"],
    &["W"],
];

fn split(parts: &[&str]) -> Document {
    let mut doc = blank();
    let ids: Vec<Object> = parts
        .iter()
        .map(|body| Object::Ref(add_stream(&mut doc, body)))
        .collect();
    set_contents(&mut doc, 0, Object::Array(ids));
    doc
}

/// Two red squares, each painted by its own operator, so a clip set by the
/// first shows on the second.
fn two_marks() -> Drawing {
    let mut d = Drawing::new();
    d.fill_color(RED).stroke_color(RED);
    for x in [10.0, 70.0] {
        d.rect(x, 10.0, 50.0, 30.0).fill_stroke(FillRule::NonZero);
    }
    d
}

/// The squares of [`two_marks`] are fully `colour`, and the page is white
/// outside them and `others`.
fn assert_only_marks(doc: &Document, colour: [u8; 3], others: &[[u32; 4]], label: &str) {
    let px = render(&reopen(doc));
    let marks = [[10, 10, 60, 40], [70, 10, 120, 40]];
    for y in 0..200 {
        for x in 0..300 {
            let p = at(&px, x, y);
            if marks
                .iter()
                .any(|m| x > m[0] && x < m[2] - 1 && y > m[1] && y < m[3] - 1)
            {
                assert!(near(p, colour), "{label}: mark at {x},{y} is {p:?}");
            } else if !marks
                .iter()
                .chain(others)
                .any(|m| x + 2 >= m[0] && x < m[2] + 2 && y + 2 >= m[1] && y < m[3] + 2)
            {
                assert!(near(p, WHITE), "{label}: {x},{y} is {p:?}");
            }
        }
    }
}

#[test]
fn a_path_the_page_left_open_is_not_painted() {
    // Where each entry point's own mark goes.
    let other = [200, 10, 290, 40];
    let area = Rect::new(200.0, 10.0, 290.0, 40.0);
    for parts in OPEN_PATHS {
        let label = parts.join(" | ");
        let mut doc = split(parts);
        doc.draw(0, &two_marks(), DrawMode::Append).unwrap();
        assert_only_marks(&doc, [255, 0, 0], &[], &format!("draw {label}"));

        // Text, images and flattened appearances paint no path themselves,
        // so a drawing added after them shows whether one is left.
        let after = |mut doc: Document, what: &str| {
            doc.draw(0, &two_marks(), DrawMode::Append).unwrap();
            assert_only_marks(&doc, [255, 0, 0], &[other], &format!("{what} {label}"));
        };

        let mut doc = split(parts);
        doc.draw_text(0, "MARK", area, &quire_pdf::DrawTextOptions::default())
            .unwrap();
        after(doc, "draw_text");

        let mut doc = split(parts);
        doc.place_image(0, &png(4, 4), area, &ImageStamp::default())
            .unwrap();
        after(doc, "place_image");

        let mut doc = split(parts);
        let square = quire_pdf::AnnotKind::Square([205.0, 165.0, 280.0, 185.0]);
        doc.add_annotation(0, &quire_pdf::Annotation::new(square))
            .unwrap();
        let mut opts = FlattenOptions::default();
        opts.annotations = AnnotFlatten::All;
        doc.flatten_with(&opts).unwrap();
        after(doc, "flatten annotation");

        let mut doc = split(parts);
        let check = quire_pdf::NewFieldKind::Checkbox { checked: true };
        doc.add_field(0, &quire_pdf::NewField::new("a", check, area))
            .unwrap();
        doc.flatten(None).unwrap();
        after(doc, "flatten field");

        // The boxes are filled green.
        let mut doc = split(parts);
        let fill = quire_pdf::RedactOptions {
            fill: Some([0.0, 1.0, 0.0]),
        };
        let boxes = [
            Rect::new(10.0, 10.0, 60.0, 40.0),
            Rect::new(70.0, 10.0, 120.0, 40.0),
        ];
        doc.redact_with(0, &boxes, &fill).unwrap();
        assert_only_marks(&doc, [0, 255, 0], &[], &format!("redact {label}"));
    }
}

#[test]
fn an_open_path_adds_no_extra_stream() {
    // Drawing twice.
    let mut doc = split(OPEN_PATHS[0]);
    doc.draw(0, &red_square(), DrawMode::Append).unwrap();
    doc.draw(0, &red_square(), DrawMode::Append).unwrap();
    assert_eq!(content_ids(&doc, 0).len(), 3);
    assert_red_square(&render(&reopen(&doc)));

    let square = quire_pdf::AnnotKind::Square([205.0, 165.0, 280.0, 185.0]);
    let annot = quire_pdf::Annotation::new(square);
    let mut opts = FlattenOptions::default();
    opts.annotations = AnnotFlatten::All;

    // Flattening twice.
    let mut doc = split(OPEN_PATHS[0]);
    for _ in 0..2 {
        doc.add_annotation(0, &annot).unwrap();
        doc.flatten_with(&opts).unwrap();
        assert_eq!(content_ids(&doc, 0).len(), 3);
    }

    // An image drawn into the content, then a flatten.
    let mut doc = split(OPEN_PATHS[0]);
    let area = Rect::new(20.0, 20.0, 60.0, 60.0);
    doc.place_image(0, &png(4, 4), area, &ImageStamp::default())
        .unwrap();
    doc.add_annotation(0, &annot).unwrap();
    doc.flatten_with(&opts).unwrap();
    assert_eq!(content_ids(&doc, 0).len(), 3);
}

#[test]
fn content_without_an_open_path_is_written_as_before() {
    let square = "q\n1 0 0 -1 0 200 cm\n1 0 0 rg\n100 100 50 50 re\nf\nQ\n\n";
    for (body, before) in [
        (
            "q 0 0 1 rg 0 0 40 40 re f Q",
            "q 0 0 1 rg 0 0 40 40 re f Q\n\n",
        ),
        (
            "0 0 1 rg 0 0 40 40 re f",
            "q\n\n0 0 1 rg 0 0 40 40 re f\n\nQ\n",
        ),
        ("q 0 0 m 10 10 l S", "q\n\nq 0 0 m 10 10 l S\n\nQ\nQ\n"),
        ("0 0 40 40 re W n BT", "q\n\n0 0 40 40 re W n BT\n\nET\nQ\n"),
        (
            "/P BMC 0 0 m 1 1 l 2 2 3 3 v h B*",
            "q\n\n/P BMC 0 0 m 1 1 l 2 2 3 3 v h B*\n\nEMC\nQ\n",
        ),
    ] {
        let mut doc = with_content(body, "");
        doc.draw(0, &red_square(), DrawMode::Append).unwrap();
        let page = doc.pages().unwrap()[0].clone();
        let out = String::from_utf8(doc.page_content(&page).unwrap()).unwrap();
        assert_eq!(out, format!("{before}{square}"), "{body}");
    }
}

/// The corners of the box around the quads where `page` has `query`.
fn found(doc: &Document, query: &str) -> [f64; 4] {
    let text = doc.page_text(0, &TextOptions::default()).unwrap();
    let hits = text.search(query, &SearchOptions::default());
    assert_eq!(hits.len(), 1, "{query}: {}", text.text());
    let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for q in &hits[0] {
        for &(x, y) in q {
            b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
        }
    }
    b
}

#[test]
fn hidden_text_is_read_at_its_width_and_not_seen() {
    let body = "0.8 g 0 0 300 200 re f";
    for extra in ["", "/Rotate 90 /CropBox [20 10 260 190]"] {
        let mut doc = with_content(body, extra);
        let before = render(&doc);
        let mut d = Drawing::new();
        d.hidden_text(
            20.0,
            50.0,
            "Scanned words",
            DrawFont::default(),
            12.0,
            150.0,
        )
        .hidden_text(20.0, 90.0, "narrow", DrawFont::default(), 12.0, 25.0)
        // Nothing to stretch.
        .hidden_text(20.0, 120.0, "", DrawFont::default(), 12.0, 10.0);
        assert_eq!(doc.draw(0, &d, DrawMode::Append).unwrap().missing, 0);
        let doc = reopen(&doc);
        assert_eq!(render(&doc).data, before.data, "{extra}");
        for (query, x0, x1) in [("Scanned words", 20.0, 170.0), ("narrow", 20.0, 45.0)] {
            let b = found(&doc, query);
            assert!((b[0] - x0).abs() < 0.5 && (b[2] - x1).abs() < 0.5, "{b:?}");
        }
    }
}

#[test]
fn hidden_text_keeps_characters_its_font_lacks() {
    let mut doc = blank();
    let f = DrawFont::Embedded(doc.add_font(&font("text-latin.ttf"), 0).unwrap());
    let mut d = Drawing::new();
    d.text(10.0, 30.0, "日", f.clone(), 12.0)
        .hidden_text(10.0, 60.0, "日本 한글 a😀b", f.clone(), 12.0, 100.0)
        // In the order given: shown left to right, so read right to left.
        .hidden_text(10.0, 90.0, "םולש", f, 12.0, 60.0);
    // Only the text that is seen counts as missing.
    assert_eq!(doc.draw(0, &d, DrawMode::Append).unwrap().missing, 1);
    let doc = reopen(&doc);
    let b = found(&doc, "日本 한글 a😀b");
    assert!(
        (b[0] - 10.0).abs() < 0.5 && (b[2] - 110.0).abs() < 0.5,
        "{b:?}"
    );
    let b = found(&doc, "שלום");
    assert!((b[0] + b[2] - 80.0).abs() < 1.0, "{b:?}");
}

#[test]
fn text_after_hidden_text_is_seen() {
    let mut doc = blank();
    let f = doc.add_font(&font("text-latin.ttf"), 0).unwrap();
    let mut d = Drawing::new();
    d.fill_color(Color::Gray(0.0))
        .hidden_text(10.0, 40.0, "Unseen", DrawFont::Embedded(f), 24.0, 100.0)
        .text(10.0, 100.0, "Seen", DrawFont::Embedded(f), 24.0);
    doc.draw(0, &d, DrawMode::Append).unwrap();
    // And a later drawing's.
    let mut d = Drawing::new();
    d.text(10.0, 160.0, "Also", DrawFont::Embedded(f), 24.0);
    doc.draw(0, &d, DrawMode::Append).unwrap();
    let doc = reopen(&doc);
    let px = render(&doc);
    let ink = |y0: u32, y1: u32| {
        (y0..y1)
            .flat_map(|y| (10..110).map(move |x| (x, y)))
            .filter(|&(x, y)| at(&px, x, y)[0] < 128)
            .count()
    };
    assert_eq!(ink(20, 48), 0);
    assert!(ink(80, 108) > 50);
    assert!(ink(140, 168) > 50);
    assert!((found(&doc, "Unseen")[2] - 110.0).abs() < 0.5);
}

#[test]
fn hidden_text_needs_a_positive_width() {
    for width in [0.0, -1.0, f64::NAN, f64::INFINITY, 2e9] {
        let mut doc = blank();
        let before = doc.save(&SaveOptions::default()).unwrap();
        let mut d = Drawing::new();
        d.hidden_text(10.0, 40.0, "x", DrawFont::default(), 12.0, width);
        let e = doc.draw(0, &d, DrawMode::Append).unwrap_err();
        assert_eq!(e.kind, ErrorKind::InvalidArgument, "{width}");
        assert_eq!(
            doc.save(&SaveOptions::default()).unwrap(),
            before,
            "{width}"
        );
    }
}
