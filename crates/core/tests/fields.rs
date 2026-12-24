//! Creating form fields, resetting them, and the calculation order (#137).
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]

use quire_pdf::{
    Document, ErrorKind, FieldKind, FieldValue, NewField, NewFieldKind, Object, OpenOptions,
    Pixmap, Rect, RenderOptions, SaveOptions,
};

fn blank() -> Document {
    let mut doc = Document::empty(OpenOptions::default());
    doc.insert_blank_page(0, Some((300.0, 200.0))).unwrap();
    doc
}

fn reopen(doc: &Document) -> Document {
    let bytes = doc.save(&SaveOptions::default()).unwrap();
    Document::open(
        bytes,
        OpenOptions {
            strict: true,
            ..OpenOptions::default()
        },
    )
    .unwrap()
}

fn render(doc: &Document) -> Pixmap {
    doc.render_page(0, &RenderOptions::default()).unwrap()
}

fn at(px: &Pixmap, x: u32, y: u32) -> [u8; 3] {
    let i = y as usize * px.stride + x as usize * 4;
    [px.data[i], px.data[i + 1], px.data[i + 2]]
}

fn r(x0: f64, y0: f64, x1: f64, y1: f64) -> Rect {
    Rect { x0, y0, x1, y1 }
}

fn text(value: &str) -> NewFieldKind {
    NewFieldKind::Text {
        value: value.into(),
        multiline: false,
        password: false,
        max_len: None,
        comb: false,
    }
}

/// Count dark pixels in a displayed rect.
fn ink(px: &Pixmap, x0: u32, y0: u32, x1: u32, y1: u32) -> usize {
    let mut n = 0;
    for y in y0..y1 {
        for x in x0..x1 {
            if at(px, x, y).iter().all(|c| *c < 128) {
                n += 1;
            }
        }
    }
    n
}

#[test]
fn every_kind_round_trips() {
    let mut doc = blank();
    doc.add_field(
        0,
        &NewField::new("name", text("Ada"), r(10.0, 10.0, 150.0, 30.0)),
    )
    .unwrap();
    doc.add_field(
        0,
        &NewField::new(
            "agree",
            NewFieldKind::Checkbox { checked: true },
            r(10.0, 40.0, 24.0, 54.0),
        ),
    )
    .unwrap();
    doc.add_field(
        0,
        &NewField::new(
            "size",
            NewFieldKind::Radio {
                options: vec![
                    ("S".into(), r(10.0, 60.0, 24.0, 74.0)),
                    ("M".into(), r(30.0, 60.0, 44.0, 74.0)),
                ],
                selected: Some("M".into()),
            },
            r(0.0, 0.0, 1.0, 1.0),
        ),
    )
    .unwrap();
    doc.add_field(
        0,
        &NewField::new(
            "colour",
            NewFieldKind::ComboBox {
                options: vec!["red".into(), "blue".into()],
                value: Some("blue".into()),
                editable: false,
            },
            r(10.0, 80.0, 150.0, 100.0),
        ),
    )
    .unwrap();
    doc.add_field(
        0,
        &NewField::new(
            "pets",
            NewFieldKind::ListBox {
                options: vec!["cat".into(), "dog".into(), "fish".into()],
                selected: vec!["fish".into(), "cat".into()],
                multi: true,
            },
            r(160.0, 10.0, 290.0, 70.0),
        ),
    )
    .unwrap();
    doc.add_field(
        0,
        &NewField::new(
            "go",
            NewFieldKind::PushButton {
                caption: "Go".into(),
            },
            r(160.0, 80.0, 220.0, 100.0),
        ),
    )
    .unwrap();
    doc.add_field(
        0,
        &NewField::new("sig", NewFieldKind::Signature, r(10.0, 120.0, 150.0, 160.0)),
    )
    .unwrap();

    let doc = reopen(&doc);
    let fields = doc.fields().unwrap();
    let get = |n: &str| fields.iter().find(|f| f.name == n).unwrap();
    assert_eq!(get("name").kind, FieldKind::Text);
    assert_eq!(get("name").value, vec!["Ada"]);
    assert_eq!(get("agree").kind, FieldKind::Checkbox);
    assert_eq!(get("agree").value, vec!["Yes"]);
    assert_eq!(get("size").kind, FieldKind::Radio);
    assert_eq!(get("size").value, vec!["M"]);
    assert_eq!(get("size").options, vec!["S", "M"]);
    assert_eq!(get("colour").kind, FieldKind::ComboBox);
    assert_eq!(get("colour").value, vec!["blue"]);
    assert_eq!(get("pets").kind, FieldKind::ListBox);
    assert_eq!(get("pets").value.len(), 2);
    assert_eq!(get("go").kind, FieldKind::PushButton);
    assert_eq!(get("sig").kind, FieldKind::Signature);
    // The widgets are on the page.
    assert_eq!(doc.annotations(0).unwrap().len(), 8);
}

