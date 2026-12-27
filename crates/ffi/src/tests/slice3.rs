//! The third slice (D156): forms, annotations, redaction, encryption on
//! save and target-size save.

use std::ffi::CString;

use super::*;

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

fn save(doc: *const QuireDoc, opts: Option<&QuireSaveOptions>) -> Vec<u8> {
    let mut buf = QuireBuffer::EMPTY;
    let o = opts.map_or(ptr::null(), |o| o as *const _);
    // SAFETY: live handle, options and out pointer.
    let s = unsafe { quire_save(doc, o, &raw mut buf) };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    take(buf)
}

fn zeroed_field() -> QuireNewField {
    QuireNewField {
        kind: QUIRE_FIELD_TEXT,
        name: ptr::null(),
        rect: [0.0; 4],
        value: ptr::null(),
        options: ptr::null(),
        option_count: 0,
        option_rects: ptr::null(),
        selected: ptr::null(),
        selected_count: 0,
        checked: false,
        multiline: false,
        password: false,
        max_length: 0,
        comb: false,
        editable: false,
        multi_select: false,
        read_only: false,
        required: false,
        font_size: 0.0,
        color: [0.0; 3],
        border: QUIRE_BORDER_DEFAULT,
        border_color: [0.0; 3],
        border_width: 0.0,
        has_background: false,
        background_color: [0.0; 3],
        align: QUIRE_ALIGN_LEFT,
        tooltip: ptr::null(),
    }
}

fn zeroed_annot(kind: u32) -> QuireAnnotation {
    QuireAnnotation {
        kind,
        points: ptr::null(),
        point_count: 0,
        rects: ptr::null(),
        rect_count: 0,
        stroke_lens: ptr::null(),
        stroke_count: 0,
        rect: [0.0; 4],
        has_color: false,
        color: [0.0; 3],
        has_fill: false,
        fill: [0.0; 3],
        opacity: 0.0,
        width: 0.0,
        text: ptr::null(),
        font_size: 0.0,
        author: ptr::null(),
        contents: ptr::null(),
        date: ptr::null(),
        line_ends: [0; 2],
        cloud: 0,
        parent: 0,
        name: ptr::null(),
        mime: ptr::null(),
        data: ptr::null(),
        data_len: 0,
        flags: 0,
    }
}

fn add_field(doc: *mut QuireDoc, page: u32, f: &QuireNewField) -> QuireStatus {
    // SAFETY: live handle and a valid struct.
    unsafe { quire_add_field(doc, page, f) }
}

fn fields(doc: *const QuireDoc) -> String {
    // SAFETY: live handle and out pointer.
    string(|b| unsafe { quire_fields_json(doc, b) })
}

/// A document with a text field "name", a check box "agree", a list
/// "colours" and a radio group "size" on page 1.
fn form_doc() -> *mut QuireDoc {
    let doc = open(&fixture("classic.pdf"), None);
    let name = CString::new("name").unwrap();
    let mut f = zeroed_field();
    f.name = name.as_ptr();
    f.rect = [50.0, 50.0, 250.0, 70.0];
    assert_eq!(
        add_field(doc, 1, &f),
        QuireStatus::Ok,
        "{:?}",
        last_message()
    );

    let agree = CString::new("agree").unwrap();
    let mut c = zeroed_field();
    c.kind = QUIRE_FIELD_CHECKBOX;
    c.name = agree.as_ptr();
    c.rect = [50.0, 80.0, 64.0, 94.0];
    assert_eq!(
        add_field(doc, 1, &c),
        QuireStatus::Ok,
        "{:?}",
        last_message()
    );

    let colours = CString::new("colours").unwrap();
    let opts = [
        CString::new("red").unwrap(),
        CString::new("green").unwrap(),
        CString::new("blue").unwrap(),
    ];
    let ptrs: Vec<*const c_char> = opts.iter().map(|o| o.as_ptr()).collect();
    let mut l = zeroed_field();
    l.kind = QUIRE_FIELD_LIST;
    l.name = colours.as_ptr();
    l.rect = [50.0, 100.0, 150.0, 160.0];
    l.options = ptrs.as_ptr();
    l.option_count = ptrs.len();
    l.multi_select = true;
    assert_eq!(
        add_field(doc, 1, &l),
        QuireStatus::Ok,
        "{:?}",
        last_message()
    );

    let size = CString::new("size").unwrap();
    let sizes = [CString::new("S").unwrap(), CString::new("L").unwrap()];
    let sp: Vec<*const c_char> = sizes.iter().map(|o| o.as_ptr()).collect();
    let rects = [50.0, 170.0, 64.0, 184.0, 80.0, 170.0, 94.0, 184.0];
    let mut r = zeroed_field();
    r.kind = QUIRE_FIELD_RADIO;
    r.name = size.as_ptr();
    r.options = sp.as_ptr();
    r.option_count = sp.len();
    r.option_rects = rects.as_ptr();
    assert_eq!(
        add_field(doc, 1, &r),
        QuireStatus::Ok,
        "{:?}",
        last_message()
    );
    doc
}

