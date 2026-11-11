//! Adding annotations (D32).
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::arithmetic_side_effects
)]

use quire_pdf::{AnnotKind, Annotation, Document, ErrorKind, Object, OpenOptions, SaveOptions};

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

fn doc(annots: &str) -> Document {
    let page = format!("<</Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] {annots}>>");
    Document::open(
        build(&[
            "<</Type /Catalog /Pages 2 0 R>>",
            "<</Type /Pages /Kids [3 0 R] /Count 1>>",
            &page,
            "[]",
        ]),
        OpenOptions::default(),
    )
    .unwrap()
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

fn annots(doc: &Document) -> Vec<quire_pdf::Dict> {
    let p = &doc.pages().unwrap()[0];
    let Object::Array(a) = doc.get_key(&p.dict, b"Annots").unwrap() else {
        panic!()
    };
    a.iter()
        .map(|x| doc.resolve(x).unwrap().as_dict().unwrap().clone())
        .collect()
}

fn subtype(d: &quire_pdf::Dict) -> String {
    String::from_utf8_lossy(d.get(b"Subtype").unwrap().as_name().unwrap()).into_owned()
}

fn appearance(doc: &Document, d: &quire_pdf::Dict) -> String {
    let ap = doc.get_key(d, b"AP").unwrap().as_dict().unwrap();
    let Object::Stream(s) = doc.get_key(ap, b"N").unwrap() else {
        panic!()
    };
    String::from_utf8_lossy(&doc.decoded(s).unwrap()).into_owned()
}

fn quad(x0: f64, y0: f64, x1: f64, y1: f64) -> [(f64, f64); 4] {
    [(x0, y1), (x1, y1), (x0, y0), (x1, y0)]
}

#[test]
fn every_kind() {
    let mut d = doc("");
    let kinds = vec![
        AnnotKind::Note((10.0, 10.0)),
        AnnotKind::Highlight(vec![quad(50.0, 50.0, 150.0, 62.0)]),
        AnnotKind::Underline(vec![quad(50.0, 70.0, 150.0, 82.0)]),
        AnnotKind::StrikeOut(vec![quad(50.0, 90.0, 150.0, 102.0)]),
        AnnotKind::Ink(vec![
            vec![(10.0, 200.0), (40.0, 230.0), (70.0, 200.0)],
            vec![(5.0, 5.0)],
        ]),
        AnnotKind::Square([200.0, 200.0, 260.0, 240.0]),
        AnnotKind::Circle([300.0, 240.0, 270.0, 200.0]),
        AnnotKind::Line((10.0, 300.0), (100.0, 350.0)),
        AnnotKind::Polygon(vec![(200.0, 300.0), (250.0, 350.0), (300.0, 300.0)]),
        AnnotKind::PolyLine(vec![(200.0, 100.0), (250.0, 150.0), (300.0, 100.0)]),
        AnnotKind::FreeText {
            rect: [100.0, 150.0, 190.0, 190.0],
            text: "Hello from Quire, wrapped over lines — ok".into(),
            size: 10.0,
        },
    ];
    for k in kinds {
        let mut a = Annotation::new(k);
        a.author = Some("Ada".into());
        a.modified = Some("D:20261111120000Z".into());
        d.add_annotation(0, &a).unwrap();
    }
    let mut a = Annotation::new(AnnotKind::Square([0.0, 0.0, 10.0, 10.0]));
    a.fill = Some([0.0, 0.0, 1.0]);
    a.opacity = 0.5;
    a.contents = Some("note".into());
    d.add_annotation(0, &a).unwrap();

    let d = reopen(&d);
    let a = annots(&d);
    let subs: Vec<String> = a.iter().map(subtype).collect();
    assert_eq!(
        subs,
        [
            "Text",
            "Highlight",
            "Underline",
            "StrikeOut",
            "Ink",
            "Square",
            "Circle",
            "Line",
            "Polygon",
            "PolyLine",
            "FreeText",
            "Square"
        ]
    );
    for x in &a {
        assert!(x.get(b"Rect").is_some());
        assert!(!appearance(&d, x).is_empty());
    }
    assert!(appearance(&d, &a[1]).contains("/M0 gs"));
    assert!(appearance(&d, &a[6]).contains(" c\n"));
    let ft = appearance(&d, &a[10]);
    assert!(ft.contains("(Hello from Quire,"), "{ft}");
    let Object::Array(r) = a[6].get(b"Rect").unwrap() else {
        panic!()
    };
    assert_eq!(r[0], Object::Integer(270));
    let last = &a[11];
    assert_eq!(last.get(b"CA"), Some(&Object::Real(0.5)));
    assert!(last.get(b"IC").is_some());
    assert!(
        appearance(&d, last).starts_with("/A0 gs\nq\n") || appearance(&d, last).contains("/A0 gs")
    );
    let Object::String(t) = a[0].get(b"T").unwrap() else {
        panic!()
    };
    assert_eq!(t.bytes, b"Ada");
}

#[test]
fn existing_and_indirect_annots() {
    let mut d = doc("/Annots 4 0 R");
    d.add_annotation(0, &Annotation::new(AnnotKind::Note((1.0, 1.0))))
        .unwrap();
    d.add_annotation(0, &Annotation::new(AnnotKind::Note((30.0, 1.0))))
        .unwrap();
    let d = reopen(&d);
    assert_eq!(annots(&d).len(), 2);
    let p = &d.pages().unwrap()[0];
    assert!(matches!(p.dict.get(b"Annots"), Some(Object::Ref(_))));
}

#[test]
fn errors() {
    let mut d = doc("");
    let e = |r: quire_pdf::Result<_>| r.unwrap_err().kind;
    assert_eq!(
        e(d.add_annotation(1, &Annotation::new(AnnotKind::Note((0.0, 0.0))))),
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        e(d.add_annotation(0, &Annotation::new(AnnotKind::Note((f64::NAN, 0.0))))),
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        e(d.add_annotation(0, &Annotation::new(AnnotKind::Highlight(vec![])))),
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        e(d.add_annotation(0, &Annotation::new(AnnotKind::Polygon(vec![(0.0, 0.0)])))),
        ErrorKind::InvalidArgument
    );
}
