//! Page tree and merge (D16).
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::arithmetic_side_effects
)]

use quire_pdf::{
    Dict, Document, MergeInput, Object, OpenOptions, SaveOptions, WarningCode, merge,
    parse_page_ranges,
};

fn corpus(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../tests/corpus/generated/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// Classic-xref PDF from bodies (object i+1 = bodies[i]); object 1 is the catalog.
fn build(bodies: &[&str]) -> Vec<u8> {
    let mut out = b"%PDF-1.4\n".to_vec();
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

fn open(data: Vec<u8>) -> Document {
    Document::open(data, OpenOptions::default()).unwrap()
}

fn whole(doc: &Document) -> MergeInput<'_> {
    MergeInput { doc, pages: None }
}

/// Save, reopen strictly, return the reopened document.
fn round_trip(doc: &Document) -> Document {
    let out = doc.save(&SaveOptions::default()).unwrap();
    Document::open(
        out,
        OpenOptions {
            strict: true,
            ..OpenOptions::default()
        },
    )
    .unwrap()
}

fn codes(doc: &Document) -> Vec<WarningCode> {
    doc.warnings().iter().map(|w| w.code).collect()
}

/// Content bytes of each page (decoded), to identify pages.
fn contents(doc: &Document) -> Vec<Vec<u8>> {
    doc.pages()
        .unwrap()
        .iter()
        .map(|p| match doc.get_key(&p.dict, b"Contents").unwrap() {
            Object::Stream(s) => doc.decoded(s).unwrap(),
            Object::Array(a) => a
                .iter()
                .flat_map(|c| match doc.resolve(c).unwrap() {
                    Object::Stream(s) => doc.decoded(s).unwrap(),
                    _ => Vec::new(),
                })
                .collect(),
            _ => Vec::new(),
        })
        .collect()
}

/// A 3-page file: pages inherit MediaBox, Resources (shared font) and Rotate.
/// Page 1 has links to page 3 (/Dest), page 2 (GoTo), a named destination,
/// a URI, and a form widget. Catalog has outlines, AcroForm and names.
fn linked() -> Vec<u8> {
    build(&[
        "<</Type /Catalog /Pages 2 0 R /Outlines 13 0 R /AcroForm <</Fields []>> /Names <<>> /ViewerPreferences <</HideToolbar true>> /PageMode /UseOutlines>>",
        "<</Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 /MediaBox [0 0 300 400] /Rotate 90 /Resources <</Font <</F1 6 0 R>>>>>>",
        "<</Type /Page /Parent 2 0 R /Contents 7 0 R /Annots [9 0 R 10 0 R 11 0 R 12 0 R 14 0 R]>>",
        "<</Type /Page /Parent 2 0 R /Contents 8 0 R>>",
        "<</Type /Page /Parent 2 0 R /Contents 15 0 R /MediaBox [0 0 100 100]>>",
        "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica>>",
        "<</Length 2>>\nstream\np1\nendstream",
        "<</Length 2>>\nstream\np2\nendstream",
        "<</Type /Annot /Subtype /Link /Rect [0 0 1 1] /Dest [5 0 R /Fit]>>",
        "<</Type /Annot /Subtype /Link /Rect [0 0 1 1] /A <</S /GoTo /D [4 0 R /Fit]>>>>",
        "<</Type /Annot /Subtype /Link /Rect [0 0 1 1] /Dest (chapter1)>>",
        "<</Type /Annot /Subtype /Link /Rect [0 0 1 1] /A <</S /URI /URI (https://example.com)>>>>",
        "<</Type /Outlines /Count 0>>",
        "<</Type /Annot /Subtype /Widget /Rect [0 0 1 1] /FT /Tx /P 3 0 R>>",
        "<</Length 2>>\nstream\np3\nendstream",
    ])
}

#[test]
fn page_tree_flattens_inheritance() {
    let doc = open(linked());
    let pages = doc.pages().unwrap();
    assert_eq!(pages.len(), 3);
    for p in &pages {
        assert!(p.dict.get(b"Resources").is_some());
        assert_eq!(p.dict.get(b"Rotate"), Some(&Object::Integer(90)));
    }
    // Own value wins over inherited.
    assert_eq!(
        pages[2].dict.get(b"MediaBox"),
        Some(&Object::Array(vec![
            Object::Integer(0),
            Object::Integer(0),
            Object::Integer(100),
            Object::Integer(100)
        ]))
    );
}

#[test]
fn page_tree_loop_terminates() {
    let doc = open(build(&[
        "<</Type /Catalog /Pages 2 0 R>>",
        "<</Type /Pages /Kids [3 0 R 2 0 R] /Count 99>>",
        "<</Type /Page /MediaBox [0 0 1 1]>>",
    ]));
    assert_eq!(doc.pages().unwrap().len(), 1);
    assert!(codes(&doc).contains(&WarningCode::BrokenPageTree));
}

#[test]
fn merges_corpus_files() {
    let a = open(corpus("classic.pdf"));
    let b = open(corpus("objstm.pdf"));
    let c = open(corpus("incremental.pdf"));
    let (na, nb, nc) = (
        a.pages().unwrap().len(),
        b.pages().unwrap().len(),
        c.pages().unwrap().len(),
    );
    let m = merge(&[whole(&a), whole(&b), whole(&c)]).unwrap();
    let back = round_trip(&m);
    assert_eq!(back.pages().unwrap().len(), na + nb + nc);
    let mut expected = contents(&a);
    expected.extend(contents(&b));
    expected.extend(contents(&c));
    assert_eq!(contents(&back), expected);
}

#[test]
fn selections_and_duplicates() {
    let a = open(corpus("classic.pdf"));
    let n = a.pages().unwrap().len();
    assert!(n >= 3);
    let sel = parse_page_ranges("3, 1, 1", n).unwrap();
    let m = merge(&[MergeInput {
        doc: &a,
        pages: Some(&sel),
    }])
    .unwrap();
    let back = round_trip(&m);
    let src = contents(&a);
    assert_eq!(
        contents(&back),
        vec![src[2].clone(), src[0].clone(), src[0].clone()]
    );
    assert!(
        merge(&[MergeInput {
            doc: &a,
            pages: Some(&[99])
        }])
        .is_err()
    );
}

#[test]
fn balanced_tree_for_many_pages() {
    let a = open(corpus("classic.pdf"));
    let inputs: Vec<_> = (0..40).map(|_| whole(&a)).collect();
    let m = merge(&inputs).unwrap();
    let back = round_trip(&m);
    let per = a.pages().unwrap().len();
    assert_eq!(back.pages().unwrap().len(), per * 40);
    let cat = back.catalog().unwrap();
    let root = back.get_key(cat, b"Pages").unwrap().as_dict().unwrap();
    assert_eq!(
        root.get(b"Count"),
        Some(&Object::Integer((per * 40) as i64))
    );
    let Object::Array(kids) = root.get(b"Kids").unwrap() else {
        panic!()
    };
    assert!(kids.len() <= 32);
    // Every node has at most 32 kids and correct /Parent links.
    fn check(doc: &Document, id: quire_pdf::ObjId, parent: Option<quire_pdf::ObjId>) -> usize {
        let d = doc.get(id).unwrap().as_dict().unwrap();
        assert_eq!(d.get(b"Parent").and_then(Object::as_ref_id), parent);
        match d.get(b"Kids") {
            Some(Object::Array(k)) => {
                assert!(k.len() <= 32);
                let n: usize = k
                    .iter()
                    .map(|x| check(doc, x.as_ref_id().unwrap(), Some(id)))
                    .sum();
                assert_eq!(d.get(b"Count"), Some(&Object::Integer(n as i64)));
                n
            }
            _ => 1,
        }
    }
    let root_id = cat.get(b"Pages").and_then(Object::as_ref_id).unwrap();
    assert_eq!(check(&back, root_id, None), per * 40);
}

#[test]
fn links_remapped_or_dropped() {
    let a = open(linked());
    // Pages 1 and 3: link to 3 survives, link to 2 and the named link drop.
    let m = merge(&[MergeInput {
        doc: &a,
        pages: Some(&[0, 2]),
    }])
    .unwrap();
    let back = round_trip(&m);
    let pages = back.pages().unwrap();
    assert_eq!(pages.len(), 2);
    let Object::Array(annots) = back.get_key(&pages[0].dict, b"Annots").unwrap() else {
        panic!("annotations missing")
    };
    assert_eq!(annots.len(), 2, "kept: link to page 3 and the URI link");
    let first = back.resolve(&annots[0]).unwrap().as_dict().unwrap();
    let Some(Object::Array(dest)) = first.get(b"Dest") else {
        panic!()
    };
    assert_eq!(
        dest[0].as_ref_id(),
        Some(pages[1].id),
        "remapped to new page 2"
    );
    let c = codes(&m);
    for code in [
        WarningCode::DroppedLinks,
        WarningCode::DroppedOutlines,
        WarningCode::DroppedAcroform,
        WarningCode::DroppedNames,
    ] {
        assert!(c.contains(&code), "{code:?} in {c:?}");
    }
}

#[test]
fn flattened_and_shared_within_source() {
    let a = open(linked());
    let m = merge(&[whole(&a)]).unwrap();
    let back = round_trip(&m);
    let pages = back.pages().unwrap();
    let fonts: Vec<_> = pages
        .iter()
        .map(|p| {
            // Each page has its own /Resources and /Rotate (no inheritance left).
            assert_eq!(p.dict.get(b"Rotate"), Some(&Object::Integer(90)));
            let res = back
                .get_key(&p.dict, b"Resources")
                .unwrap()
                .as_dict()
                .unwrap();
            let font = back.get_key(res, b"Font").unwrap().as_dict().unwrap();
            font.get(b"F1").and_then(Object::as_ref_id).unwrap()
        })
        .collect();
    assert!(fonts.windows(2).all(|w| w[0] == w[1]), "font copied once");
    let cat = back.catalog().unwrap();
    assert!(cat.get(b"Pages").and_then(Object::as_ref_id).is_some());
    let root = back.get_key(cat, b"Pages").unwrap().as_dict().unwrap();
    for key in [&b"MediaBox"[..], b"Resources", b"Rotate"] {
        assert!(root.get(key).is_none(), "nothing left to inherit");
    }
}

#[test]
fn document_level_from_first_input() {
    let a = open(linked());
    let b = open(corpus("objstm.pdf"));
    let m = merge(&[whole(&a), whole(&b)]).unwrap();
    let back = round_trip(&m);
    let cat = back.catalog().unwrap();
    assert!(cat.get(b"ViewerPreferences").is_some());
    assert!(
        cat.get(b"PageMode").is_none(),
        "UseOutlines dropped with outlines"
    );
    for key in [&b"Outlines"[..], b"AcroForm", b"Names", b"StructTreeRoot"] {
        assert!(cat.get(key).is_none());
    }
}

#[test]
fn notices_do_not_fail_strict_mode() {
    let a = Document::open(
        linked(),
        OpenOptions {
            strict: true,
            ..OpenOptions::default()
        },
    )
    .unwrap();
    let m = merge(&[whole(&a)]).unwrap();
    assert!(codes(&m).contains(&WarningCode::DroppedOutlines));
}

#[test]
fn empty_merge_is_a_valid_document() {
    let m = merge(&[]).unwrap();
    let back = round_trip(&m);
    assert_eq!(back.pages().unwrap().len(), 0);
    let _ = Dict::new();
}

/// Optional content (D16 amendment): `/OCProperties` is carried; OCGs from all
/// inputs are listed, and a later input's OFF groups stay off.
#[test]
fn optional_content_carried() {
    let with_oc = |name: &str, base_off: bool| {
        let d = if base_off {
            "/D <</BaseState /OFF /ON []>>".to_string()
        } else {
            "/D <</OFF [5 0 R]>>".to_string()
        };
        build(&[
            &format!("<</Type /Catalog /Pages 2 0 R /OCProperties <</OCGs [5 0 R] {d}>>>>"),
            "<</Type /Pages /Kids [3 0 R] /Count 1>>",
            "<</Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] /Contents 4 0 R /Resources <</Properties <</oc1 5 0 R>>>>>>",
            "<</Length 0>>\nstream\n\nendstream",
            &format!("<</Type /OCG /Name ({name})>>"),
        ])
    };
    let a = open(with_oc("a", false));
    let b = open(with_oc("b", true));
    let out = round_trip(&merge(&[whole(&a), whole(&b)]).unwrap());
    let cat = out.catalog().unwrap();
    let oc = out
        .resolve(cat.get(b"OCProperties").unwrap())
        .unwrap()
        .as_dict()
        .unwrap();
    let ocgs = match out.resolve(oc.get(b"OCGs").unwrap()).unwrap() {
        Object::Array(a) => a.clone(),
        o => panic!("{o:?}"),
    };
    assert_eq!(ocgs.len(), 2);
    let d = out
        .resolve(oc.get(b"D").unwrap())
        .unwrap()
        .as_dict()
        .unwrap();
    let off = match out.resolve(d.get(b"OFF").unwrap()).unwrap() {
        Object::Array(a) => a.clone(),
        o => panic!("{o:?}"),
    };
    // a's group (explicitly OFF) and b's group (BaseState OFF) are both off.
    assert_eq!(off.len(), 2);
    for g in ocgs {
        assert!(off.contains(&g));
    }
}

#[test]
fn same_document_twice_shares_streams() {
    let a = open(corpus("classic.pdf"));
    let once = merge(&[whole(&a)])
        .unwrap()
        .save(&SaveOptions::default())
        .unwrap();
    let twice_doc = merge(&[whole(&a), whole(&a)]).unwrap();
    let twice = twice_doc.save(&SaveOptions::default()).unwrap();
    let back = round_trip(&twice_doc);
    let n = a.pages().unwrap().len();
    let pages = back.pages().unwrap();
    assert_eq!(pages.len(), 2 * n);
    // Page objects are distinct, their content streams are shared.
    for i in 0..n {
        assert_ne!(pages[i].id, pages[i + n].id);
        assert_eq!(
            pages[i].dict.get(b"Contents"),
            pages[i + n].dict.get(b"Contents")
        );
    }
    assert_eq!(contents(&back)[..n], contents(&back)[n..]);
    // Shared data is written once: the second copy adds far less than the first.
    assert!(
        twice.len() < once.len() * 3 / 2,
        "{} vs {}",
        twice.len(),
        once.len()
    );
}

#[test]
fn missing_page_object_merges_as_blank_page() {
    let src = open(build(&[
        "<</Type /Catalog /Pages 2 0 R>>",
        "<</Type /Pages /Kids [3 0 R 9 0 R] /Count 2>>",
        "<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 100]>>",
    ]));
    let merged = merge(&[whole(&src)]).unwrap();
    // Saved output reopens strictly with both pages; the blank one gets
    // the default MediaBox.
    let back = round_trip(&merged);
    let pages = back.pages().unwrap();
    assert_eq!(pages.len(), 2);
    assert!(pages[1].dict.get(b"MediaBox").is_some());
    assert!(codes(&merged).contains(&WarningCode::MissingMediaBox));
}