#[test]
fn add_fill_reset_and_list_fields() {
    let doc = form_doc();
    let list = fields(doc);
    for n in [
        "\"name\":\"name\",\"kind\":\"text\"",
        "\"name\":\"agree\",\"kind\":\"checkbox\"",
        "\"name\":\"colours\",\"kind\":\"list\"",
        "\"name\":\"size\",\"kind\":\"radio\"",
    ] {
        assert!(list.contains(n), "{n} in {list}");
    }

    let name = CString::new("name").unwrap();
    let ada = CString::new("Ada").unwrap();
    // SAFETY: live handle and strings.
    assert_eq!(
        // SAFETY: live handles and valid arguments, per the function.
        unsafe { quire_set_field_text(doc, name.as_ptr(), ada.as_ptr()) },
        QuireStatus::Ok
    );
    let agree = CString::new("agree").unwrap();
    // SAFETY: as above.
    assert_eq!(
        // SAFETY: live handles and valid arguments, per the function.
        unsafe { quire_set_field_checked(doc, agree.as_ptr(), true) },
        QuireStatus::Ok
    );
    let colours = CString::new("colours").unwrap();
    let pick = [CString::new("red").unwrap(), CString::new("blue").unwrap()];
    let pp: Vec<*const c_char> = pick.iter().map(|c| c.as_ptr()).collect();
    // SAFETY: as above.
    let s = unsafe { quire_set_field_choices(doc, colours.as_ptr(), pp.as_ptr(), pp.len()) };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    let size = CString::new("size").unwrap();
    let l = CString::new("L").unwrap();
    // SAFETY: as above.
    assert_eq!(
        // SAFETY: live handles and valid arguments, per the function.
        unsafe { quire_set_field_text(doc, size.as_ptr(), l.as_ptr()) },
        QuireStatus::Ok
    );
    let list = fields(doc);
    assert!(
        list.contains("\"name\":\"name\",\"kind\":\"text\",\"value\":[\"Ada\"]"),
        "{list}"
    );
    assert!(list.contains("\"value\":[\"red\",\"blue\"]"), "{list}");

    // Values survive a save.
    let bytes = save(doc, None);
    let again = open(&bytes, None);
    assert!(fields(again).contains("\"value\":[\"Ada\"]"));
    free(again);

    // Errors: unknown field, wrong value type, unknown option.
    let nope = CString::new("nope").unwrap();
    // SAFETY: as above.
    assert_eq!(
        // SAFETY: live handles and valid arguments, per the function.
        unsafe { quire_set_field_text(doc, nope.as_ptr(), ada.as_ptr()) },
        QuireStatus::InvalidArgument
    );
    // SAFETY: as above.
    assert_eq!(
        // SAFETY: live handles and valid arguments, per the function.
        unsafe { quire_set_field_checked(doc, name.as_ptr(), true) },
        QuireStatus::InvalidArgument
    );
    // SAFETY: as above.
    assert_eq!(
        // SAFETY: live handles and valid arguments, per the function.
        unsafe { quire_set_field_text(doc, size.as_ptr(), ada.as_ptr()) },
        QuireStatus::InvalidArgument
    );
    // SAFETY: a count with a NULL list.
    assert_eq!(
        // SAFETY: live handles and valid arguments, per the function.
        unsafe { quire_set_field_choices(doc, colours.as_ptr(), ptr::null(), 2) },
        QuireStatus::InvalidArgument
    );

    // Reset one field, then all.
    let mut n = 99;
    let one = [name.as_ptr()];
    // SAFETY: live handle, list and out pointer.
    assert_eq!(
        // SAFETY: live handles and valid arguments, per the function.
        unsafe { quire_reset_fields(doc, one.as_ptr(), 1, &raw mut n) },
        QuireStatus::Ok
    );
    assert_eq!(n, 1);
    assert!(!fields(doc).contains("\"Ada\""));
    // SAFETY: NULL resets every field.
    assert_eq!(
        // SAFETY: live handles and valid arguments, per the function.
        unsafe { quire_reset_fields(doc, ptr::null(), 0, &raw mut n) },
        QuireStatus::Ok
    );
    assert_eq!(n, 4);
    // SAFETY: live handle and out pointer.
    let order = string(|b| unsafe { quire_calculation_order_json(doc, b) });
    assert_eq!(order, "[]");
    free(doc);
}

