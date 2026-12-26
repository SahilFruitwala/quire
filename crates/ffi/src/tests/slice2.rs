//! The second slice (D151): open options, page selections, insertion,
//! metadata, outline, links, labels, attachments, text and JPEG.

use super::*;

/// A JSON (or text) result as a string.
fn string(f: impl FnOnce(*mut QuireBuffer) -> QuireStatus) -> String {
    let mut buf = QuireBuffer::EMPTY;
    let s = f(&raw mut buf);
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    String::from_utf8(take(buf)).unwrap()
}

fn free(doc: *mut QuireDoc) {
    // SAFETY: a live handle, freed once.
    unsafe { quire_free(doc) };
}

fn open_with(data: &[u8], o: &QuireOpenOptions) -> (QuireStatus, *mut QuireDoc) {
    let mut doc = ptr::null_mut();
    // SAFETY: valid slice, options and out pointer.
    let s = unsafe { quire_open_with(data.as_ptr(), data.len(), o, &raw mut doc) };
    (s, doc)
}

fn open_options() -> QuireOpenOptions {
    let mut o = QuireOpenOptions::default();
    o.struct_size = 0;
    // SAFETY: a valid struct to fill.
    unsafe { quire_open_options_init(&raw mut o) };
    o
}

#[test]
fn open_options_strict_limits_format_password() {
    let data = fixture("bad-startxref.pdf");
    let o = open_options();
    assert_eq!(o.struct_size, size_of::<QuireOpenOptions>());
    assert_eq!(o.max_objects, quire_pdf::Limits::default().max_objects);
    let (s, doc) = open_with(&data, &o);
    assert_eq!(s, QuireStatus::Ok);
    free(doc);

    // Strict: the repair becomes an error with the warning's code.
    let mut strict = open_options();
    strict.strict = true;
    let (s, doc) = open_with(&data, &strict);
    assert_eq!(s, QuireStatus::Syntax);
    assert!(doc.is_null());
    let code = last_code().unwrap();
    assert!(!code.is_empty() && code != "syntax", "{code}");

    // A limit.
    let mut small = open_options();
    small.max_objects = 1;
    let (s, _) = open_with(&fixture("classic.pdf"), &small);
    assert_eq!(s, QuireStatus::Limit);
    assert_eq!(last_code().as_deref(), Some("limit:objects"));

    // A format the bytes aren't.
    let mut cbz = open_options();
    cbz.format = QUIRE_FORMAT_CBZ;
    let (s, _) = open_with(&fixture("classic.pdf"), &cbz);
    assert_ne!(s, QuireStatus::Ok);
    let mut bad_format = open_options();
    bad_format.format = 99;
    let (s, _) = open_with(&fixture("classic.pdf"), &bad_format);
    assert_eq!(s, QuireStatus::InvalidArgument);
    let mut pdf = open_options();
    pdf.format = QUIRE_FORMAT_PDF;
    let (s, doc) = open_with(&fixture("classic.pdf"), &pdf);
    assert_eq!(s, QuireStatus::Ok);
    free(doc);

    // The password, through the options.
    let enc = fixture("encrypted-aes256-r5.pdf");
    let mut wrong = open_options();
    wrong.password = c"wrong".as_ptr();
    let (s, _) = open_with(&enc, &wrong);
    assert_eq!(s, QuireStatus::Password);
    let mut pw = open_options();
    pw.password = c"user".as_ptr();
    let (s, doc) = open_with(&enc, &pw);
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    free(doc);

    // An older caller's struct ending before the limits keeps their
    // defaults, whatever lies past its size.
    let mut old = open_options();
    old.max_objects = 1;
    old.struct_size = std::mem::offset_of!(QuireOpenOptions, max_file_size);
    let (s, doc) = open_with(&fixture("classic.pdf"), &old);
    assert_eq!(s, QuireStatus::Ok);
    free(doc);

    // NULL options are the defaults.
    let data = fixture("classic.pdf");
    let mut doc = ptr::null_mut();
    // SAFETY: valid slice and out pointer; NULL options.
    let s = unsafe { quire_open_with(data.as_ptr(), data.len(), ptr::null(), &raw mut doc) };
    assert_eq!(s, QuireStatus::Ok);
    free(doc);
}

