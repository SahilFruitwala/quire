//! Squiggly underlines and dashed annotation borders (D301).
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::arithmetic_side_effects
)]

use quire_pdf::{
    AnnotKind, Annotation, Document, ErrorKind, LineEnd, ObjId, Object, OpenOptions, Point,
    RenderOptions, SaveOptions,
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

/// A 400 × 400 page with `annots` as objects 4 onwards.
fn doc_with(annots: &[&str]) -> Document {
    let refs: Vec<String> = (0..annots.len())
        .map(|i| format!("{} 0 R", i + 4))
        .collect();
    let page = format!(
        "<</Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Annots [{}]>>",
        refs.join(" ")
    );
    let mut bodies = vec![
        "<</Type /Catalog /Pages 2 0 R>>",
        "<</Type /Pages /Kids [3 0 R] /Count 1>>",
        &page,
    ];
    bodies.extend_from_slice(annots);
    Document::open(build(&bodies), OpenOptions::default()).unwrap()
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

fn dict(doc: &Document, id: ObjId) -> quire_pdf::Dict {
    doc.get(id).unwrap().as_dict().unwrap().clone()
}

fn appearance(doc: &Document, d: &quire_pdf::Dict) -> String {
    let ap = doc.get_key(d, b"AP").unwrap().as_dict().unwrap();
    let Object::Stream(s) = doc.get_key(ap, b"N").unwrap() else {
        panic!()
    };
    String::from_utf8_lossy(&doc.decoded(s).unwrap()).into_owned()
}

/// The points of the `m` and `l` lines of an appearance.
fn path_points(ap: &str) -> Vec<Point> {
    ap.lines()
        .filter_map(|l| match l.split(' ').collect::<Vec<_>>()[..] {
            [x, y, "m" | "l"] => Some((x.parse().unwrap(), y.parse().unwrap())),
            _ => None,
        })
        .collect()
}

fn numbers(doc: &Document, o: &Object) -> Vec<f64> {
    let Object::Array(a) = doc.resolve(o).unwrap() else {
        panic!()
    };
    a.iter()
        .map(|v| match v {
            Object::Integer(i) => *i as f64,
            Object::Real(r) => *r,
            _ => panic!(),
        })
        .collect()
}

/// The first annotation's id; a full save renumbers objects.
fn first(doc: &Document) -> ObjId {
    doc.annotations(0).unwrap()[0].id
}

fn modelled(doc: &Document, id: ObjId) -> Annotation {
    let list = doc.annotations(0).unwrap();
    let a = list.into_iter().find(|a| a.id.num == id.num).unwrap();
    a.annotation.unwrap()
}

/// Non-white pixels of the page in `[x0, y0, x1, y1]`, from the top left.
fn inked(doc: &Document, r: [u32; 4]) -> usize {
    let px = doc.render_page(0, &RenderOptions::default()).unwrap();
    let mut n = 0;
    for y in r[1]..r[3] {
        for x in r[0]..r[2] {
            let at = y as usize * px.stride + x as usize * 4;
            if px.data[at..at + 3].iter().any(|v| *v < 200) {
                n += 1;
            }
        }
    }
    n
}

fn quad(x0: f64, y0: f64, x1: f64, y1: f64) -> [Point; 4] {
    [(x0, y1), (x1, y1), (x0, y0), (x1, y0)]
}

#[test]
fn squiggly() {
    let mut d = doc_with(&[]);
    // Upright, and turned a quarter: the text runs up the page.
    let turned = [
        (188.0, 100.0),
        (188.0, 200.0),
        (200.0, 100.0),
        (200.0, 200.0),
    ];
    let q = vec![quad(50.0, 50.0, 150.0, 70.0), turned];
    let mut a = Annotation::new(AnnotKind::Squiggly(q.clone()));
    a.color = [0.0, 0.0, 1.0];
    d.add_annotation(0, &a).unwrap();
    let mut d = reopen(&d);
    let id = first(&d);
    let got = dict(&d, id);
    assert_eq!(
        got.get(b"Subtype").and_then(Object::as_name),
        Some(&b"Squiggly"[..])
    );
    assert_eq!(numbers(&d, got.get(b"QuadPoints").unwrap()).len(), 16);
    assert!(got.get(b"BS").is_none());
    let rect = numbers(&d, got.get(b"Rect").unwrap());
    assert_eq!(rect, [49.0, 49.0, 201.0, 201.0]);
    let ap = appearance(&d, &got);
    assert!(ap.contains("0 0 1 RG 1 w\n"), "{ap}");
    assert_eq!(ap.matches(" m\n").count(), 2, "one path a quad");
    let p = path_points(&ap);
    // 100 along in steps of 2.4, and 100 in steps of 1.44.
    assert_eq!(p.len(), 43 + 71);
    for (i, (x, y)) in p[..43].iter().enumerate() {
        assert!((50.0..=150.0).contains(x), "{x}");
        assert_eq!(*y, if i % 2 == 0 { 50.6 } else { 53.0 });
    }
    for (i, (x, y)) in p[43..].iter().enumerate() {
        assert!((100.0..=200.0).contains(y), "{y}");
        assert_eq!(*x, if i % 2 == 0 { 199.64 } else { 198.2 });
    }
    assert!(inked(&d, [50, 346, 150, 351]) > 100);
    // Nothing in the rest of the quad.
    assert_eq!(inked(&d, [50, 330, 150, 344]), 0);

    let mut m = modelled(&d, id);
    assert_eq!(m.kind, AnnotKind::Squiggly(q));
    m.color = [1.0, 0.0, 0.0];
    d.update_annotation(0, id, &m).unwrap();
    let d = reopen(&d);
    let id = first(&d);
    assert_eq!(modelled(&d, id).color, [1.0, 0.0, 0.0]);
    assert!(appearance(&d, &dict(&d, id)).contains("1 0 0 RG"));
}

#[test]
fn squiggly_output_is_bounded() {
    let mut d = doc_with(&[]);
    for q in [
        // No height and very wide; no width; ends too far apart to subtract.
        vec![quad(0.0, 10.0, 1e6, 10.0)],
        vec![quad(10.0, 10.0, 10.0, 30.0)],
        vec![quad(-1e308, 0.0, 1e308, 10.0)],
        // Many quads share the budget.
        vec![quad(0.0, 0.0, 1e6, 1.0); 1_000],
    ] {
        let id = d
            .add_annotation(0, &Annotation::new(AnnotKind::Squiggly(q)))
            .unwrap();
        let ap = appearance(&d, &dict(&d, id));
        assert!(!ap.contains("NaN") && !ap.contains("inf"));
        assert!(path_points(&ap).len() <= 101_000);
    }
    let most = vec![quad(0.0, 0.0, 1e6, 1.0); 25_000];
    let id = d
        .add_annotation(0, &Annotation::new(AnnotKind::Squiggly(most)))
        .unwrap();
    assert_eq!(path_points(&appearance(&d, &dict(&d, id))).len(), 125_000);
}

fn dashable() -> Vec<Annotation> {
    let pts = vec![(20.0, 100.0), (80.0, 150.0), (140.0, 100.0)];
    let mut callout = Annotation::new(AnnotKind::FreeText {
        rect: [200.0, 200.0, 300.0, 240.0],
        text: "Hi".into(),
        size: 10.0,
    });
    callout.callout = vec![(150.0, 150.0), (200.0, 220.0)];
    let mut all: Vec<Annotation> = [
        AnnotKind::Square([10.0, 10.0, 60.0, 40.0]),
        AnnotKind::Circle([80.0, 10.0, 130.0, 40.0]),
        AnnotKind::Line((10.0, 60.0), (100.0, 60.0)),
        AnnotKind::Polygon(pts.clone()),
        AnnotKind::PolyLine(pts.clone()),
        AnnotKind::Ink(vec![pts]),
    ]
    .into_iter()
    .map(Annotation::new)
    .collect();
    all.push(callout);
    all
}

#[test]
fn dashed_borders() {
    for mut a in dashable() {
        a.width = 2.0;
        a.dash = vec![6.0, 2.5];
        let mut d = doc_with(&[]);
        d.add_annotation(0, &a).unwrap();
        let mut d = reopen(&d);
        let id = first(&d);
        let got = dict(&d, id);
        let bs = got.get(b"BS").and_then(Object::as_dict).unwrap();
        assert_eq!(bs.get(b"S").and_then(Object::as_name), Some(&b"D"[..]));
        assert_eq!(numbers(&d, bs.get(b"D").unwrap()), [6.0, 2.5]);
        let ap = appearance(&d, &got);
        assert!(ap.contains("2 w 0 J 1 j\n[6 2.5] 0 d\n"), "{ap}");

        // A new colour keeps the dash; an empty one makes it solid.
        let mut m = modelled(&d, id);
        assert_eq!(m.dash, [6.0, 2.5]);
        m.color = [1.0, 0.0, 0.0];
        d.update_annotation(0, id, &m).unwrap();
        assert_eq!(modelled(&d, id).dash, [6.0, 2.5]);
        m.dash.clear();
        d.update_annotation(0, id, &m).unwrap();
        let got = dict(&d, id);
        let bs = got.get(b"BS").and_then(Object::as_dict).unwrap();
        assert!(bs.get(b"S").is_none() && bs.get(b"D").is_none());
        let ap = appearance(&d, &got);
        assert!(ap.contains("2 w 1 J 1 j\n") && !ap.contains(" d\n"), "{ap}");

        // A length of zero is a dot, which needs round caps.
        m.dash = vec![0.0, 4.0];
        d.update_annotation(0, id, &m).unwrap();
        assert!(appearance(&d, &dict(&d, id)).contains("2 w 1 J 1 j\n[0 4] 0 d\n"));
    }
}

#[test]
fn a_dot_in_dashed_ink_stays_visible() {
    let mut d = doc_with(&[]);
    let mut a = Annotation::new(AnnotKind::Ink(vec![vec![(50.0, 50.0)]]));
    a.width = 8.0;
    a.color = [0.0; 3];
    a.dash = vec![3.0];
    d.add_annotation(0, &a).unwrap();
    assert!(inked(&d, [40, 340, 60, 360]) > 20);
}

#[test]
fn line_endings_stay_solid() {
    let mut d = doc_with(&[]);
    for mut a in dashable() {
        if !matches!(
            a.kind,
            AnnotKind::Line(..) | AnnotKind::PolyLine(_) | AnnotKind::FreeText { .. }
        ) {
            continue;
        }
        a.dash = vec![3.0];
        a.line_ends = [LineEnd::OpenArrow, LineEnd::None];
        let id = d.add_annotation(0, &a).unwrap();
        let ap = appearance(&d, &dict(&d, id));
        assert!(ap.contains("S\n[] 0 d\nq "), "{ap}");
    }
}

#[test]
fn solid_appearance_is_unchanged() {
    let mut d = doc_with(&[]);
    let a = Annotation::new(AnnotKind::Square([10.0, 10.0, 30.0, 30.0]));
    let id = d.add_annotation(0, &a).unwrap();
    assert_eq!(
        appearance(&d, &dict(&d, id)),
        "q\n1 0.82 0 RG 1 w 1 J 1 j\n10.5 10.5 19 19 re\nS\nQ\n"
    );
}

#[test]
fn dashed_line_renders_with_gaps() {
    let mut d = doc_with(&[]);
    let mut a = Annotation::new(AnnotKind::Line((10.0, 200.0), (390.0, 200.0)));
    a.color = [0.0, 0.0, 0.0];
    a.width = 4.0;
    a.dash = vec![20.0, 20.0];
    d.add_annotation(0, &a).unwrap();
    assert!(inked(&d, [12, 199, 28, 201]) > 0);
    assert_eq!(inked(&d, [32, 199, 48, 201]), 0);
    assert!(inked(&d, [52, 199, 68, 201]) > 0);
}

#[test]
fn dash_refusals() {
    let mut d = doc_with(&[]);
    let square = AnnotKind::Square([10.0, 10.0, 60.0, 40.0]);
    let kinds = [
        AnnotKind::Highlight(vec![quad(0.0, 0.0, 10.0, 10.0)]),
        AnnotKind::Stamp {
            rect: [0.0, 0.0, 50.0, 20.0],
            name: "Draft".into(),
        },
        AnnotKind::FreeText {
            rect: [0.0, 0.0, 50.0, 20.0],
            text: "x".into(),
            size: 10.0,
        },
    ];
    let note = d
        .add_annotation(0, &Annotation::new(AnnotKind::Note((5.0, 5.0))))
        .unwrap();
    let reply = AnnotKind::Reply {
        to: note,
        group: false,
    };
    let cases = kinds
        .into_iter()
        .chain([reply])
        .map(|k| (k, vec![3.0]))
        .chain(
            [
                vec![-1.0, 2.0],
                vec![0.0, 0.0],
                vec![0.0001],
                vec![f64::NAN],
                vec![f64::INFINITY],
                vec![1.0; 100_000],
            ]
            .map(|v| (square.clone(), v)),
        );
    for (kind, dash) in cases {
        let mut a = Annotation::new(kind);
        a.dash = dash;
        let e = d.add_annotation(0, &a).unwrap_err();
        assert_eq!(e.kind, ErrorKind::InvalidArgument, "{:?}", a.kind);
    }
    assert_eq!(d.annotations(0).unwrap().len(), 1);
}

#[test]
fn reads_dashes() {
    let square =
        |extra: &str| format!("<</Type /Annot /Subtype /Square /Rect [0 0 50 50] {extra}>>");
    let cases: [(String, &[f64]); 9] = [
        (square("/BS <</W 2 /S /D>>"), &[3.0]),
        (
            square("/BS <</S /D /D [4 2]>> /Border [0 0 1 [9]]"),
            &[4.0, 2.0],
        ),
        (square("/Border [0 0 1 [4 2]]"), &[4.0, 2.0]),
        (square("/BS <</S /S /D [4 2]>> /Border [0 0 1 [4 2]]"), &[]),
        (square("/BS <</W 1>> /Border [0 0 1 [4 2]]"), &[]),
        (square("/BS <</S /D /D [0 0]>>"), &[]),
        (square("/BS <</S /D /D [-1 2]>>"), &[]),
        (square("/BS <</S /D /D []>>"), &[]),
        (
            "<</Type /Annot /Subtype /Highlight /Rect [0 0 50 9] /Border [0 0 1 [4]]>>".into(),
            &[],
        ),
    ];
    let bodies: Vec<&str> = cases.iter().map(|c| c.0.as_str()).collect();
    let d = doc_with(&bodies);
    let list = d.annotations(0).unwrap();
    assert_eq!(list.len(), cases.len());
    for (a, (body, dash)) in list.iter().zip(&cases) {
        assert_eq!(a.annotation.as_ref().unwrap().dash, *dash, "{body}");
    }
    // The dash of an old-style border survives an edit.
    let mut d = d;
    let mut m = modelled(
        &d,
        ObjId {
            num: 6,
            generation: 0,
        },
    );
    m.color = [0.0, 1.0, 0.0];
    d.update_annotation(
        0,
        ObjId {
            num: 6,
            generation: 0,
        },
        &m,
    )
    .unwrap();
    assert_eq!(
        modelled(
            &d,
            ObjId {
                num: 6,
                generation: 0
            }
        )
        .dash,
        [4.0, 2.0]
    );
}
