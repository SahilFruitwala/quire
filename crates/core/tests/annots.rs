//! Adding annotations (D32).
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::arithmetic_side_effects
)]

use quire_pdf::{
    AnnotFlatten, AnnotKind, Annotation, Document, ErrorKind, FlattenOptions, FlattenReport,
    FlattenSummary, Object, OpenOptions, SaveOptions,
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

/// The page's content, every stream joined.
fn content(doc: &Document) -> String {
    let p = &doc.pages().unwrap()[0];
    String::from_utf8_lossy(&quire_pdf::content::write(&doc.page_ops(p).unwrap())).into_owned()
}

fn has_annots(doc: &Document) -> bool {
    let p = &doc.pages().unwrap()[0];
    matches!(doc.get_key(&p.dict, b"Annots"), Ok(Object::Array(_)))
}

#[test]
fn draw_annotation_into_content() {
    let mut d = doc("");
    let mut a = Annotation::new(AnnotKind::Square([10.0, 10.0, 60.0, 40.0]));
    a.opacity = 0.5;
    d.draw_annotation(0, &a).unwrap();
    assert!(!has_annots(&d));
    let c = content(&d);
    assert!(c.contains("/QFlat1 Do"), "{c}");
    // The appearance is the one add_annotation writes, opacity included.
    let p = &d.pages().unwrap()[0];
    let res = d.get_key(&p.dict, b"Resources").unwrap().as_dict().unwrap();
    let xo = d.get_key(res, b"XObject").unwrap().as_dict().unwrap();
    let Object::Stream(s) = d.get_key(xo, b"QFlat1").unwrap() else {
        panic!()
    };
    let ap = String::from_utf8_lossy(&d.decoded(s).unwrap()).into_owned();
    assert!(ap.contains("/A0 gs") && ap.contains(" re\n"), "{ap}");

    // Many overlays reuse one wrap instead of nesting `q` per draw.
    for i in 0..40 {
        let f = f64::from(i);
        d.draw_annotation(0, &Annotation::new(AnnotKind::Line((f, 0.0), (f, 100.0))))
            .unwrap();
    }
    let back = reopen(&d);
    assert!(!has_annots(&back));
    let c = content(&back);
    assert_eq!(c.matches("/QFlat").count(), 41);
    let ops = back.page_ops(&back.pages().unwrap()[0]).unwrap();
    let (mut depth, mut max) = (0i32, 0i32);
    for o in &ops {
        match o.operator() {
            b"q" => depth += 1,
            b"Q" => depth -= 1,
            _ => {}
        }
        max = max.max(depth);
    }
    assert_eq!(depth, 0);
    assert!(max <= 2, "q nesting {max}");
    // A plain annotation added afterwards still works.
    let mut back = back;
    back.add_annotation(0, &Annotation::new(AnnotKind::Note((5.0, 5.0))))
        .unwrap();
    assert_eq!(annots(&back).len(), 1);
}

#[test]
fn draw_annotation_errors() {
    let mut d = doc("");
    let a = Annotation::new(AnnotKind::Note((0.0, 0.0)));
    let e = d.draw_annotation(3, &a).unwrap_err();
    assert_eq!(e.kind, ErrorKind::InvalidArgument);
    let e = d
        .draw_annotation(0, &Annotation::new(AnnotKind::Polygon(vec![(0.0, 0.0)])))
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::InvalidArgument);
}

#[test]
fn draw_annotation_refuses_unknown_filter() {
    let mut d = Document::open(
        build(&[
            "<</Type /Catalog /Pages 2 0 R>>",
            "<</Type /Pages /Kids [3 0 R] /Count 1>>",
            "<</Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Contents [4 0 R]>>",
            "<</Length 3 /Filter /Bogus>>\nstream\nabc\nendstream",
        ]),
        OpenOptions::default(),
    )
    .unwrap();
    let a = Annotation::new(AnnotKind::Square([0.0, 0.0, 10.0, 10.0]));
    let e = d.draw_annotation(0, &a).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Unsupported);
    assert!(!has_annots(&d));
    // Annotation mode still works.
    d.add_annotation(0, &a).unwrap();
    assert_eq!(annots(&d).len(), 1);
}