#[test]
fn appearances_are_drawn() {
    let mut doc = blank();
    doc.add_field(
        0,
        &NewField {
            font_size: 14.0,
            ..NewField::new("name", text("WWWW"), r(10.0, 10.0, 150.0, 40.0))
        },
    )
    .unwrap();
    doc.add_field(
        0,
        &NewField::new(
            "agree",
            NewFieldKind::Checkbox { checked: true },
            r(10.0, 60.0, 40.0, 90.0),
        ),
    )
    .unwrap();
    doc.add_field(
        0,
        &NewField::new(
            "off",
            NewFieldKind::Checkbox { checked: false },
            r(60.0, 60.0, 90.0, 90.0),
        ),
    )
    .unwrap();
    let doc = reopen(&doc);
    // Standard fonts aren't rasterised without substitutes, so read the
    // appearance streams.
    let annots = doc.annotations(0).unwrap();
    let normal = |i: usize, state: Option<&str>| -> String {
        let w = doc.get(annots[i].id).unwrap().as_dict().unwrap();
        let n = w
            .get(b"AP")
            .and_then(Object::as_dict)
            .unwrap()
            .get(b"N")
            .unwrap();
        let id = match (n, state) {
            (Object::Ref(id), None) => *id,
            (Object::Dict(d), Some(s)) => d.get(s.as_bytes()).and_then(Object::as_ref_id).unwrap(),
            o => panic!("unexpected /N {o:?}"),
        };
        let Object::Stream(s) = doc.get(id).unwrap() else {
            panic!("not a stream")
        };
        String::from_utf8_lossy(&doc.decoded(s).unwrap()).into_owned()
    };
    let t = normal(0, None);
    assert!(t.contains("(WWWW) Tj") && t.contains("/Helv 14 Tf"), "{t}");
    let on = normal(1, Some("Yes"));
    assert!(on.contains("(4) Tj"), "{on}");
    let off = normal(2, Some("Off"));
    assert!(!off.contains("Tj"), "{off}");
    let as_of = |i: usize| {
        let w = doc.get(annots[i].id).unwrap().as_dict().unwrap();
        w.get(b"AS").cloned()
    };
    assert_eq!(as_of(1), Some(Object::Name("Yes".into())));
    assert_eq!(as_of(2), Some(Object::Name("Off".into())));
    // The border is drawn.
    let px = render(&doc);
    assert!(ink(&px, 60, 59, 91, 61) > 0 || at(&px, 60, 60) != [255, 255, 255]);
}

#[test]
fn background_and_rotated_page() {
    let mut doc = blank();
    doc.rotate_pages(&[0], 90).unwrap();
    let rect = r(20.0, 20.0, 120.0, 50.0);
    doc.add_field(
        0,
        &NewField {
            background: Some([0.0, 0.0, 1.0]),
            ..NewField::new("name", text(""), rect)
        },
    )
    .unwrap();
    let doc = reopen(&doc);
    let px = render(&doc);
    // Displayed page is 200 × 300; the blue box is where it was asked.
    assert_eq!((px.width, px.height), (200, 300));
    let c = at(&px, 70, 35);
    assert!(
        c[2] > 200 && c[0] < 60,
        "blue at the displayed rect, got {c:?}"
    );
    assert!(at(&px, 150, 35)[0] > 200, "white outside");
    let annots = doc.annotations(0).unwrap();
    let w = doc.get(annots[0].id).unwrap().as_dict().unwrap().clone();
    assert!(matches!(
        w.get(b"MK")
            .and_then(Object::as_dict)
            .and_then(|m| m.get(b"R")),
        Some(Object::Integer(90))
    ));
}

