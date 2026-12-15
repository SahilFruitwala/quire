//! Slice 4b C ABI tests (#258): placeImage, addFont, drawText, Drawing, sign.

use super::*;

fn corpus_file(rel: &str) -> Vec<u8> {
    let path = format!("{}/../../tests/corpus/{rel}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(path).unwrap()
}

#[test]
fn place_image_draw_text_and_drawing() {
    // Create a blank 1-page document and obtain a PNG from classic.pdf.
    let src = open(&fixture("classic.pdf"), None);
    let mut png_buf = QuireBuffer::EMPTY;
    // SAFETY: live handle and out pointer.
    let s = unsafe { quire_render_page_png(src, 1, ptr::null(), &raw mut png_buf) };
    assert_eq!(s, QuireStatus::Ok);
    let png = take(png_buf);
    // SAFETY: live handle, freed once.
    unsafe { quire_free(src) };

    let mut doc = ptr::null_mut();
    // SAFETY: valid out pointer.
    let s = unsafe { quire_create(&raw mut doc) };
    assert_eq!(s, QuireStatus::Ok);
    // SAFETY: live handle.
    let s = unsafe { quire_insert_blank_page(doc, 1, 612.0, 792.0) };
    assert_eq!(s, QuireStatus::Ok);

    // place_image
    let rect = [72.0, 500.0, 272.0, 700.0];
    // SAFETY: live handle and valid pointers.
    let s = unsafe {
        quire_place_image(
            doc,
            1,
            png.as_ptr(),
            png.len(),
            &raw const rect,
            QUIRE_IMAGE_FIT_CONTAIN,
            QUIRE_STAMP_MODE_CONTENT,
            0.9,
        )
    };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());

    // draw_text with standard font
    let mut topts = QuireDrawTextOptions::default();
    // SAFETY: valid pointer.
    unsafe { quire_draw_text_options_init(&raw mut topts) };
    topts.size = 14.0;
    topts.color = [0.1, 0.2, 0.3];
    topts.align = QUIRE_ALIGN_CENTER;
    let trect = [72.0, 350.0, 540.0, 450.0];
    let mut layout = QuireTextLayout::default();
    // SAFETY: live handle and valid pointers.
    let s = unsafe {
        quire_draw_text(
            doc,
            1,
            c"Hello from C ABI".as_ptr(),
            &raw const trect,
            &raw const topts,
            &raw mut layout,
        )
    };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    assert!(layout.lines >= 1);
    assert!(layout.fits);

    // Drawing builder
    let dr = quire_drawing_new();
    assert!(!dr.is_null());
    // SAFETY: live drawing handle.
    let s = unsafe { quire_drawing_save(dr) };
    assert_eq!(s, QuireStatus::Ok);
    // SAFETY: live drawing handle.
    let s = unsafe { quire_drawing_fill_color(dr, 3, 0.8, 0.2, 0.1, 0.0) };
    assert_eq!(s, QuireStatus::Ok);
    // SAFETY: live drawing handle.
    let s = unsafe { quire_drawing_stroke_color(dr, 1, 0.0, 0.0, 0.0, 0.0) };
    assert_eq!(s, QuireStatus::Ok);
    // SAFETY: live drawing handle.
    let s = unsafe { quire_drawing_line_width(dr, 2.0) };
    assert_eq!(s, QuireStatus::Ok);
    let dash = [4.0, 2.0];
    // SAFETY: live drawing handle and valid slice.
    let s = unsafe { quire_drawing_dash(dr, dash.as_ptr(), dash.len(), 0.0) };
    assert_eq!(s, QuireStatus::Ok);
    // SAFETY: live drawing handle.
    let s = unsafe { quire_drawing_opacity(dr, 0.7, 1.0) };
    assert_eq!(s, QuireStatus::Ok);
    // SAFETY: live drawing handle and valid C string.
    let s = unsafe { quire_drawing_blend_mode(dr, c"Multiply".as_ptr()) };
    assert_eq!(s, QuireStatus::Ok);
    // SAFETY: live drawing handle.
    let s = unsafe { quire_drawing_rect(dr, 72.0, 100.0, 200.0, 80.0) };
    assert_eq!(s, QuireStatus::Ok);
    // SAFETY: live drawing handle.
    let s = unsafe { quire_drawing_fill_stroke(dr, QUIRE_FILL_NONZERO) };
    assert_eq!(s, QuireStatus::Ok);
    let img_rect = [300.0, 100.0, 400.0, 200.0];
    // SAFETY: live drawing handle and valid image slice.
    let s = unsafe {
        quire_drawing_image(
            dr,
            png.as_ptr(),
            png.len(),
            &raw const img_rect,
            QUIRE_IMAGE_FIT_FILL,
        )
    };
    assert_eq!(s, QuireStatus::Ok);
    // SAFETY: live drawing handle and valid C strings.
    let s = unsafe {
        quire_drawing_text(
            dr,
            72.0,
            220.0,
            c"Vector label".as_ptr(),
            false,
            0,
            c"Helvetica".as_ptr(),
            12.0,
        )
    };
    assert_eq!(s, QuireStatus::Ok);
    // SAFETY: live drawing handle.
    let s = unsafe { quire_drawing_restore(dr) };
    assert_eq!(s, QuireStatus::Ok);

    let mut missing = 99u32;
    // SAFETY: live handles and out pointer.
    let s = unsafe { quire_draw(doc, 1, dr, QUIRE_DRAW_MODE_APPEND, &raw mut missing) };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    assert_eq!(missing, 0);

    // Save and reopen to confirm text is extracted.
    let mut saved = QuireBuffer::EMPTY;
    // SAFETY: live handle and out pointer.
    let s = unsafe { quire_save(doc, ptr::null(), &raw mut saved) };
    assert_eq!(s, QuireStatus::Ok);
    let bytes = take(saved);
    let reopened = open(&bytes, None);
    let mut txt = QuireBuffer::EMPTY;
    // SAFETY: live handle and out pointer.
    let s = unsafe { quire_page_text(reopened, 1, &raw mut txt) };
    assert_eq!(s, QuireStatus::Ok);
    let extracted = String::from_utf8(take(txt)).unwrap();
    assert!(extracted.contains("Hello from C ABI"), "got: {extracted:?}");
    assert!(extracted.contains("Vector label"), "got: {extracted:?}");

    // SAFETY: live handles, freed once.
    unsafe {
        quire_drawing_free(dr);
        quire_free(reopened);
        quire_free(doc);
    }
}