#[test]
fn new_field_checks() {
    let doc = open(&fixture("classic.pdf"), None);
    let name = CString::new("f").unwrap();
    let mut f = zeroed_field();
    f.name = name.as_ptr();
    f.rect = [10.0, 10.0, 100.0, 30.0];
    f.checked = true;
    assert_eq!(add_field(doc, 1, &f), QuireStatus::InvalidArgument);
    f.checked = false;
    f.kind = 99;
    assert_eq!(add_field(doc, 1, &f), QuireStatus::InvalidArgument);
    f.kind = QUIRE_FIELD_RADIO;
    assert_eq!(
        add_field(doc, 1, &f),
        QuireStatus::InvalidArgument,
        "a radio group needs options"
    );
    f.kind = QUIRE_FIELD_TEXT;
    f.border = QUIRE_BORDER_NONE;
    f.has_background = true;
    f.background_color = [1.0, 1.0, 0.8];
    f.align = QUIRE_ALIGN_RIGHT;
    f.max_length = 5;
    f.comb = true;
    assert_eq!(
        add_field(doc, 0, &f),
        QuireStatus::InvalidArgument,
        "pages are 1-based"
    );
    assert_eq!(
        add_field(doc, 2, &f),
        QuireStatus::Ok,
        "{:?}",
        last_message()
    );
    assert!(fields(doc).contains("\"maxLen\":5"));
    assert_eq!(
        add_field(doc, 2, &f),
        QuireStatus::InvalidArgument,
        "the name is taken"
    );
    // SAFETY: a NULL struct.
    assert_eq!(
        // SAFETY: live handles and valid arguments, per the function.
        unsafe { quire_add_field(doc, 1, ptr::null()) },
        QuireStatus::InvalidArgument
    );
    free(doc);
}

#[test]
fn flatten_fields_and_annotations() {
    let doc = form_doc();
    let name = CString::new("name").unwrap();
    let ada = CString::new("Ada Lovelace").unwrap();
    // SAFETY: live handle and strings.
    assert_eq!(
        // SAFETY: live handles and valid arguments, per the function.
        unsafe { quire_set_field_text(doc, name.as_ptr(), ada.as_ptr()) },
        QuireStatus::Ok
    );
    let pts = [100.0, 700.0];
    let mut note = zeroed_annot(QUIRE_ANNOT_NOTE);
    note.points = pts.as_ptr();
    note.point_count = 1;
    let mut sq = zeroed_annot(QUIRE_ANNOT_SQUARE);
    sq.rect = [300.0, 300.0, 400.0, 400.0];
    for a in [&note, &sq] {
        // SAFETY: live handle and a valid spec.
        assert_eq!(
            // SAFETY: live handles and valid arguments, per the function.
            unsafe { quire_add_annotation(doc, 1, a, false, ptr::null_mut()) },
            QuireStatus::Ok
        );
    }

    // One field, then only squares, then the rest.
    let only = [name.as_ptr()];
    let square = CString::new("Square").unwrap();
    let subs = [square.as_ptr()];
    // SAFETY: live handle, lists and out pointer.
    let r = string(|b| unsafe {
        quire_flatten(
            doc,
            only.as_ptr(),
            1,
            QUIRE_FLATTEN_ANNOTATION_SUBTYPES,
            subs.as_ptr(),
            1,
            b,
        )
    });
    assert_eq!(
        r,
        r#"{"drawn":1,"removed":0,"annotations":{"drawn":1,"removed":0}}"#
    );
    assert!(text(doc, 1).contains("Ada Lovelace"));
    assert!(!fields(doc).contains("\"name\":\"name\""));
    // SAFETY: as above; an empty field list flattens none.
    let r = string(|b| unsafe {
        quire_flatten(
            doc,
            only.as_ptr(),
            0,
            QUIRE_FLATTEN_NO_ANNOTATIONS,
            ptr::null(),
            0,
            b,
        )
    });
    assert_eq!(
        r,
        r#"{"drawn":0,"removed":0,"annotations":{"drawn":0,"removed":0}}"#
    );
    // SAFETY: as above.
    let r = string(|b| unsafe {
        quire_flatten(
            doc,
            ptr::null(),
            0,
            QUIRE_FLATTEN_ALL_ANNOTATIONS,
            ptr::null(),
            0,
            b,
        )
    });
    assert!(r.contains("\"annotations\":{\"drawn\":1"), "{r}");
    assert_eq!(fields(doc), "[]");

    // Option errors leave the buffer empty.
    let mut buf = QuireBuffer::EMPTY;
    // SAFETY: as above.
    let s = unsafe {
        quire_flatten(
            doc,
            ptr::null(),
            0,
            QUIRE_FLATTEN_ANNOTATION_SUBTYPES,
            ptr::null(),
            0,
            &raw mut buf,
        )
    };
    assert_eq!(s, QuireStatus::InvalidArgument);
    // SAFETY: as above.
    let s = unsafe {
        quire_flatten(
            doc,
            ptr::null(),
            0,
            QUIRE_FLATTEN_ALL_ANNOTATIONS,
            subs.as_ptr(),
            1,
            &raw mut buf,
        )
    };
    assert_eq!(s, QuireStatus::InvalidArgument);
    // SAFETY: as above.
    let s = unsafe { quire_flatten(doc, ptr::null(), 0, 7, ptr::null(), 0, &raw mut buf) };
    assert_eq!(s, QuireStatus::InvalidArgument);
    assert!(take(buf).is_empty());
    free(doc);
}