#[test]
fn merge_with_selections_and_titles() {
    let a = open(&fixture("classic.pdf"), None);
    let input = |pages: &[u32], spec: Option<&CStr>, title: Option<&CStr>| QuireMergeInput {
        doc: a,
        pages: if pages.is_empty() {
            ptr::null()
        } else {
            pages.as_ptr()
        },
        page_count: pages.len(),
        spec: spec.map_or(ptr::null(), CStr::as_ptr),
        title: title.map_or(ptr::null(), CStr::as_ptr),
    };
    let first = [3, 1];
    let inputs = [
        input(&first, None, Some(c"Picked")),
        input(&[], Some(c"3-2"), Some(c"Tail")),
        input(&[], None, None),
    ];
    let mut out = ptr::null_mut();
    // SAFETY: three inputs with live handles; an out pointer.
    let s = unsafe { quire_merge_with(inputs.as_ptr(), 3, true, &raw mut out) };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    assert_eq!(page_count(out), 2 + 2 + 3);
    let texts: Vec<String> = (1..=7).map(|p| text(out, p).trim().to_owned()).collect();
    assert_eq!(texts[..4], ["Page 3", "Page 1", "Page 3", "Page 2"]);
    // SAFETY: live handle and out pointer.
    let outline = string(|b| unsafe { quire_outline_json(out, b) });
    assert!(
        outline.contains("\"title\":\"Picked\",\"page\":1"),
        "{outline}"
    );
    assert!(
        outline.contains("\"title\":\"Tail\",\"page\":3"),
        "{outline}"
    );
    free(out);

    // Pages and spec together, a bad spec, a bad page.
    for bad in [
        input(&first, Some(c"1"), None),
        input(&[], Some(c"nope"), None),
        input(&[0], None, None),
    ] {
        // SAFETY: as above.
        let s = unsafe { quire_merge_with(&raw const bad, 1, false, &raw mut out) };
        assert_eq!(s, QuireStatus::InvalidArgument);
        assert!(out.is_null());
    }
    free(a);
}

#[test]
fn merge_options_bookmarks_and_structure_tree() {
    let tagged = b"%PDF-1.7\n\
1 0 obj\n<</Type /Catalog /Pages 2 0 R /StructTreeRoot 5 0 R /MarkInfo <</Marked true>>>>\nendobj\n\
2 0 obj\n<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100]>>\nendobj\n\
3 0 obj\n<</Type /Page /Parent 2 0 R /StructParents 0>>\nendobj\n\
4 0 obj\nnull\nendobj\n\
5 0 obj\n<</Type /StructTreeRoot /K 6 0 R /ParentTree 7 0 R>>\nendobj\n\
6 0 obj\n<</Type /StructElem /S /P /P 5 0 R /Pg 3 0 R /K 0>>\nendobj\n\
7 0 obj\n<</Nums [0 [6 0 R]]>>\nendobj\n\
trailer\n<</Size 8 /Root 1 0 R>>\n%%EOF\n";
    let a = open(tagged, None);
    let input = QuireMergeInput {
        doc: a,
        pages: ptr::null(),
        page_count: 0,
        spec: ptr::null(),
        title: ptr::null(),
    };
    let mut o = QuireMergeOptions::default();
    o.struct_size = 0;
    // SAFETY: a valid struct to fill.
    unsafe { quire_merge_options_init(&raw mut o) };
    assert_eq!(o.struct_size, size_of::<QuireMergeOptions>());
    assert!(!o.bookmarks && !o.drop_structure_tree);
    let merged_with = |opts: *const QuireMergeOptions| {
        let mut out = ptr::null_mut();
        // SAFETY: one input with a live handle; NULL or valid options.
        let s = unsafe { quire_merge_with_options(&raw const input, 1, opts, &raw mut out) };
        assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
        let mut buf = QuireBuffer::EMPTY;
        let mut save = QuireSaveOptions::default();
        save.classic_xref = true;
        // SAFETY: live handle, options and out pointer.
        let s = unsafe { quire_save(out, &raw const save, &raw mut buf) };
        assert_eq!(s, QuireStatus::Ok);
        free(out);
        String::from_utf8_lossy(&take(buf)).into_owned()
    };
    // NULL options and the defaults keep the tree; the option drops it.
    assert!(merged_with(ptr::null()).contains("/StructTreeRoot"));
    assert!(merged_with(&raw const o).contains("/StructElem"));
    o.drop_structure_tree = true;
    let dropped = merged_with(&raw const o);
    for key in ["StructTreeRoot", "StructElem", "StructParents", "MarkInfo"] {
        assert!(!dropped.contains(key), "{key}");
    }
    // A struct without a usable size is refused.
    o.struct_size = 0;
    let mut out = ptr::null_mut();
    // SAFETY: as above.
    let s = unsafe { quire_merge_with_options(&raw const input, 1, &raw const o, &raw mut out) };
    assert_eq!(s, QuireStatus::InvalidArgument);
    assert!(out.is_null());
    free(a);
}

