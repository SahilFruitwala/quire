//! Outline read and replace (D60).
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::arithmetic_side_effects,
    clippy::float_cmp
)]

use quire_pdf::{
    Document, ErrorKind, Object, OpenOptions, OutlineItem, OutlineTarget, SaveOptions, View,
};

/// Build a classic-xref PDF from object bodies (object 1 is the catalog).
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

/// Three pages (objects 3, 4, 5) and an outline:
///
/// ```text
/// Chapter 1 (open, bold, red)       -> page 0 /XYZ 0 792 null
///   Section 1.1                     -> named "sec" (page 1 /FitH 700)
///   Café                            -> page 2 (page number 2, wkhtmltopdf)
/// Chapter 2 (closed, italic)        -> GoTo page 1 /Fit
///   Next page (named action, /SE)   -> Other
/// Link                              -> URI
/// Heading                           -> nothing
/// ```
fn sample() -> Vec<u8> {
    build(&[
        "<</Type /Catalog /Pages 2 0 R /Outlines 6 0 R /Names <</Dests 14 0 R>>>>",
        "<</Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 /MediaBox [0 0 612 792]>>",
        "<</Type /Page /Parent 2 0 R>>",
        "<</Type /Page /Parent 2 0 R>>",
        "<</Type /Page /Parent 2 0 R>>",
        "<</Type /Outlines /First 7 0 R /Last 13 0 R /Count 6>>",
        // 7: Chapter 1
        "<</Title (Chapter 1) /Parent 6 0 R /Next 10 0 R /First 8 0 R /Last 9 0 R /Count 2 \
         /Dest [3 0 R /XYZ 0 792 null] /F 2 /C [1 0 0]>>",
        // 8: Section 1.1, named destination
        "<</Title (Section 1.1) /Parent 7 0 R /Next 9 0 R /Dest (sec)>>",
        // 9: Café in UTF-16BE, page-number destination
        "<</Title <FEFF0043006100660065> /Parent 7 0 R /Prev 8 0 R /Dest [2 /Fit]>>",
        // 10: Chapter 2
        "<</Title (Chapter 2) /Parent 6 0 R /Prev 7 0 R /Next 12 0 R /First 11 0 R /Last 11 0 R \
         /Count -1 /A <</S /GoTo /D [4 0 R /Fit]>> /F 1>>",
        // 11: named action, structure element link
        "<</Title (Next page) /Parent 10 0 R /A <</S /Named /N /NextPage>> /SE 3 0 R>>",
        // 12: URI
        "<</Title (Link) /Parent 6 0 R /Prev 10 0 R /Next 13 0 R \
         /A <</S /URI /URI (https://example.com/)>>>>",
        // 13: no target
        "<</Title (Heading \\205 \\215ok\\216 \\240) /Parent 6 0 R /Prev 12 0 R>>",
        // 14: name tree
        "<</Names [(sec) [4 0 R /FitH 700]]>>",
    ])
}

fn open(b: Vec<u8>) -> Document {
    Document::open(b, OpenOptions::default()).unwrap()
}

fn reopen(doc: &Document, incremental: bool) -> Document {
    let opts = SaveOptions {
        incremental,
        ..SaveOptions::default()
    };
    open(doc.save(&opts).unwrap())
}

/// The tree without ids (they change on a full save).
fn strip(items: &[OutlineItem]) -> Vec<OutlineItem> {
    items
        .iter()
        .map(|i| {
            let mut i = i.clone();
            i.id = None;
            i.children = strip(&i.children);
            i
        })
        .collect()
}

fn page(page: usize, view: View) -> OutlineTarget {
    OutlineTarget::Page { page, view }
}