fn annotations(doc: *const QuireDoc, page: u32) -> String {
    // SAFETY: live handle and out pointer.
    string(|b| unsafe { quire_annotations_json(doc, page, b) })
}

fn add(doc: *mut QuireDoc, a: &QuireAnnotation) -> (QuireStatus, u32) {
    let mut id = 0;
    // SAFETY: live handle, a valid spec and out pointer.
    let s = unsafe { quire_add_annotation(doc, 1, a, false, &raw mut id) };
    (s, id)
}

#[test]
fn stamps_popups_replies_attachments_and_line_ends() {
    let doc = open(&fixture("classic.pdf"), None);
    let approved = CString::new("Approved").unwrap();
    let mut stamp = zeroed_annot(QUIRE_ANNOT_STAMP);
    stamp.name = approved.as_ptr();
    stamp.rect = [10.0, 10.0, 160.0, 40.0];
    let (s, stamp_id) = add(doc, &stamp);
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    assert!(stamp_id > 0);
    // A stamp takes a name or an image, not neither and not both.
    let none = zeroed_annot(QUIRE_ANNOT_STAMP);
    assert_eq!(add(doc, &none).0, QuireStatus::InvalidArgument);
    let data = [1u8, 2, 3];
    stamp.data = data.as_ptr();
    stamp.data_len = 3;
    assert_eq!(add(doc, &stamp).0, QuireStatus::InvalidArgument);
    let nope = CString::new("Nope").unwrap();
    stamp.data = ptr::null();
    stamp.data_len = 0;
    stamp.name = nope.as_ptr();
    assert_eq!(add(doc, &stamp).0, QuireStatus::InvalidArgument);

    let at = [200.0, 200.0];
    let mut note = zeroed_annot(QUIRE_ANNOT_NOTE);
    note.points = at.as_ptr();
    note.point_count = 1;
    let (s, note_id) = add(doc, &note);
    assert_eq!(s, QuireStatus::Ok);
    let mut popup = zeroed_annot(QUIRE_ANNOT_POPUP);
    popup.parent = note_id;
    popup.rect = [210.0, 100.0, 290.0, 190.0];
    popup.flags = QUIRE_ANNOT_FLAG_OPEN;
    assert_eq!(add(doc, &popup).0, QuireStatus::Ok);
    assert_eq!(
        add(doc, &popup).0,
        QuireStatus::InvalidArgument,
        "one pop-up each"
    );
    popup.flags = QUIRE_ANNOT_FLAG_GROUP;
    assert_eq!(add(doc, &popup).0, QuireStatus::InvalidArgument, "bad flag");
    let text = CString::new("agreed").unwrap();
    let mut reply = zeroed_annot(QUIRE_ANNOT_REPLY);
    reply.parent = note_id;
    reply.contents = text.as_ptr();
    reply.flags = QUIRE_ANNOT_FLAG_GROUP;
    assert_eq!(add(doc, &reply).0, QuireStatus::Ok);
    reply.parent = 0;
    assert_eq!(add(doc, &reply).0, QuireStatus::InvalidArgument);

    let clip_at = [20.0, 100.0];
    let file = CString::new("hi.txt").unwrap();
    let icon = CString::new("Paperclip").unwrap();
    let body = b"hello";
    let mut att = zeroed_annot(QUIRE_ANNOT_ATTACHMENT);
    att.points = clip_at.as_ptr();
    att.point_count = 1;
    att.text = file.as_ptr();
    att.name = icon.as_ptr();
    att.data = body.as_ptr();
    att.data_len = body.len();
    assert_eq!(add(doc, &att).0, QuireStatus::Ok, "{:?}", last_message());

    let ends = [20.0, 250.0, 120.0, 250.0];
    let mut line = zeroed_annot(QUIRE_ANNOT_LINE);
    line.points = ends.as_ptr();
    line.point_count = 2;
    line.line_ends = [QUIRE_LINE_END_OPEN_ARROW, QUIRE_LINE_END_SLASH];
    assert_eq!(add(doc, &line).0, QuireStatus::Ok);
    line.line_ends = [10, 0];
    assert_eq!(add(doc, &line).0, QuireStatus::InvalidArgument);
    let mut sq = zeroed_annot(QUIRE_ANNOT_SQUARE);
    sq.rect = [0.0, 0.0, 50.0, 50.0];
    sq.line_ends = [1, 0];
    assert_eq!(add(doc, &sq).0, QuireStatus::InvalidArgument);
    sq.line_ends = [0, 0];
    sq.cloud = 2;
    assert_eq!(add(doc, &sq).0, QuireStatus::Ok);
    sq.cloud = 3;
    assert_eq!(add(doc, &sq).0, QuireStatus::InvalidArgument);

    let json = annotations(doc, 1);
    assert!(json.contains("\"type\":\"stamp\""), "{json}");
    assert!(json.contains("\"name\":\"Approved\""), "{json}");
    assert!(
        json.contains("\"lineEnds\":[\"OpenArrow\",\"Slash\"]"),
        "{json}"
    );
    assert!(json.contains("\"cloud\":2"), "{json}");
    assert!(json.contains("\"replyTo\":"), "{json}");
    free(doc);
}