#[test]
fn rejects_bad_fields() {
    let mut doc = blank();
    let rect = r(10.0, 10.0, 50.0, 30.0);
    doc.add_field(0, &NewField::new("a", text(""), rect))
        .unwrap();
    let cases = [
        NewField::new("", text(""), rect),
        NewField::new("b.c", text(""), rect),
        NewField::new("a", text(""), rect),
        NewField::new("b", text(""), r(10.0, 10.0, 10.0, 30.0)),
        NewField::new(
            "b",
            NewFieldKind::Radio {
                options: vec![("Off".into(), rect)],
                selected: None,
            },
            rect,
        ),
        NewField::new(
            "b",
            NewFieldKind::Radio {
                options: vec![("x".into(), rect), ("x".into(), rect)],
                selected: None,
            },
            rect,
        ),
        NewField::new(
            "b",
            NewFieldKind::ComboBox {
                options: vec!["x".into()],
                value: Some("y".into()),
                editable: false,
            },
            rect,
        ),
        NewField::new(
            "b",
            NewFieldKind::Text {
                value: String::new(),
                multiline: false,
                password: false,
                max_len: None,
                comb: true,
            },
            rect,
        ),
        NewField {
            color: [2.0, 0.0, 0.0],
            ..NewField::new("b", text(""), rect)
        },
    ];
    for c in &cases {
        let e = doc.add_field(0, c).unwrap_err();
        assert_eq!(e.kind, ErrorKind::InvalidArgument, "{c:?}");
    }
    assert!(
        doc.add_field(5, &NewField::new("b", text(""), rect))
            .is_err()
    );
    assert_eq!(doc.fields().unwrap().len(), 1);
}

#[test]
fn max_len_and_comb() {
    let mut doc = blank();
    doc.add_field(
        0,
        &NewField::new(
            "zip",
            NewFieldKind::Text {
                value: "1234567".into(),
                multiline: false,
                password: false,
                max_len: Some(5),
                comb: true,
            },
            r(10.0, 10.0, 110.0, 30.0),
        ),
    )
    .unwrap();
    let doc = reopen(&doc);
    let f = &doc.fields().unwrap()[0];
    assert_eq!(f.value, vec!["12345"]);
    assert_eq!(f.max_len, Some(5));
}

#[test]
fn reset_restores_defaults() {
    let mut doc = blank();
    doc.add_field(
        0,
        &NewField::new("name", text("Ada"), r(10.0, 10.0, 150.0, 30.0)),
    )
    .unwrap();
    doc.add_field(
        0,
        &NewField::new("note", text(""), r(10.0, 40.0, 150.0, 60.0)),
    )
    .unwrap();
    doc.add_field(
        0,
        &NewField::new(
            "agree",
            NewFieldKind::Checkbox { checked: false },
            r(10.0, 70.0, 24.0, 84.0),
        ),
    )
    .unwrap();
    doc.add_field(
        0,
        &NewField::new(
            "pets",
            NewFieldKind::ListBox {
                options: vec!["cat".into(), "dog".into()],
                selected: vec!["dog".into()],
                multi: false,
            },
            r(160.0, 10.0, 290.0, 70.0),
        ),
    )
    .unwrap();
    doc.set_field("name", FieldValue::Text("Grace".into()))
        .unwrap();
    doc.set_field("note", FieldValue::Text("hello".into()))
        .unwrap();
    doc.set_field("agree", FieldValue::Checked(true)).unwrap();
    doc.set_field("pets", FieldValue::Choice(vec!["cat".into()]))
        .unwrap();

    assert_eq!(doc.reset_fields(Some(&["note".to_owned()])).unwrap(), 1);
    let value = |doc: &Document, n: &str| {
        doc.fields()
            .unwrap()
            .into_iter()
            .find(|f| f.name == n)
            .unwrap()
            .value
    };
    assert!(value(&doc, "note").is_empty(), "{:?}", value(&doc, "note"));
    assert_eq!(value(&doc, "name"), vec!["Grace"]);

    assert_eq!(doc.reset_fields(None).unwrap(), 4);
    let doc = reopen(&doc);
    assert_eq!(value(&doc, "name"), vec!["Ada"]);
    assert!(value(&doc, "agree").is_empty());
    assert_eq!(value(&doc, "pets"), vec!["dog"]);

    let mut doc = doc;
    let e = doc.reset_fields(Some(&["nope".to_owned()])).unwrap_err();
    assert_eq!(e.kind, ErrorKind::InvalidArgument);
}

#[test]
fn calculation_order_names_fields() {
    let mut doc = blank();
    assert!(doc.calculation_order().unwrap().is_empty());
    let a = doc
        .add_field(0, &NewField::new("a", text("1"), r(10.0, 10.0, 50.0, 30.0)))
        .unwrap();
    let b = doc
        .add_field(0, &NewField::new("b", text("2"), r(10.0, 40.0, 50.0, 60.0)))
        .unwrap();
    let acro = match doc.catalog().unwrap().get(b"AcroForm") {
        Some(Object::Ref(id)) => *id,
        o => panic!("AcroForm is {o:?}"),
    };
    let mut d = doc.get(acro).unwrap().as_dict().unwrap().clone();
    d.insert(
        quire_pdf::Name::from("CO"),
        Object::Array(vec![Object::Ref(b), Object::Ref(a)]),
    );
    doc.set(acro, Object::Dict(d));
    assert_eq!(doc.calculation_order().unwrap(), vec!["b", "a"]);
}

