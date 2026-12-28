//! Barcodes: making, drawing and finding them.
#![cfg(feature = "barcodes")]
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
    Barcode, BarcodeCorrection, BarcodeKind, BarcodeOptions, BarcodeReadOptions, Document,
    DrawFont, DrawMode, Drawing, ErrorKind, FoundBarcode, OpenOptions, Rect, read_barcodes,
};

/// A document with one blank page.
fn blank(w: f64, h: f64) -> Document {
    let mut doc = Document::empty(OpenOptions::default());
    doc.insert_blank_page(0, Some((w, h))).unwrap();
    doc
}

fn make(kind: BarcodeKind, text: &str) -> Barcode {
    Barcode::new(kind, text, &BarcodeOptions::default())
        .unwrap_or_else(|e| panic!("{kind:?} {text:?}: {e}"))
}

/// Draw barcodes in their rects on the first page.
fn draw(doc: &mut Document, codes: &[(&Barcode, Rect)]) {
    let mut d = Drawing::new();
    for (code, rect) in codes {
        code.draw(&mut d, *rect).unwrap();
    }
    doc.draw(0, &d, DrawMode::Append).unwrap();
}

fn find(doc: &Document) -> Vec<FoundBarcode> {
    doc.page_barcodes(0, &BarcodeReadOptions::default())
        .unwrap()
}

fn texts(found: &[FoundBarcode]) -> Vec<(BarcodeKind, &str)> {
    found.iter().map(|f| (f.kind, f.text.as_str())).collect()
}

/// Where the dark modules of `code` drawn in `rect` are.
fn dark_box(code: &Barcode, rect: Rect) -> Rect {
    let (w, h) = (f64::from(code.width()), f64::from(code.height()));
    let (mut mx, mut my) = ((rect.x1 - rect.x0) / w, (rect.y1 - rect.y0) / h);
    let (mut left, mut top) = (rect.x0, rect.y0);
    if !code.kind().is_linear() {
        let m = mx.min(my);
        left += (rect.x1 - rect.x0 - m * w) / 2.0;
        top += (rect.y1 - rect.y0 - m * h) / 2.0;
        (mx, my) = (m, m);
    }
    let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0, 0);
    for y in 0..code.height() {
        for x in 0..code.width() {
            if code.is_dark(x, y) {
                (x0, y0) = (x0.min(x), y0.min(y));
                (x1, y1) = (x1.max(x + 1), y1.max(y + 1));
            }
        }
    }
    Rect::new(
        left + mx * f64::from(x0),
        top + my * f64::from(y0),
        left + mx * f64::from(x1),
        top + my * f64::from(y1),
    )
}

/// 2D kinds are boxed to within a few points. A linear kind's box runs
/// between points inside its start and stop patterns, at the bars' height.
fn assert_near(found: Rect, kind: BarcodeKind, expected: Rect) {
    let close = |a: f64, b: f64| (a - b).abs() <= 4.0;
    let ok = if kind.is_linear() {
        let inset = (expected.x1 - expected.x0) * 0.15;
        found.x0 >= expected.x0 - 2.0
            && found.x0 <= expected.x0 + inset
            && found.x1 <= expected.x1 + 2.0
            && found.x1 >= expected.x1 - inset
            && close(found.y0, expected.y0)
            && close(found.y1, expected.y1)
    } else {
        close(found.x0, expected.x0)
            && close(found.y0, expected.y0)
            && close(found.x1, expected.x1)
            && close(found.y1, expected.y1)
    };
    assert!(ok, "{kind:?}: found {found:?}, drawn {expected:?}");
}

