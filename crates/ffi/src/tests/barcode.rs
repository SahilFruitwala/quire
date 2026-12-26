//! Barcodes through the C ABI.

use std::ffi::c_char;
use std::fmt::Debug;

use super::*;

const QR_RECT: [f64; 4] = [72.0, 72.0, 222.0, 222.0];
const BARS_RECT: [f64; 4] = [72.0, 300.0, 372.0, 360.0];

fn options() -> QuireBarcodeOptions {
    let mut o = QuireBarcodeOptions {
        struct_size: 0,
        correction: 9,
        quiet_zone: 9,
    };
    // SAFETY: valid for writes.
    unsafe { quire_barcode_options_init(&raw mut o) };
    o
}

fn read_opts() -> QuireBarcodeReadOptions {
    let mut o = QuireBarcodeReadOptions {
        struct_size: 0,
        dpi: 0.0,
        kinds: ptr::dangling(),
        kind_count: 9,
        max: 0,
    };
    // SAFETY: valid for writes.
    unsafe { quire_barcode_read_options_init(&raw mut o) };
    o
}

/// A call that fills a buffer: its JSON, or its status with the buffer
/// cleared.
fn call(
    f: impl FnOnce(*mut QuireBuffer) -> QuireStatus,
) -> std::result::Result<String, QuireStatus> {
    // A stale value, to see that every call clears the output.
    let mut out = QuireBuffer {
        data: ptr::dangling_mut(),
        len: 7,
    };
    match f(&raw mut out) {
        QuireStatus::Ok => Ok(String::from_utf8(take(out)).unwrap()),
        s => {
            assert!(out.data.is_null() && out.len == 0);
            Err(s)
        }
    }
}

fn barcode_json(
    kind: &CStr,
    text: &CStr,
    opts: Option<&QuireBarcodeOptions>,
) -> std::result::Result<String, QuireStatus> {
    let opts = opts.map_or(ptr::null(), ptr::from_ref);
    // SAFETY: valid strings, options and out pointer.
    call(|out| unsafe { quire_barcode_json(kind.as_ptr(), text.as_ptr(), opts, out) })
}

fn read(
    gray: &[u8],
    width: u32,
    height: u32,
    opts: Option<&QuireBarcodeReadOptions>,
) -> std::result::Result<String, QuireStatus> {
    let opts = opts.map_or(ptr::null(), ptr::from_ref);
    // SAFETY: `gray` holds width × height bytes, or the size is refused.
    call(|out| unsafe { quire_read_barcodes_json(gray.as_ptr(), width, height, opts, out) })
}

fn on_page(
    doc: *const QuireDoc,
    page: u32,
    opts: Option<&QuireBarcodeReadOptions>,
) -> std::result::Result<String, QuireStatus> {
    let opts = opts.map_or(ptr::null(), ptr::from_ref);
    // SAFETY: live handle, options and out pointer.
    call(|out| unsafe { quire_page_barcodes_json(doc, page, opts, out) })
}

fn draw(
    drawing: *mut QuireDrawing,
    kind: &CStr,
    text: &CStr,
    rect: [f64; 4],
    opts: Option<&QuireBarcodeOptions>,
) -> QuireStatus {
    let opts = opts.map_or(ptr::null(), ptr::from_ref);
    // SAFETY: live drawing, valid strings, rect and options.
    unsafe { quire_drawing_barcode(drawing, kind.as_ptr(), text.as_ptr(), &raw const rect, opts) }
}

fn invalid<T: Debug>(result: std::result::Result<T, QuireStatus>, what: &str) {
    assert_eq!(result.unwrap_err(), QuireStatus::InvalidArgument);
    let message = last_message().unwrap();
    assert!(message.contains(what), "{message}");
}

fn status(s: QuireStatus) -> std::result::Result<(), QuireStatus> {
    match s {
        QuireStatus::Ok => Ok(()),
        s => Err(s),
    }
}