#[test]
fn insert_blank_and_copied_pages() {
    let doc = open(&fixture("classic.pdf"), None);
    // SAFETY: live handle.
    let s = unsafe { quire_insert_blank_page(doc, 1, 300.0, 400.0) };
    assert_eq!(s, QuireStatus::Ok);
    // SAFETY: live handle; appending, sized like the last page.
    let s = unsafe { quire_insert_blank_page(doc, 5, 0.0, 0.0) };
    assert_eq!(s, QuireStatus::Ok);
    assert_eq!(page_count(doc), 5);
    let (mut w, mut h) = (0.0, 0.0);
    // SAFETY: live handle and out pointers.
    unsafe { quire_page_size(doc, 1, &raw mut w, &raw mut h) };
    assert_eq!((w, h), (300.0, 400.0));
    for (at, w, h) in [
        (7, 0.0, 0.0),
        (0, 0.0, 0.0),
        (1, 100.0, 0.0),
        (1, -1.0, -1.0),
    ] {
        // SAFETY: live handle.
        let s = unsafe { quire_insert_blank_page(doc, at, w, h) };
        assert_eq!(s, QuireStatus::InvalidArgument, "{at} {w} {h}");
    }

    // From another document: its page 2 after our page 2.
    let other = open(&fixture("classic.pdf"), None);
    let two = [2];
    // SAFETY: two live handles and a page list.
    let s = unsafe { quire_insert_pages(doc, 3, other, two.as_ptr(), 1, ptr::null()) };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    assert_eq!(page_count(doc), 6);
    assert_eq!(text(doc, 3).trim(), "Page 2");
    free(other);

    // From itself, by spec: pages 2-3 ("Page 1", "Page 2") at the front.
    // SAFETY: the same live handle twice, as the contract allows.
    let s = unsafe { quire_insert_pages(doc, 1, doc, ptr::null(), 0, c"2-3".as_ptr()) };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    assert_eq!(page_count(doc), 8);
    assert_eq!(text(doc, 1).trim(), "Page 1");
    assert_eq!(text(doc, 2).trim(), "Page 2");

    // Every page of itself with no selection.
    // SAFETY: as above.
    let s = unsafe { quire_insert_pages(doc, 9, doc, ptr::null(), 0, ptr::null()) };
    assert_eq!(s, QuireStatus::Ok);
    assert_eq!(page_count(doc), 16);
    // SAFETY: NULL source is rejected.
    let s = unsafe { quire_insert_pages(doc, 1, ptr::null(), ptr::null(), 0, ptr::null()) };
    assert_eq!(s, QuireStatus::InvalidArgument);
    free(doc);
}