/// A kind, text to give it, and the text it should read back as.
const SAMPLES: &[(BarcodeKind, &str, &str)] = &[
    (BarcodeKind::Aztec, "Quire Aztec 123", "Quire Aztec 123"),
    (BarcodeKind::Codabar, "31117013206375", "A31117013206375A"),
    (BarcodeKind::Code39, "QUIRE-39 $/+%", "QUIRE-39 $/+%"),
    (BarcodeKind::Code93, "Quire93!", "Quire93!"),
    (BarcodeKind::Code128, "Quire-128 ab12", "Quire-128 ab12"),
    (
        BarcodeKind::DataMatrix,
        "Quire Data Matrix 42",
        "Quire Data Matrix 42",
    ),
    (BarcodeKind::Ean8, "9638507", "96385074"),
    (BarcodeKind::Ean13, "590123412345", "5901234123457"),
    (BarcodeKind::Itf, "0012345678", "0012345678"),
    (
        BarcodeKind::Pdf417,
        "Quire PDF417 payload",
        "Quire PDF417 payload",
    ),
    (
        BarcodeKind::QrCode,
        "https://example.com/q?a=1",
        "https://example.com/q?a=1",
    ),
    (BarcodeKind::UpcA, "03600029145", "036000291452"),
    (BarcodeKind::UpcE, "0123456", "01234565"),
];

#[test]
fn every_creatable_kind_round_trips_through_a_page() {
    let creatable = BarcodeKind::ALL.iter().filter(|k| k.can_create()).count();
    assert_eq!(creatable, SAMPLES.len());
    for &(kind, text, read) in SAMPLES {
        let code = make(kind, text);
        assert_eq!((code.kind(), code.text()), (kind, read));
        let mut doc = blank(400.0, 300.0);
        let rect = Rect::new(60.0, 80.0, 340.0, 180.0);
        draw(&mut doc, &[(&code, rect)]);
        let found = find(&doc);
        assert_eq!(texts(&found), [(kind, read)], "{kind:?}");
        assert_near(found[0].rect, kind, dark_box(&code, rect));
    }
}

#[test]
fn names() {
    for &kind in BarcodeKind::ALL {
        assert_eq!(BarcodeKind::from_name(kind.as_str()), Some(kind));
    }
    assert_eq!(BarcodeKind::ALL.len(), 18);
    assert_eq!(BarcodeKind::from_name("telepen"), None);
}

#[test]
fn modules_and_quiet_zones() {
    let qr = make(BarcodeKind::QrCode, "A");
    assert_eq!((qr.width(), qr.height()), (29, 29));
    assert_eq!(qr.modules().len(), 29 * 29);
    // The finder pattern, after the quiet zone of 4.
    assert!(!qr.is_dark(3, 3) && qr.is_dark(4, 4) && !qr.is_dark(5, 5) && qr.is_dark(6, 6));
    assert!(!qr.is_dark(29, 0) && !qr.is_dark(0, 29));

    let none = BarcodeOptions {
        quiet_zone: Some(0),
        ..BarcodeOptions::default()
    };
    let ean = make(BarcodeKind::Ean13, "5901234123457");
    let bare = Barcode::new(BarcodeKind::Ean13, "5901234123457", &none).unwrap();
    assert_eq!((bare.width(), bare.height()), (95, 1));
    assert_eq!((ean.width(), ean.height()), (95 + 22, 1));
    assert!(bare.is_dark(0, 0) && !ean.is_dark(10, 0) && ean.is_dark(11, 0));
    for (kind, quiet) in [
        (BarcodeKind::QrCode, 4),
        (BarcodeKind::Aztec, 0),
        (BarcodeKind::DataMatrix, 1),
        (BarcodeKind::Pdf417, 2),
        (BarcodeKind::Ean8, 7),
        (BarcodeKind::UpcA, 11),
        (BarcodeKind::UpcE, 9),
        (BarcodeKind::Code128, 10),
    ] {
        let text = SAMPLES.iter().find(|s| s.0 == kind).unwrap().1;
        let bare = Barcode::new(kind, text, &none).unwrap();
        assert_eq!(
            make(kind, text).width(),
            bare.width() + 2 * quiet,
            "{kind:?}"
        );
    }
}

#[test]
fn more_correction_makes_a_larger_symbol() {
    for kind in [BarcodeKind::QrCode, BarcodeKind::Aztec, BarcodeKind::Pdf417] {
        let dark = |correction| {
            let opts = BarcodeOptions {
                correction: Some(correction),
                ..BarcodeOptions::default()
            };
            let code = Barcode::new(kind, &"correction ".repeat(8), &opts).unwrap();
            code.modules()
                .iter()
                .map(|&m| usize::from(m))
                .sum::<usize>()
        };
        assert!(
            dark(BarcodeCorrection::Low) < dark(BarcodeCorrection::High),
            "{kind:?}"
        );
    }
}