/// A one-page document with a QR code and a Code 128 barcode on it.
fn page_with_barcodes() -> *mut QuireDoc {
    let mut doc = ptr::null_mut();
    // SAFETY: valid out pointer, then a live handle.
    unsafe {
        assert_eq!(quire_create(&raw mut doc), QuireStatus::Ok);
        assert_eq!(
            quire_insert_blank_page(doc, 1, 612.0, 792.0),
            QuireStatus::Ok
        );
    }
    let drawing = quire_drawing_new();
    let s = draw(drawing, c"qrcode", c"quire \"qr\"", QR_RECT, None);
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    let s = draw(drawing, c"code128", c"Quire-128", BARS_RECT, None);
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    // SAFETY: live handles; the drawing is freed once.
    unsafe {
        let s = quire_draw(doc, 1, drawing, QUIRE_DRAW_MODE_APPEND, ptr::null_mut());
        assert_eq!(s, QuireStatus::Ok);
        quire_drawing_free(drawing);
    }
    doc
}

/// The `rect` of the first barcode in `json`.
fn first_rect(json: &str) -> Vec<f64> {
    let rect = json.split("\"rect\":[").nth(1).unwrap();
    let rect = rect.split(']').next().unwrap();
    rect.split(',').map(|v| v.parse().unwrap()).collect()
}

#[test]
fn drawn_barcodes_are_read_back() {
    let doc = page_with_barcodes();
    let all = on_page(doc, 1, None).unwrap();
    assert_eq!(on_page(doc, 1, Some(&read_opts())).unwrap(), all);
    let qr = r#"{"kind":"qrcode","text":"quire \"qr\"","rect":["#;
    let bars = r#"{"kind":"code128","text":"Quire-128","rect":["#;
    // Top to bottom.
    assert!(all.starts_with(&format!("[{qr}")), "{all}");
    assert!(all.contains(bars), "{all}");
    assert_eq!(all.matches("\"kind\"").count(), 2, "{all}");
    let r = first_rect(&all);
    assert!(
        r[0] >= QR_RECT[0] - 2.0 && r[1] >= QR_RECT[1] - 2.0,
        "{r:?}"
    );
    assert!(
        r[2] <= QR_RECT[2] + 2.0 && r[3] <= QR_RECT[3] + 2.0,
        "{r:?}"
    );

    let kinds = [c"code128".as_ptr()];
    let mut o = read_opts();
    o.kinds = kinds.as_ptr();
    o.kind_count = 1;
    let one = on_page(doc, 1, Some(&o)).unwrap();
    assert!(one.starts_with(&format!("[{bars}")), "{one}");
    assert_eq!(one.matches("\"kind\"").count(), 1, "{one}");
    // No kinds is every kind, with or without a list.
    o.kind_count = 0;
    assert_eq!(on_page(doc, 1, Some(&o)).unwrap(), all);

    let mut o = read_opts();
    o.max = 1;
    let first = on_page(doc, 1, Some(&o)).unwrap();
    assert!(first.starts_with(&format!("[{qr}")), "{first}");
    assert_eq!(first.matches("\"kind\"").count(), 1, "{first}");
    o.max = 0;
    assert_eq!(on_page(doc, 1, Some(&o)).unwrap(), "[]");

    // SAFETY: live handle, freed once.
    unsafe { quire_free(doc) };
}

