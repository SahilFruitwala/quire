//! Form filling (D28).
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::arithmetic_side_effects
)]

use quire_pdf::{
    Dict, Document, ErrorKind, FieldKind, FieldValue, Object, OpenOptions, SaveOptions,
};

fn build(bodies: &[&str]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, body) in bodies.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", bodies.len() + 1).as_bytes(),
    );
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<</Size {} /Root 1 0 R>>\nstartxref\n{xref}\n%%EOF\n",
            bodies.len() + 1
        )
        .as_bytes(),
    );
    out
}

/// Fields: name (text), notes (multiline), pin (comb, MaxLen 4), pw
/// (password), agree (checkbox), size.s / size.l (radio group "size"),
/// colour (combo), tags (multi-select list), go (push button).
fn form() -> Document {
    let w = |extra: &str| {
        format!("<</Type /Annot /Subtype /Widget /Rect [10 10 210 40] /P 3 0 R {extra}>>")
    };
    let on = |state: &str| format!("/AP <</N <</{state} 20 0 R /Off 20 0 R>>>>");
    let bodies = vec![
        "<</Type /Catalog /Pages 2 0 R /AcroForm 4 0 R>>".to_owned(),
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 300]>>".to_owned(),
        "<</Type /Page /Parent 2 0 R /Annots [5 0 R 6 0 R 7 0 R 8 0 R 9 0 R 11 0 R 12 0 R 13 0 R 14 0 R 15 0 R]>>".to_owned(),
        "<</Fields [5 0 R 6 0 R 7 0 R 8 0 R 9 0 R 10 0 R 13 0 R 14 0 R 15 0 R] /DA (/Helv 0 Tf 0 g) /DR <</Font <</Helv 16 0 R>>>>>>".to_owned(),
        w("/FT /Tx /T (name) /MK <</BG [1 1 0.8] /BC [0 0 1]>>"),
        w("/FT /Tx /T (notes) /Ff 4096 /DA (/Helv 10 Tf 0 0 1 rg)"),
        w("/FT /Tx /T (pin) /Ff 16777216 /MaxLen 4"),
        w("/FT /Tx /T (pw) /Ff 8192"),
        w(&format!("/FT /Btn /T (agree) {} /AS /Off", on("Yes"))),
        "<</FT /Btn /Ff 49152 /T (size) /Kids [11 0 R 12 0 R]>>".to_owned(),
        w(&format!("/Parent 10 0 R {}", on("s"))),
        w(&format!("/Parent 10 0 R {}", on("l"))),
        w("/FT /Ch /Ff 131072 /T (colour) /Opt [[(r) (Red)] [(g) (Green)]]"),
        w("/FT /Ch /Ff 2097152 /T (tags) /Opt [(a) (b) (c)]"),
        w("/FT /Btn /Ff 65536 /T (go)"),
        "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding>>".to_owned(),
        String::new(), String::new(), String::new(),
        "<</BBox [0 0 10 10] /Length 0>>\nstream\n\nendstream".to_owned(),
    ];
    let refs: Vec<&str> = bodies
        .iter()
        .map(|s| if s.is_empty() { "null" } else { s.as_str() })
        .collect();
    Document::open(build(&refs), OpenOptions::default()).unwrap()
}

fn reopen(doc: &Document) -> Document {
    Document::open(
        doc.save(&SaveOptions::default()).unwrap(),
        OpenOptions {
            strict: true,
            ..OpenOptions::default()
        },
    )
    .unwrap()
}

fn field(doc: &Document, name: &str) -> quire_pdf::FieldInfo {
    doc.fields()
        .unwrap()
        .into_iter()
        .find(|f| f.name == name)
        .unwrap()
}

fn widget(doc: &Document, n: usize) -> Dict {
    let p = &doc.pages().unwrap()[0];
    let Object::Array(a) = doc.get_key(&p.dict, b"Annots").unwrap() else {
        panic!()
    };
    doc.resolve(&a[n]).unwrap().as_dict().unwrap().clone()
}

fn appearance(doc: &Document, w: &Dict) -> String {
    let ap = doc.get_key(w, b"AP").unwrap().as_dict().unwrap();
    let Object::Stream(s) = doc.get_key(ap, b"N").unwrap() else {
        panic!()
    };
    String::from_utf8_lossy(&doc.decoded(s).unwrap()).into_owned()
}

fn need_appearances(doc: &Document) -> bool {
    let acro = doc
        .get_key(doc.catalog().unwrap(), b"AcroForm")
        .unwrap()
        .as_dict()
        .unwrap();
    acro.get(b"NeedAppearances") == Some(&Object::Bool(true))
}

#[test]
fn lists_fields() {
    let doc = form();
    let f: Vec<(String, FieldKind)> = doc
        .fields()
        .unwrap()
        .into_iter()
        .map(|f| (f.name, f.kind))
        .collect();
    let names: Vec<&str> = f.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        names,
        [
            "name", "notes", "pin", "pw", "agree", "size", "colour", "tags", "go"
        ]
    );
    assert_eq!(f[5].1, FieldKind::Radio);
    assert_eq!(f[6].1, FieldKind::ComboBox);
    assert_eq!(f[7].1, FieldKind::ListBox);
    assert_eq!(f[8].1, FieldKind::PushButton);
    assert_eq!(field(&doc, "size").options, ["s", "l"]);
    assert_eq!(field(&doc, "colour").options, ["r", "g"]);
    assert_eq!(field(&doc, "pin").max_len, Some(4));
}

