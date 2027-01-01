//! The C ABI called from Rust as C would call it. `tests/c/smoke.c` covers
//! the header and linking.

// Option structs are filled field by field, as C does.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::field_reassign_with_default
)]

use super::*;

/// Held by tests that change the process-wide substitute fonts or depend
/// on them staying put: `quire_clear_fonts` replaces the set, which empties
/// render caches.
static FONTS_LOCK: Mutex<()> = Mutex::new(());

fn fonts_lock() -> std::sync::MutexGuard<'static, ()> {
    FONTS_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

fn fixture(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../tests/corpus/generated/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(path).unwrap()
}

fn open(data: &[u8], password: Option<&CStr>) -> *mut QuireDoc {
    let mut doc = ptr::null_mut();
    let pw = password.map_or(ptr::null(), CStr::as_ptr);
    // SAFETY: valid slice, string and out pointer.
    let s = unsafe { quire_open(data.as_ptr(), data.len(), pw, &raw mut doc) };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    assert!(!doc.is_null());
    doc
}

fn last_message() -> Option<String> {
    let p = quire_last_error_message();
    // SAFETY: NULL or a NUL-terminated string owned by this thread.
    (!p.is_null()).then(|| unsafe { CStr::from_ptr(p) }.to_str().unwrap().to_owned())
}

fn last_code() -> Option<String> {
    let p = quire_last_error_code();
    // SAFETY: as `last_message`.
    (!p.is_null()).then(|| unsafe { CStr::from_ptr(p) }.to_str().unwrap().to_owned())
}

fn page_count(doc: *const QuireDoc) -> u32 {
    let mut n = 0;
    // SAFETY: live handle and out pointer.
    let s = unsafe { quire_page_count(doc, &raw mut n) };
    assert_eq!(s, QuireStatus::Ok);
    n
}

/// The buffer's bytes, then free it.
fn take(mut buf: QuireBuffer) -> Vec<u8> {
    let v = if buf.data.is_null() {
        assert_eq!(buf.len, 0);
        Vec::new()
    } else {
        // SAFETY: a non-empty buffer filled by the engine.
        unsafe { std::slice::from_raw_parts(buf.data, buf.len) }.to_vec()
    };
    // SAFETY: as above; freed once.
    unsafe { quire_buffer_free(&raw mut buf) };
    assert!(buf.data.is_null() && buf.len == 0);
    v
}

fn text(doc: *const QuireDoc, page: u32) -> String {
    let mut buf = QuireBuffer::EMPTY;
    // SAFETY: live handle and out pointer.
    let s = unsafe { quire_page_text(doc, page, &raw mut buf) };
    assert_eq!(s, QuireStatus::Ok);
    String::from_utf8(take(buf)).unwrap()
}

#[test]
fn handles_can_move_between_threads() {
    fn send<T: Send>() {}
    send::<QuireDoc>();
}

#[test]
fn version_matches_the_crate() {
    // SAFETY: a static NUL-terminated string.
    let v = unsafe { CStr::from_ptr(quire_version()) };
    assert_eq!(v.to_str().unwrap(), env!("CARGO_PKG_VERSION"));
}

#[test]
fn open_count_size_text_and_free() {
    let doc = open(&fixture("classic.pdf"), None);
    assert_eq!(page_count(doc), 3);
    let (mut w, mut h) = (0.0, 0.0);
    // SAFETY: live handle and out pointers.
    let s = unsafe { quire_page_size(doc, 1, &raw mut w, &raw mut h) };
    assert_eq!(s, QuireStatus::Ok);
    assert_eq!((w, h), (612.0, 792.0));
    assert_eq!(text(doc, 2).trim(), "Page 2");
    // SAFETY: live handle, freed once.
    unsafe { quire_free(doc) };
}