#[test]
fn text_beyond_ascii() {
    for (kind, text) in [
        (BarcodeKind::QrCode, "日本語 Grüße €"),
        (BarcodeKind::Aztec, "日本語 Grüße €"),
        (BarcodeKind::Pdf417, "日本語 Grüße €"),
        (BarcodeKind::DataMatrix, "Grüße ½ ñ\r\nfin"),
    ] {
        let code = make(kind, text);
        let mut doc = blank(300.0, 300.0);
        draw(&mut doc, &[(&code, Rect::new(50.0, 50.0, 250.0, 250.0))]);
        assert_eq!(texts(&find(&doc)), [(kind, text)], "{kind:?}");
    }
}

#[test]
fn check_digits_are_computed_and_checked() {
    for (kind, short, full, wrong) in [
        (
            BarcodeKind::Ean13,
            "590123412345",
            "5901234123457",
            "5901234123450",
        ),
        (BarcodeKind::Ean8, "9638507", "96385074", "96385075"),
        (
            BarcodeKind::UpcA,
            "03600029145",
            "036000291452",
            "036000291453",
        ),
        (BarcodeKind::UpcE, "0123456", "01234565", "01234560"),
        (BarcodeKind::UpcE, "0425261", "04252614", "04252610"),
        (BarcodeKind::UpcE, "1234530", "12345300", "12345302"),
    ] {
        let code = make(kind, short);
        assert_eq!(code.text(), full);
        assert_eq!(make(kind, full), code);
        refused(kind, wrong);
    }
}

#[test]
fn codabar_start_and_stop_letters() {
    for (given, encoded) in [
        ("123", "A123A"),
        ("b12-$:/.+d", "B12-$:/.+D"),
        ("T123*", "A123C"),
        ("n45e", "B45D"),
    ] {
        assert_eq!(make(BarcodeKind::Codabar, given).text(), encoded);
    }
    for bad in [
        "A123", "123B", "A12T", "AB", "A", "1A2", "12é", "é12é", "12 3",
    ] {
        let e = Barcode::new(BarcodeKind::Codabar, bad, &BarcodeOptions::default()).unwrap_err();
        assert_eq!(e.kind, ErrorKind::InvalidArgument, "{bad}");
    }
}

fn refused(kind: BarcodeKind, text: &str) {
    let e = Barcode::new(kind, text, &BarcodeOptions::default())
        .expect_err(&format!("{kind:?} took {} chars", text.chars().count()));
    assert_eq!(e.kind, ErrorKind::InvalidArgument, "{kind:?} {text:.40}");
}

#[test]
fn bad_text_is_an_error() {
    for &kind in BarcodeKind::ALL {
        if kind.can_create() {
            refused(kind, "");
            refused(kind, &"1".repeat(4_301));
        } else {
            let e = Barcode::new(kind, "1", &BarcodeOptions::default()).unwrap_err();
            assert_eq!(e.kind, ErrorKind::Unsupported);
        }
    }
    for (kind, text) in [
        (BarcodeKind::Code39, "abc"),
        (BarcodeKind::Code39, "A*B"),
        (BarcodeKind::Code39, "É"),
        (BarcodeKind::Code93, "é"),
        (BarcodeKind::Code128, "é"),
        (BarcodeKind::Code128, "a\u{f1}b"),
        (BarcodeKind::DataMatrix, "€"),
        (BarcodeKind::DataMatrix, "日本"),
        (BarcodeKind::Itf, "123"),
        (BarcodeKind::Itf, "12a4"),
        (BarcodeKind::Itf, "١٢"),
        (BarcodeKind::Ean13, "12345"),
        (BarcodeKind::Ean13, "59012341234a"),
        (BarcodeKind::Ean8, "日本語日本語日"),
        (BarcodeKind::UpcA, "0360002914X"),
        (BarcodeKind::UpcE, "9123456"),
        (BarcodeKind::UpcE, "012345"),
        (BarcodeKind::UpcE, "é123456"),
    ] {
        refused(kind, text);
    }
    let lower = Barcode::new(BarcodeKind::Code39, "abc", &BarcodeOptions::default());
    assert!(lower.unwrap_err().message().contains("lower-case"));
}

