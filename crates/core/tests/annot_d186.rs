//! Stamps, pop-ups, replies, file attachments, line endings, callouts,
//! carets and cloudy borders (D186).
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::arithmetic_side_effects
)]

use quire_pdf::{
    AnnotKind, Annotation, AttachmentSource, Document, ErrorKind, ImageFit, LineEnd, ObjId, Object,
    OpenOptions, RenderOptions, STAMP_NAMES, SaveOptions,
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

fn black_png(w: u32, h: u32) -> Vec<u8> {
    let mut raw = Vec::new();
    for _ in 0..h {
        raw.push(0);
        raw.extend(std::iter::repeat_n(0u8, (w * 3) as usize));
    }
    let chunk = |o: &mut Vec<u8>, k: &[u8], b: &[u8]| {
        o.extend_from_slice(&(b.len() as u32).to_be_bytes());
        o.extend_from_slice(k);
        o.extend_from_slice(b);
        o.extend_from_slice(&[0; 4]);
    };
    let mut o = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = w.to_be_bytes().to_vec();
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(&mut o, b"IHDR", &ihdr);
    chunk(&mut o, b"IDAT", &quire_pdf::flate::deflate_zlib(&raw));
    chunk(&mut o, b"IEND", &[]);
    o
}

/// Pixels that aren't white in `r` (displayed, top-left origin, 72 dpi).
fn inked(doc: &Document, r: [u32; 4]) -> usize {
    let px = doc.render_page(0, &RenderOptions::default()).unwrap();
    let mut n = 0;
    for y in r[1]..r[3] {
        for x in r[0]..r[2] {
            let at = y as usize * px.stride + x as usize * 4;
            if px.data[at] < 200 || px.data[at + 1] < 200 || px.data[at + 2] < 200 {
                n += 1;
            }
        }
    }
    n
}

fn infos(d: &Document) -> Vec<quire_pdf::AnnotInfo> {
    d.annotations(0).unwrap()
}

fn key_name(doc: &Document, d: &quire_pdf::Dict, k: &[u8]) -> String {
    String::from_utf8_lossy(doc.get_key(d, k).unwrap().as_name().unwrap()).into_owned()
}

#[test]
fn every_standard_stamp_draws_and_reads_back() {
    let mut d = doc("");
    for (i, n) in STAMP_NAMES.iter().enumerate() {
        let y = 10.0 + 26.0 * i as f64;
        let mut a = Annotation::new(AnnotKind::Stamp {
            rect: [20.0, y, 220.0, y + 24.0],
            name: (*n).into(),
        });
        a.author = Some("Ada".into());
        d.add_annotation(0, &a).unwrap();
    }
    let d = reopen(&d);
    let list = infos(&d);
    assert_eq!(list.len(), 14);
    for (a, n) in list.iter().zip(STAMP_NAMES) {
        assert_eq!(a.subtype, "Stamp");
        let m = a.annotation.as_ref().unwrap();
        let AnnotKind::Stamp { name, .. } = &m.kind else {
            panic!()
        };
        assert_eq!(name, n);
    }
    // Page is 400 high: stamp i is at displayed y 400 - (y + 24) .. 400 - y.
    for i in 0..14u32 {
        let y = 10 + 26 * i;
        assert!(
            inked(&d, [20, 400 - y - 24, 220, 400 - y]) > 100,
            "stamp {i} not drawn"
        );
    }
    let a = annots(&d);
    let ap = appearance(&d, &a[0]);
    assert!(ap.contains("(APPROVED) Tj"), "{ap}");
    assert_eq!(key_name(&d, &a[3], b"Name"), "AsIs");
    // Unknown names are refused.
    let mut d = doc("");
    let bad = Annotation::new(AnnotKind::Stamp {
        rect: [0.0, 0.0, 50.0, 20.0],
        name: "Nope".into(),
    });
    assert_eq!(
        d.add_annotation(0, &bad).unwrap_err().kind,
        ErrorKind::InvalidArgument
    );
}

#[test]
fn a_stamp_can_be_edited_and_keeps_its_words_in_step_with_its_name() {
    let mut d = doc("");
    let id = d
        .add_annotation(
            0,
            &Annotation::new(AnnotKind::Stamp {
                rect: [20.0, 20.0, 220.0, 60.0],
                name: "Draft".into(),
            }),
        )
        .unwrap();
    let mut m = infos(&d)[0].annotation.clone().unwrap();
    m.kind = AnnotKind::Stamp {
        rect: [20.0, 20.0, 220.0, 60.0],
        name: "Final".into(),
    };
    d.update_annotation(0, id, &m).unwrap();
    let d = reopen(&d);
    let a = annots(&d);
    assert_eq!(key_name(&d, &a[0], b"Name"), "Final");
    assert!(appearance(&d, &a[0]).contains("(FINAL)"));
}

#[test]
fn an_image_stamp_through_add_annotation() {
    let mut d = doc("");
    let image = black_png(20, 10);
    let a = Annotation::new(AnnotKind::ImageStamp {
        rect: [50.0, 50.0, 150.0, 150.0],
        image: image.clone(),
        fit: ImageFit::Contain,
    });
    d.add_annotation(0, &a).unwrap();
    let a2 = Annotation::new(AnnotKind::ImageStamp {
        rect: [200.0, 50.0, 300.0, 150.0],
        image,
        fit: ImageFit::Fill,
    });
    d.add_annotation(0, &a2).unwrap();
    let d = reopen(&d);
    let l = infos(&d);
    // Contain: 100 x 50 in the middle of the 100 x 100 box.
    assert_eq!(l[0].rect, [50.0, 75.0, 150.0, 125.0]);
    assert_eq!(l[1].rect, [200.0, 50.0, 300.0, 150.0]);
    assert_eq!(l[0].subtype, "Stamp");
    // Displayed y = 400 - y.
    assert!(inked(&d, [55, 400 - 120, 145, 400 - 80]) >= 90 * 40);
    assert_eq!(inked(&d, [55, 400 - 148, 145, 400 - 128]), 0);
    assert!(inked(&d, [205, 400 - 145, 295, 400 - 55]) >= 90 * 90);
    // The image isn't an editable drawn type.
    assert!(l[0].annotation.is_none());
    // Not an image.
    let mut d = doc("");
    let bad = Annotation::new(AnnotKind::ImageStamp {
        rect: [0.0, 0.0, 50.0, 20.0],
        image: b"not an image".to_vec(),
        fit: ImageFit::Fill,
    });
    assert!(d.add_annotation(0, &bad).is_err());
}

#[test]
fn a_popup_is_attached_to_its_parent() {
    let mut d = doc("");
    let mut n = Annotation::new(AnnotKind::Note((20.0, 20.0)));
    n.contents = Some("hello".into());
    let note = d.add_annotation(0, &n).unwrap();
    let pop = d
        .add_annotation(
            0,
            &Annotation::new(AnnotKind::Popup {
                parent: note,
                rect: [60.0, 20.0, 200.0, 100.0],
                open: true,
            }),
        )
        .unwrap();
    // One popup per annotation.
    let again = Annotation::new(AnnotKind::Popup {
        parent: note,
        rect: [0.0, 0.0, 10.0, 10.0],
        open: false,
    });
    assert_eq!(
        d.add_annotation(0, &again).unwrap_err().kind,
        ErrorKind::InvalidArgument
    );
    let d = reopen(&d);
    let l = infos(&d);
    assert_eq!(l[0].popup.map(|p| p.num), Some(l[1].id.num));
    let _ = pop;
    assert_eq!(l[1].subtype, "Popup");
    let a = annots(&d);
    assert!(matches!(a[1].get(b"Open"), Some(Object::Bool(true))));
    assert_eq!(a[1].get(b"Parent"), Some(&Object::Ref(l[0].id)));
    // A popup is no appearance; the page shows the icon only.
    assert!(a[1].get(b"AP").is_none());
    assert_eq!(inked(&d, [60, 300, 200, 380]), 0);
    assert!(inked(&d, [20, 360, 40, 380]) > 50);
    // Not on links, widgets or popups, nor on a missing annotation.
    let mut d2 = doc("");
    let bad = Annotation::new(AnnotKind::Popup {
        parent: ObjId {
            num: 999,
            generation: 0,
        },
        rect: [0.0, 0.0, 10.0, 10.0],
        open: false,
    });
    assert!(d2.add_annotation(0, &bad).is_err());
    // Deleting the parent takes the popup with it.
    let mut d = d;
    let first = infos(&d)[0].id;
    d.delete_annotation(0, first).unwrap();
    assert!(infos(&d).is_empty());
}

#[test]
fn replies_point_at_their_parent() {
    let mut d = doc("");
    let note = d
        .add_annotation(0, &Annotation::new(AnnotKind::Note((20.0, 20.0))))
        .unwrap();
    let mut r = Annotation::new(AnnotKind::Reply {
        to: note,
        group: false,
    });
    r.contents = Some("I agree".into());
    r.author = Some("Bob".into());
    let reply = d.add_annotation(0, &r).unwrap();
    let mut g = Annotation::new(AnnotKind::Reply {
        to: reply,
        group: true,
    });
    g.contents = Some("Same here".into());
    d.add_annotation(0, &g).unwrap();
    let d = reopen(&d);
    let l = infos(&d);
    assert_eq!(l[1].reply_to.map(|p| p.num), Some(l[0].id.num));
    assert_eq!(l[1].contents.as_deref(), Some("I agree"));
    assert_eq!(l[1].author.as_deref(), Some("Bob"));
    assert_eq!(l[2].reply_to.map(|p| p.num), Some(l[1].id.num));
    let a = annots(&d);
    assert_eq!(key_name(&d, &a[1], b"RT"), "R");
    assert_eq!(key_name(&d, &a[2], b"RT"), "Group");
    assert_eq!(subtype(&a[1]), "Text");
    // Deleting the parent deletes the thread.
    let mut d = d;
    let first = infos(&d)[0].id;
    d.delete_annotation(0, first).unwrap();
    assert!(infos(&d).is_empty());
    // No reply to a missing annotation.
    let mut d = doc("");
    let bad = Annotation::new(AnnotKind::Reply {
        to: note,
        group: false,
    });
    assert!(d.add_annotation(0, &bad).is_err());
}

#[test]
fn popups_and_replies_cannot_be_drawn_into_the_content() {
    let mut d = doc("");
    let note = d
        .add_annotation(0, &Annotation::new(AnnotKind::Note((20.0, 20.0))))
        .unwrap();
    for k in [
        AnnotKind::Popup {
            parent: note,
            rect: [0.0; 4],
            open: false,
        },
        AnnotKind::Reply {
            to: note,
            group: false,
        },
        AnnotKind::FileAttachment {
            at: (0.0, 0.0),
            file_name: "a.txt".into(),
            data: b"x".to_vec(),
            icon: "Tag".into(),
            mime: None,
        },
    ] {
        let e = d.draw_annotation(0, &Annotation::new(k)).unwrap_err();
        assert_eq!(e.kind, ErrorKind::InvalidArgument);
    }
    // But stamps can.
    d.draw_annotation(
        0,
        &Annotation::new(AnnotKind::Stamp {
            rect: [20.0, 20.0, 220.0, 60.0],
            name: "Draft".into(),
        }),
    )
    .unwrap();
    assert!(inked(&d, [20, 340, 220, 380]) > 100);
}

#[test]
fn file_attachment_annotations_embed_the_file() {
    let mut d = doc("");
    for icon in ["PushPin", "GraphPushPin", "Paperclip", "Tag"] {
        let mut a = Annotation::new(AnnotKind::FileAttachment {
            at: (20.0, 20.0),
            file_name: "notes.txt".into(),
            data: b"hello attachment".to_vec(),
            icon: icon.into(),
            mime: Some("text/plain".into()),
        });
        a.contents = Some("see file".into());
        d.add_annotation(0, &a).unwrap();
    }
    let d = reopen(&d);
    let atts = d.attachments().unwrap();
    assert_eq!(atts.len(), 4);
    let at = &atts[2];
    assert!(matches!(
        at.source,
        AttachmentSource::Annotation { page: 0, .. }
    ));
    assert_eq!(at.file_name, "notes.txt");
    assert_eq!(at.mime.as_deref(), Some("text/plain"));
    assert_eq!(at.size, Some(16));
    assert!(at.embedded);
    assert_eq!(d.attachment_data(&at.source).unwrap(), b"hello attachment");
    let a = annots(&d);
    assert_eq!(key_name(&d, &a[2], b"Name"), "Paperclip");
    assert!(inked(&d, [20, 360, 40, 380]) > 20);
    // Icons.
    let mut d = doc("");
    let bad = Annotation::new(AnnotKind::FileAttachment {
        at: (0.0, 0.0),
        file_name: "a".into(),
        data: vec![],
        icon: "Star".into(),
        mime: None,
    });
    assert!(d.add_annotation(0, &bad).is_err());
    let bad = Annotation::new(AnnotKind::FileAttachment {
        at: (0.0, 0.0),
        file_name: String::new(),
        data: vec![],
        icon: "Tag".into(),
        mime: None,
    });
    assert!(d.add_annotation(0, &bad).is_err());
}

#[test]
fn line_endings_are_drawn_for_every_style() {
    const STYLES: [LineEnd; 10] = [
        LineEnd::None,
        LineEnd::Square,
        LineEnd::Circle,
        LineEnd::Diamond,
        LineEnd::OpenArrow,
        LineEnd::ClosedArrow,
        LineEnd::Butt,
        LineEnd::ROpenArrow,
        LineEnd::RClosedArrow,
        LineEnd::Slash,
    ];
    for (i, style) in STYLES.into_iter().enumerate() {
        let mut d = doc("");
        let mut a = Annotation::new(AnnotKind::Line((100.0, 200.0), (300.0, 200.0)));
        a.color = [0.0; 3];
        a.width = 2.0;
        a.line_ends = [style, style];
        if i == 5 || i == 2 {
            a.fill = Some([1.0, 0.0, 0.0]);
        }
        let id = d.add_annotation(0, &a).unwrap();
        let d = reopen(&d);
        let l = infos(&d);
        let m = l[0].annotation.as_ref().unwrap();
        assert_eq!(m.line_ends, [style, style], "{style:?}");
        assert_eq!(m.fill, a.fill);
        let _ = id;
        let ap = appearance(&d, &annots(&d)[0]);
        let has_le = annots(&d)[0].get(b"LE").is_some();
        assert_eq!(has_le, style != LineEnd::None, "{style:?}");
        // The line itself is 200 long; with an ending, ink shows beyond the
        // tips' lines (a 40 pt-high window around the left end).
        let around = inked(&d, [90, 190, 110, 210]);
        if style == LineEnd::None {
            assert!(ap.lines().count() < 8);
            assert!(around < 60, "{around}");
        } else {
            assert!(around >= 37, "{style:?} {around}");
        }
    }
    // Different ends at each end, on a polyline.
    let mut d = doc("");
    let mut a = Annotation::new(AnnotKind::PolyLine(vec![
        (50.0, 50.0),
        (150.0, 80.0),
        (250.0, 50.0),
    ]));
    a.line_ends = [LineEnd::OpenArrow, LineEnd::Diamond];
    d.add_annotation(0, &a).unwrap();
    let d = reopen(&d);
    let m = infos(&d)[0].annotation.clone().unwrap();
    assert_eq!(m.line_ends, [LineEnd::OpenArrow, LineEnd::Diamond]);
    let le = annots(&d)[0].get(b"LE").unwrap().clone();
    let Object::Array(le) = le else { panic!() };
    assert_eq!(le.len(), 2);
}

#[test]
fn updating_a_line_keeps_and_changes_its_ends() {
    let mut d = doc("");
    let mut a = Annotation::new(AnnotKind::Line((100.0, 200.0), (300.0, 200.0)));
    a.line_ends = [LineEnd::None, LineEnd::ClosedArrow];
    let id = d.add_annotation(0, &a).unwrap();
    let mut m = infos(&d)[0].annotation.clone().unwrap();
    m.line_ends = [LineEnd::Circle, LineEnd::None];
    d.update_annotation(0, id, &m).unwrap();
    let m = infos(&d)[0].annotation.clone().unwrap();
    assert_eq!(m.line_ends, [LineEnd::Circle, LineEnd::None]);
    m.line_ends.iter().for_each(|_| ());
    // Clearing both removes /LE.
    let mut m2 = m.clone();
    m2.line_ends = [LineEnd::None; 2];
    d.update_annotation(0, id, &m2).unwrap();
    assert!(annots(&d)[0].get(b"LE").is_none());
}

#[test]
fn a_free_text_callout_has_a_line_a_box_and_rd() {
    let mut d = doc("");
    let mut a = Annotation::new(AnnotKind::FreeText {
        rect: [200.0, 250.0, 300.0, 290.0],
        text: "Look here".into(),
        size: 12.0,
    });
    a.color = [0.0; 3];
    a.callout = vec![(50.0, 100.0), (120.0, 270.0), (200.0, 270.0)];
    a.line_ends = [LineEnd::OpenArrow, LineEnd::None];
    d.add_annotation(0, &a).unwrap();
    let d = reopen(&d);
    let ann = &annots(&d)[0];
    assert_eq!(key_name(&d, ann, b"IT"), "FreeTextCallout");
    assert_eq!(key_name(&d, ann, b"LE"), "OpenArrow");
    let Object::Array(cl) = d.get_key(ann, b"CL").unwrap() else {
        panic!()
    };
    assert_eq!(cl.len(), 6);
    let l = infos(&d);
    // The rectangle holds the line and the box; the model has the box.
    assert!(l[0].rect[0] < 50.0 && l[0].rect[3] > 290.0);
    let m = l[0].annotation.as_ref().unwrap();
    let AnnotKind::FreeText { rect, text, .. } = &m.kind else {
        panic!()
    };
    for (x, y) in rect.iter().zip([200.0, 250.0, 300.0, 290.0]) {
        assert!((x - y).abs() < 1e-6, "{rect:?}");
    }
    assert_eq!(text, "Look here");
    assert_eq!(m.callout, a.callout);
    assert_eq!(m.line_ends[0], LineEnd::OpenArrow);
    // Drawn: the line near its start (displayed y = 400 - 100), the box.
    assert!(inked(&d, [45, 290, 80, 310]) > 20);
    assert!(inked(&d, [200, 110, 300, 150]) > 100);
    // Editing keeps the geometry stable.
    let mut d = d;
    let id = infos(&d)[0].id;
    let mut m2 = m.clone();
    m2.callout = vec![(60.0, 100.0), (200.0, 270.0)];
    d.update_annotation(0, id, &m2).unwrap();
    let m3 = infos(&d)[0].annotation.clone().unwrap();
    let AnnotKind::FreeText { rect, .. } = &m3.kind else {
        panic!()
    };
    assert!((rect[0] - 200.0).abs() < 1e-6 && (rect[3] - 290.0).abs() < 1e-6);
    assert_eq!(m3.callout.len(), 2);
    // One point isn't a line.
    let mut bad = a.clone();
    bad.callout = vec![(1.0, 1.0)];
    assert!(d.add_annotation(0, &bad).is_err());
}

#[test]
fn carets_are_drawn() {
    let mut d = doc("");
    for (i, paragraph) in [false, true].into_iter().enumerate() {
        let mut a = Annotation::new(AnnotKind::Caret {
            rect: [
                100.0 + 60.0 * i as f64,
                100.0,
                120.0 + 60.0 * i as f64,
                120.0,
            ],
            paragraph,
        });
        a.color = [0.0, 0.0, 1.0];
        a.contents = Some("insert here".into());
        d.add_annotation(0, &a).unwrap();
    }
    let d = reopen(&d);
    let a = annots(&d);
    assert_eq!(subtype(&a[0]), "Caret");
    assert_eq!(key_name(&d, &a[0], b"Sy"), "None");
    assert_eq!(key_name(&d, &a[1], b"Sy"), "P");
    let l = infos(&d);
    let AnnotKind::Caret { paragraph, rect } = &l[1].annotation.as_ref().unwrap().kind else {
        panic!()
    };
    assert!(*paragraph);
    assert_eq!(rect[0], 160.0);
    assert!(inked(&d, [100, 280, 120, 300]) > 40);
}

#[test]
fn cloudy_borders_stay_inside_the_rectangle() {
    for (i, kind) in [
        AnnotKind::Square([100.0, 100.0, 250.0, 200.0]),
        AnnotKind::Circle([100.0, 100.0, 250.0, 200.0]),
        AnnotKind::Polygon(vec![(100.0, 100.0), (250.0, 100.0), (175.0, 220.0)]),
    ]
    .into_iter()
    .enumerate()
    {
        let mut plain = Annotation::new(kind.clone());
        plain.color = [0.0; 3];
        let mut cloudy = plain.clone();
        cloudy.cloud = 2;
        let mut d = doc("");
        d.add_annotation(0, &plain).unwrap();
        let mut c = doc("");
        c.add_annotation(0, &cloudy).unwrap();
        let (d, c) = (reopen(&d), reopen(&c));
        let (p, q) = (infos(&d)[0].rect, infos(&c)[0].rect);
        if i < 2 {
            assert_eq!(p, q, "shapes keep their rectangle");
        } else {
            assert!(q[0] < p[0]);
        }
        let ap = appearance(&c, &annots(&c)[0]);
        assert!(ap.matches(" c\n").count() >= 12, "{ap}");
        let be = annots(&c)[0].get(b"BE").cloned().unwrap();
        let Object::Dict(be) = be else { panic!() };
        assert_eq!(be.get(b"S").unwrap().as_name(), Some(&b"C"[..]));
        assert_eq!(be.get(b"I").unwrap().as_integer(), Some(2));
        assert_eq!(infos(&c)[0].annotation.as_ref().unwrap().cloud, 2);
        assert_eq!(infos(&d)[0].annotation.as_ref().unwrap().cloud, 0);
        // Nothing drawn outside the rectangle (plus a pixel).
        let r = q;
        let inside = inked(
            &c,
            [
                r[0] as u32,
                400 - r[3] as u32,
                r[2].ceil() as u32,
                400 - r[1] as u32,
            ],
        );
        let all = inked(&c, [0, 0, 400, 400]);
        assert!(inside > 100 && all - inside <= 4 * 4, "{all} {inside}");
    }
}

#[test]
fn stamp_words_are_centred_in_the_box() {
    let mut d = doc("");
    for (i, name) in ["Draft", "NotForPublicRelease"].into_iter().enumerate() {
        let y = 100.0 + 60.0 * i as f64;
        d.add_annotation(
            0,
            &Annotation::new(AnnotKind::Stamp {
                rect: [20.0, y, 320.0, y + 40.0],
                name: name.into(),
            }),
        )
        .unwrap();
    }
    let mut o = RenderOptions::default();
    o.fonts
        .add(
            quire_pdf::FontSlot::Sans,
            include_bytes!("data/text-latin.ttf"),
        )
        .unwrap();
    let px = d.render_page(0, &o).unwrap();
    for i in 0..2u32 {
        // Inside the border: displayed y 400 - (y + 40) .. 400 - y.
        let (y0, y1) = (400 - (100 + 60 * i + 40) + 4, 400 - (100 + 60 * i) - 4);
        let mut cols = Vec::new();
        for x in 26..314u32 {
            if (y0..y1).any(|y| px.data[y as usize * px.stride + x as usize * 4 + 1] < 160) {
                cols.push(x);
            }
        }
        let (a, b) = (cols[0], cols[cols.len() - 1]);
        assert!(b - a > 40, "stamp {i}: {a}..{b}");
        assert!((a + b).abs_diff(340) <= 8, "stamp {i} off centre: {a}..{b}");
        // Never outside the box.
        assert!(a >= 26 && b <= 314);
    }
}