#[test]
fn errors_set_status_code_and_message() {
    let mut doc = ptr::null_mut();
    let junk = b"not a pdf at all";
    // SAFETY: valid slice and out pointer.
    let s = unsafe { quire_open(junk.as_ptr(), junk.len(), ptr::null(), &raw mut doc) };
    assert_ne!(s, QuireStatus::Ok);
    assert!(doc.is_null());
    assert!(last_code().is_some());
    assert!(last_message().is_some());

    // NULL arguments are invalid-argument errors, not crashes.
    // SAFETY: NULL is allowed and rejected.
    let s = unsafe { quire_open(ptr::null(), 10, ptr::null(), &raw mut doc) };
    assert_eq!(s, QuireStatus::InvalidArgument);
    assert_eq!(last_code().as_deref(), Some("invalid-argument"));
    // SAFETY: NULL out pointer is rejected.
    let s = unsafe { quire_open(junk.as_ptr(), junk.len(), ptr::null(), ptr::null_mut()) };
    assert_eq!(s, QuireStatus::InvalidArgument);
    let mut n = 7;
    // SAFETY: NULL handle is rejected; `n` is cleared first.
    let s = unsafe { quire_page_count(ptr::null(), &raw mut n) };
    assert_eq!(s, QuireStatus::InvalidArgument);
    assert_eq!(n, 0);

    // Page numbers are 1-based and checked.
    let doc = open(&fixture("classic.pdf"), None);
    let mut buf = QuireBuffer::EMPTY;
    // SAFETY: live handle and out pointer.
    let s = unsafe { quire_page_text(doc, 0, &raw mut buf) };
    assert_eq!(s, QuireStatus::InvalidArgument);
    // SAFETY: live handle and out pointer.
    let s = unsafe { quire_page_text(doc, 4, &raw mut buf) };
    assert_ne!(s, QuireStatus::Ok);
    assert!(buf.data.is_null());
    // SAFETY: live handle, freed once.
    unsafe { quire_free(doc) };
}

#[test]
fn passwords() {
    let data = fixture("encrypted-aes256-r5.pdf");
    let mut doc = ptr::null_mut();
    let wrong = c"wrong";
    // SAFETY: valid slice, string and out pointer.
    let s = unsafe { quire_open(data.as_ptr(), data.len(), wrong.as_ptr(), &raw mut doc) };
    assert_eq!(s, QuireStatus::Password);
    assert_eq!(last_code().as_deref(), Some("password"));
    let doc = open(&data, Some(c"user"));
    assert!(page_count(doc) > 0);
    // SAFETY: live handle, freed once.
    unsafe { quire_free(doc) };
}

#[test]
fn edit_save_and_reopen() {
    let doc = open(&fixture("classic.pdf"), None);
    let del = [2u32];
    // SAFETY: live handle and a 1-value list.
    let s = unsafe { quire_delete_pages(doc, del.as_ptr(), 1) };
    assert_eq!(s, QuireStatus::Ok);
    let order = [2u32, 1];
    // SAFETY: live handle and a 2-value list.
    let s = unsafe { quire_reorder_pages(doc, order.as_ptr(), 2) };
    assert_eq!(s, QuireStatus::Ok);
    let rot = [1u32];
    // SAFETY: live handle and a 1-value list.
    let s = unsafe { quire_rotate_pages(doc, rot.as_ptr(), 1, 90) };
    assert_eq!(s, QuireStatus::Ok);
    // SAFETY: a 1-value list; 45 degrees is rejected.
    let s = unsafe { quire_rotate_pages(doc, rot.as_ptr(), 1, 45) };
    assert_eq!(s, QuireStatus::InvalidArgument);

    let mut opts = QuireSaveOptions::default();
    // SAFETY: a writable struct.
    unsafe { quire_save_options_init(&raw mut opts) };
    opts.compress_level = 6;
    let mut buf = QuireBuffer::EMPTY;
    // SAFETY: live handle, filled options and out pointer.
    let s = unsafe { quire_save(doc, &raw const opts, &raw mut buf) };
    assert_eq!(s, QuireStatus::Ok);
    let saved = take(buf);
    assert!(saved.starts_with(b"%PDF-"));
    // SAFETY: live handle, freed once.
    unsafe { quire_free(doc) };

    let again = open(&saved, None);
    assert_eq!(page_count(again), 2);
    assert_eq!(text(again, 1).trim(), "Page 3");
    assert_eq!(text(again, 2).trim(), "Page 1");
    let (mut w, mut h) = (0.0, 0.0);
    // SAFETY: live handle and out pointers.
    unsafe { quire_page_size(again, 1, &raw mut w, &raw mut h) };
    assert_eq!((w, h), (792.0, 612.0));
    // SAFETY: live handle, freed once.
    unsafe { quire_free(again) };
}