fn mixed() -> Document {
    let ap = "0 0 1 rg 0 0 10 10 re f";
    Document::open(
        build(&[
            "<</Type /Catalog /Pages 2 0 R>>",
            "<</Type /Pages /Kids [3 0 R] /Count 1>>",
            "<</Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Contents 4 0 R \
             /Annots [5 0 R 6 0 R 7 0 R 8 0 R 11 0 R]>>",
            "<</Length 9>>\nstream\n1 0 0 1 0\nendstream",
            "<</Type /Annot /Subtype /Square /Rect [10 10 30 30] /AP <</N 9 0 R>> \
             /Popup 6 0 R /OC 10 0 R>>",
            "<</Type /Annot /Subtype /Popup /Rect [50 50 90 90] /Parent 5 0 R>>",
            "<</Type /Annot /Subtype /Link /Rect [0 0 5 5] /A <</S /URI /URI (https://example.com)>>>>",
            "<</Type /Annot /Subtype /Ink /F 2 /Rect [0 0 10 10] /AP <</N 9 0 R>>>>",
            &format!(
                "<</Type /XObject /Subtype /Form /BBox [0 0 10 10] /Length {}>>\nstream\n{ap}\nendstream",
                ap.len()
            ),
            "<</Type /OCG /Name (Layer)>>",
            "<</Type /Annot /Subtype /Circle /Rect [100 100 120 120]>>",
        ]),
        OpenOptions::default(),
    )
    .unwrap()
}

#[test]
fn flatten_all_annotations() {
    let mut d = mixed();
    let mut o = FlattenOptions::default();
    o.annotations = AnnotFlatten::All;
    let r = d.flatten_with(&o).unwrap();
    assert_eq!(r.fields, FlattenReport::default());
    // Square drawn; Ink (hidden) and Circle (no appearance) removed.
    assert_eq!(
        r.annotations,
        FlattenReport {
            drawn: 1,
            removed: 2
        }
    );
    let left: Vec<String> = annots(&d).iter().map(subtype).collect();
    assert_eq!(left, ["Link"]);
    let c = content(&d);
    assert!(c.contains("/OC /QOC1 BDC"), "{c}");
    assert!(c.contains("EMC"), "{c}");
    let back = reopen(&d);
    let p = &back.pages().unwrap()[0];
    let res = back
        .get_key(&p.dict, b"Resources")
        .unwrap()
        .as_dict()
        .unwrap();
    let props = back.get_key(res, b"Properties").unwrap().as_dict().unwrap();
    assert!(props.get(b"QOC1").is_some());
}

#[test]
fn flatten_by_subtype() {
    let mut d = mixed();
    let mut o = FlattenOptions::default();
    o.annotations = AnnotFlatten::Subtypes(vec!["Ink".into(), "Link".into(), "Widget".into()]);
    let r = d.flatten_with(&o).unwrap();
    assert_eq!(
        r.annotations,
        FlattenReport {
            drawn: 0,
            removed: 1
        }
    );
    let left: Vec<String> = annots(&d).iter().map(subtype).collect();
    assert_eq!(left, ["Square", "Popup", "Link", "Circle"]);
    // Nothing drawn: the content is untouched.
    assert_eq!(content(&d).trim(), "1 0 0 1 0");

    // The default flattens no annotations.
    let mut d = mixed();
    let r = d.flatten_with(&FlattenOptions::default()).unwrap();
    assert_eq!(r, FlattenSummary::default());
    assert_eq!(annots(&d).len(), 5);
}