#[test]
fn text_too_long_for_the_symbol_is_an_error() {
    for (kind, text) in [
        (BarcodeKind::Code39, "A".repeat(81)),
        (BarcodeKind::Code93, "a".repeat(41)),
        (BarcodeKind::Itf, "12".repeat(41)),
        (BarcodeKind::QrCode, "é".repeat(3_000)),
        (BarcodeKind::Aztec, "a!".repeat(2_150)),
        (BarcodeKind::Pdf417, "a!".repeat(2_150)),
    ] {
        refused(kind, &text);
    }
    // Data Matrix, in each of the encoder's modes: rxing panics on these
    // if asked directly.
    for unit in ["a", "A", "1", " ", "é", "\u{1}", "A*>", "@[", "Ab1é!"] {
        for length in [1_000, 1_600, 2_400, 3_000, 3_200, 4_300] {
            let text: String = unit.chars().cycle().take(length).collect();
            match Barcode::new(BarcodeKind::DataMatrix, &text, &BarcodeOptions::default()) {
                Ok(code) => assert!(length <= 3_000 && code.width() <= 146),
                Err(e) => assert_eq!(e.kind, ErrorKind::InvalidArgument, "{unit:?} × {length}"),
            }
        }
    }
    // The largest symbol's capacity, to the digit.
    assert_eq!(
        make(BarcodeKind::DataMatrix, &"7".repeat(3_116)).width(),
        146
    );
    refused(BarcodeKind::DataMatrix, &"7".repeat(3_117));
}

#[test]
fn data_matrix_sizes_read_back() {
    // One region, four, sixteen and the largest, whose error correction
    // blocks differ in length.
    for length in [1, 30, 120, 500, 1_400, 2_300] {
        let text: String = ('A'..='Z').cycle().take(length).collect();
        let code = make(BarcodeKind::DataMatrix, &text);
        let (gray, w, h) = raster(&code, 4);
        let found = read_barcodes(&gray, w, h, &only(BarcodeKind::DataMatrix)).unwrap();
        assert_eq!(texts(&found), [(BarcodeKind::DataMatrix, text.as_str())]);
    }
}

/// `code` as a gray image, `scale` pixels a module, in a white border.
fn raster(code: &Barcode, scale: u32) -> (Vec<u8>, u32, u32) {
    let border = 40;
    let rows = if code.kind().is_linear() {
        60
    } else {
        code.height() * scale
    };
    let (w, h) = (code.width() * scale + 2 * border, rows + 2 * border);
    let mut gray = vec![255u8; (w * h) as usize];
    for y in 0..rows {
        for x in 0..code.width() * scale {
            let row = if code.kind().is_linear() {
                0
            } else {
                y / scale
            };
            if code.is_dark(x / scale, row) {
                gray[((y + border) * w + x + border) as usize] = 0;
            }
        }
    }
    (gray, w, h)
}

fn only(kind: BarcodeKind) -> BarcodeReadOptions {
    BarcodeReadOptions {
        kinds: vec![kind],
        ..BarcodeReadOptions::default()
    }
}

#[test]
fn reading_an_image_gives_pixel_rects() {
    let code = make(BarcodeKind::QrCode, "pixels");
    let (gray, w, h) = raster(&code, 5);
    let found = read_barcodes(&gray, w, h, &BarcodeReadOptions::default()).unwrap();
    assert_eq!(texts(&found), [(BarcodeKind::QrCode, "pixels")]);
    let side = f64::from(code.width() * 5);
    let dark = Rect::new(60.0, 60.0, 40.0 + side - 20.0, 40.0 + side - 20.0);
    assert_near(found[0].rect, BarcodeKind::QrCode, dark);
}