#[test]
fn save_options_are_checked() {
    let doc = open(&fixture("classic.pdf"), None);
    let mut opts = QuireSaveOptions::default();
    opts.grayscale_images = true;
    let mut buf = QuireBuffer::EMPTY;
    // SAFETY: live handle, options and out pointer.
    let s = unsafe { quire_save(doc, &raw const opts, &raw mut buf) };
    assert_eq!(s, QuireStatus::InvalidArgument);
    // Subsetting happens only with compression; alone it would do nothing.
    opts = QuireSaveOptions::default();
    opts.subset_fonts = true;
    // SAFETY: as above.
    let s = unsafe { quire_save(doc, &raw const opts, &raw mut buf) };
    assert_eq!(s, QuireStatus::InvalidArgument);
    opts.compress_level = 6;
    // SAFETY: as above.
    let s = unsafe { quire_save(doc, &raw const opts, &raw mut buf) };
    assert_eq!(s, QuireStatus::Ok);
    drop(take(buf));
    buf = QuireBuffer::EMPTY;
    opts = QuireSaveOptions::default();
    opts.struct_size = 0;
    // SAFETY: as above.
    let s = unsafe { quire_save(doc, &raw const opts, &raw mut buf) };
    assert_eq!(s, QuireStatus::InvalidArgument);
    // SAFETY: NULL options are the defaults.
    let s = unsafe { quire_save(doc, ptr::null(), &raw mut buf) };
    assert_eq!(s, QuireStatus::Ok);
    drop(take(buf));
    // SAFETY: live handle, freed once.
    unsafe { quire_free(doc) };
}

/// A caller built against an older, smaller struct keeps the defaults for
/// the fields it doesn't have.
#[test]
fn older_option_structs_keep_defaults() {
    let mut given = QuireRenderOptions::default();
    given.scale = 2.0;
    given.annotations = false;
    given.struct_size = std::mem::offset_of!(QuireRenderOptions, dpi);
    // SAFETY: `given` is a whole struct; only `struct_size` bytes are read.
    let o = unsafe { read_options(&raw const given, QuireRenderOptions::default()) }.unwrap();
    assert_eq!(o.scale, 2.0);
    assert!(o.annotations, "past struct_size: the default");

    // The struct before `text`: `region` was its last field, and the padding
    // after it holds whatever the caller's stack did.
    let old = (std::mem::offset_of!(QuireRenderOptions, region) + size_of::<[u32; 4]>())
        .next_multiple_of(align_of::<QuireRenderOptions>());
    assert!(std::mem::offset_of!(QuireRenderOptions, text) >= old);
    given.struct_size = old;
    given.text = false;
    // SAFETY: as above.
    let o = unsafe { read_options(&raw const given, QuireRenderOptions::default()) }.unwrap();
    assert!(!o.annotations && o.text);
}

#[test]
fn render_without_text() {
    let doc = open(&fixture("classic.pdf"), None);
    let mut opts = QuireRenderOptions::default();
    let mut with = QuireBuffer::EMPTY;
    // SAFETY: live handle, options and out pointer.
    let s = unsafe { quire_render_page_png(doc, 1, &raw const opts, &raw mut with) };
    assert_eq!(s, QuireStatus::Ok);
    opts.text = false;
    let mut without = QuireBuffer::EMPTY;
    // SAFETY: as above.
    let s = unsafe { quire_render_page_png(doc, 1, &raw const opts, &raw mut without) };
    assert_eq!(s, QuireStatus::Ok);
    assert_ne!(take(with), take(without));
    // SAFETY: live handle, freed once.
    unsafe { quire_free(doc) };
}

