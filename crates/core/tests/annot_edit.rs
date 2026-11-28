//! Existing annotations: list, update, delete (#135, D104).
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::arithmetic_side_effects,
    clippy::float_cmp
)]

use quire_pdf::{
    AnnotKind, Annotation, Document, ErrorKind, ObjId, Object, OpenOptions, SaveOptions,
};

fn build(bodies: &[&str]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::new();
    for (i, b) in bodies.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{b}\nendobj\n", i + 1).as_bytes());
    }
    let x = out.len();
    out.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", bodies.len() + 1).as_bytes(),
    );
    for o in offs {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<</Size {} /Root 1 0 R>>\nstartxref\n{x}\n%%EOF\n",
            bodies.len() + 1
        )
        .as_bytes(),
    );
    out
}

fn id(num: u32) -> ObjId {
    ObjId { num, generation: 0 }
}

/// A highlight (4) with a popup (5) and a reply (6) that has its own popup
/// (7), a stamp (8) and a widget (9).
fn sample() -> Document {
    let bytes = build(&[
        "<</Type /Catalog /Pages 2 0 R>>",
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 300]>>",
        "<</Type /Page /Parent 2 0 R /Annots [4 0 R 5 0 R 6 0 R 7 0 R 8 0 R 9 0 R]>>",
        "<</Type /Annot /Subtype /Highlight /Rect [10 10 110 30] /QuadPoints [10 30 110 30 10 10 110 10] \
         /C [1 1 0] /CA 0.5 /T (Ada) /Contents (Check) /M (D:20240101000000Z) /NM (h-1) /F 4 \
         /Popup 5 0 R /CreationDate (D:20231231120000Z)>>",
        "<</Type /Annot /Subtype /Popup /Rect [120 10 220 60] /Parent 4 0 R>>",
        "<</Type /Annot /Subtype /Text /Rect [10 40 30 60] /IRT 4 0 R /Contents (Agreed) /Popup 7 0 R /Name /Comment>>",
        "<</Type /Annot /Subtype /Popup /Rect [120 70 220 120] /Parent 6 0 R>>",
        "<</Type /Annot /Subtype /Stamp /Rect [200 200 280 240] /Name /Approved>>",
        "<</Type /Annot /Subtype /Widget /Rect [0 0 1 1] /FT /Tx /T (f)>>",
    ]);
    Document::open(bytes, OpenOptions::default()).unwrap()
}

#[test]
fn lists() {
    let doc = sample();
    let a = doc.annotations(0).unwrap();
    let subs: Vec<&str> = a.iter().map(|x| x.subtype.as_str()).collect();
    assert_eq!(
        subs,
        ["Highlight", "Popup", "Text", "Popup", "Stamp", "Widget"]
    );
    let h = &a[0];
    assert_eq!(h.rect, [10.0, 10.0, 110.0, 30.0]);
    assert_eq!(h.flags, 4);
    assert_eq!(h.author.as_deref(), Some("Ada"));
    assert_eq!(h.modified.as_deref(), Some("2024-01-01T00:00:00Z"));
    assert_eq!(h.created.as_deref(), Some("2023-12-31T12:00:00Z"));
    assert_eq!(h.popup, Some(id(5)));
    assert_eq!(a[2].reply_to, Some(id(4)));
    let m = h.annotation.as_ref().unwrap();
    assert_eq!(
        m.kind,
        AnnotKind::Highlight(vec![[
            (10.0, 30.0),
            (110.0, 30.0),
            (10.0, 10.0),
            (110.0, 10.0)
        ]])
    );
    assert_eq!(m.color, [1.0, 1.0, 0.0]);
    assert_eq!(m.opacity, 0.5);
    assert!(matches!(
        a[2].annotation.as_ref().unwrap().kind,
        AnnotKind::Note(_)
    ));
    assert!(a[4].annotation.is_none());
}

