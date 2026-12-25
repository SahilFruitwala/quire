//! Layers C ABI tests (D283).

use super::*;

/// One 30 × 10 pt page: a red box in layer 5 and another in layer 6, which
/// is off by default, and blue after them. They are a radio button group.
fn layered() -> Vec<u8> {
    let content = "/OC /A BDC 1 0 0 rg 0 0 10 10 re f EMC \
        /OC /B BDC 1 0 0 rg 10 0 10 10 re f EMC 0 0 1 rg 20 0 10 10 re f";
    let bodies = [
        "<</Type /Catalog /Pages 2 0 R /OCProperties <</OCGs [5 0 R 6 0 R] \
         /D <</OFF [6 0 R] /RBGroups [[5 0 R 6 0 R]] /Locked [6 0 R]>>>>>>"
            .to_string(),
        "<</Type /Pages /Kids [3 0 R] /Count 1>>".to_string(),
        "<</Type /Page /Parent 2 0 R /MediaBox [0 0 30 10] /Contents 4 0 R \
         /Resources <</Properties <</A 5 0 R /B 6 0 R>>>>>>"
            .to_string(),
        format!(
            "<</Length {}>>\nstream\n{content}\nendstream",
            content.len()
        ),
        "<</Type /OCG /Name (A \"one\")>>".to_string(),
        "<</Type /OCG /Name (Two)>>".to_string(),
    ];
    let mut out = String::from("%PDF-1.7\n");
    let mut offsets = Vec::new();
    for (i, body) in bodies.iter().enumerate() {
        offsets.push(out.len());
        let _ = write!(out, "{} 0 obj\n{body}\nendobj\n", i + 1);
    }
    let xref = out.len();
    let n = bodies.len() + 1;
    let _ = write!(out, "xref\n0 {n}\n0000000000 65535 f \n");
    for o in offsets {
        let _ = writeln!(out, "{o:010} 00000 n ");
    }
    let _ = write!(
        out,
        "trailer\n<</Size {n} /Root 1 0 R>>\nstartxref\n{xref}\n%%EOF\n"
    );
    out.into_bytes()
}