#[test]
fn several_codes_on_a_page() {
    let same = make(BarcodeKind::QrCode, "six of these");
    let mut codes = Vec::new();
    for row in 0..3 {
        for column in 0..2 {
            let (x, y) = (
                60.0 + 200.0 * f64::from(column),
                40.0 + 130.0 * f64::from(row),
            );
            codes.push((&same, Rect::new(x, y, x + 90.0, y + 90.0)));
        }
    }
    let bars = make(BarcodeKind::Code128, "BARS-1");
    let matrix = make(BarcodeKind::DataMatrix, "matrix");
    codes.push((&bars, Rect::new(60.0, 450.0, 300.0, 500.0)));
    codes.push((&matrix, Rect::new(360.0, 450.0, 440.0, 530.0)));
    let mut doc = blank(612.0, 792.0);
    draw(&mut doc, &codes);
    let found = find(&doc);
    assert_eq!(found.len(), 8, "{:?}", texts(&found));
    // Top to bottom, then left to right.
    for (f, (code, rect)) in found.iter().zip(&codes) {
        assert_eq!((f.kind, f.text.as_str()), (code.kind(), code.text()));
        assert_near(f.rect, f.kind, dark_box(code, *rect));
    }
    let two = BarcodeReadOptions {
        max: 2,
        ..BarcodeReadOptions::default()
    };
    assert_eq!(doc.page_barcodes(0, &two).unwrap(), found[..2]);
}

#[test]
fn kinds_filter() {
    let qr = make(BarcodeKind::QrCode, "wanted");
    let bars = make(BarcodeKind::Code128, "not wanted");
    let mut doc = blank(400.0, 300.0);
    draw(
        &mut doc,
        &[
            (&qr, Rect::new(40.0, 40.0, 140.0, 140.0)),
            (&bars, Rect::new(40.0, 200.0, 340.0, 250.0)),
        ],
    );
    assert_eq!(find(&doc).len(), 2);
    let found = doc.page_barcodes(0, &only(BarcodeKind::QrCode)).unwrap();
    assert_eq!(texts(&found), [(BarcodeKind::QrCode, "wanted")]);
    let found = doc.page_barcodes(0, &only(BarcodeKind::Code128)).unwrap();
    assert_eq!(texts(&found), [(BarcodeKind::Code128, "not wanted")]);
    assert!(
        doc.page_barcodes(0, &only(BarcodeKind::Aztec))
            .unwrap()
            .is_empty()
    );

    // An EAN-13 number starting with 0 is a UPC-A number too.
    let ean = make(BarcodeKind::Ean13, "0360002914522");
    let (gray, w, h) = raster(&ean, 3);
    let found = read_barcodes(&gray, w, h, &BarcodeReadOptions::default()).unwrap();
    assert_eq!(texts(&found), [(BarcodeKind::UpcA, "360002914522")]);
    let found = read_barcodes(&gray, w, h, &only(BarcodeKind::Ean13)).unwrap();
    assert_eq!(texts(&found), [(BarcodeKind::Ean13, "0360002914522")]);
}

/// A 300 × 500 user-space page with `extra` in its dictionary.
fn page_with(extra: &str) -> Document {
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 500] {extra} >>"),
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(b"xref\n0 4\n0000000000 65535 f \n");
    for off in offsets {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!("trailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
    );
    Document::open(out, OpenOptions::default()).unwrap()
}

#[test]
fn rects_are_those_of_the_page_as_shown() {
    for extra in [
        "/Rotate 90",
        "/Rotate 180",
        "/Rotate 270",
        "/CropBox [20 40 280 460]",
        "/Rotate 90 /CropBox [20 40 280 460] /UserUnit 2",
    ] {
        let mut doc = page_with(extra);
        let info = doc.page_info(0).unwrap();
        let code = make(BarcodeKind::DataMatrix, "turned page");
        let bars = make(BarcodeKind::Code39, "TURNED");
        let square = Rect::new(30.0, 40.0, 110.0, 120.0);
        let wide = Rect::new(30.0, info.height - 90.0, 230.0, info.height - 40.0);
        draw(&mut doc, &[(&code, square), (&bars, wide)]);
        let found = find(&doc);
        assert_eq!(found.len(), 2, "{extra}: {:?}", texts(&found));
        assert_near(found[0].rect, code.kind(), dark_box(&code, square));
        assert_near(found[1].rect, bars.kind(), dark_box(&bars, wide));
    }
}