#[test]
fn updates_and_keeps_other_keys() {
    let mut doc = sample();
    let mut m = doc.annotations(0).unwrap()[0].annotation.clone().unwrap();
    m.color = [0.0, 1.0, 0.0];
    m.opacity = 1.0;
    m.contents = Some("Recolored".into());
    m.kind = AnnotKind::Highlight(vec![[
        (10.0, 60.0),
        (90.0, 60.0),
        (10.0, 40.0),
        (90.0, 40.0),
    ]]);
    doc.update_annotation(0, id(4), &m).unwrap();
    // A highlight can't become a square.
    let mut sq = m.clone();
    sq.kind = AnnotKind::Square([0.0, 0.0, 5.0, 5.0]);
    assert_eq!(
        doc.update_annotation(0, id(4), &sq).unwrap_err().kind,
        ErrorKind::InvalidArgument
    );

    let mut out = Vec::new();
    doc.save_to(&SaveOptions::default(), &mut out).unwrap();
    let doc = Document::open(out, OpenOptions::default()).unwrap();
    let a = doc.annotations(0).unwrap();
    let h = &a[0];
    let m = h.annotation.as_ref().unwrap();
    assert_eq!(m.color, [0.0, 1.0, 0.0]);
    assert_eq!(m.opacity, 1.0);
    assert_eq!(h.contents.as_deref(), Some("Recolored"));
    assert_eq!(h.rect[3], 61.0); // the quad's bounds, 1 pt of padding
    // Kept: name, popup, creation date, author.
    let d = doc.get(h.id).unwrap().as_dict().unwrap().clone();
    assert!(matches!(d.get(b"NM"), Some(Object::String(s)) if s.bytes == b"h-1"));
    assert!(d.get(b"CA").is_none());
    assert!(h.popup.is_some());
    assert_eq!(h.created.as_deref(), Some("2023-12-31T12:00:00Z"));
    assert_eq!(h.author.as_deref(), Some("Ada"));
}

#[test]
fn free_text_and_notes() {
    let mut doc = sample();
    let mut ft = Annotation::new(AnnotKind::FreeText {
        rect: [10.0, 100.0, 150.0, 140.0],
        text: "Hello".into(),
        size: 14.0,
    });
    ft.color = [0.0, 0.0, 1.0];
    let fid = doc.add_annotation(0, &ft).unwrap();
    let got = doc
        .annotations(0)
        .unwrap()
        .into_iter()
        .find(|a| a.id == fid)
        .unwrap();
    let mut m = got.annotation.unwrap();
    assert_eq!(
        m.kind,
        AnnotKind::FreeText {
            rect: [10.0, 100.0, 150.0, 140.0],
            text: "Hello".into(),
            size: 14.0
        }
    );
    m.kind = AnnotKind::FreeText {
        rect: [10.0, 100.0, 150.0, 140.0],
        text: "Changed".into(),
        size: 10.0,
    };
    m.contents = None;
    doc.update_annotation(0, fid, &m).unwrap();
    let got = doc
        .annotations(0)
        .unwrap()
        .into_iter()
        .find(|a| a.id == fid)
        .unwrap();
    assert_eq!(got.contents.as_deref(), Some("Changed"));
    // The note keeps its icon.
    let mut n = doc.annotations(0).unwrap()[2].annotation.clone().unwrap();
    n.color = [1.0, 0.0, 0.0];
    doc.update_annotation(0, id(6), &n).unwrap();
    let d = doc.get(id(6)).unwrap().as_dict().unwrap().clone();
    assert_eq!(
        d.get(b"Name").and_then(Object::as_name),
        Some(&b"Comment"[..])
    );
    assert!(d.get(b"AP").is_some());
}

#[test]
fn text_fields_on_any_type() {
    let mut doc = sample();
    doc.set_annotation_text(
        0,
        id(8),
        Some("Approved by Bob"),
        Some("Bob"),
        Some("D:20250101000000Z"),
    )
    .unwrap();
    doc.set_annotation_text(0, id(4), None, Some(""), None)
        .unwrap();
    let a = doc.annotations(0).unwrap();
    assert_eq!(a[4].contents.as_deref(), Some("Approved by Bob"));
    assert_eq!(a[4].author.as_deref(), Some("Bob"));
    assert_eq!(a[4].modified.as_deref(), Some("2025-01-01T00:00:00Z"));
    assert_eq!(a[0].author, None);
    assert_eq!(a[0].contents.as_deref(), Some("Check"));
    assert!(
        doc.set_annotation_text(0, id(99), Some("x"), None, None)
            .is_err()
    );
}

#[test]
fn deletes_with_popups_and_replies() {
    let mut doc = sample();
    assert_eq!(
        doc.delete_annotation(0, id(9)).unwrap_err().kind,
        ErrorKind::InvalidArgument
    );
    doc.delete_annotation(0, id(4)).unwrap();
    let subs: Vec<String> = doc
        .annotations(0)
        .unwrap()
        .into_iter()
        .map(|a| a.subtype)
        .collect();
    assert_eq!(subs, ["Stamp", "Widget"]);
    doc.delete_annotation(0, id(8)).unwrap();
    assert_eq!(doc.annotations(0).unwrap().len(), 1);
    assert!(doc.delete_annotation(0, id(8)).is_err());
    assert!(doc.annotations(1).is_err());
}