#[test]
fn metadata_round_trip() {
    let doc = open(&fixture("classic.pdf"), None);
    let m = QuireMetadata {
        title: c"A \"quoted\" title".as_ptr(),
        author: c"Ann".as_ptr(),
        subject: ptr::null(),
        keywords: ptr::null(),
        creator: ptr::null(),
        producer: ptr::null(),
        creation_date: c"2024-05-01T12:00:00Z".as_ptr(),
        mod_date: ptr::null(),
    };
    // SAFETY: live handle and a metadata struct.
    let s = unsafe { quire_set_metadata(doc, &raw const m) };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    // SAFETY: live handle and out pointer.
    let json = string(|b| unsafe { quire_metadata_json(doc, b) });
    assert!(json.contains(r#""title":"A \"quoted\" title""#), "{json}");
    assert!(json.contains(r#""author":"Ann""#), "{json}");
    assert!(
        json.contains(r#""creationDate":"2024-05-01T12:00:00Z""#),
        "{json}"
    );
    assert!(!json.contains("subject"), "{json}");
    // SAFETY: NULL is rejected.
    let s = unsafe { quire_set_metadata(doc, ptr::null()) };
    assert_eq!(s, QuireStatus::InvalidArgument);
    free(doc);
}

fn page_target(page: u32, view: u32, nums: [f64; 4]) -> QuireTarget {
    QuireTarget {
        kind: QUIRE_TARGET_PAGE,
        page,
        view,
        view_nums: nums,
        uri: ptr::null(),
    }
}

fn item(title: &CStr, level: u32, target: QuireTarget) -> QuireOutlineItem {
    QuireOutlineItem {
        title: title.as_ptr(),
        level,
        id: 0,
        open: false,
        bold: false,
        italic: false,
        has_color: false,
        color: [0.0; 3],
        target,
    }
}

#[test]
fn outline_round_trip() {
    let doc = open(&fixture("classic.pdf"), None);
    let none = QuireTarget {
        kind: QUIRE_TARGET_NONE,
        page: 0,
        view: 0,
        view_nums: [0.0; 4],
        uri: ptr::null(),
    };
    let mut heading = item(c"Part", 0, none);
    heading.open = true;
    heading.bold = true;
    heading.has_color = true;
    heading.color = [1.0, 0.0, 0.0];
    let web = QuireTarget {
        kind: QUIRE_TARGET_URI,
        uri: c"https://example.com/".as_ptr(),
        ..none
    };
    let items = [
        heading,
        item(
            c"Two",
            1,
            page_target(2, QUIRE_VIEW_XYZ, [10.0, 700.0, f64::NAN, f64::NAN]),
        ),
        item(c"Fit", 1, page_target(3, QUIRE_VIEW_FIT, [0.0; 4])),
        item(c"Web", 0, web),
    ];
    // SAFETY: live handle and 4 items.
    let s = unsafe { quire_set_outline(doc, items.as_ptr(), items.len()) };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    // SAFETY: live handle and out pointer.
    let json = string(|b| unsafe { quire_outline_json(doc, b) });
    for want in [
        r#""title":"Part","open":true,"bold":true,"italic":false,"color":[1,0,0],"children":[{"#,
        r#""title":"Two","page":2,"view":{"type":"XYZ","left":10,"top":700,"zoom":null}"#,
        r#""title":"Fit","page":3,"view":{"type":"Fit"}"#,
        r#""title":"Web","uri":"https://example.com/""#,
    ] {
        assert!(json.contains(want), "{want} in {json}");
    }

    // Saved and reopened, items have ids, which a rewrite keeps.
    let saved = save_bytes(doc);
    free(doc);
    let doc = open(&saved, None);
    // SAFETY: live handle and out pointer.
    let json = string(|b| unsafe { quire_outline_json(doc, b) });
    let id: u32 = json
        .split("\"id\":")
        .nth(1)
        .and_then(|s| s.split(',').next())
        .unwrap()
        .parse()
        .unwrap();
    let mut kept = item(c"Renamed", 0, none);
    kept.id = id;
    // SAFETY: live handle and one item.
    let s = unsafe { quire_set_outline(doc, &raw const kept, 1) };
    assert_eq!(s, QuireStatus::Ok);
    // SAFETY: live handle and out pointer.
    let json = string(|b| unsafe { quire_outline_json(doc, b) });
    assert!(json.contains("\"title\":\"Renamed\""), "{json}");

    // Errors: a skipped level, FitR without its numbers, an unknown view,
    // a page 0.
    for bad in [
        [item(c"x", 1, none)],
        [item(
            c"x",
            0,
            page_target(1, QUIRE_VIEW_FIT_R, [f64::NAN; 4]),
        )],
        [item(c"x", 0, page_target(1, 42, [0.0; 4]))],
        [item(c"x", 0, page_target(0, QUIRE_VIEW_FIT, [0.0; 4]))],
    ] {
        // SAFETY: live handle and one item.
        let s = unsafe { quire_set_outline(doc, bad.as_ptr(), 1) };
        assert_eq!(s, QuireStatus::InvalidArgument);
    }
    // Removing it.
    // SAFETY: live handle; NULL and 0 remove the outline.
    let s = unsafe { quire_set_outline(doc, ptr::null(), 0) };
    assert_eq!(s, QuireStatus::Ok);
    // SAFETY: live handle and out pointer.
    assert_eq!(string(|b| unsafe { quire_outline_json(doc, b) }), "[]");
    free(doc);
}

fn save_bytes(doc: *const QuireDoc) -> Vec<u8> {
    let mut buf = QuireBuffer::EMPTY;
    // SAFETY: live handle; default options; out pointer.
    let s = unsafe { quire_save(doc, ptr::null(), &raw mut buf) };
    assert_eq!(s, QuireStatus::Ok);
    take(buf)
}

#[test]
fn links_and_destinations() {
    let doc = open(&fixture("classic.pdf"), None);
    let rect = [72.0, 72.0, 200.0, 100.0];
    let mut id = 0;
    let to_three = page_target(3, QUIRE_VIEW_FIT_H, [500.0, f64::NAN, f64::NAN, f64::NAN]);
    // SAFETY: live handle, 4 numbers, a target and an out pointer.
    let s = unsafe { quire_add_link(doc, 1, rect.as_ptr(), &raw const to_three, &raw mut id) };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    assert!(id > 0);
    let web = QuireTarget {
        kind: QUIRE_TARGET_URI,
        uri: c"https://example.com/".as_ptr(),
        ..to_three
    };
    let mut id2 = 0;
    // SAFETY: as above.
    let s = unsafe { quire_add_link(doc, 1, rect.as_ptr(), &raw const web, &raw mut id2) };
    assert_eq!(s, QuireStatus::Ok);
    // SAFETY: live handle and out pointer.
    let json = string(|b| unsafe { quire_links_json(doc, 1, b) });
    assert!(
        json.contains(&format!(
            r#"{{"id":{id},"rect":[72,72,200,100],"page":3,"view":{{"type":"FitH","top":500}}}}"#
        )),
        "{json}"
    );
    assert!(json.contains(r#""uri":"https://example.com/""#), "{json}");

    // SAFETY: live handle.
    let s = unsafe { quire_delete_link(doc, 1, id) };
    assert_eq!(s, QuireStatus::Ok);
    // SAFETY: live handle and out pointer.
    let json = string(|b| unsafe { quire_links_json(doc, 1, b) });
    assert!(!json.contains("FitH") && json.contains("uri"), "{json}");

    // A link must lead somewhere.
    let nowhere = QuireTarget {
        kind: QUIRE_TARGET_NONE,
        ..to_three
    };
    // SAFETY: as above.
    let s = unsafe { quire_add_link(doc, 1, rect.as_ptr(), &raw const nowhere, &raw mut id) };
    assert_eq!(s, QuireStatus::InvalidArgument);
    assert_eq!(id, 0);
    // SAFETY: NULL rect is rejected.
    let s = unsafe { quire_add_link(doc, 1, ptr::null(), &raw const web, &raw mut id) };
    assert_eq!(s, QuireStatus::InvalidArgument);

    // SAFETY: live handle, a name and an out pointer.
    let dest = string(|b| unsafe { quire_destination_json(doc, c"nowhere".as_ptr(), b) });
    assert_eq!(dest, "null");
    free(doc);
}

#[test]
fn page_labels_round_trip() {
    let doc = open(&fixture("classic.pdf"), None);
    // SAFETY: live handle and out pointer.
    assert_eq!(string(|b| unsafe { quire_page_labels_json(doc, b) }), "[]");
    // SAFETY: as above.
    assert_eq!(string(|b| unsafe { quire_page_label(doc, 2, b) }), "2");
    let ranges = [
        QuirePageLabelRange {
            page: 1,
            style: b'r' as c_char,
            prefix: ptr::null(),
            start: 0,
        },
        QuirePageLabelRange {
            page: 3,
            style: b'D' as c_char,
            prefix: c"A-".as_ptr(),
            start: 5,
        },
    ];
    // SAFETY: live handle and two ranges.
    let s = unsafe { quire_set_page_labels(doc, ranges.as_ptr(), 2) };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    // SAFETY: live handle and out pointer.
    let json = string(|b| unsafe { quire_page_labels_json(doc, b) });
    assert_eq!(
        json,
        r#"[{"page":1,"style":"r","start":1},{"page":3,"style":"D","prefix":"A-","start":5}]"#
    );
    // SAFETY: as above.
    assert_eq!(string(|b| unsafe { quire_page_label(doc, 2, b) }), "ii");
    // SAFETY: as above.
    assert_eq!(string(|b| unsafe { quire_page_label(doc, 3, b) }), "A-5");

    let bad = QuirePageLabelRange {
        style: b'x' as c_char,
        ..ranges[0]
    };
    // SAFETY: live handle and one range.
    let s = unsafe { quire_set_page_labels(doc, &raw const bad, 1) };
    assert_eq!(s, QuireStatus::InvalidArgument);
    // SAFETY: live handle; NULL and 0 remove the labels.
    let s = unsafe { quire_set_page_labels(doc, ptr::null(), 0) };
    assert_eq!(s, QuireStatus::Ok);
    // SAFETY: live handle and out pointer.
    assert_eq!(string(|b| unsafe { quire_page_labels_json(doc, b) }), "[]");
    free(doc);
}

#[test]
fn attachments_round_trip() {
    let doc = open(&fixture("classic.pdf"), None);
    // SAFETY: live handle and out pointer.
    assert_eq!(string(|b| unsafe { quire_attachments_json(doc, b) }), "[]");
    let data = b"a,b\n1,2\n";
    let o = QuireAttachOptions {
        description: c"Numbers".as_ptr(),
        mime: c"text/csv".as_ptr(),
        modified: c"2024-05-01T12:00:00Z".as_ptr(),
        relationship: c"Data".as_ptr(),
    };
    // SAFETY: live handle, a name, bytes and options.
    let s = unsafe {
        quire_add_attachment(
            doc,
            c"data.csv".as_ptr(),
            data.as_ptr(),
            data.len(),
            &raw const o,
        )
    };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    // SAFETY: as above; NULL options.
    let s =
        unsafe { quire_add_attachment(doc, c"empty.txt".as_ptr(), ptr::null(), 0, ptr::null()) };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    // SAFETY: live handle and out pointer.
    let json = string(|b| unsafe { quire_attachments_json(doc, b) });
    for want in [
        r#""kind":"embedded","name":"data.csv","fileName":"data.csv","description":"Numbers","mime":"text/csv""#,
        r#""relationship":"Data""#,
        r#""size":8"#,
        r#""name":"empty.txt""#,
    ] {
        assert!(json.contains(want), "{want} in {json}");
    }
    let mut buf = QuireBuffer::EMPTY;
    // SAFETY: live handle, a name and an out pointer.
    let s = unsafe { quire_attachment_data(doc, c"data.csv".as_ptr(), 0, 0, &raw mut buf) };
    assert_eq!(s, QuireStatus::Ok);
    assert_eq!(take(buf), data);

    // Errors: no such name, neither name nor id, a bad MIME type or
    // relationship, an empty name.
    let mut buf = QuireBuffer::EMPTY;
    // SAFETY: as above.
    let s = unsafe { quire_attachment_data(doc, c"missing".as_ptr(), 0, 0, &raw mut buf) };
    assert_eq!(s, QuireStatus::InvalidArgument);
    // SAFETY: as above.
    let s = unsafe { quire_attachment_data(doc, ptr::null(), 0, 0, &raw mut buf) };
    assert_eq!(s, QuireStatus::InvalidArgument);
    for (mime, rel) in [(c"csv", c"Data"), (c"text/csv", c"Not a name")] {
        let o = QuireAttachOptions {
            mime: mime.as_ptr(),
            relationship: rel.as_ptr(),
            ..o
        };
        // SAFETY: as above.
        let s = unsafe {
            quire_add_attachment(doc, c"x".as_ptr(), data.as_ptr(), data.len(), &raw const o)
        };
        assert_eq!(s, QuireStatus::InvalidArgument);
    }
    // SAFETY: as above.
    let s = unsafe { quire_add_attachment(doc, c"".as_ptr(), data.as_ptr(), 1, ptr::null()) };
    assert_eq!(s, QuireStatus::InvalidArgument);

    // SAFETY: live handle and a name.
    let s = unsafe { quire_remove_attachment(doc, c"data.csv".as_ptr()) };
    assert_eq!(s, QuireStatus::Ok);
    // SAFETY: live handle and out pointer.
    let json = string(|b| unsafe { quire_attachments_json(doc, b) });
    assert!(
        !json.contains("data.csv") && json.contains("empty.txt"),
        "{json}"
    );
    free(doc);
}

fn text_options() -> QuireTextOptions {
    let mut o = QuireTextOptions::default();
    // SAFETY: a valid struct to fill.
    unsafe { quire_text_options_init(&raw mut o) };
    o
}

#[test]
fn text_options_structured_text_and_search() {
    let doc = open(&fixture("classic.pdf"), None);
    let o = text_options();
    assert!(o.dedupe && o.reading_order && !o.ligatures);
    // SAFETY: live handle, options and out pointer.
    let plain = string(|b| unsafe { quire_page_text_with(doc, 2, &raw const o, b) });
    assert_eq!(plain, text(doc, 2));
    let html = QuireTextOptions {
        format: QUIRE_TEXT_HTML,
        ..o
    };
    // SAFETY: as above.
    let h = string(|b| unsafe { quire_page_text_with(doc, 2, &raw const html, b) });
    assert!(h.starts_with('<') && h.contains("Page 2"), "{h}");
    let both = QuireTextOptions {
        dehyphenate: true,
        ..html
    };
    let mut buf = QuireBuffer::EMPTY;
    // SAFETY: as above.
    let s = unsafe { quire_page_text_with(doc, 2, &raw const both, &raw mut buf) };
    assert_eq!(s, QuireStatus::InvalidArgument);

    // SAFETY: live handle, NULL options and out pointer.
    let json = string(|b| unsafe { quire_page_text_json(doc, 2, ptr::null(), true, b) });
    assert!(json.starts_with("{\"width\":612,\"height\":792,"), "{json}");
    assert!(json.contains("\"chars\":[{\"c\":\"P\""), "{json}");
    // SAFETY: as above.
    let s = unsafe { quire_page_text_json(doc, 2, &raw const html, false, &raw mut buf) };
    assert_eq!(s, QuireStatus::InvalidArgument);

    // SAFETY: live handle, a query and out pointer.
    let all = string(|b| unsafe { quire_search(doc, c"PAGE".as_ptr(), 0, false, b) });
    assert_eq!(all.matches("\"page\":").count(), 3, "{all}");
    assert!(all.starts_with("[{\"page\":1,\"quads\":[["), "{all}");
    // SAFETY: as above.
    let one = string(|b| unsafe { quire_search(doc, c"page 3".as_ptr(), 3, false, b) });
    assert!(
        one.starts_with("[{\"page\":3,") && one.matches("quads").count() == 1,
        "{one}"
    );
    // SAFETY: as above.
    let none = string(|b| unsafe { quire_search(doc, c"PAGE".as_ptr(), 0, true, b) });
    assert_eq!(none, "[]");
    // SAFETY: as above.
    let s = unsafe { quire_search(doc, c"x".as_ptr(), 4, false, &raw mut buf) };
    assert_ne!(s, QuireStatus::Ok);
    free(doc);
}

#[test]
fn render_jpeg() {
    let doc = open(&fixture("classic.pdf"), None);
    let mut buf = QuireBuffer::EMPTY;
    // SAFETY: live handle, NULL options and out pointer.
    let s = unsafe { quire_render_page_jpeg(doc, 1, ptr::null(), 85, &raw mut buf) };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    let jpeg = take(buf);
    let mut buf = QuireBuffer::EMPTY;
    assert!(jpeg.starts_with(&[0xFF, 0xD8, 0xFF]) && jpeg.ends_with(&[0xFF, 0xD9]));

    let mut o = QuireRenderOptions::default();
    o.transparent = true;
    // SAFETY: as above, with options.
    let s = unsafe { quire_render_page_jpeg(doc, 1, &raw const o, 85, &raw mut buf) };
    assert_eq!(s, QuireStatus::InvalidArgument);
    for q in [0, 101] {
        // SAFETY: as above.
        let s = unsafe { quire_render_page_jpeg(doc, 1, ptr::null(), q, &raw mut buf) };
        assert_eq!(s, QuireStatus::InvalidArgument);
    }
    free(doc);
}

#[test]
fn search_with_patterns_and_accents() {
    let doc = open(&fixture("classic.pdf"), None);
    let mut o = QuireSearchOptions::default();
    o.struct_size = 0;
    // SAFETY: a valid struct to fill.
    unsafe { quire_search_options_init(&raw mut o) };
    assert_eq!(o.struct_size, size_of::<QuireSearchOptions>());
    assert!(!o.pattern && !o.case_sensitive && !o.ignore_accents && !o.multi_line);

    let find = |query: &CStr, page: u32, o: &QuireSearchOptions| {
        // SAFETY: live handle, a query, options and out pointer.
        string(|b| unsafe { quire_search_with(doc, query.as_ptr(), page, o, b) })
    };
    // With the defaults, or none, it is `quire_search`.
    // SAFETY: as above.
    let plain = string(|b| unsafe { quire_search(doc, c"PAGE".as_ptr(), 0, false, b) });
    assert_eq!(find(c"PAGE", 0, &o), plain);
    // SAFETY: as above, with NULL options.
    let null = string(|b| unsafe { quire_search_with(doc, c"PAGE".as_ptr(), 0, ptr::null(), b) });
    assert_eq!(null, plain);
    o.ignore_accents = true;
    assert_eq!(find(c"P\u{c1}GE", 0, &o), plain);
    o.case_sensitive = true;
    assert_eq!(find(c"P\u{c1}GE", 0, &o), "[]");

    // A pattern ignores case too, unless asked not to.
    let mut o = QuireSearchOptions::default();
    o.pattern = true;
    let all = find(cr"PAGE \d", 0, &o);
    assert_eq!(all.matches("\"page\":").count(), 3, "{all}");
    let one = find(cr"page\s3", 3, &o);
    // SAFETY: as above.
    let want = string(|b| unsafe { quire_search(doc, c"page 3".as_ptr(), 3, false, b) });
    assert_eq!(one, want);
    o.case_sensitive = true;
    assert_eq!(find(cr"PAGE \d", 0, &o), "[]");
    o.ignore_accents = true;
    assert_eq!(find(c"P\u{e1}ge 3", 3, &o), want);
    o.multi_line = true;
    assert_eq!(find(c"^P\u{e1}ge 3$", 3, &o), want);

    let fails = |query: *const c_char, page: u32, o: &QuireSearchOptions| {
        let mut buf = QuireBuffer {
            data: ptr::dangling_mut(),
            len: 7,
        };
        // SAFETY: live handle, a query or NULL, options and out pointer.
        let s = unsafe { quire_search_with(doc, query, page, o, &raw mut buf) };
        assert!(buf.data.is_null() && buf.len == 0);
        s
    };
    assert_eq!(fails(ptr::null(), 0, &o), QuireStatus::InvalidArgument);
    assert_eq!(fails(c"(".as_ptr(), 0, &o), QuireStatus::InvalidArgument);
    assert!(last_message().unwrap().contains("unclosed group"));
    assert_eq!(fails(c"x".as_ptr(), 4, &o), QuireStatus::InvalidArgument);
    o.pattern = false;
    assert_eq!(fails(c"x".as_ptr(), 0, &o), QuireStatus::InvalidArgument);
    assert!(last_message().unwrap().contains("multi_line"));
    o.multi_line = false;
    o.struct_size = 0;
    assert_eq!(fails(c"x".as_ptr(), 0, &o), QuireStatus::InvalidArgument);
    free(doc);
}
