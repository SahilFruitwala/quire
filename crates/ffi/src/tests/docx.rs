//! Word documents (D315).

use super::*;

/// Two pages of one line each. No xref: the engine rebuilds it.
fn two_pages() -> Vec<u8> {
    pdf_of(&text_of("First"), &text_of("Second"))
}

fn text_of(word: &str) -> String {
    format!("BT /F1 12 Tf 40 400 Td ({word}) Tj ET\n")
}

/// Two pages of `first` and `second` content.
fn pdf_of(first: &str, second: &str) -> Vec<u8> {
    let page = |n: u32, content: &str| {
        format!(
            "{} 0 obj <</Type/Page/Parent 2 0 R/MediaBox[0 0 400 500]/Resources<</Font<</F1 7 0 R>>>>/Contents {} 0 R>> endobj\n\
             {} 0 obj <</Length {}>>\nstream\n{content}endstream endobj\n",
            n,
            n + 1,
            n + 1,
            content.len()
        )
    };
    format!(
        "%PDF-1.7\n1 0 obj <</Type/Catalog/Pages 2 0 R>> endobj\n\
         2 0 obj <</Type/Pages/Kids[3 0 R 5 0 R]/Count 2>> endobj\n\
         {}{}7 0 obj <</Type/Font/Subtype/Type1/BaseFont/Helvetica>> endobj\n\
         trailer <</Root 1 0 R>>\n%%EOF\n",
        page(3, first),
        page(5, second),
    )
    .into_bytes()
}

/// A stored or deflated member of a ZIP, as the writer makes it.
fn member(zip: &[u8], name: &str) -> String {
    let at = zip
        .windows(name.len())
        .position(|w| w == name.as_bytes())
        .expect("member");
    let head = at - 30;
    let word = |i: usize| u32::from_le_bytes(zip[head + i..head + i + 4].try_into().unwrap());
    let (method, packed) = (u16::from_le_bytes([zip[head + 8], zip[head + 9]]), word(18));
    let from = at + name.len() + usize::from(u16::from_le_bytes([zip[head + 28], zip[head + 29]]));
    let data = &zip[from..from + packed as usize];
    let data = match method {
        0 => data.to_vec(),
        _ => quire_pdf::flate::inflate_raw_capped(data, 1 << 20).0,
    };
    String::from_utf8(data).unwrap()
}

fn convert(doc: *const QuireDoc, opts: *const QuireDocxOptions) -> (Vec<u8>, String) {
    let mut out = QuireBuffer::EMPTY;
    let mut warnings = QuireBuffer::EMPTY;
    // SAFETY: a live handle, valid options and out pointers.
    let s = unsafe { quire_to_docx(doc, opts, &raw mut out, &raw mut warnings) };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    (take(out), String::from_utf8(take(warnings)).unwrap())
}

fn options() -> QuireDocxOptions {
    // SAFETY: an all-zero options struct is a valid value to overwrite.
    let mut opts: QuireDocxOptions = unsafe { std::mem::zeroed() };
    // SAFETY: a writable struct.
    unsafe { quire_docx_options_init(&raw mut opts) };
    opts
}

#[test]
fn docx_of_all_or_chosen_pages() {
    let doc = open(&two_pages(), None);
    let (data, warnings) = convert(doc, ptr::null());
    assert_eq!(warnings, "[]");
    let body = member(&data, "word/document.xml");
    assert!(body.find("First").unwrap() < body.find("Second").unwrap());

    let mut opts = options();
    assert_eq!(opts.struct_size, size_of::<QuireDocxOptions>());
    assert_eq!((opts.mode, opts.picture_dpi), (QUIRE_DOCX_AUTO, 200.0));
    assert!(opts.page_breaks && opts.headers && !opts.borderless && !opts.keep_fonts);
    assert!(opts.pages.is_null() && opts.page_count == 0);
    assert_eq!(opts.max_bytes, 256 << 20);

    // Pages are 1-based, in the order given.
    let pages = [2u32, 1];
    opts.pages = pages.as_ptr();
    opts.page_count = pages.len();
    opts.mode = QUIRE_DOCX_FLOW;
    let (data, _) = convert(doc, &raw const opts);
    let body = member(&data, "word/document.xml");
    assert!(body.find("Second").unwrap() < body.find("First").unwrap());

    // Fixed pages keep the text in boxes.
    opts.mode = QUIRE_DOCX_FIXED;
    opts.page_count = 1;
    let (data, _) = convert(doc, &raw const opts);
    let body = member(&data, "word/document.xml");
    assert!(body.contains("Second") && !body.contains("First"));
    assert!(body.contains("<wps:txbx>"), "{body}");

    // `warnings` may be NULL.
    let mut out = QuireBuffer::EMPTY;
    // SAFETY: a live handle, NULL options and warnings, a valid out pointer.
    let s = unsafe { quire_to_docx(doc, ptr::null(), &raw mut out, ptr::null_mut()) };
    assert_eq!(s, QuireStatus::Ok);
    assert!(take(out).starts_with(b"PK"));
    // SAFETY: a live handle, freed once.
    unsafe { quire_free(doc) };
}

#[test]
fn docx_warnings_count_from_one() {
    // A second page with a drawing and no text.
    let doc = open(&pdf_of(&text_of("First"), "0 0 200 200 re f\n"), None);
    let (_, warnings) = convert(doc, ptr::null());
    assert!(
        warnings.starts_with("[{\"code\":\"page-as-picture\",\"msg\":\"")
            && warnings.ends_with("\",\"page\":2}]"),
        "{warnings}"
    );
    // SAFETY: a live handle, freed once.
    unsafe { quire_free(doc) };
}

#[test]
fn docx_arguments_are_checked() {
    let doc = open(&two_pages(), None);
    let refused = |doc: *const QuireDoc, opts: *const QuireDocxOptions| {
        let mut out = QuireBuffer::EMPTY;
        let mut warnings = QuireBuffer::EMPTY;
        // SAFETY: a live or NULL handle, valid options and out pointers.
        let s = unsafe { quire_to_docx(doc, opts, &raw mut out, &raw mut warnings) };
        assert!(out.data.is_null() && warnings.data.is_null());
        assert_eq!(s, QuireStatus::InvalidArgument);
        last_message().unwrap()
    };
    assert_eq!(refused(ptr::null(), ptr::null()), "doc is NULL");
    let mut opts = options();
    opts.mode = 3;
    assert!(refused(doc, &raw const opts).contains("mode"));
    let mut opts = options();
    opts.picture_dpi = 35.0;
    assert!(refused(doc, &raw const opts).contains("dpi"));
    let mut opts = options();
    opts.max_bytes = 1;
    refused(doc, &raw const opts);
    for pages in [[0u32], [3]] {
        let mut opts = options();
        opts.pages = pages.as_ptr();
        opts.page_count = 1;
        refused(doc, &raw const opts);
    }
    let mut opts = options();
    opts.page_count = 1;
    assert!(refused(doc, &raw const opts).contains("pages is NULL"));
    let pages = [1u32];
    let mut opts = options();
    opts.pages = pages.as_ptr();
    assert!(refused(doc, &raw const opts).contains("no pages"));
    // SAFETY: a live handle and a NULL out pointer.
    let s = unsafe { quire_to_docx(doc, ptr::null(), ptr::null_mut(), ptr::null_mut()) };
    assert_eq!(s, QuireStatus::InvalidArgument);
    // SAFETY: NULL is allowed.
    unsafe { quire_docx_options_init(ptr::null_mut()) };
    // SAFETY: a live handle, freed once.
    unsafe { quire_free(doc) };
}