#[test]
fn text_fields_get_values_and_appearances() {
    let mut doc = form();
    doc.set_field("name", FieldValue::Text("Ada (L)".into()))
        .unwrap();
    doc.set_field(
        "notes",
        FieldValue::Text("one two three four five six seven eight nine ten eleven".into()),
    )
    .unwrap();
    doc.set_field("pin", FieldValue::Text("123456".into()))
        .unwrap();
    doc.set_field("pw", FieldValue::Text("secret".into()))
        .unwrap();
    let back = reopen(&doc);
    assert_eq!(field(&back, "name").value, ["Ada (L)"]);
    assert_eq!(field(&back, "pin").value, ["1234"], "truncated to MaxLen");
    let name = appearance(&back, &widget(&back, 0));
    assert!(name.contains("(Ada \\(L\\)) Tj"), "{name}");
    assert!(
        name.contains("1 1 0.8 rg") && name.contains("0 0 1 RG"),
        "background and border: {name}"
    );
    let notes = appearance(&back, &widget(&back, 1));
    assert!(notes.matches(" Tj").count() >= 2, "wrapped: {notes}");
    assert!(notes.contains("/Helv 10 Tf 0 0 1 rg"));
    assert_eq!(
        appearance(&back, &widget(&back, 2))
            .matches(" Tm (")
            .count(),
        4,
        "one cell per digit"
    );
    assert!(appearance(&back, &widget(&back, 3)).contains("(******)"));
    assert!(!need_appearances(&back));
}

#[test]
fn unicode_falls_back_to_need_appearances() {
    let mut doc = form();
    doc.set_field("name", FieldValue::Text("Zoë 日本".into()))
        .unwrap();
    let back = reopen(&doc);
    assert_eq!(field(&back, "name").value, ["Zoë 日本"]);
    assert!(need_appearances(&back));
}

#[test]
fn buttons_switch_states() {
    let mut doc = form();
    doc.set_field("agree", FieldValue::Checked(true)).unwrap();
    doc.set_field("size", FieldValue::Text("l".into())).unwrap();
    let back = reopen(&doc);
    assert_eq!(field(&back, "agree").value, ["Yes"]);
    assert_eq!(
        widget(&back, 4).get(b"AS").and_then(Object::as_name),
        Some(&b"Yes"[..])
    );
    assert_eq!(field(&back, "size").value, ["l"]);
    assert_eq!(
        widget(&back, 5).get(b"AS").and_then(Object::as_name),
        Some(&b"Off"[..])
    );
    assert_eq!(
        widget(&back, 6).get(b"AS").and_then(Object::as_name),
        Some(&b"l"[..])
    );
    let mut doc = back;
    doc.set_field("agree", FieldValue::Checked(false)).unwrap();
    assert!(field(&doc, "agree").value.is_empty());
    let e = doc
        .set_field("size", FieldValue::Checked(false))
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::InvalidArgument, "NoToggleToOff");
    let e = doc
        .set_field("size", FieldValue::Text("xl".into()))
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::InvalidArgument);
}

#[test]
fn choices() {
    let mut doc = form();
    doc.set_field("colour", FieldValue::Text("Green".into()))
        .unwrap();
    doc.set_field("tags", FieldValue::Choice(vec!["c".into(), "a".into()]))
        .unwrap();
    let back = reopen(&doc);
    assert_eq!(
        field(&back, "colour").value,
        ["g"],
        "display text maps to export value"
    );
    assert!(appearance(&back, &widget(&back, 7)).contains("(Green) Tj"));
    assert_eq!(field(&back, "tags").value, ["c", "a"]);
    let tags = widget(&back, 8);
    let t = appearance(&back, &tags);
    // 30 pt tall: only row "a" is visible, and it is highlighted.
    assert_eq!(t.matches(" re f Q").count(), 1, "{t}");
    assert!(t.contains("(a) Tj") && !t.contains("(c) Tj"));
    let mut doc = back;
    let e = doc
        .set_field("colour", FieldValue::Text("Blue".into()))
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::InvalidArgument);
}

#[test]
fn errors() {
    let mut doc = form();
    assert_eq!(
        doc.set_field("nope", FieldValue::Text(String::new()))
            .unwrap_err()
            .kind,
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        doc.set_field("go", FieldValue::Checked(true))
            .unwrap_err()
            .kind,
        ErrorKind::Unsupported
    );
    assert_eq!(
        doc.set_field("name", FieldValue::Checked(true))
            .unwrap_err()
            .kind,
        ErrorKind::InvalidArgument
    );
    let plain = Document::open(
        build(&[
            "<</Type /Catalog /Pages 2 0 R>>",
            "<</Type /Pages /Kids [] /Count 0>>",
        ]),
        OpenOptions::default(),
    )
    .unwrap();
    assert!(plain.fields().unwrap().is_empty());
}