#[test]
fn codes_turned_a_quarter() {
    let bars = make(BarcodeKind::Code128, "SIDEWAYS-90");
    let qr = make(BarcodeKind::QrCode, "sideways");
    let pdf = make(BarcodeKind::Pdf417, "sideways PDF417");
    let mut d = Drawing::new();
    // x' = 400 − y, y' = x: a quarter turn.
    d.save().transform([0.0, 1.0, -1.0, 0.0, 400.0, 0.0]);
    bars.draw(&mut d, Rect::new(50.0, 50.0, 350.0, 110.0))
        .unwrap();
    qr.draw(&mut d, Rect::new(50.0, 200.0, 150.0, 300.0))
        .unwrap();
    pdf.draw(&mut d, Rect::new(180.0, 180.0, 380.0, 340.0))
        .unwrap();
    d.restore();
    let mut doc = blank(400.0, 400.0);
    doc.draw(0, &d, DrawMode::Append).unwrap();
    let found = find(&doc);
    let mut got: Vec<&str> = found.iter().map(|f| f.text.as_str()).collect();
    got.sort_unstable();
    assert_eq!(got, ["SIDEWAYS-90", "sideways", "sideways PDF417"]);
    let upright = found.iter().find(|f| f.kind == BarcodeKind::Code128);
    let r = upright.unwrap().rect;
    // The bars, turned: x from 290 to 350, y within 50 to 350.
    assert!(
        (r.x0 - 290.0).abs() <= 4.0 && (r.x1 - 350.0).abs() <= 4.0,
        "{r:?}"
    );
    assert!(
        r.y0 >= 48.0 && r.y1 <= 352.0 && r.y1 - r.y0 >= 200.0,
        "{r:?}"
    );
}

#[test]
fn text_and_rules_have_no_barcodes() {
    let mut doc = blank(612.0, 792.0);
    let mut d = Drawing::new();
    for line in 0..55 {
        d.text(
            40.0,
            40.0 + 13.0 * f64::from(line),
            "The quick brown fox jumps over the lazy dog 0123456789 |||| IIIIllll1111",
            DrawFont::Standard("Helvetica".to_owned()),
            11.0,
        );
    }
    for rule in 0..30 {
        d.rect(500.0 + 3.0 * f64::from(rule), 40.0, 1.0, 120.0);
    }
    d.fill(quire_pdf::FillRule::NonZero);
    doc.draw(0, &d, DrawMode::Append).unwrap();
    assert_eq!(find(&doc), []);
    assert_eq!(find(&blank(612.0, 792.0)), []);
}

#[test]
fn a_large_page_is_rendered_smaller() {
    let code = make(BarcodeKind::QrCode, "poster");
    let mut doc = blank(6_000.0, 3_000.0);
    let rect = Rect::new(4_000.0, 1_000.0, 4_800.0, 1_800.0);
    draw(&mut doc, &[(&code, rect)]);
    let found = find(&doc);
    assert_eq!(texts(&found), [(BarcodeKind::QrCode, "poster")]);
    let dark = dark_box(&code, rect);
    assert!((found[0].rect.x0 - dark.x0).abs() < 20.0, "{:?}", found[0]);
    assert!((found[0].rect.y1 - dark.y1).abs() < 20.0, "{:?}", found[0]);
}

#[test]
fn options_out_of_range_are_errors() {
    let invalid = |e: quire_pdf::Error| assert_eq!(e.kind, ErrorKind::InvalidArgument, "{e}");
    let doc = blank(100.0, 100.0);
    for dpi in [0.0, 35.9, 600.1, f64::NAN, f64::INFINITY] {
        let opts = BarcodeReadOptions {
            dpi,
            ..BarcodeReadOptions::default()
        };
        invalid(doc.page_barcodes(0, &opts).unwrap_err());
        invalid(read_barcodes(&[255; 4], 2, 2, &opts).unwrap_err());
    }
    let opts = BarcodeReadOptions::default();
    invalid(doc.page_barcodes(1, &opts).unwrap_err());
    invalid(read_barcodes(&[255; 3], 2, 2, &opts).unwrap_err());
    invalid(read_barcodes(&[255; 5], 2, 2, &opts).unwrap_err());
    invalid(read_barcodes(&[], 8_001, 8_000, &opts).unwrap_err());
    invalid(read_barcodes(&[], u32::MAX, u32::MAX, &opts).unwrap_err());
    assert_eq!(read_barcodes(&[], 0, 7, &opts).unwrap(), []);
    assert_eq!(read_barcodes(&[0], 1, 1, &opts).unwrap(), []);

    for (kind, correction, quiet_zone) in [
        (BarcodeKind::Code128, Some(BarcodeCorrection::Low), None),
        (BarcodeKind::DataMatrix, Some(BarcodeCorrection::High), None),
        (BarcodeKind::QrCode, None, Some(101)),
    ] {
        let opts = BarcodeOptions {
            correction,
            quiet_zone,
        };
        invalid(Barcode::new(kind, "1", &opts).unwrap_err());
    }
    let code = make(BarcodeKind::QrCode, "1");
    let mut d = Drawing::new();
    for rect in [
        Rect::new(0.0, 0.0, 0.0, 10.0),
        Rect::new(0.0, 0.0, f64::INFINITY, 10.0),
        Rect {
            x0: 10.0,
            y0: 0.0,
            x1: 0.0,
            y1: 10.0,
        },
    ] {
        invalid(code.draw(&mut d, rect).unwrap_err());
    }
    assert!(d.is_empty());
}

