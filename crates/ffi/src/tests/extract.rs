//! Listing and extracting images and fonts (D296).

use super::*;

fn json(buf: QuireBuffer) -> String {
    String::from_utf8(take(buf)).unwrap()
}

/// The buffer a call fills; its status.
fn fill(call: impl FnOnce(*mut QuireBuffer) -> QuireStatus) -> (QuireStatus, String) {
    let mut out = QuireBuffer::EMPTY;
    let s = call(&raw mut out);
    (s, json(out))
}

fn extracted() -> QuireExtractedImage {
    QuireExtractedImage {
        data: QuireBuffer::EMPTY,
        format: 9,
        width: 9,
        height: 9,
        warnings: QuireBuffer::EMPTY,
    }
}

#[test]
fn images_are_listed_and_extracted() {
    let doc = open(&fixture("image.pdf"), None);
    // SAFETY: a live handle and out pointer.
    let (s, all) = fill(|out| unsafe { quire_images_json(doc, 0, out) });
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    let num: u32 = all
        .strip_prefix("[{\"num\":")
        .and_then(|s| s.split(',').next())
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| panic!("{all}"));
    assert!(
        all.contains("\"gen\":0,\"width\":") && all.contains("\"pages\":[1]"),
        "{all}"
    );
    // SAFETY: as above.
    let (_, one) = fill(|out| unsafe { quire_images_json(doc, 1, out) });
    assert_eq!(one, all);
    // SAFETY: as above.
    let (s, none) = fill(|out| unsafe { quire_images_json(doc, 2, out) });
    assert_eq!((s, none.as_str()), (QuireStatus::InvalidArgument, ""));

    let mut o = QuireExtractImageOptions {
        struct_size: 0,
        png: true,
        max_bytes: 0,
    };
    // SAFETY: a valid out pointer.
    unsafe { quire_extract_image_options_init(&raw mut o) };
    assert_eq!(
        (o.struct_size, o.png, o.max_bytes),
        (size_of::<QuireExtractImageOptions>(), false, 256 << 20)
    );
    o.png = true;
    let mut image = extracted();
    // SAFETY: a live handle, an initialised struct and an out pointer.
    let s = unsafe { quire_extract_image(doc, num, 0, &raw const o, &raw mut image) };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    assert_eq!(image.format, QUIRE_IMAGE_FILE_PNG);
    assert!(image.width > 0 && image.height > 0);
    assert_eq!(json(image.warnings), "[]");
    assert!(take(image.data).starts_with(b"\x89PNG"));

    o.max_bytes = 3;
    for (num, generation) in [(num, 0), (999_999, 0), (num, 70_000)] {
        let mut image = extracted();
        // SAFETY: as above.
        let s = unsafe { quire_extract_image(doc, num, generation, &raw const o, &raw mut image) };
        assert_eq!(s, QuireStatus::InvalidArgument);
        assert_eq!((image.format, image.width, image.height), (0, 0, 0));
        assert!(image.data.data.is_null() && image.warnings.data.is_null());
    }
    // SAFETY: NULL arguments are errors.
    let s = unsafe { quire_extract_image(doc, num, 0, ptr::null(), ptr::null_mut()) };
    assert_eq!(s, QuireStatus::InvalidArgument);
    // SAFETY: live handle, freed once.
    unsafe { quire_free(doc) };
}

#[test]
fn fonts_are_listed_and_extracted() {
    let doc = open(&fixture("fonts-truetype-simple.pdf"), None);
    // SAFETY: a live handle and out pointer.
    let (s, all) = fill(|out| unsafe { quire_fonts_json(doc, 0, out) });
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    assert!(
        all.contains("\"type\":\"TrueType\"") && all.contains("\"format\":\"ttf\""),
        "{all}"
    );
    let file: u32 = all
        .split_once("\"file\":[")
        .and_then(|(_, s)| s.split(',').next())
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| panic!("{all}"));
    let mut font = QuireExtractedFont {
        data: QuireBuffer::EMPTY,
        name: QuireBuffer::EMPTY,
        ext: QuireBuffer::EMPTY,
    };
    // SAFETY: a live handle and out pointer.
    let s = unsafe { quire_extract_font(doc, file, 0, &raw mut font) };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    assert_eq!(json(font.ext), "ttf");
    assert_eq!(json(font.name), "");
    assert!(take(font.data).starts_with(&[0, 1, 0, 0]));
    let mut font = QuireExtractedFont {
        data: QuireBuffer::EMPTY,
        name: QuireBuffer::EMPTY,
        ext: QuireBuffer::EMPTY,
    };
    // SAFETY: as above.
    let s = unsafe { quire_extract_font(ptr::null(), file, 0, &raw mut font) };
    assert_eq!(s, QuireStatus::InvalidArgument);
    assert!(font.data.data.is_null() && font.ext.data.is_null());
    // SAFETY: live handle, freed once.
    unsafe { quire_free(doc) };
}