/// Dark pixels in `r` (displayed, top-left origin) at 72 dpi.
fn dark(doc: &Document, r: [u32; 4]) -> usize {
    let px = doc
        .render_page(0, &quire_pdf::RenderOptions::default())
        .unwrap();
    let mut n = 0;
    for y in r[1]..r[3] {
        for x in r[0]..r[2] {
            if px.data[y as usize * px.stride + x as usize * 4] < 128 {
                n += 1;
            }
        }
    }
    n
}

#[test]
fn a_cm_left_open_under_an_unbalanced_q_does_not_move_drawn_annotations() {
    // A transform outside any q, then a q never closed, so a plain
    // `q … Q` wrap leaves the transform set.
    let mut d = Document::empty(OpenOptions::default());
    d.insert_blank_page(0, Some((300.0, 200.0))).unwrap();
    let page = d.page_tree().unwrap().pages[0].clone();
    let n = |v: f64| Object::Real(v);
    let ops = [
        quire_pdf::content::Op::new(
            b"cm",
            vec![n(0.5), n(0.0), n(0.0), n(0.5), n(150.0), n(0.0)],
        ),
        quire_pdf::content::Op::new(b"q", vec![]),
        quire_pdf::content::Op::new(b"BT", vec![]),
    ];
    d.set_page_ops(page.id, &ops).unwrap();
    let square = |r: [f64; 4]| {
        let mut a = Annotation::new(AnnotKind::Square(r));
        a.color = [0.0; 3];
        a.fill = Some([0.0; 3]);
        a
    };
    // User space, y up: displayed x 20..120, y 120..180.
    d.draw_annotation(0, &square([20.0, 20.0, 120.0, 80.0]))
        .unwrap();
    // A second draw joins the first's wrap, and isn't moved either.
    d.draw_annotation(0, &square([180.0, 20.0, 280.0, 80.0]))
        .unwrap();
    let d = reopen(&d);
    let p = &d.pages().unwrap()[0];
    let Ok(Object::Array(streams)) = d.get_key(&p.dict, b"Contents") else {
        panic!()
    };
    assert_eq!(streams.len(), 3);
    assert!(dark(&d, [22, 122, 118, 178]) >= 96 * 56);
    assert!(dark(&d, [182, 122, 278, 178]) >= 96 * 56);
    let all = dark(&d, [0, 0, 300, 200]);
    let inside = dark(&d, [18, 118, 122, 182]) + dark(&d, [178, 118, 282, 182]);
    assert_eq!(all, inside);
}

#[test]
fn a_hidden_layer_left_open_by_the_page_does_not_hide_drawn_annotations() {
    // Marked content for a hidden optional content group, never closed; the
    // page's fill inside it doesn't show.
    let body = "/OC /oc1 BDC 0 0 300 200 re f";
    let mut d = Document::open(
        build(&[
            "<</Type /Catalog /Pages 2 0 R /OCProperties <</OCGs [5 0 R] /D <</OFF [5 0 R]>>>>>>",
            "<</Type /Pages /Kids [3 0 R] /Count 1>>",
            "<</Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R /Resources <</Properties <</oc1 5 0 R>>>>>>",
            &format!("<</Length {}>>\nstream\n{body}\nendstream", body.len()),
            "<</Type /OCG /Name (hidden)>>",
        ]),
        OpenOptions::default(),
    )
    .unwrap();
    assert_eq!(dark(&d, [0, 0, 300, 200]), 0);
    let mut a = Annotation::new(AnnotKind::Square([20.0, 20.0, 120.0, 80.0]));
    a.color = [0.0; 3];
    a.fill = Some([0.0; 3]);
    d.draw_annotation(0, &a).unwrap();
    let d = reopen(&d);
    assert!(dark(&d, [22, 122, 118, 178]) >= 96 * 56);
    assert_eq!(dark(&d, [0, 0, 300, 200]), dark(&d, [18, 118, 122, 182]));
}
