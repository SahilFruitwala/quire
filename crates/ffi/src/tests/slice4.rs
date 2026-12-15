//! Slice 4a C ABI tests (#258): page boxes, resize, impose, fromImages,
//! renderPageView, and extended image/save options.

use super::*;

#[test]
fn set_page_box_and_resize_pages() {
    let doc = open(&fixture("classic.pdf"), None);
    let pages = [1u32];
    let crop = [10.0, 20.0, 210.0, 320.0];
    // SAFETY: live handle and valid pointers.
    let s = unsafe {
        quire_set_page_box(
            doc,
            pages.as_ptr(),
            pages.len(),
            ptr::null(),
            QUIRE_BOX_CROP,
            &raw const crop,
        )
    };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());

    let (mut w, mut h) = (0.0, 0.0);
    // SAFETY: live handle and out pointers.
    let s = unsafe { quire_page_size(doc, 1, &raw mut w, &raw mut h) };
    assert_eq!(s, QuireStatus::Ok);
    assert!(
        (w - 200.0).abs() < 1e-6 && (h - 300.0).abs() < 1e-6,
        "got {w}x{h}"
    );

    // Removing CropBox restores MediaBox size.
    // SAFETY: live handle and NULL rect.
    let s = unsafe {
        quire_set_page_box(
            doc,
            pages.as_ptr(),
            pages.len(),
            ptr::null(),
            QUIRE_BOX_CROP,
            ptr::null(),
        )
    };
    assert_eq!(s, QuireStatus::Ok);

    // Resize by explicit dimensions.
    // SAFETY: live handle and valid selection.
    let s = unsafe { quire_resize_pages(doc, pages.as_ptr(), 1, ptr::null(), 400.0, 500.0, 0.0) };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    // SAFETY: live handle and out pointers.
    let s = unsafe { quire_page_size(doc, 1, &raw mut w, &raw mut h) };
    assert_eq!(s, QuireStatus::Ok);
    assert!(
        (w - 400.0).abs() < 1e-6 && (h - 500.0).abs() < 1e-6,
        "got {w}x{h}"
    );

    // Resize by scale factor.
    // SAFETY: live handle and valid spec.
    let s = unsafe { quire_resize_pages(doc, ptr::null(), 0, c"1".as_ptr(), 0.0, 0.0, 0.5) };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    // SAFETY: live handle and out pointers.
    let s = unsafe { quire_page_size(doc, 1, &raw mut w, &raw mut h) };
    assert_eq!(s, QuireStatus::Ok);
    assert!(
        (w - 200.0).abs() < 1e-6 && (h - 250.0).abs() < 1e-6,
        "got {w}x{h}"
    );

    // SAFETY: live handle, freed once.
    unsafe { quire_free(doc) };
}

#[test]
fn impose_nup_sheets() {
    let doc = open(&fixture("classic.pdf"), None);
    // classic.pdf has 3 pages; add one more for a 2x2 sheet.
    // SAFETY: live handle.
    let s = unsafe { quire_insert_pages(doc, 2, doc, [1u32].as_ptr(), 1, ptr::null()) };
    assert_eq!(s, QuireStatus::Ok);
    assert_eq!(page_count(doc), 4);

    let mut opts = QuireImposeOptions::default();
    // SAFETY: valid out pointer.
    unsafe { quire_impose_options_init(&raw mut opts) };
    opts.cols = 2;
    opts.rows = 2;
    opts.sheet_width = 612.0;
    opts.sheet_height = 792.0;
    opts.margin = 18.0;
    opts.gap = 12.0;

    let mut out = ptr::null_mut();
    // SAFETY: live handle and valid pointers.
    let s = unsafe {
        quire_impose(
            doc,
            ptr::null(),
            0,
            ptr::null(),
            &raw const opts,
            &raw mut out,
        )
    };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    assert_eq!(page_count(out), 1);

    let (mut w, mut h) = (0.0, 0.0);
    // SAFETY: live handle and out pointers.
    let s = unsafe { quire_page_size(out, 1, &raw mut w, &raw mut h) };
    assert_eq!(s, QuireStatus::Ok);
    assert!((w - 612.0).abs() < 1e-6 && (h - 792.0).abs() < 1e-6);

    // SAFETY: live handles, freed once.
    unsafe {
        quire_free(out);
        quire_free(doc);
    }
}

