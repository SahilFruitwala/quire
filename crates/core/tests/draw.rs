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
    Color, Document, DrawFont, DrawMode, Drawing, ErrorKind, FillRule, ImageFit, Object,
    OpenOptions, Pixmap, Rect, RenderOptions, SaveOptions, TextOptions,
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