const RED: [u8; 4] = [255, 0, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const WHITE: [u8; 4] = [255, 255, 255, 255];

fn layers(doc: *const QuireDoc) -> String {
    let mut buf = QuireBuffer::EMPTY;
    // SAFETY: live handle and out pointer.
    let s = unsafe { quire_layers_json(doc, &raw mut buf) };
    assert_eq!(s, QuireStatus::Ok);
    String::from_utf8(take(buf)).unwrap()
}

fn set_render(doc: *mut QuireDoc, ids: &[u32], visible: &[u8]) -> QuireStatus {
    // SAFETY: live handle; arrays of `ids.len()` values. The engine reads
    // `visible` as bytes.
    unsafe { quire_set_render_layers(doc, ids.as_ptr(), visible.as_ptr().cast(), ids.len()) }
}

/// The middle of each box.
fn boxes(pixels: &[u8]) -> [[u8; 4]; 3] {
    [5, 15, 25].map(|x| {
        let i = 5 * 30 * 4 + x * 4;
        pixels[i..i + 4].try_into().unwrap()
    })
}

fn render(doc: *const QuireDoc) -> [[u8; 4]; 3] {
    let mut pm = QuirePixmap {
        pixels: QuireBuffer::EMPTY,
        width: 0,
        height: 0,
        stride: 0,
        channels: 0,
    };
    // SAFETY: live handle, NULL options, out pointer.
    let s = unsafe { quire_render_page(doc, 1, ptr::null(), &raw mut pm) };
    assert_eq!(s, QuireStatus::Ok);
    boxes(&take(pm.pixels))
}

/// The PNG, JPEG and SVG of page 1.
fn files(doc: *const QuireDoc) -> [Vec<u8>; 3] {
    let mut out = [QuireBuffer::EMPTY; 3];
    let [png, jpeg, svg] = &mut out;
    // SAFETY: live handle, NULL options, out pointers.
    unsafe {
        assert_eq!(
            quire_render_page_png(doc, 1, ptr::null(), png),
            QuireStatus::Ok
        );
        assert_eq!(
            quire_render_page_jpeg(doc, 1, ptr::null(), 90, jpeg),
            QuireStatus::Ok
        );
        assert_eq!(
            quire_render_page_svg(doc, 1, true, 0.0, svg),
            QuireStatus::Ok
        );
    }
    out.map(take)
}

fn view(doc: *const QuireDoc) -> [[u8; 4]; 3] {
    let mut v = QuirePixmapView {
        data: ptr::null(),
        len: 0,
        width: 0,
        height: 0,
        stride: 0,
        channels: 0,
    };
    // SAFETY: live handle, NULL options, out pointer.
    let s = unsafe { quire_render_page_view(doc, 1, ptr::null(), &raw mut v) };
    assert_eq!(s, QuireStatus::Ok);
    // SAFETY: the view holds `len` bytes until the next view render.
    boxes(unsafe { std::slice::from_raw_parts(v.data, v.len) })
}

fn redrawn(doc: *const QuireDoc) -> [[u8; 4]; 3] {
    let mut out = ptr::null_mut();
    // SAFETY: live handle, every page, out pointer.
    let s = unsafe { quire_pages_to_pdf(doc, ptr::null(), 0, true, 0.0, &raw mut out) };
    assert_eq!(s, QuireStatus::Ok);
    let got = render(out);
    // SAFETY: a new handle, freed once.
    unsafe { quire_free(out) };
    got
}

fn save(doc: *mut QuireDoc) -> Vec<u8> {
    let mut buf = QuireBuffer::EMPTY;
    // SAFETY: live handle, NULL options, out pointer.
    let s = unsafe { quire_save(doc, ptr::null(), &raw mut buf) };
    assert_eq!(s, QuireStatus::Ok);
    take(buf)
}

#[test]
fn layers_are_listed_chosen_for_renders_and_saved() {
    let doc = open(&layered(), None);
    assert_eq!(
        layers(doc),
        "[{\"id\":5,\"name\":\"A \\\"one\\\"\",\"visible\":true,\"locked\":false},\
         {\"id\":6,\"name\":\"Two\",\"visible\":false,\"locked\":true}]"
    );
    let default = [RED, WHITE, BLUE];
    assert_eq!(render(doc), default);
    let before = save(doc);
    let plain = files(doc);

    // 6 on turns 5 off (the group). Any byte but 0 is true.
    assert_eq!(set_render(doc, &[6], &[2]), QuireStatus::Ok);
    let chosen = [WHITE, RED, BLUE];
    assert_eq!(render(doc), chosen);
    assert_eq!(view(doc), chosen);
    assert_eq!(redrawn(doc), chosen);
    let got = files(doc);
    for (a, b) in got.iter().zip(&plain) {
        assert_ne!(a, b);
    }
    // The listing and the saved bytes are the defaults still.
    assert!(layers(doc).contains("\"id\":6,\"name\":\"Two\",\"visible\":false"));
    assert_eq!(save(doc), before);

    // A refused choice leaves the previous one.
    assert_eq!(
        set_render(doc, &[5, 4], &[1, 1]),
        QuireStatus::InvalidArgument
    );
    assert_eq!(render(doc), chosen);
    // SAFETY: live handle; NULL arrays with a count are refused.
    let s = unsafe { quire_set_render_layers(doc, ptr::null(), ptr::null(), 1) };
    assert_eq!(s, QuireStatus::InvalidArgument);

    // A new choice replaces it, and none goes back to the defaults.
    assert_eq!(set_render(doc, &[5], &[0]), QuireStatus::Ok);
    assert_eq!(render(doc), [WHITE, WHITE, BLUE]);
    assert_eq!(set_render(doc, &[], &[]), QuireStatus::Ok);
    assert_eq!(render(doc), default);
    assert_eq!(files(doc), plain);

    let (ids, on) = ([6u32], [true]);
    // SAFETY: live handle; arrays of one value.
    let s = unsafe { quire_set_default_layers(doc, ids.as_ptr(), on.as_ptr(), 1) };
    assert_eq!(s, QuireStatus::Ok);
    assert_eq!(render(doc), chosen);
    let saved = open(&save(doc), None);
    assert_eq!(render(saved), chosen);
    let json = layers(saved);
    assert!(
        json.contains("\"name\":\"A \\\"one\\\"\",\"visible\":false"),
        "{json}"
    );
    assert!(json.contains("\"name\":\"Two\",\"visible\":true"), "{json}");
    // SAFETY: two handles, freed once each.
    unsafe {
        quire_free(saved);
        quire_free(doc);
    }
}