#[test]
fn modules_are_read_back_from_pixels() {
    let json = barcode_json(c"qrcode", c"pixels", None).unwrap();
    assert!(
        json.starts_with(r#"{"kind":"qrcode","text":"pixels","width":29,"height":29,"modules":""#),
        "{json}"
    );
    let modules = json.split("\"modules\":\"").nth(1).unwrap();
    let modules = modules.strip_suffix("\"}").unwrap().as_bytes();
    assert_eq!(modules.len(), 29 * 29);
    assert!(modules.iter().all(|&m| m == b'0' || m == b'1'));

    // Each module 4 × 4 pixels.
    let side = 29 * 4;
    let gray: Vec<u8> = (0..side * side)
        .map(|i| {
            let (x, y) = (i % side / 4, i / side / 4);
            if modules[y * 29 + x] == b'1' { 0 } else { 255 }
        })
        .collect();
    let side = u32::try_from(side).unwrap();
    let found = read(&gray, side, side, None).unwrap();
    assert!(
        found.starts_with(r#"[{"kind":"qrcode","text":"pixels","rect":["#),
        "{found}"
    );
    // In pixels: inside the quiet zone of 4 modules.
    let r = first_rect(&found);
    assert!(r[0] >= 12.0 && r[2] <= f64::from(side) - 12.0, "{r:?}");

    assert_eq!(read(&[255; 64], 8, 8, None).unwrap(), "[]");
    // An empty image needs no pointer.
    let s = call(|out| {
        // SAFETY: nothing is read for 0 bytes.
        unsafe { quire_read_barcodes_json(ptr::null(), 0, 0, ptr::null(), out) }
    });
    assert_eq!(s.unwrap(), "[]");
}

#[test]
fn option_structs() {
    let o = options();
    assert_eq!(o.struct_size, size_of::<QuireBarcodeOptions>());
    assert_eq!((o.correction, o.quiet_zone), (-1, -1));
    let r = read_opts();
    assert_eq!(r.struct_size, size_of::<QuireBarcodeReadOptions>());
    assert_eq!((r.dpi, r.kind_count, r.max), (200.0, 0, 256));
    assert!(r.kinds.is_null());
    // SAFETY: NULL is a no-op.
    unsafe {
        quire_barcode_options_init(ptr::null_mut());
        quire_barcode_read_options_init(ptr::null_mut());
    }

    let plain = barcode_json(c"qrcode", c"quire", None).unwrap();
    assert_eq!(barcode_json(c"qrcode", c"quire", Some(&o)).unwrap(), plain);
    let width = |json: &str| {
        let w = json.split("\"width\":").nth(1).unwrap();
        w.split(',').next().unwrap().parse::<u32>().unwrap()
    };
    let mut o = options();
    o.quiet_zone = 0;
    let bare = barcode_json(c"qrcode", c"quire", Some(&o)).unwrap();
    assert_eq!(width(&bare) + 8, width(&plain));
    o.quiet_zone = 100;
    let wide = barcode_json(c"qrcode", c"quire", Some(&o)).unwrap();
    assert_eq!(width(&wide), width(&bare) + 200);
    // Correction: a longer text makes the level show in the size.
    let long = c"the quick brown fox jumps over the lazy dog";
    let sizes: Vec<u32> = (0..4)
        .map(|level| {
            let mut o = options();
            o.correction = level;
            width(&barcode_json(c"qrcode", long, Some(&o)).unwrap())
        })
        .collect();
    assert!(sizes.is_sorted() && sizes[0] < sizes[3], "{sizes:?}");

    // A caller whose struct ends before `correction` keeps the defaults.
    let mut o = options();
    o.correction = 9;
    o.struct_size = std::mem::offset_of!(QuireBarcodeOptions, correction);
    assert_eq!(barcode_json(c"qrcode", c"quire", Some(&o)).unwrap(), plain);

    let ean = barcode_json(c"ean13", c"400638133393", None).unwrap();
    assert!(
        ean.contains(r#""text":"4006381333931""#) && ean.contains(r#""height":1,"#),
        "{ean}"
    );
}

#[test]
fn barcode_argument_errors() {
    invalid(barcode_json(c"qr", c"x", None), "unknown barcode kind 'qr'");
    invalid(barcode_json(c"qrcode", c"", None), "empty");
    invalid(barcode_json(c"ean13", c"12", None), "ean13 takes");
    invalid(barcode_json(c"\xff", c"x", None), "kind is not UTF-8");
    invalid(barcode_json(c"qrcode", c"\xff", None), "text is not UTF-8");
    for (correction, quiet_zone, what) in [
        (4, -1, "correction is -1 to 3"),
        (-2, -1, "correction is -1 to 3"),
        (-1, -2, "quiet_zone is -1 to 100"),
        (-1, 101, "quiet_zone is -1 to 100"),
    ] {
        let mut o = options();
        (o.correction, o.quiet_zone) = (correction, quiet_zone);
        invalid(barcode_json(c"qrcode", c"x", Some(&o)), what);
    }
    let mut o = options();
    o.correction = 0;
    invalid(barcode_json(c"code128", c"x", Some(&o)), "error correction");
    let mut o = options();
    o.struct_size = 1;
    invalid(barcode_json(c"qrcode", c"x", Some(&o)), "struct_size");

    assert_eq!(
        barcode_json(c"maxicode", c"x", None).unwrap_err(),
        QuireStatus::Unsupported
    );
    assert_eq!(last_code().as_deref(), Some("unsupported"));

    let (kind, text) = (c"qrcode".as_ptr(), c"x".as_ptr());
    let null: *const c_char = ptr::null();
    for (kind, text, what) in [(null, text, "kind is NULL"), (kind, null, "text is NULL")] {
        // SAFETY: NULL arguments are checked for.
        let r = call(|out| unsafe { quire_barcode_json(kind, text, ptr::null(), out) });
        invalid(r, what);
    }
    // SAFETY: as above.
    let s = unsafe { quire_barcode_json(kind, text, ptr::null(), ptr::null_mut()) };
    invalid(status(s), "out is NULL");
}

#[test]
fn drawing_argument_errors() {
    let drawing = quire_drawing_new();
    let fails = |kind: &CStr, text: &CStr, rect: [f64; 4], what: &str| {
        invalid(status(draw(drawing, kind, text, rect, None)), what);
    };
    fails(c"nope", c"x", QR_RECT, "unknown barcode kind");
    fails(c"qrcode", c"\xff", QR_RECT, "text is not UTF-8");
    fails(c"\xff", c"x", QR_RECT, "kind is not UTF-8");
    for rect in [
        [0.0, 0.0, 0.0, 10.0],
        [0.0, 0.0, 10.0, 0.0],
        [0.0, 0.0, f64::NAN, 10.0],
        [0.0, 0.0, f64::INFINITY, 10.0],
    ] {
        fails(c"qrcode", c"x", rect, "rect");
    }
    let mut o = options();
    o.correction = 7;
    let s = draw(drawing, c"qrcode", c"x", QR_RECT, Some(&o));
    invalid(status(s), "correction");
    assert_eq!(
        draw(drawing, c"databar", c"x", QR_RECT, None),
        QuireStatus::Unsupported
    );

    let (kind, text) = (c"qrcode".as_ptr(), c"x".as_ptr());
    let qr_rect = QR_RECT;
    let rect = &raw const qr_rect;
    let null: *const c_char = ptr::null();
    let none: *const [f64; 4] = ptr::null();
    for (d, kind, text, rect, what) in [
        (ptr::null_mut(), kind, text, rect, "drawing is NULL"),
        (drawing, null, text, rect, "kind is NULL"),
        (drawing, kind, null, rect, "text is NULL"),
        (drawing, kind, text, none, "rect is NULL"),
    ] {
        // SAFETY: NULL arguments are checked for.
        let s = unsafe { quire_drawing_barcode(d, kind, text, rect, ptr::null()) };
        invalid(status(s), what);
    }
    // SAFETY: live drawing, freed once.
    unsafe { quire_drawing_free(drawing) };
}

#[test]
fn reading_argument_errors() {
    let doc = page_with_barcodes();
    let gray = [255u8; 16];
    let check = |o: &QuireBarcodeReadOptions, what: &str| {
        invalid(on_page(doc, 1, Some(o)), what);
        invalid(read(&gray, 4, 4, Some(o)), what);
    };
    for dpi in [35.0, 601.0, f64::NAN] {
        let mut o = read_opts();
        o.dpi = dpi;
        check(&o, "dpi");
    }
    let mut o = read_opts();
    o.kind_count = 1;
    check(&o, "kinds is NULL");
    for (kind, what) in [
        (c"nope".as_ptr(), "unknown barcode kind 'nope'"),
        (c"\xff".as_ptr(), "kinds is not UTF-8"),
        (ptr::null(), "kinds has a NULL entry"),
    ] {
        let kinds = [kind];
        o.kinds = kinds.as_ptr();
        check(&o, what);
    }
    let mut o = read_opts();
    o.struct_size = 1;
    check(&o, "struct_size");

    invalid(on_page(doc, 0, None), "1-based");
    assert_ne!(on_page(doc, 2, None).unwrap_err(), QuireStatus::Ok);
    invalid(on_page(ptr::null(), 1, None), "doc is NULL");
    // SAFETY: NULL arguments are checked for.
    let s = unsafe { quire_page_barcodes_json(doc, 1, ptr::null(), ptr::null_mut()) };
    invalid(status(s), "out is NULL");

    // Too large a size is refused before the buffer is looked at.
    invalid(read(&gray, 8_001, 8_000, None), "too large");
    invalid(read(&gray, u32::MAX, u32::MAX, None), "too large");
    let r = call(|out| {
        // SAFETY: NULL is checked for.
        unsafe { quire_read_barcodes_json(ptr::null(), 4, 4, ptr::null(), out) }
    });
    invalid(r, "data is NULL");
    // SAFETY: as above.
    let s = unsafe { quire_read_barcodes_json(gray.as_ptr(), 4, 4, ptr::null(), ptr::null_mut()) };
    invalid(status(s), "out is NULL");

    // SAFETY: live handle, freed once.
    unsafe { quire_free(doc) };
}
