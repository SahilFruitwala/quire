//! Links: read, add, delete; named destinations (#130, D100).
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::arithmetic_side_effects,
    clippy::float_cmp
)]

use quire_pdf::{Document, ErrorKind, ObjId, OpenOptions, OutlineTarget, SaveOptions, View};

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

/// Two pages (3, 4). Page 1 has, in order: a URI link, a link to a name in
/// the name tree, a widget (not a link), a GoTo to page 2, a remote link,
/// and a direct link dictionary. Page 2's `/Annots` is indirect (11).
fn sample() -> Document {
    let bytes = build(&[
        "<</Type /Catalog /Pages 2 0 R /Names <</Dests <</Names [(intro) [4 0 R /FitH 500]]>>>> \
         /Dests <</old [3 0 R /Fit]>>>>",
        "<</Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 612 792]>>",
        "<</Type /Page /Parent 2 0 R /Annots [5 0 R 6 0 R 7 0 R 8 0 R 9 0 R \
         <</Subtype /Link /Rect [1 2 3 4] /Dest /old>>]>>",
        "<</Type /Page /Parent 2 0 R /Annots 11 0 R>>",
        "<</Type /Annot /Subtype /Link /Rect [100 700 10 720] /A <</S /URI /URI (https://example.com/a)>>>>",
        "<</Type /Annot /Subtype /Link /Rect [0 0 50 50] /Dest (intro)>>",
        "<</Type /Annot /Subtype /Widget /Rect [0 0 1 1]>>",
        "<</Type /Annot /Subtype /Link /Rect [0 0 5 5] /A <</S /GoTo /D [4 0 R /XYZ 10 20 1.5]>>>>",
        "<</Type /Annot /Subtype /Link /Rect [0 0 5 5] /A <</S /GoToR /F (other.pdf) /D [0 /Fit]>>>>",
        "<</Type /Annot /Subtype /Link /Rect [9 9 19 19] /Dest [3 0 R /Fit]>>",
        "[10 0 R]",
    ]);
    Document::open(bytes, OpenOptions::default()).unwrap()
}

fn id(num: u32) -> ObjId {
    ObjId { num, generation: 0 }
}

#[test]
fn reads_links() {
    let doc = sample();
    let l = doc.links(0).unwrap();
    assert_eq!(l.len(), 5);
    assert_eq!(l[0].rect, [10.0, 700.0, 100.0, 720.0]);
    assert_eq!(
        l[0].target,
        OutlineTarget::Uri("https://example.com/a".into())
    );
    assert_eq!(l[0].id, Some(id(5)));
    assert_eq!(
        l[1].target,
        OutlineTarget::Page {
            page: 1,
            view: View::FitH { top: Some(500.0) }
        }
    );
    assert_eq!(
        l[2].target,
        OutlineTarget::Page {
            page: 1,
            view: View::Xyz {
                left: Some(10.0),
                top: Some(20.0),
                zoom: Some(1.5)
            }
        }
    );
    assert_eq!(l[3].target, OutlineTarget::Other);
    // Direct dictionary, named destination from the catalog /Dests.
    assert_eq!(l[4].id, None);
    assert_eq!(
        l[4].target,
        OutlineTarget::Page {
            page: 0,
            view: View::Fit
        }
    );

    let l2 = doc.links(1).unwrap();
    assert_eq!(l2.len(), 1);
    assert_eq!(l2[0].id, Some(id(10)));
    assert_eq!(doc.links(2).unwrap_err().kind, ErrorKind::InvalidArgument);
}

#[test]
fn named_destinations() {
    let doc = sample();
    assert_eq!(
        doc.named_destination(b"intro"),
        Some((1, View::FitH { top: Some(500.0) }))
    );
    assert_eq!(doc.named_destination(b"old"), Some((0, View::Fit)));
    assert_eq!(doc.named_destination(b"missing"), None);
}

#[test]
fn adds_and_deletes_links() {
    let mut doc = sample();
    let a = doc
        .add_link(
            1,
            [200.0, 100.0, 50.0, 80.0],
            &OutlineTarget::Uri("https://example.com/é".into()),
        )
        .unwrap();
    let b = doc
        .add_link(
            1,
            [0.0, 0.0, 10.0, 10.0],
            &OutlineTarget::Page {
                page: 0,
                view: View::Fit,
            },
        )
        .unwrap();
    // Page 2's indirect /Annots array is extended in place.
    assert!(matches!(doc.get(id(11)).unwrap(), quire_pdf::Object::Array(v) if v.len() == 3));

    let mut out = Vec::new();
    doc.save_to(&SaveOptions::default(), &mut out).unwrap();
    let mut doc = Document::open(out, OpenOptions::default()).unwrap();
    let l = doc.links(1).unwrap();
    assert_eq!(l.len(), 3);
    assert_eq!(l[1].rect, [50.0, 80.0, 200.0, 100.0]);
    assert_eq!(
        l[1].target,
        OutlineTarget::Uri("https://example.com/%C3%A9".into())
    );
    assert_eq!(
        l[2].target,
        OutlineTarget::Page {
            page: 0,
            view: View::Fit
        }
    );
    assert_eq!((l[1].id, l[2].id), (Some(a), Some(b)));

    doc.delete_link(1, a).unwrap();
    assert_eq!(doc.links(1).unwrap().len(), 2);
    // Not on this page, already gone, or not a link.
    assert!(doc.delete_link(0, b).is_err());
    assert!(doc.delete_link(1, a).is_err());
    assert_eq!(doc.links(0).unwrap().len(), 5);
}

#[test]
fn deletes_by_id() {
    let mut doc = sample();
    // A widget is not a link.
    assert!(doc.delete_link(0, id(7)).is_err());
    doc.delete_link(0, id(5)).unwrap();
    let l = doc.links(0).unwrap();
    assert_eq!(l.len(), 4);
    assert_eq!(l[0].id, Some(id(6)));
    // The widget stays in /Annots.
    let page = doc.get(id(3)).unwrap().as_dict().unwrap().clone();
    assert!(matches!(page.get(b"Annots"), Some(quire_pdf::Object::Array(a)) if a.len() == 5));
    // Emptying an indirect array keeps it.
    doc.delete_link(1, id(10)).unwrap();
    assert!(matches!(doc.get(id(11)).unwrap(), quire_pdf::Object::Array(v) if v.is_empty()));
}

#[test]
fn rejects_bad_links() {
    let mut doc = sample();
    let bad =
        |r: quire_pdf::Result<ObjId>| assert_eq!(r.unwrap_err().kind, ErrorKind::InvalidArgument);
    bad(doc.add_link(
        0,
        [0.0, f64::NAN, 1.0, 1.0],
        &OutlineTarget::Uri("x".into()),
    ));
    bad(doc.add_link(
        0,
        [0.0; 4],
        &OutlineTarget::Page {
            page: 2,
            view: View::Fit,
        },
    ));
    bad(doc.add_link(0, [0.0; 4], &OutlineTarget::Other));
    bad(doc.add_link(0, [0.0; 4], &OutlineTarget::None));
    bad(doc.add_link(5, [0.0; 4], &OutlineTarget::Uri("x".into())));
    bad(doc.add_link(
        0,
        [0.0; 4],
        &OutlineTarget::Page {
            page: 0,
            view: View::Xyz {
                left: None,
                top: None,
                zoom: Some(-1.0),
            },
        },
    ));
}