#[test]
fn render_pixels_and_png() {
    let _fonts = fonts_lock();
    let doc = open(&fixture("classic.pdf"), None);
    let mut opts = QuireRenderOptions::default();
    // SAFETY: a writable struct.
    unsafe { quire_render_options_init(&raw mut opts) };
    opts.dpi = 36.0;
    opts.format = QUIRE_PIXELS_RGB;
    let mut pm = QuirePixmap {
        pixels: QuireBuffer::EMPTY,
        width: 0,
        height: 0,
        stride: 0,
        channels: 0,
    };
    // SAFETY: live handle, options and out pointer.
    let s = unsafe { quire_render_page(doc, 1, &raw const opts, &raw mut pm) };
    assert_eq!(s, QuireStatus::Ok);
    assert_eq!((pm.width, pm.height, pm.channels), (306, 396, 3));
    assert_eq!(pm.pixels.len, pm.stride * pm.height as usize);
    let px = take(pm.pixels);
    assert!(
        px.iter().any(|&b| b < 200),
        "bundled standard-14 fonts draw non-embedded Helvetica by default"
    );

    // Clearing fonts explicitly disables bundled fallbacks.
    quire_clear_fonts();
    pm.pixels = QuireBuffer::EMPTY;
    // SAFETY: live handle, options and out pointer.
    let s = unsafe { quire_render_page(doc, 1, &raw const opts, &raw mut pm) };
    assert_eq!(s, QuireStatus::Ok);
    let blank = take(pm.pixels);
    assert!(blank.iter().all(|&b| b == 255), "cleared fonts: blank");
    *FONTS.lock().unwrap_or_else(PoisonError::into_inner) = FontSet::default();

    opts.format = 9;
    let mut png = QuireBuffer::EMPTY;
    // SAFETY: as above.
    let s = unsafe { quire_render_page_png(doc, 1, &raw const opts, &raw mut png) };
    assert_eq!(s, QuireStatus::InvalidArgument);
    // SAFETY: NULL options are the defaults.
    let s = unsafe { quire_render_page_png(doc, 1, ptr::null(), &raw mut png) };
    assert_eq!(s, QuireStatus::Ok);
    assert!(take(png).starts_with(b"\x89PNG"));
    // SAFETY: live handle, freed once.
    unsafe { quire_free(doc) };
}

#[test]
fn svg_and_vector_pdf() {
    let doc = open(&fixture("fonts-truetype-simple.pdf"), None);
    let mut svg = QuireBuffer::EMPTY;
    // SAFETY: live handle and out pointer.
    let s = unsafe { quire_render_page_svg(doc, 1, true, 0.0, &raw mut svg) };
    assert_eq!(s, QuireStatus::Ok);
    let svg = String::from_utf8(take(svg)).unwrap();
    assert!(svg.starts_with("<?xml") && svg.contains("<use"), "{svg}");
    let mut svg = QuireBuffer::EMPTY;
    // SAFETY: as above.
    let s = unsafe { quire_render_page_svg(doc, 0, true, 0.0, &raw mut svg) };
    assert_eq!(s, QuireStatus::InvalidArgument);
    // SAFETY: as above.
    let s = unsafe { quire_render_page_svg(doc, 1, true, -1.0, &raw mut svg) };
    assert_eq!(s, QuireStatus::InvalidArgument);

    let mut plain = QuireBuffer::EMPTY;
    let mut text = QuireBuffer::EMPTY;
    // SAFETY: as above.
    let s = unsafe { quire_render_page_svg(doc, 1, true, 0.0, &raw mut plain) };
    assert_eq!(s, QuireStatus::Ok);
    // SAFETY: as above.
    let s = unsafe { quire_render_page_svg_selectable(doc, 1, true, 0.0, &raw mut text) };
    assert_eq!(s, QuireStatus::Ok);
    let plain = String::from_utf8(take(plain)).unwrap();
    let text = String::from_utf8(take(text)).unwrap();
    assert!(
        !plain.contains("<text") && text.contains("<tspan "),
        "{text}"
    );
    assert!(text.len() > plain.len());

    let mut out = ptr::null_mut();
    // SAFETY: live handle; NULL pages with count 0 is every page.
    let s = unsafe { quire_pages_to_pdf(doc, ptr::null(), 0, true, 0.0, &raw mut out) };
    assert_eq!(s, QuireStatus::Ok);
    assert_eq!(page_count(out), page_count(doc));
    // SAFETY: live handle, freed once.
    unsafe { quire_free(out) };
    let pages = [1u32, 1];
    let mut out = ptr::null_mut();
    // SAFETY: valid page list.
    let s = unsafe { quire_pages_to_pdf(doc, pages.as_ptr(), 2, false, 300.0, &raw mut out) };
    assert_eq!(s, QuireStatus::Ok);
    assert_eq!(page_count(out), 2);
    // SAFETY: live handle, freed once.
    unsafe { quire_free(out) };
    let bad = [9u32];
    let mut out = ptr::null_mut();
    // SAFETY: valid page list.
    let s = unsafe { quire_pages_to_pdf(doc, bad.as_ptr(), 1, true, 0.0, &raw mut out) };
    assert_eq!(s, QuireStatus::InvalidArgument);
    assert!(out.is_null());
    // SAFETY: live handle, freed once.
    unsafe { quire_free(doc) };
}