#[test]
fn annotations_add_list_update_delete() {
    let doc = open(&fixture("classic.pdf"), None);
    let rects = [72.0, 700.0, 200.0, 712.0];
    let mut hl = zeroed_annot(QUIRE_ANNOT_HIGHLIGHT);
    hl.rects = rects.as_ptr();
    hl.rect_count = 1;
    let author = CString::new("Ada").unwrap();
    let date = CString::new("D:20261204120000Z").unwrap();
    hl.author = author.as_ptr();
    hl.date = date.as_ptr();
    let (s, hid) = add(doc, &hl);
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    assert!(hid > 0);

    let ink_pts = [10.0, 10.0, 20.0, 20.0, 30.0, 10.0, 50.0, 50.0, 60.0, 60.0];
    let lens = [3u32, 2];
    let mut ink = zeroed_annot(QUIRE_ANNOT_INK);
    ink.points = ink_pts.as_ptr();
    ink.point_count = 5;
    ink.stroke_lens = lens.as_ptr();
    ink.stroke_count = 2;
    ink.has_color = true;
    ink.color = [0.0, 0.0, 1.0];
    ink.width = 2.0;
    assert_eq!(add(doc, &ink).0, QuireStatus::Ok, "{:?}", last_message());

    let line_pts = [100.0, 100.0, 200.0, 150.0];
    let mut line = zeroed_annot(QUIRE_ANNOT_LINE);
    line.points = line_pts.as_ptr();
    line.point_count = 2;
    assert_eq!(add(doc, &line).0, QuireStatus::Ok);

    let hello = CString::new("Hello").unwrap();
    let mut ft = zeroed_annot(QUIRE_ANNOT_FREETEXT);
    ft.rect = [300.0, 500.0, 450.0, 540.0];
    ft.text = hello.as_ptr();
    ft.has_fill = true;
    ft.fill = [1.0, 1.0, 0.9];
    let (s, fid) = add(doc, &ft);
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());

    let list = annotations(doc, 1);
    assert!(
        list.contains(&format!("\"id\":{hid},\"subtype\":\"Highlight\"")),
        "{list}"
    );
    assert!(list.contains("\"author\":\"Ada\""), "{list}");
    assert!(
        list.contains("\"quads\":[[72,712,200,712,72,700,200,700]],\"type\":\"highlight\""),
        "{list}"
    );
    assert!(list.contains("\"paths\":[[[10,10],[20,20],[30,10]],[[50,50],[60,60]]],\"type\":\"ink\",\"color\":[0,0,1]"), "{list}");
    assert!(
        list.contains("\"from\":[100,100],\"to\":[200,150],\"type\":\"line\""),
        "{list}"
    );
    assert!(
        list.contains("\"text\":\"Hello\",\"fontSize\":12,\"type\":\"freetext\""),
        "{list}"
    );
    assert_eq!(list.matches("\"rect\"").count(), 4, "one rect each: {list}");

    let mut sq = zeroed_annot(QUIRE_ANNOT_SQUARE);
    sq.rect = [20.0, 20.0, 60.0, 60.0];
    sq.has_fill = true;
    sq.fill = [1.0, 1.0, 0.9];
    sq.opacity = 0.5;
    assert_eq!(add(doc, &sq).0, QuireStatus::Ok);
    let list = annotations(doc, 1);
    assert!(list.contains("\"rect\":[20,20,60,60],\"flags\""), "{list}");
    assert!(
        list.contains("\"fill\":[1,1,0.9],\"opacity\":0.5"),
        "{list}"
    );

    // Update geometry and style, then text only.
    ft.rect = [300.0, 400.0, 500.0, 440.0];
    // SAFETY: live handle and a valid spec.
    assert_eq!(
        // SAFETY: live handles and valid arguments, per the function.
        unsafe { quire_update_annotation(doc, 1, fid, &ft) },
        QuireStatus::Ok,
        "{:?}",
        last_message()
    );
    assert!(annotations(doc, 1).contains("\"rect\":[300,400,500,440]"));
    let note = CString::new("checked").unwrap();
    let empty = CString::new("").unwrap();
    // SAFETY: live handle and strings.
    let s = unsafe {
        quire_set_annotation_text(doc, 1, hid, note.as_ptr(), empty.as_ptr(), ptr::null())
    };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    let list = annotations(doc, 1);
    assert!(list.contains("\"contents\":\"checked\""), "{list}");
    assert!(!list.contains("\"author\":\"Ada\""), "{list}");
    // The type can't change.
    // SAFETY: as above.
    assert_eq!(
        // SAFETY: live handles and valid arguments, per the function.
        unsafe { quire_update_annotation(doc, 1, hid, &ft) },
        QuireStatus::InvalidArgument
    );

    // Delete.
    // SAFETY: live handle.
    assert_eq!(
        // SAFETY: live handles and valid arguments, per the function.
        unsafe { quire_delete_annotation(doc, 1, hid) },
        QuireStatus::Ok
    );
    assert!(!annotations(doc, 1).contains("Highlight"));
    // SAFETY: as above.
    assert_eq!(
        // SAFETY: live handles and valid arguments, per the function.
        unsafe { quire_delete_annotation(doc, 1, 0) },
        QuireStatus::InvalidArgument
    );

    // Drawn into the content: no annotation, id 0.
    let before = annotations(doc, 2);
    let mut id = 7;
    let mut sq = zeroed_annot(QUIRE_ANNOT_SQUARE);
    sq.rect = [10.0, 10.0, 50.0, 50.0];
    // SAFETY: live handle, spec and out pointer.
    assert_eq!(
        // SAFETY: live handles and valid arguments, per the function.
        unsafe { quire_add_annotation(doc, 2, &sq, true, &raw mut id) },
        QuireStatus::Ok
    );
    assert_eq!(id, 0);
    assert_eq!(annotations(doc, 2), before);
    free(doc);
}