#[test]
fn from_images_builds_pdf() {
    let doc = open(&fixture("classic.pdf"), None);
    let mut png = QuireBuffer::EMPTY;
    // SAFETY: live handle and out pointer.
    let s = unsafe { quire_render_page_png(doc, 1, ptr::null(), &raw mut png) };
    assert_eq!(s, QuireStatus::Ok);
    let png_bytes = take(png);
    assert!(!png_bytes.is_empty());

    let inputs = [
        QuireImageInput {
            data: png_bytes.as_ptr(),
            len: png_bytes.len(),
        },
        QuireImageInput {
            data: png_bytes.as_ptr(),
            len: png_bytes.len(),
        },
    ];
    let mut opts = QuireImagesOptions::default();
    // SAFETY: valid pointer.
    unsafe { quire_images_options_init(&raw mut opts) };
    opts.page_width = 595.0;
    opts.page_height = 842.0;
    opts.margin = 36.0;

    let mut out = ptr::null_mut();
    // SAFETY: valid inputs and out pointer.
    let s = unsafe {
        quire_from_images(
            inputs.as_ptr(),
            inputs.len(),
            &raw const opts,
            ptr::null(),
            &raw mut out,
        )
    };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    assert_eq!(page_count(out), 2);
    let (mut w, mut h) = (0.0, 0.0);
    // SAFETY: live handle and out pointers.
    let s = unsafe { quire_page_size(out, 1, &raw mut w, &raw mut h) };
    assert_eq!(s, QuireStatus::Ok);
    assert!((w - 595.0).abs() < 1e-6 && (h - 842.0).abs() < 1e-6);

    // SAFETY: live handles, freed once.
    unsafe {
        quire_free(out);
        quire_free(doc);
    }
}

#[test]
fn render_page_view_matches_render_page() {
    let _g = fonts_lock();
    let doc = open(&fixture("classic.pdf"), None);
    let mut ro = QuireRenderOptions::default();
    // SAFETY: valid pointer.
    unsafe { quire_render_options_init(&raw mut ro) };
    ro.scale = 0.5;
    ro.format = QUIRE_PIXELS_RGB;

    let mut pm = QuirePixmap {
        pixels: QuireBuffer::EMPTY,
        width: 0,
        height: 0,
        stride: 0,
        channels: 0,
    };
    // SAFETY: live handle and out pointer.
    let s = unsafe { quire_render_page(doc, 1, &raw const ro, &raw mut pm) };
    assert_eq!(s, QuireStatus::Ok);
    let owned = take(pm.pixels);

    let mut view = QuirePixmapView {
        data: ptr::null(),
        len: 0,
        width: 0,
        height: 0,
        stride: 0,
        channels: 0,
    };
    // SAFETY: live handle and out pointer.
    let s = unsafe { quire_render_page_view(doc, 1, &raw const ro, &raw mut view) };
    assert_eq!(s, QuireStatus::Ok);
    assert_eq!(view.width, pm.width);
    assert_eq!(view.height, pm.height);
    assert_eq!(view.stride, pm.stride);
    assert_eq!(view.channels, pm.channels);
    assert_eq!(view.len, owned.len());
    // SAFETY: borrowed view is valid until next render_page_view or free.
    let borrowed = unsafe { std::slice::from_raw_parts(view.data, view.len) };
    assert_eq!(borrowed, owned.as_slice());

    // SAFETY: live handle, freed once.
    unsafe { quire_free(doc) };
}

#[test]
fn extended_save_image_options_and_validation() {
    let doc = open(&fixture("classic.pdf"), None);
    let mut opts = QuireSaveOptions::default();
    // SAFETY: valid pointer.
    unsafe { quire_save_options_init(&raw mut opts) };
    opts.compress_level = 6;
    opts.recompress_flate = false;
    opts.subset_fonts = true;
    opts.image_quality = 80;
    opts.max_dpi = 150;
    opts.bilevel_dpi = 300;
    opts.min_ssim = 955;
    opts.min_quality = 40;
    opts.min_palette_psnr = 400;

    let mut out = QuireBuffer::EMPTY;
    // SAFETY: live handle and valid pointers.
    let s = unsafe { quire_save(doc, &raw const opts, &raw mut out) };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    assert!(take(out).starts_with(b"%PDF-"));

    // Validation: min_ssim without image_quality fails.
    opts.image_quality = 0;
    let mut out2 = QuireBuffer::EMPTY;
    // SAFETY: live handle and valid pointers.
    let s = unsafe { quire_save(doc, &raw const opts, &raw mut out2) };
    assert_eq!(s, QuireStatus::InvalidArgument);

    // Validation: min_ssim > 1000 fails.
    opts.image_quality = 80;
    opts.min_ssim = 1001;
    // SAFETY: live handle and valid pointers.
    let s = unsafe { quire_save(doc, &raw const opts, &raw mut out2) };
    assert_eq!(s, QuireStatus::InvalidArgument);

    // SAFETY: live handle, freed once.
    unsafe { quire_free(doc) };
}