#[test]
fn reads_the_tree() {
    let doc = open(sample());
    let o = doc.outline().unwrap();
    assert_eq!(o.len(), 4);

    let c1 = &o[0];
    assert_eq!(c1.title, "Chapter 1");
    assert!(c1.open && c1.bold && !c1.italic);
    assert_eq!(c1.color, Some([1.0, 0.0, 0.0]));
    assert_eq!(
        c1.target,
        page(
            0,
            View::Xyz {
                left: Some(0.0),
                top: Some(792.0),
                zoom: None
            }
        )
    );
    assert_eq!(c1.id.unwrap().num, 7);
    assert_eq!(c1.children.len(), 2);
    assert_eq!(c1.children[0].title, "Section 1.1");
    assert_eq!(
        c1.children[0].target,
        page(1, View::FitH { top: Some(700.0) })
    );
    assert_eq!(c1.children[1].title, "Cafe");
    assert_eq!(c1.children[1].target, page(2, View::Fit));

    let c2 = &o[1];
    assert!(!c2.open && c2.italic && !c2.bold);
    assert_eq!(c2.target, page(1, View::Fit));
    assert_eq!(c2.children.len(), 1);
    assert_eq!(c2.children[0].target, OutlineTarget::Other);

    assert_eq!(
        o[2].target,
        OutlineTarget::Uri("https://example.com/".into())
    );
    assert_eq!(o[3].target, OutlineTarget::None);
    // PDFDocEncoding differs from Latin-1 at 0x80–0xA0.
    assert_eq!(o[3].title, "Heading – “ok” €");
    assert!(o[3].children.is_empty());
}

#[test]
fn no_outline_reads_empty() {
    let doc = open(build(&[
        "<</Type /Catalog /Pages 2 0 R>>",
        "<</Type /Pages /Kids [3 0 R] /Count 1>>",
        "<</Type /Page /Parent 2 0 R>>",
    ]));
    assert!(doc.outline().unwrap().is_empty());
}

#[test]
fn unchanged_outline_is_not_an_edit() {
    let mut doc = open(sample());
    let o = doc.outline().unwrap();
    doc.set_outline(&o).unwrap();
    assert!(doc.overlay().is_empty());
}

#[test]
fn edits_round_trip() {
    let mut doc = open(sample());
    let mut o = doc.outline().unwrap();
    // Retitle, restyle, move Heading to the front, delete Link, add a child.
    o[0].title = "第一章".into();
    o[0].bold = false;
    o[0].color = None;
    let heading = o.remove(3);
    o.remove(2);
    o.insert(0, heading);
    let mut new = OutlineItem::new(
        "Appendix",
        page(
            2,
            View::FitR {
                left: 1.0,
                bottom: 2.0,
                right: 3.0,
                top: 4.0,
            },
        ),
    );
    new.italic = true;
    new.color = Some([0.0, 0.5, 1.0]);
    o[2].children.push(new);
    o[2].open = true;
    doc.set_outline(&o).unwrap();
    assert_eq!(strip(&doc.outline().unwrap()), strip(&o));

    for incremental in [false, true] {
        let back = reopen(&doc, incremental);
        assert_eq!(
            strip(&back.outline().unwrap()),
            strip(&o),
            "incremental {incremental}"
        );
    }

    // Counts: Heading 1 + Chapter 1 (open, 2 kids) 3 + Chapter 2 (open, 2 kids) 3.
    let cat = doc.catalog().unwrap().clone();
    let root = doc.get_key(&cat, b"Outlines").unwrap().as_dict().unwrap();
    assert_eq!(root.get(b"Count"), Some(&Object::Integer(7)));
}

#[test]
fn keeps_what_it_does_not_model() {
    let mut doc = open(sample());
    let mut o = doc.outline().unwrap();
    // Move the named-action item to the top level and retitle the item with
    // a named destination's parent; neither target changes.
    let next = o[1].children.remove(0);
    o.push(next);
    o[0].title = "One".into();
    doc.set_outline(&o).unwrap();
    let doc = reopen(&doc, false);
    let o = doc.outline().unwrap();
    let next = o.last().unwrap();
    assert_eq!(next.title, "Next page");
    assert_eq!(next.target, OutlineTarget::Other);
    let d = doc.get(next.id.unwrap()).unwrap().as_dict().unwrap();
    let a = doc.get_key(d, b"A").unwrap().as_dict().unwrap();
    assert_eq!(
        a.get(b"N").and_then(Object::as_name),
        Some(&b"NextPage"[..])
    );
    assert!(d.get(b"SE").is_some());
    // The named destination stays named.
    let sec = doc
        .get(o[0].children[0].id.unwrap())
        .unwrap()
        .as_dict()
        .unwrap();
    assert!(matches!(sec.get(b"Dest"), Some(Object::String(s)) if s.bytes == b"sec"));
    // Chapter 2 is now a leaf: no /Count, /First or /Last.
    let c2 = doc.get(o[1].id.unwrap()).unwrap().as_dict().unwrap();
    assert!(c2.get(b"Count").is_none() && c2.get(b"First").is_none());
}