#[test]
fn font_registration_is_checked() {
    let _fonts = fonts_lock();
    let bad_slot = c"no-such-slot";
    // SAFETY: valid string and slice.
    let s = unsafe { quire_register_font(bad_slot.as_ptr(), [0u8; 4].as_ptr(), 4) };
    assert_eq!(s, QuireStatus::InvalidArgument);
    // SAFETY: valid string; NULL data with len 0 is allowed, then rejected
    // by the font parser.
    let s = unsafe { quire_register_font(c"sans".as_ptr(), ptr::null(), 0) };
    assert_ne!(s, QuireStatus::Ok);
    quire_clear_fonts();
    *FONTS.lock().unwrap_or_else(PoisonError::into_inner) = FontSet::default();
}

#[test]
fn merge_keeps_inputs_and_warnings() {
    let a = open(&fixture("classic.pdf"), None);
    let b = open(&fixture("bad-startxref.pdf"), None);
    let inputs = [a.cast_const(), b.cast_const()];
    let mut out = ptr::null_mut();
    // SAFETY: two live handles and an out pointer.
    let s = unsafe { quire_merge(inputs.as_ptr(), 2, true, &raw mut out) };
    assert_eq!(s, QuireStatus::Ok);
    assert_eq!(page_count(out), page_count(a) + page_count(b));
    assert_eq!(page_count(a), 3);

    let mut buf = QuireBuffer::EMPTY;
    // SAFETY: live handle and out pointer.
    let s = unsafe { quire_warnings_json(out, &raw mut buf) };
    assert_eq!(s, QuireStatus::Ok);
    let json = String::from_utf8(take(buf)).unwrap();
    assert!(json.starts_with('[') && json.contains("\"code\""), "{json}");

    // SAFETY: live handle, freed once.
    unsafe { quire_free(out) };

    // SAFETY: NULL list is rejected, and `out` is cleared.
    let s = unsafe { quire_merge(ptr::null(), 2, false, &raw mut out) };
    assert_eq!(s, QuireStatus::InvalidArgument);
    assert!(out.is_null());
    // SAFETY: live handles, each freed once.
    unsafe {
        quire_free(a);
        quire_free(b);
    }
}

#[test]
fn create_and_free_null() {
    let mut doc = ptr::null_mut();
    // SAFETY: out pointer.
    assert_eq!(unsafe { quire_create(&raw mut doc) }, QuireStatus::Ok);
    assert_eq!(page_count(doc), 0);
    // SAFETY: live handle; then NULL, a no-op.
    unsafe {
        quire_free(doc);
        quire_free(ptr::null_mut());
        quire_buffer_free(ptr::null_mut());
    }
}

#[test]
fn empty_results_are_null_buffers() {
    let b = QuireBuffer::from_vec(Vec::new());
    assert!(b.data.is_null() && b.len == 0);
}

#[test]
fn page_size_clears_the_output_it_has() {
    let doc = open(&fixture("classic.pdf"), None);
    let mut w = 5.0;
    // SAFETY: live handle; NULL height is rejected.
    let s = unsafe { quire_page_size(doc, 1, &raw mut w, ptr::null_mut()) };
    assert_eq!(s, QuireStatus::InvalidArgument);
    assert_eq!(w, 0.0);
    // SAFETY: live handle, freed once.
    unsafe { quire_free(doc) };
}