#[test]
fn annotation_spec_checks() {
    let doc = open(&fixture("classic.pdf"), None);
    let pts = [1.0, 2.0, 3.0, 4.0];
    let rects = [1.0, 2.0, 3.0, 4.0];
    let mut a = zeroed_annot(QUIRE_ANNOT_HIGHLIGHT);
    assert_eq!(add(doc, &a).0, QuireStatus::InvalidArgument, "no geometry");
    a.points = pts.as_ptr();
    a.point_count = 2;
    a.rects = rects.as_ptr();
    a.rect_count = 1;
    assert_eq!(
        add(doc, &a).0,
        QuireStatus::InvalidArgument,
        "both quads and rects"
    );
    a.rect_count = 0;
    assert_eq!(
        add(doc, &a).0,
        QuireStatus::InvalidArgument,
        "2 points aren't a quad"
    );
    let mut n = zeroed_annot(QUIRE_ANNOT_NOTE);
    n.points = pts.as_ptr();
    n.point_count = 2;
    assert_eq!(
        add(doc, &n).0,
        QuireStatus::InvalidArgument,
        "a note takes 1 point"
    );
    let mut ink = zeroed_annot(QUIRE_ANNOT_INK);
    let lens = [3u32];
    ink.points = pts.as_ptr();
    ink.point_count = 2;
    ink.stroke_lens = lens.as_ptr();
    ink.stroke_count = 1;
    assert_eq!(
        add(doc, &ink).0,
        QuireStatus::InvalidArgument,
        "lens past the points"
    );
    let mut sq = zeroed_annot(QUIRE_ANNOT_SQUARE);
    sq.rect = [0.0, 0.0, 10.0, 10.0];
    sq.points = pts.as_ptr();
    sq.point_count = 1;
    assert_eq!(
        add(doc, &sq).0,
        QuireStatus::InvalidArgument,
        "a square takes a rect"
    );
    let ft = zeroed_annot(QUIRE_ANNOT_FREETEXT);
    assert_eq!(
        add(doc, &ft).0,
        QuireStatus::InvalidArgument,
        "freetext needs text"
    );
    let nan = [f64::NAN, 0.0];
    n.points = nan.as_ptr();
    n.point_count = 1;
    assert_eq!(add(doc, &n).0, QuireStatus::InvalidArgument, "NaN");
    assert_eq!(add(doc, &zeroed_annot(42)).0, QuireStatus::InvalidArgument);
    free(doc);
}

#[test]
fn redaction() {
    let doc = open(&fixture("classic.pdf"), None);
    assert!(!text(doc, 1).trim().is_empty());
    let all = [0.0, 0.0, 10_000.0, 10_000.0];
    // SAFETY: live handle, rects and out pointer.
    let r = string(|b| unsafe { quire_redact(doc, 1, all.as_ptr(), 1, ptr::null(), false, b) });
    assert!(
        r.starts_with("{\"text\":{\"glyphs\":") && !r.contains("\"glyphs\":0,"),
        "{r}"
    );
    assert!(text(doc, 1).trim().is_empty());
    let red = [1.0, 0.0, 0.0];
    // SAFETY: as above.
    let r = string(|b| unsafe { quire_redact(doc, 2, all.as_ptr(), 1, red.as_ptr(), false, b) });
    assert!(r.contains("\"annotations\":"), "{r}");
    assert!(
        r.ends_with(",\"unreadable\":0,\"keptUnreadable\":0}"),
        "{r}"
    );
    // SAFETY: as above.
    string(|b| unsafe { quire_redact(doc, 3, all.as_ptr(), 1, ptr::null(), true, b) });
    let mut buf = QuireBuffer::EMPTY;
    // SAFETY: as above.
    let s = unsafe { quire_redact(doc, 1, all.as_ptr(), 1, red.as_ptr(), true, &raw mut buf) };
    assert_eq!(s, QuireStatus::InvalidArgument, "fill with no boxes");
    // SAFETY: as above.
    let s = unsafe { quire_redact(doc, 1, all.as_ptr(), 0, ptr::null(), false, &raw mut buf) };
    assert_eq!(s, QuireStatus::InvalidArgument, "no rects");
    // SAFETY: as above.
    let s = unsafe { quire_redact(doc, 9, all.as_ptr(), 1, ptr::null(), false, &raw mut buf) };
    assert_eq!(s, QuireStatus::InvalidArgument, "page out of range");
    free(doc);
}