fn content(doc: &Document) -> String {
    let p = &doc.pages().unwrap()[0];
    let mut out = String::new();
    let c = doc.get_key(&p.dict, b"Contents").unwrap();
    let items = match c {
        Object::Array(a) => a.clone(),
        other => vec![other.clone()],
    };
    for i in items {
        if let Object::Stream(s) = doc.resolve(&i).unwrap() {
            out.push_str(&String::from_utf8_lossy(&doc.decoded(s).unwrap()));
        }
    }
    out
}

#[test]
fn flatten_all() {
    let mut doc = form();
    doc.set_field("name", FieldValue::Text("Ada".into()))
        .unwrap();
    doc.set_field("agree", FieldValue::Checked(true)).unwrap();
    let r = doc.flatten(None).unwrap();
    // name gets an appearance, agree/size widgets have state appearances
    // (Off included); the rest have none.
    assert_eq!(r.drawn, 2);
    assert_eq!(r.removed, 8);
    let doc = reopen(&doc);
    assert!(doc.fields().unwrap().is_empty());
    assert!(doc.catalog().unwrap().get(b"AcroForm").is_none());
    let p = &doc.pages().unwrap()[0];
    assert!(p.dict.get(b"Annots").is_none());
    let c = content(&doc);
    assert!(c.starts_with("q\n"), "{c}");
    assert_eq!(c.matches(" Do Q").count(), 2, "{c}");
    assert!(c.contains("q 20 0 0 3 10 10 cm /QFlat2 Do Q"), "{c}");
    // Rect [10 10 210 40] over the generated 200x30 BBox: identity scale.
    assert!(c.contains("q 1 0 0 1 10 10 cm /QFlat1 Do Q"), "{c}");
}

#[test]
fn flatten_some() {
    let mut doc = form();
    doc.set_field("size", FieldValue::Text("l".into())).unwrap();
    let r = doc
        .flatten(Some(&["size".to_owned(), "go".to_owned()]))
        .unwrap();
    assert_eq!((r.drawn, r.removed), (2, 1));
    let doc = reopen(&doc);
    let names: Vec<String> = doc.fields().unwrap().into_iter().map(|f| f.name).collect();
    assert_eq!(
        names,
        ["name", "notes", "pin", "pw", "agree", "colour", "tags"]
    );
    let p = &doc.pages().unwrap()[0];
    let Object::Array(a) = doc.get_key(&p.dict, b"Annots").unwrap() else {
        panic!()
    };
    assert_eq!(a.len(), 7);
    let mut doc = doc;
    let e = doc.flatten(Some(&["nope".to_owned()])).unwrap_err();
    assert_eq!(e.kind, ErrorKind::InvalidArgument);
}

#[test]
fn flatten_keeps_markup_skips_hidden_and_maps_bbox() {
    let bodies = [
        "<</Type /Catalog /Pages 2 0 R /AcroForm <</Fields [4 0 R 5 0 R]>>>>",
        "<</Type /Pages /Kids [3 0 R] /Count 1>>",
        "<</Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 7 0 R /Resources <</XObject <</QFlat1 8 0 R>>>> /Annots [4 0 R 5 0 R 6 0 R]>>",
        "<</Type /Annot /Subtype /Widget /FT /Tx /T (a) /Rect [100 100 120 140] /AP <</N 8 0 R>>>>",
        "<</Type /Annot /Subtype /Widget /FT /Tx /T (b) /F 2 /Rect [0 0 10 10] /AP <</N 8 0 R>>>>",
        "<</Type /Annot /Subtype /Text /Rect [0 0 20 20]>>",
        "<</Length 2>>\nstream\nq\n\nendstream",
        "<</Type /XObject /Subtype /Form /BBox [0 0 40 20] /Matrix [0 1 -1 0 0 0] /Length 0>>\nstream\n\nendstream",
    ];
    let mut doc = Document::open(build(&bodies), OpenOptions::default()).unwrap();
    let r = doc.flatten(None).unwrap();
    assert_eq!((r.drawn, r.removed), (1, 1));
    let doc = reopen(&doc);
    let p = &doc.pages().unwrap()[0];
    let Object::Array(a) = doc.get_key(&p.dict, b"Annots").unwrap() else {
        panic!()
    };
    assert_eq!(a.len(), 1);
    let c = content(&doc);
    // Unbalanced original `q` is closed, then the wrapper's, before the
    // appearances (D124).
    let before = &c[..c.find("/QFlat2").unwrap()];
    let level = |s: &str| {
        s.split_whitespace().filter(|&w| w == "q").count() as i64
            - s.split_whitespace().filter(|&w| w == "Q").count() as i64
    };
    assert!(c.starts_with("q\nq\nQ\n"), "{c:?}");
    assert_eq!(level(before), 1, "{c:?}"); // the draw's own `q`
    // BBox rotated by the Matrix spans x∈[-20,0], y∈[0,40]; Rect is 20x40.
    assert!(c.contains("q 1 0 0 1 120 100 cm /QFlat2 Do Q"), "{c}");
}