#[test]
fn adds_to_an_existing_form() {
    let mut doc = blank();
    doc.add_field(0, &NewField::new("a", text("x"), r(10.0, 10.0, 50.0, 30.0)))
        .unwrap();
    let mut doc = reopen(&doc);
    doc.add_field(0, &NewField::new("b", text("y"), r(10.0, 40.0, 50.0, 60.0)))
        .unwrap();
    let doc = reopen(&doc);
    let names: Vec<_> = doc.fields().unwrap().into_iter().map(|f| f.name).collect();
    assert_eq!(names, vec!["a", "b"]);
}

/// The form, its `/Fields` list, both or neither may be objects of their own.
#[test]
fn adds_to_a_form_in_any_layout() {
    for (form, extra) in [
        ("<< /Fields [4 0 R 5 0 R] >>", vec![]),
        ("6 0 R", vec!["<< /Fields [4 0 R 5 0 R] >>"]),
        ("<< /Fields 6 0 R >>", vec!["[4 0 R 5 0 R]"]),
        ("6 0 R", vec!["<< /Fields 7 0 R >>", "[4 0 R 5 0 R]"]),
        (
            "6 0 R",
            vec!["<< /Fields 7 0 R >>", "8 0 R", "[4 0 R 5 0 R]"],
        ),
    ] {
        let mut objs = vec![
            format!("<< /Type /Catalog /Pages 2 0 R /AcroForm {form} >>"),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Annots [4 0 R 5 0 R] >>".into(),
        ];
        for name in ["one", "two"] {
            objs.push(format!(
                "<< /Type /Annot /Subtype /Widget /FT /Tx /T ({name}) /Rect [9 9 90 30] /P 3 0 R >>"
            ));
        }
        objs.extend(extra.into_iter().map(String::from));
        let mut pdf = String::from("%PDF-1.7\n");
        let mut table = format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1);
        for (i, o) in objs.iter().enumerate() {
            table.push_str(&format!("{:010} 00000 n \n", pdf.len()));
            pdf.push_str(&format!("{} 0 obj\n{o}\nendobj\n", i + 1));
        }
        let at = pdf.len();
        let size = objs.len() + 1;
        pdf.push_str(&format!(
            "{table}trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{at}\n%%EOF"
        ));
        let mut doc = Document::open(pdf.into_bytes(), OpenOptions::default()).unwrap();
        for name in ["new", "newer"] {
            doc.add_field(
                0,
                &NewField::new(name, text("x"), r(100.0, 10.0, 190.0, 30.0)),
            )
            .unwrap();
        }
        for doc in [&doc, &reopen(&doc)] {
            let names: Vec<_> = doc.fields().unwrap().into_iter().map(|f| f.name).collect();
            assert_eq!(names, vec!["one", "two", "new", "newer"], "{form}");
        }
    }
}

#[test]
fn list_box_scrolls_to_its_selection() {
    let mut doc = blank();
    doc.add_field(
        0,
        &NewField::new(
            "pick",
            NewFieldKind::ListBox {
                options: (0..10).map(|i| format!("option {i}")).collect(),
                selected: vec!["option 6".into()],
                multi: false,
            },
            r(10.0, 10.0, 150.0, 28.0),
        ),
    )
    .unwrap();
    let doc = reopen(&doc);
    let id = doc.annotations(0).unwrap()[0].id;
    let w = doc.get(id).unwrap().as_dict().unwrap().clone();
    assert_eq!(w.get(b"TI"), Some(&Object::Integer(6)), "{w:?}");
    let n = w
        .get(b"AP")
        .and_then(Object::as_dict)
        .unwrap()
        .get(b"N")
        .unwrap();
    let Object::Stream(s) = doc.get(n.as_ref_id().unwrap()).unwrap() else {
        panic!("not a stream")
    };
    let body = String::from_utf8_lossy(&doc.decoded(s).unwrap()).into_owned();
    // The selected option is the first row drawn, highlighted, at a size
    // that fits the 18 pt box.
    assert!(body.contains("(option 6) Tj"), "{body}");
    assert!(!body.contains("(option 0) Tj"), "{body}");
    assert!(
        body.contains(" rg ") && !body.contains("/Helv 12 Tf"),
        "{body}"
    );
}