/// Each code is read from the image `d` draws, at 200 dpi, and nothing
/// else.
fn assert_reads(d: Drawing, codes: &[&Barcode]) {
    let mut doc = blank(612.0, 792.0);
    doc.draw(0, &d, DrawMode::Append).unwrap();
    let found = find(&doc);
    let mut got: Vec<(BarcodeKind, &str)> = texts(&found);
    let mut expected: Vec<(BarcodeKind, &str)> =
        codes.iter().map(|c| (c.kind(), c.text())).collect();
    got.sort_by_key(|&(kind, text)| (kind.as_str(), text));
    expected.sort_by_key(|&(kind, text)| (kind.as_str(), text));
    assert_eq!(got, expected);
}

/// Lines of small type from `y` down to `end`.
fn text_lines(d: &mut Drawing, x: f64, y: f64, end: f64) {
    let mut at = y;
    while at < end {
        d.text(
            x,
            at,
            "The quick brown fox |||| jumps over the lazy dog 0123456789",
            DrawFont::Standard("Helvetica".to_owned()),
            9.0,
        );
        at += 12.0;
    }
}

#[test]
fn modules_larger_than_the_search_cells() {
    // Modules of 48 pixels, wider than a whole window of cells.
    for kind in [BarcodeKind::QrCode, BarcodeKind::DataMatrix] {
        let code = make(kind, "large modules");
        let (gray, w, h) = raster(&code, 48);
        let found = read_barcodes(&gray, w, h, &BarcodeReadOptions::default()).unwrap();
        assert_eq!(texts(&found), [(kind, "large modules")]);
    }
    let bars = make(BarcodeKind::UpcE, "0123456");
    let (gray, w, h) = raster(&bars, 12);
    let found = read_barcodes(&gray, w, h, &BarcodeReadOptions::default()).unwrap();
    assert_eq!(texts(&found), [(BarcodeKind::UpcE, "01234565")]);
}

#[test]
fn codes_among_text_and_rules() {
    let qr = make(BarcodeKind::QrCode, "framed by text");
    let bars = make(BarcodeKind::Code128, "RULED-128");
    let mut d = Drawing::new();
    text_lines(&mut d, 40.0, 60.0, 180.0);
    // A frame 4 points from the symbol, and text against the frame.
    for (x, y, w, h) in [
        (196.0, 196.0, 148.0, 1.5),
        (196.0, 342.5, 148.0, 1.5),
        (196.0, 196.0, 1.5, 148.0),
        (342.5, 196.0, 1.5, 148.0),
    ] {
        d.rect(x, y, w, h);
    }
    // Rules touching the ends of the bars.
    d.rect(40.0, 498.0, 532.0, 2.0);
    d.rect(40.0, 550.0, 532.0, 2.0);
    d.fill(quire_pdf::FillRule::NonZero);
    qr.draw(&mut d, Rect::new(200.0, 200.0, 340.0, 340.0))
        .unwrap();
    text_lines(&mut d, 348.0, 205.0, 340.0);
    text_lines(&mut d, 40.0, 356.0, 490.0);
    bars.draw(&mut d, Rect::new(120.0, 500.0, 420.0, 550.0))
        .unwrap();
    text_lines(&mut d, 40.0, 562.0, 700.0);
    assert_reads(d, &[&qr, &bars]);
}