fn encrypt_options() -> QuireEncryptOptions {
    let mut e = QuireEncryptOptions::default();
    e.struct_size = 0;
    // SAFETY: a valid struct to fill.
    unsafe { quire_encrypt_options_init(&raw mut e) };
    e
}

fn save_options() -> QuireSaveOptions {
    let mut o = QuireSaveOptions::default();
    o.struct_size = 0;
    // SAFETY: a valid struct to fill.
    unsafe { quire_save_options_init(&raw mut o) };
    o
}

#[test]
fn encrypted_saves() {
    let doc = open(&fixture("classic.pdf"), None);
    let before = text(doc, 1);
    let e = encrypt_options();
    assert_eq!(e.struct_size, size_of::<QuireEncryptOptions>());
    assert!(e.print && e.assemble && e.method == QUIRE_ENCRYPT_AES_256);
    for method in [QUIRE_ENCRYPT_AES_256, QUIRE_ENCRYPT_AES_128] {
        let user = CString::new("open sesame").unwrap();
        let owner = CString::new("owner").unwrap();
        let mut e = encrypt_options();
        e.method = method;
        e.user_password = user.as_ptr();
        e.owner_password = owner.as_ptr();
        e.copy = false;
        let mut o = save_options();
        o.encrypt = &raw const e;
        let a = save(doc, Some(&o));
        let b = save(doc, Some(&o));
        assert_ne!(a, b, "a fresh seed on every save");
        // Wrong and no passwords fail; both passwords open it.
        let mut h = ptr::null_mut();
        // SAFETY: valid slice and out pointer.
        let s = unsafe { quire_open(a.as_ptr(), a.len(), ptr::null(), &raw mut h) };
        assert_eq!(s, QuireStatus::Password);
        for pw in [&user, &owner] {
            let again = open(&a, Some(pw));
            assert_eq!(text(again, 1), before);
            free(again);
        }
    }
    // Errors: a bad method, Latin-1 only for AES-128, not incremental.
    let mut e = encrypt_options();
    e.method = 5;
    let mut o = save_options();
    o.encrypt = &raw const e;
    let mut buf = QuireBuffer::EMPTY;
    // SAFETY: live handle, options and out pointer.
    assert_eq!(
        // SAFETY: live handles and valid arguments, per the function.
        unsafe { quire_save(doc, &o, &raw mut buf) },
        QuireStatus::InvalidArgument
    );
    let greek = CString::new("κλειδί").unwrap();
    let mut e = encrypt_options();
    e.method = QUIRE_ENCRYPT_AES_128;
    e.user_password = greek.as_ptr();
    o.encrypt = &raw const e;
    // SAFETY: as above.
    assert_eq!(
        // SAFETY: live handles and valid arguments, per the function.
        unsafe { quire_save(doc, &o, &raw mut buf) },
        QuireStatus::InvalidArgument
    );
    let e = encrypt_options();
    o.encrypt = &raw const e;
    o.incremental = true;
    // SAFETY: as above.
    assert_eq!(
        // SAFETY: live handles and valid arguments, per the function.
        unsafe { quire_save(doc, &o, &raw mut buf) },
        QuireStatus::InvalidArgument
    );
    assert!(take(buf).is_empty());

    // trim_vectors saves.
    let mut o = save_options();
    o.trim_vectors = true;
    let t = save(doc, Some(&o));
    let again = open(&t, None);
    assert_eq!(text(again, 1), before);
    free(again);
    free(doc);
}

#[test]
fn older_save_options_have_no_encryption() {
    // A caller built before slice 3 passes a struct ending at
    // `incremental`: the new fields keep their defaults.
    let doc = open(&fixture("classic.pdf"), None);
    let mut o = save_options();
    o.struct_size = std::mem::offset_of!(QuireSaveOptions, trim_vectors);
    o.encrypt = ptr::dangling(); // never read
    let bytes = save(doc, Some(&o));
    let again = open(&bytes, None);
    free(again);
    free(doc);
}