#[test]
fn pnm_and_pam() {
    let doc = open(&fixture("classic.pdf"), None);
    let mut opts = QuireRenderOptions::default();
    opts.dpi = 36.0;
    opts.format = QUIRE_PIXELS_GRAY;
    let mut pnm = QuireBuffer::EMPTY;
    // SAFETY: live handle, options and out pointer.
    let s = unsafe { quire_render_page_pnm(doc, 1, &raw const opts, &raw mut pnm) };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    let pnm = take(pnm);
    assert!(pnm.starts_with(b"P5\n306 396\n255\n"));
    assert_eq!(pnm.len(), 15 + 306 * 396);

    opts.format = QUIRE_PIXELS_RGBA;
    opts.transparent = true;
    let mut pam = QuireBuffer::EMPTY;
    // SAFETY: as above.
    let s = unsafe { quire_render_page_pam(doc, 1, &raw const opts, &raw mut pam) };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    let pam = take(pam);
    let header = b"P7\nWIDTH 306\nHEIGHT 396\nDEPTH 4\nMAXVAL 255\nTUPLTYPE RGB_ALPHA\nENDHDR\n";
    assert!(pam.starts_with(header));
    assert_eq!(pam.len(), header.len() + 4 * 306 * 396);
    // The first pixel is bare page: transparent, so alpha was kept.
    assert_eq!(pam[header.len() + 3], 0);

    let mut out = QuireBuffer::EMPTY;
    // SAFETY: as above.
    let s = unsafe { quire_render_page_pnm(doc, 1, &raw const opts, &raw mut out) };
    assert_eq!(s, QuireStatus::InvalidArgument);
    assert!(last_message().unwrap().contains("transparency"));
    assert!(out.data.is_null() && out.len == 0);
    for page in [0, 4] {
        // SAFETY: NULL options are the defaults.
        let s = unsafe { quire_render_page_pnm(doc, page, ptr::null(), &raw mut out) };
        assert_eq!(s, QuireStatus::InvalidArgument);
        // SAFETY: as above.
        let s = unsafe { quire_render_page_pam(doc, page, ptr::null(), &raw mut out) };
        assert_eq!(s, QuireStatus::InvalidArgument);
        assert!(out.data.is_null() && out.len == 0);
    }
    // SAFETY: live handle, freed once.
    unsafe { quire_free(doc) };
}

#[test]
fn cbz() {
    let doc = open(&fixture("classic.pdf"), None);
    let render = |pages: *const u32, count, opts: *const QuireRenderOptions, quality| {
        let mut out = QuireBuffer::EMPTY;
        // SAFETY: live handle; the callers pass valid pages and options.
        let s = unsafe { quire_render_cbz(doc, pages, count, opts, quality, &raw mut out) };
        (s, take(out))
    };
    let holds = |d: &[u8], want: &[u8]| d.windows(want.len()).any(|w| w == want);

    // Every page as PNG; the archive opens again at its pages' sizes.
    let (s, all) = render(ptr::null(), 0, ptr::null(), 0);
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    assert!(all.starts_with(b"PK\x03\x04"));
    assert!(holds(&all, b"0003.png") && !holds(&all, b"0004.png"));
    let again = open(&all, None);
    assert_eq!(page_count(again), 3);
    let (mut w, mut h) = (0.0, 0.0);
    // SAFETY: live handle and out pointers.
    let s = unsafe { quire_page_size(again, 1, &raw mut w, &raw mut h) };
    assert_eq!(s, QuireStatus::Ok);
    assert!(
        (w - 612.0).abs() < 0.1 && (h - 792.0).abs() < 0.1,
        "{w} {h}"
    );
    // SAFETY: live handle, freed once.
    unsafe { quire_free(again) };

    // Chosen pages as JPEG.
    let pages = [3u32, 1];
    let mut opts = QuireRenderOptions::default();
    opts.dpi = 36.0;
    let (s, some) = render(pages.as_ptr(), 2, &raw const opts, 80);
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    assert!(holds(&some, b"0002.jpg") && !holds(&some, b"0003.jpg"));
    assert!(holds(&some, b"JFIF"));

    let refused = |pages: *const u32, count, opts: *const QuireRenderOptions, quality| {
        let (s, out) = render(pages, count, opts, quality);
        assert_eq!(s, QuireStatus::InvalidArgument);
        assert!(out.is_empty());
        last_message().unwrap()
    };
    for bad in [0u32, 4] {
        refused(&raw const bad, 1, ptr::null(), 0);
    }
    assert!(refused(pages.as_ptr(), 0, ptr::null(), 0).contains("no pages"));
    assert!(refused(ptr::null(), 2, ptr::null(), 0).contains("NULL"));
    assert!(refused(ptr::null(), 0, ptr::null(), 101).contains("quality"));
    opts.transparent = true;
    assert!(refused(ptr::null(), 0, &raw const opts, 80).contains("transparency"));
    let (s, _) = render(ptr::null(), 0, &raw const opts, 0);
    assert_eq!(s, QuireStatus::Ok, "PNG keeps transparency");
    opts.transparent = false;
    opts.region = [0, 0, 10, 10];
    assert!(refused(ptr::null(), 0, &raw const opts, 0).contains("region"));
    // SAFETY: live handle, freed once.
    unsafe { quire_free(doc) };
}