#[test]
fn a_faint_code() {
    // Nothing darker than 150, on paper of 230.
    for kind in [
        BarcodeKind::QrCode,
        BarcodeKind::DataMatrix,
        BarcodeKind::Code128,
    ] {
        let code = make(kind, "faint");
        let (mut gray, w, h) = raster(&code, 4);
        for p in &mut gray {
            *p = if *p == 0 { 150 } else { 230 };
        }
        let found = read_barcodes(&gray, w, h, &BarcodeReadOptions::default()).unwrap();
        assert_eq!(texts(&found), [(kind, "faint")]);
    }
}

#[test]
fn codes_close_together() {
    let bars = make(BarcodeKind::Code128, "NEAR-A-QR");
    let qr = make(BarcodeKind::QrCode, "near some bars");
    let mut d = Drawing::new();
    bars.draw(&mut d, Rect::new(80.0, 200.0, 300.0, 280.0))
        .unwrap();
    qr.draw(&mut d, Rect::new(302.0, 190.0, 402.0, 290.0))
        .unwrap();
    assert_reads(d, &[&bars, &qr]);

    // Two linear codes, one 5 points under the other. The row where the
    // lower one starts is faint, and may be the first one read.
    let upper = make(BarcodeKind::UpcA, "03600029145");
    let lower = make(BarcodeKind::UpcE, "0123456");
    let mut d = Drawing::new();
    for (code, y) in [(&upper, 225.0), (&lower, 280.0)] {
        let half = f64::from(code.width()) * 0.55;
        code.draw(&mut d, Rect::new(306.0 - half, y, 306.0 + half, y + 50.0))
            .unwrap();
    }
    assert_reads(d, &[&upper, &lower]);
}

#[test]
fn the_rows_of_a_pdf417_are_not_linear_codes() {
    let pdf = make(BarcodeKind::Pdf417, "Quire PDF417 payload");
    let qr = make(BarcodeKind::QrCode, "under a PDF417");
    let mut d = Drawing::new();
    let height = 220.0 * f64::from(pdf.height()) / f64::from(pdf.width());
    pdf.draw(&mut d, Rect::new(196.0, 200.0, 416.0, 200.0 + height))
        .unwrap();
    let top = 205.0 + height;
    qr.draw(&mut d, Rect::new(276.0, top, 336.0, top + 60.0))
        .unwrap();
    assert_reads(d, &[&pdf, &qr]);
}

/// A gray image turned by `degrees` clockwise about its middle.
fn turn(gray: &[u8], w: u32, h: u32, degrees: f64) -> (Vec<u8>, u32, u32) {
    let (sin, cos) = degrees.to_radians().sin_cos();
    let (fw, fh) = (f64::from(w), f64::from(h));
    let wide = (fw * cos.abs() + fh * sin.abs()).round() as u32;
    let high = (fw * sin.abs() + fh * cos.abs()).round() as u32;
    let mut out = vec![255u8; (wide * high) as usize];
    for y in 0..high {
        for x in 0..wide {
            let dx = f64::from(x) + 0.5 - f64::from(wide) / 2.0;
            let dy = f64::from(y) + 0.5 - f64::from(high) / 2.0;
            let u = dx * cos + dy * sin + fw / 2.0;
            let v = dy * cos - dx * sin + fh / 2.0;
            if u >= 0.0 && v >= 0.0 && u < fw && v < fh {
                out[(y * wide + x) as usize] = gray[(v as u32 * w + u as u32) as usize];
            }
        }
    }
    (out, wide, high)
}

#[test]
fn every_creatable_kind_is_read_turned_and_tilted() {
    for &(kind, text, read) in SAMPLES {
        let (gray, w, h) = raster(&make(kind, text), 3);
        // rxing misses the Aztec tilted clockwise, so tilt the other way.
        for degrees in [0.0, 90.0, 180.0, 270.0, -3.0, 87.0, 177.0] {
            let (gray, w, h) = turn(&gray, w, h, degrees);
            let found = read_barcodes(&gray, w, h, &only(kind)).unwrap();
            assert_eq!(texts(&found), [(kind, read)], "{kind:?} at {degrees}°");
        }
    }
}