#[test]
fn target_size_saves() {
    let data = fixture("image.pdf");
    let doc = open(&data, None);
    let mut out = QuireBuffer::EMPTY;
    let mut r = QuireTargetResult {
        fit: true,
        step: 9,
        tries: 9,
    };
    // A generous target fits at step 0 in one save.
    let target = data.len() as u64 * 2;
    // SAFETY: live handle and out pointers.
    let s =
        // SAFETY: live handles and valid arguments, per the function.
        unsafe { quire_save_to_target(doc, target, false, ptr::null(), &raw mut out, &raw mut r) };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    let bytes = take(out);
    assert!(r.fit && r.step == 0 && r.tries == 1, "{r:?}");
    assert!(bytes.len() as u64 <= target);
    // An impossible target: the smallest try, not fitting.
    let mut out = QuireBuffer::EMPTY;
    // SAFETY: as above.
    let s = unsafe { quire_save_to_target(doc, 10, true, ptr::null(), &raw mut out, &raw mut r) };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    assert!(!r.fit && r.tries >= 2, "{r:?}");
    let small = take(out);
    let again = open(&small, None);
    free(again);
    // Encrypted base options carry through.
    let user = CString::new("pw").unwrap();
    let mut e = encrypt_options();
    e.user_password = user.as_ptr();
    let mut o = save_options();
    o.encrypt = &raw const e;
    let mut out = QuireBuffer::EMPTY;
    // SAFETY: as above.
    let s = unsafe { quire_save_to_target(doc, target, false, &o, &raw mut out, ptr::null_mut()) };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    let enc = take(out);
    let again = open(&enc, Some(&user));
    free(again);
    // Errors.
    let mut out = QuireBuffer::EMPTY;
    // SAFETY: as above.
    assert_eq!(
        // SAFETY: live handles and valid arguments, per the function.
        unsafe { quire_save_to_target(doc, 0, false, ptr::null(), &raw mut out, &raw mut r) },
        QuireStatus::InvalidArgument
    );
    let mut o = save_options();
    o.image_quality = 50;
    // SAFETY: as above.
    assert_eq!(
        // SAFETY: live handles and valid arguments, per the function.
        unsafe { quire_save_to_target(doc, target, false, &o, &raw mut out, &raw mut r) },
        QuireStatus::InvalidArgument
    );
    let mut o = save_options();
    o.incremental = true;
    // SAFETY: as above.
    assert_eq!(
        // SAFETY: live handles and valid arguments, per the function.
        unsafe { quire_save_to_target(doc, target, false, &o, &raw mut out, &raw mut r) },
        QuireStatus::InvalidArgument
    );
    assert!(!r.fit && r.step == 0 && r.tries == 0, "cleared on failure");
    // The ladder.
    // SAFETY: out pointer.
    let ladder = string(|b| unsafe { quire_target_ladder_json(b) });
    assert!(
        ladder.starts_with("[{\"images\":{\"quality\":") && ladder.contains("\"trimVectors\":"),
        "{ladder}"
    );
    free(doc);
}

#[test]
fn squiggly_and_dashed_borders() {
    let doc = open(&fixture("classic.pdf"), None);
    let rects = [10.0, 10.0, 110.0, 24.0];
    let mut squiggly = zeroed_annot(QUIRE_ANNOT_SQUIGGLY);
    squiggly.rects = rects.as_ptr();
    squiggly.rect_count = 1;
    let (s, _) = add(doc, &squiggly);
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());

    let dash = [6.0, 3.0];
    let mut sq = zeroed_annot(QUIRE_ANNOT_SQUARE);
    sq.rect = [20.0, 40.0, 80.0, 90.0];
    let mut id = 0;
    // SAFETY: live handle, spec, `dash` of 2 and out pointer.
    let s = unsafe {
        quire_add_annotation_with_dash(doc, 1, &sq, dash.as_ptr(), 2, false, &raw mut id)
    };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    let list = annotations(doc, 1);
    assert!(list.contains("\"type\":\"squiggly\""), "{list}");
    assert!(list.contains("\"dash\":[6,3]}"), "{list}");

    // SAFETY: live handle, spec and `dash` of 1.
    let s = unsafe { quire_update_annotation_with_dash(doc, 1, id, &sq, dash.as_ptr(), 1) };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    assert!(annotations(doc, 1).contains("\"dash\":[6]}"));
    // Without a dash the border is solid.
    // SAFETY: live handle and spec.
    let s = unsafe { quire_update_annotation(doc, 1, id, &sq) };
    assert_eq!(s, QuireStatus::Ok, "{:?}", last_message());
    assert!(!annotations(doc, 1).contains("\"dash\""));

    // NULL with a count, and a kind without a border.
    // SAFETY: live handle and spec; NULL is refused.
    let s =
        unsafe { quire_add_annotation_with_dash(doc, 1, &sq, ptr::null(), 1, false, &raw mut id) };
    assert_eq!((s, id), (QuireStatus::InvalidArgument, 0));
    // SAFETY: live handle, spec and `dash` of 2.
    let s = unsafe {
        quire_add_annotation_with_dash(doc, 1, &squiggly, dash.as_ptr(), 2, false, ptr::null_mut())
    };
    assert_eq!(s, QuireStatus::InvalidArgument);
    free(doc);
}