#[test]
fn prepare_and_finish_signature() {
    let doc = open(&fixture("classic.pdf"), None);
    let cert = corpus_file("sign/rsa.pem");
    let ca = corpus_file("sign/ca.pem");
    let chain = [QuireCertBytes {
        data: ca.as_ptr(),
        len: ca.len(),
    }];

    let mut opts = QuireSignOptions::default();
    // SAFETY: valid pointer.
    unsafe { quire_sign_options_init(&raw mut opts) };
    opts.certificate = cert.as_ptr();
    opts.certificate_len = cert.len();
    opts.chain = chain.as_ptr();
    opts.chain_count = chain.len();
    opts.time = c"D:20261215120000Z".as_ptr();
    opts.reason = c"Approved".as_ptr();

    let mut prep = ptr::null_mut();
    // SAFETY: live handle and valid options/out pointer.
    let s = unsafe { quire_prepare_signature(doc, &raw const opts, &raw mut prep) };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    assert!(!prep.is_null());

    // SAFETY: live prepared signature.
    let digest = unsafe { CStr::from_ptr(quire_signature_digest_algorithm(prep)) };
    assert_eq!(digest.to_str().unwrap(), "SHA-256");
    // SAFETY: live prepared signature.
    let kt = unsafe { CStr::from_ptr(quire_signature_key_type(prep)) };
    assert_eq!(kt.to_str().unwrap(), "RSA");

    let mut attrs = QuireBuffer::EMPTY;
    // SAFETY: live handle and out pointer.
    let s = unsafe { quire_signature_signed_attributes(prep, &raw mut attrs) };
    assert_eq!(s, QuireStatus::Ok);
    assert!(!take(attrs).is_empty());

    let fake_sig = [0x5au8; 256];
    let mut signed = QuireBuffer::EMPTY;
    // SAFETY: live handle and valid slice/out pointer.
    let s = unsafe {
        quire_signature_finish(
            prep,
            fake_sig.as_ptr(),
            fake_sig.len(),
            ptr::null(),
            0,
            &raw mut signed,
        )
    };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    let signed_bytes = take(signed);
    assert!(signed_bytes.windows(10).any(|w| w == b"/ByteRange"));

    // Calling finish twice fails cleanly.
    let mut signed2 = QuireBuffer::EMPTY;
    // SAFETY: live handle and valid slice/out pointer.
    let s = unsafe {
        quire_signature_finish(
            prep,
            fake_sig.as_ptr(),
            fake_sig.len(),
            ptr::null(),
            0,
            &raw mut signed2,
        )
    };
    assert_eq!(s, QuireStatus::InvalidArgument);

    // SAFETY: live handles, freed once.
    unsafe {
        quire_signature_free(prep);
        quire_free(doc);
    }
}