#[test]
fn changed_target_replaces_it() {
    let mut doc = open(sample());
    let mut o = doc.outline().unwrap();
    o[1].children[0].target = OutlineTarget::Uri("https://example.com/ü".into());
    o[0].children[0].target = page(
        2,
        View::Xyz {
            left: None,
            top: Some(10.0),
            zoom: Some(2.0),
        },
    );
    doc.set_outline(&o).unwrap();
    let doc = reopen(&doc, false);
    let o = doc.outline().unwrap();
    assert_eq!(
        o[1].children[0].target,
        OutlineTarget::Uri("https://example.com/%C3%BC".into())
    );
    assert_eq!(
        o[0].children[0].target,
        page(
            2,
            View::Xyz {
                left: None,
                top: Some(10.0),
                zoom: Some(2.0)
            }
        )
    );
}

#[test]
fn new_outline_and_removal() {
    let mut doc = open(build(&[
        "<</Type /Catalog /Pages 2 0 R>>",
        "<</Type /Pages /Kids [3 0 R 4 0 R] /Count 2>>",
        "<</Type /Page /Parent 2 0 R>>",
        "<</Type /Page /Parent 2 0 R>>",
    ]));
    let mut a = OutlineItem::new("A", page(0, View::Fit));
    a.children.push(OutlineItem::new("A.1", page(1, View::Fit)));
    let b = OutlineItem::new("B", OutlineTarget::None);
    doc.set_outline(&[a, b]).unwrap();
    let back = reopen(&doc, true);
    let o = back.outline().unwrap();
    assert_eq!(o.len(), 2);
    assert_eq!(o[0].children[0].title, "A.1");
    assert!(!o[0].open);

    let mut back = back;
    back.set_outline(&[]).unwrap();
    assert!(back.catalog().unwrap().get(b"Outlines").is_none());
    assert!(reopen(&back, false).outline().unwrap().is_empty());
}

#[test]
fn rejects_bad_input_without_editing() {
    let doc = open(sample());
    let o = doc.outline().unwrap();
    let bad = |f: &dyn Fn(&mut Vec<OutlineItem>)| {
        let mut doc = open(sample());
        let mut items = o.clone();
        f(&mut items);
        let e = doc.set_outline(&items).unwrap_err();
        assert_eq!(e.kind, ErrorKind::InvalidArgument, "{}", e.message());
        assert!(
            doc.overlay().is_empty(),
            "edited before failing: {}",
            e.message()
        );
    };
    bad(&|o| o[0].target = page(3, View::Fit));
    bad(&|o| o[0].color = Some([2.0, 0.0, 0.0]));
    bad(&|o| {
        o[0].target = page(
            0,
            View::FitH {
                top: Some(f64::NAN),
            },
        )
    });
    bad(&|o| {
        o[0].target = page(
            0,
            View::Xyz {
                left: None,
                top: None,
                zoom: Some(-1.0),
            },
        );
    });
    bad(&|o| {
        let dup = o[0].clone();
        o.push(dup);
    });
    bad(&|o| o[0].id.as_mut().unwrap().num = 3);
    bad(&|o| o.push(OutlineItem::new("x", OutlineTarget::Other)));
    // Other on an item read with a page target.
    bad(&|o| o[0].target = OutlineTarget::Other);
    bad(&|o| {
        let mut deep = OutlineItem::new("deep", OutlineTarget::None);
        for _ in 0..300 {
            let mut p = OutlineItem::new("p", OutlineTarget::None);
            p.children.push(deep);
            deep = p;
        }
        o.push(deep);
    });
}

#[test]
fn loops_are_cut() {
    // 5 -> Next 6 -> Next 5; 6 -> First 6.
    let doc = open(build(&[
        "<</Type /Catalog /Pages 2 0 R /Outlines 4 0 R>>",
        "<</Type /Pages /Kids [3 0 R] /Count 1>>",
        "<</Type /Page /Parent 2 0 R>>",
        "<</Type /Outlines /First 5 0 R>>",
        "<</Title (a) /Next 6 0 R>>",
        "<</Title (b) /Next 5 0 R /First 6 0 R /Count 1>>",
    ]));
    let o = doc.outline().unwrap();
    assert_eq!(o.len(), 2);
    assert!(o[1].children.is_empty());
}
