//! Tables and Markdown (D296).

use super::*;

/// A page with a ruled 2×2 table and a line of text below it. No xref: the
/// engine rebuilds it.
fn table_pdf() -> Vec<u8> {
    let mut content = String::new();
    for y in [400, 380, 360] {
        content.push_str(&format!("40 {y} m 240 {y} l S\n"));
    }
    for x in [40, 140, 240] {
        content.push_str(&format!("{x} 400 m {x} 360 l S\n"));
    }
    let words = [
        (45, 386, "Name"),
        (145, 386, "Qty"),
        (45, 366, "Apple"),
        (145, 366, "2"),
        (40, 300, "After."),
    ];
    for (x, y, word) in words {
        content.push_str(&format!("BT /F1 10 Tf {x} {y} Td ({word}) Tj ET\n"));
    }
    format!(
        "%PDF-1.7\n1 0 obj <</Type/Catalog/Pages 2 0 R>> endobj\n\
         2 0 obj <</Type/Pages/Kids[3 0 R]/Count 1>> endobj\n\
         3 0 obj <</Type/Page/Parent 2 0 R/MediaBox[0 0 400 500]/Resources<</Font<</F1 5 0 R>>>>/Contents 4 0 R>> endobj\n\
         4 0 obj <</Length {}>>\nstream\n{content}endstream endobj\n\
         5 0 obj <</Type/Font/Subtype/Type1/BaseFont/Helvetica>> endobj\n\
         trailer <</Root 1 0 R>>\n%%EOF\n",
        content.len()
    )
    .into_bytes()
}

#[test]
fn tables_and_markdown() {
    let doc = open(&table_pdf(), None);
    let mut buf = QuireBuffer::EMPTY;
    // SAFETY: live handle, NULL options and out pointer.
    let s = unsafe { quire_page_tables_json(doc, 1, ptr::null(), &raw mut buf) };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    let json = String::from_utf8(take(buf)).unwrap();
    assert!(
        json.starts_with(
            "[{\"bbox\":[40,100,240,140],\"borders\":\"grid\",\"columnCount\":2,\
         \"rows\":[[\"Name\",\"Qty\"],[\"Apple\",\"2\"]],\"cells\":[{\"row\":0,\"column\":0,\
         \"rowSpan\":1,\"columnSpan\":1,\"bbox\":[40,100,140,120],\"text\":\"Name\"},"
        ),
        "{json}"
    );

    let mut md = QuireBuffer::EMPTY;
    // SAFETY: as above.
    let s = unsafe { quire_page_markdown(doc, 1, ptr::null(), &raw mut md) };
    assert_eq!(s, QuireStatus::Ok);
    assert_eq!(
        String::from_utf8(take(md)).unwrap(),
        "| Name | Qty |\n| --- | --- |\n| Apple | 2 |\n\nAfter.\n"
    );

    // SAFETY: an all-zero options struct is a valid value to overwrite.
    let mut opts: QuireMarkdownOptions = unsafe { std::mem::zeroed() };
    // SAFETY: a writable struct.
    unsafe { quire_markdown_options_init(&raw mut opts) };
    assert_eq!(opts.struct_size, size_of::<QuireMarkdownOptions>());
    assert!(opts.dedupe && opts.reading_order && opts.tables);
    assert!(!opts.ligatures && !opts.borderless);
    opts.tables = false;
    let mut md = QuireBuffer::EMPTY;
    // SAFETY: live handle, initialised options and out pointer.
    let s = unsafe { quire_page_markdown(doc, 1, &raw const opts, &raw mut md) };
    assert_eq!(s, QuireStatus::Ok);
    assert!(!String::from_utf8(take(md)).unwrap().contains('|'));

    // SAFETY: as above.
    let mut topts: QuireTableOptions = unsafe { std::mem::zeroed() };
    // SAFETY: a writable struct.
    unsafe { quire_table_options_init(&raw mut topts) };
    assert_eq!(topts.struct_size, size_of::<QuireTableOptions>());
    assert!(topts.dedupe && !topts.ligatures && !topts.borderless);

    // Errors clear the output: a page out of range, page 0, no document and
    // no output.
    for page in [0, 2] {
        let mut out = QuireBuffer::EMPTY;
        // SAFETY: live handle, initialised options and out pointer.
        let s = unsafe { quire_page_tables_json(doc, page, &raw const topts, &raw mut out) };
        assert_eq!(s, QuireStatus::InvalidArgument);
        assert!(out.data.is_null() && out.len == 0);
    }
    let mut out = QuireBuffer::EMPTY;
    // SAFETY: NULL handle and a valid out pointer.
    let s = unsafe { quire_page_markdown(ptr::null(), 1, ptr::null(), &raw mut out) };
    assert_eq!(s, QuireStatus::InvalidArgument);
    // SAFETY: live handle and a NULL out pointer.
    let s = unsafe { quire_page_tables_json(doc, 1, ptr::null(), ptr::null_mut()) };
    assert_eq!(s, QuireStatus::InvalidArgument);
    // SAFETY: NULL is allowed by both.
    unsafe {
        quire_table_options_init(ptr::null_mut());
        quire_markdown_options_init(ptr::null_mut());
    }
    // SAFETY: a live handle, freed once.
    unsafe { quire_free(doc) };
}