/// `width` overrides `scale`, so an unused `scale` of 0 is fine.
#[test]
fn render_fit_ignores_scale() {
    let doc = open(&fixture("classic.pdf"), None);
    let mut opts = QuireRenderOptions::default();
    opts.scale = 0.0;
    opts.width = 102;
    let mut png = QuireBuffer::EMPTY;
    // SAFETY: live handle, options and out pointer.
    let s = unsafe { quire_render_page_png(doc, 1, &raw const opts, &raw mut png) };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    drop(take(png));
    png = QuireBuffer::EMPTY;
    opts.width = 0;
    // SAFETY: as above; now `scale` applies and is rejected.
    let s = unsafe { quire_render_page_png(doc, 1, &raw const opts, &raw mut png) };
    assert_eq!(s, QuireStatus::InvalidArgument);
    // SAFETY: live handle, freed once.
    unsafe { quire_free(doc) };
}

/// The render cache survives from one render to the next with no fonts
/// registered (D74, D148). Each render reads the substitute fonts afresh,
/// and the cache is keyed on the set's identity, so a new empty set per
/// render would empty it every time.
#[test]
fn render_cache_survives_between_renders() {
    let _fonts = fonts_lock();
    let doc = open(&fixture("fonts-truetype-simple.pdf"), None);
    let blank = page_count(doc) as usize;
    // Before any render: an edit empties the cache by design.
    // SAFETY: a live handle, not otherwise borrowed for this statement.
    let d = unsafe { doc_mut(doc) }.unwrap();
    d.doc.insert_blank_page(blank, None).unwrap();
    let fonts_held = || {
        // SAFETY: a live handle, read between calls.
        let d = unsafe { doc_ref(doc) }.unwrap();
        format!("{:?}", d.render.0.borrow())
    };

    let mut pm = QuirePixmap {
        pixels: QuireBuffer::EMPTY,
        width: 0,
        height: 0,
        stride: 0,
        channels: 0,
    };
    // SAFETY: live handle and out pointer; default options.
    let s = unsafe { quire_render_page(doc, 1, ptr::null(), &raw mut pm) };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    drop(take(pm.pixels));
    let after_text = fonts_held();
    assert_ne!(
        after_text, "RenderCache(0 fonts)",
        "page 1 draws an embedded font"
    );

    // A set alive across the next render, as another handle's would be:
    // without it the allocator could hand a fresh set the old address.
    let _other = fonts();
    pm.pixels = QuireBuffer::EMPTY;
    // The blank page loads no fonts, so whatever the cache holds after it
    // was kept from page 1.
    // SAFETY: as above.
    let s = unsafe { quire_render_page(doc, blank as u32 + 1, ptr::null(), &raw mut pm) };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    drop(take(pm.pixels));
    assert_eq!(fonts_held(), after_text, "the cache was emptied");
    // SAFETY: live handle, freed once.
    unsafe { quire_free(doc) };
}

mod barcode;
mod docx;
mod extract;
mod history;
mod layers;
mod slice2;
mod slice3;
mod slice4;
mod slice4b;
mod slice4c;
mod tables;
mod verify;
