//! Page tree and merge (D16).
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::arithmetic_side_effects
)]

use quire_pdf::{
    Dict, Document, Limits, MergeInput, MergeOptions, Metadata, Object, OpenOptions, SaveOptions,
    WarningCode, merge, merge_with, parse_page_ranges,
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
    assert_eq!(
        annots.len(),
        3,
        "kept: link to page 3, the URI link and the form widget"
    );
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
    assert!(c.contains(&WarningCode::DroppedLinks), "{c:?}");
    // The outline has no items and the name dictionary is empty: nothing lost.
    for code in [
        WarningCode::DroppedOutlines,
        WarningCode::DroppedNames,
        WarningCode::DroppedAcroform,
    ] {
        assert!(!c.contains(&code), "{code:?} in {c:?}");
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
    for key in [&b"Outlines"[..], b"Names", b"StructTreeRoot"] {
        assert!(cat.get(key).is_none());
    }
    assert!(cat.get(b"AcroForm").is_some(), "the widget's field is kept");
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
    let m = merge(&[MergeInput {
        doc: &a,
        pages: Some(&[0]),
    }])
    .unwrap();
    assert!(codes(&m).contains(&WarningCode::DroppedLinks));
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

/// Outlines, named destinations (name tree and 1.1 /Dests) and links
/// through names (D24). Pages are 3, 4, 5.
fn navigated() -> Vec<u8> {
    build(&[
        "<</Type /Catalog /Pages 2 0 R /Outlines 6 0 R /Names <</Dests 11 0 R /JavaScript <</Names []>>>> /Dests 12 0 R /PageMode /UseOutlines>>",
        "<</Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 /MediaBox [0 0 100 100]>>",
        "<</Type /Page /Parent 2 0 R /Annots [13 0 R 14 0 R]>>",
        "<</Type /Page /Parent 2 0 R>>",
        "<</Type /Page /Parent 2 0 R>>",
        "<</Type /Outlines /First 7 0 R /Last 9 0 R /Count 4>>",
        "<</Title (Ch1) /Parent 6 0 R /Next 8 0 R /Dest [3 0 R /Fit] /First 10 0 R /Last 10 0 R /Count 1>>",
        "<</Title (Ch2) /Parent 6 0 R /Prev 7 0 R /Next 9 0 R /A <</S /GoTo /D (ch2)>> /C [1 0 0] /F 2>>",
        "<</Title (Ch3) /Parent 6 0 R /Prev 8 0 R /Dest /ch3 /First 15 0 R /Last 15 0 R /Count -1>>",
        "<</Title (Sec1.1) /Parent 7 0 R /Dest [4 0 R /XYZ 0 100 0]>>",
        "<</Kids [16 0 R]>>",
        "<</ch3 [5 0 R /Fit]>>",
        "<</Type /Annot /Subtype /Link /Rect [0 0 1 1] /Dest (ch2)>>",
        "<</Type /Annot /Subtype /Link /Rect [0 0 1 1] /A <</S /GoTo /D /ch3>>>>",
        "<</Title (Web) /Parent 9 0 R /A <</S /URI /URI (https://example.com)>>>>",
        "<</Limits [(ch2) (ch2)] /Names [(ch2) <</D [4 0 R /Fit]>>]>>",
    ])
}

/// (title, item dict) of the outline items under `parent`, in order.
fn outline_items(doc: &Document, parent: &Dict) -> Vec<(String, Dict)> {
    let mut items = Vec::new();
    let mut cur = parent.get(b"First").cloned();
    while let Some(Object::Ref(id)) = cur {
        let d = doc.get(id).unwrap().as_dict().unwrap().clone();
        assert!(items.len() < 100, "outline loop");
        let title = match d.get(b"Title") {
            Some(Object::String(s)) => String::from_utf8_lossy(&s.bytes).into_owned(),
            other => panic!("title {other:?}"),
        };
        cur = d.get(b"Next").cloned();
        items.push((title, d));
    }
    items
}

fn outline_root(doc: &Document) -> Dict {
    let cat = doc.catalog().unwrap();
    doc.get_key(cat, b"Outlines")
        .unwrap()
        .as_dict()
        .unwrap()
        .clone()
}

/// Page object of an explicit destination (`/Dest` or GoTo `/A /D`).
fn dest_page(doc: &Document, item: &Dict) -> Option<quire_pdf::ObjId> {
    let dest = match item.get(b"Dest") {
        Some(d) => doc.resolve(d).unwrap().clone(),
        None => {
            let a = doc.get_key(item, b"A").ok()?.as_dict()?.clone();
            doc.resolve(a.get(b"D")?).unwrap().clone()
        }
    };
    match dest {
        Object::Array(a) => a.first().and_then(Object::as_ref_id),
        other => panic!("destination not explicit: {other:?}"),
    }
}

/// Sorted (name, page) pairs of the output's /Names /Dests tree.
fn dest_names(doc: &Document) -> Vec<(String, quire_pdf::ObjId)> {
    let cat = doc.catalog().unwrap();
    let Ok(names) = doc.get_key(cat, b"Names") else {
        return Vec::new();
    };
    let names = names.as_dict().unwrap();
    let mut out = Vec::new();
    let mut stack = vec![names.get(b"Dests").unwrap().clone()];
    while let Some(node) = stack.pop() {
        let d = doc.resolve(&node).unwrap().as_dict().unwrap().clone();
        if let Ok(Object::Array(kids)) = doc.get_key(&d, b"Kids") {
            stack.extend(kids.iter().rev().cloned());
        }
        if let Ok(Object::Array(pairs)) = doc.get_key(&d, b"Names") {
            for pair in pairs.chunks(2) {
                let Object::String(k) = &pair[0] else {
                    panic!()
                };
                let Object::Array(a) = doc.resolve(&pair[1]).unwrap() else {
                    panic!("explicit array expected")
                };
                out.push((
                    String::from_utf8_lossy(&k.bytes).into_owned(),
                    a[0].as_ref_id().unwrap(),
                ));
            }
        }
    }
    out
}

#[test]
fn outlines_and_names_carried_whole() {
    let a = open(navigated());
    let m = merge(&[whole(&a)]).unwrap();
    let back = round_trip(&m);
    let pages: Vec<_> = back.pages().unwrap().iter().map(|p| p.id).collect();
    let root = outline_root(&back);
    assert_eq!(root.get(b"Count"), Some(&Object::Integer(4)));
    let top = outline_items(&back, &root);
    let titles: Vec<_> = top.iter().map(|(t, _)| t.as_str()).collect();
    assert_eq!(titles, ["Ch1", "Ch2", "Ch3"]);
    assert_eq!(dest_page(&back, &top[0].1), Some(pages[0]));
    assert_eq!(
        dest_page(&back, &top[1].1),
        Some(pages[1]),
        "named via tree"
    );
    assert_eq!(
        dest_page(&back, &top[2].1),
        Some(pages[2]),
        "named via /Dests"
    );
    assert_eq!(top[1].1.get(b"F"), Some(&Object::Integer(2)), "style kept");
    assert!(top[1].1.get(b"C").is_some(), "colour kept");
    // Ch1 open with one child, Ch3 closed with one child.
    assert_eq!(top[0].1.get(b"Count"), Some(&Object::Integer(1)));
    assert_eq!(top[2].1.get(b"Count"), Some(&Object::Integer(-1)));
    let sec = outline_items(&back, &top[0].1);
    assert_eq!(sec.len(), 1);
    assert_eq!(dest_page(&back, &sec[0].1), Some(pages[1]));
    let web = outline_items(&back, &top[2].1);
    assert_eq!(web[0].0, "Web");
    assert!(web[0].1.get(b"A").is_some(), "URI action kept");
    // Parent and sibling links.
    let first_id = root.get(b"First").and_then(Object::as_ref_id).unwrap();
    let last_id = root.get(b"Last").and_then(Object::as_ref_id).unwrap();
    assert_eq!(
        top[1].1.get(b"Prev").and_then(Object::as_ref_id),
        Some(first_id)
    );
    assert_eq!(
        top[1].1.get(b"Next").and_then(Object::as_ref_id),
        Some(last_id)
    );
    assert!(top[0].1.get(b"Prev").is_none());
    assert!(top[2].1.get(b"Next").is_none());

    // Links through names now point straight at the pages.
    let all = back.pages().unwrap();
    let Object::Array(annots) = back.get_key(&all[0].dict, b"Annots").unwrap() else {
        panic!()
    };
    let annots: Vec<_> = annots
        .iter()
        .map(|a| back.resolve(a).unwrap().as_dict().unwrap().clone())
        .collect();
    assert_eq!(annots.len(), 2);
    assert_eq!(dest_page(&back, &annots[0]), Some(pages[1]));
    assert_eq!(dest_page(&back, &annots[1]), Some(pages[2]));

    assert_eq!(
        dest_names(&back),
        [("ch2".to_owned(), pages[1]), ("ch3".to_owned(), pages[2])]
    );
    let cat = back.catalog().unwrap();
    assert_eq!(
        cat.get(b"PageMode").and_then(Object::as_name),
        Some(&b"UseOutlines"[..])
    );
    let c = codes(&m);
    assert!(!c.contains(&WarningCode::DroppedOutlines), "{c:?}");
    assert!(!c.contains(&WarningCode::DroppedLinks), "{c:?}");
    assert!(
        m.warnings()
            .iter()
            .any(|w| w.code == WarningCode::DroppedNames && w.msg.contains("JavaScript")),
        "other name trees still dropped with a notice"
    );
}

#[test]
fn outlines_pruned_to_selection() {
    let a = open(navigated());
    // Pages 1 and 3: Sec1.1 and Ch2 (page 2) go, so does the link to ch2.
    let m = merge(&[MergeInput {
        doc: &a,
        pages: Some(&[0, 2]),
    }])
    .unwrap();
    let back = round_trip(&m);
    let pages: Vec<_> = back.pages().unwrap().iter().map(|p| p.id).collect();
    let root = outline_root(&back);
    let top = outline_items(&back, &root);
    let titles: Vec<_> = top.iter().map(|(t, _)| t.as_str()).collect();
    assert_eq!(titles, ["Ch1", "Ch3"]);
    assert!(top[0].1.get(b"First").is_none(), "Ch1 lost its only child");
    assert!(top[0].1.get(b"Count").is_none());
    assert_eq!(dest_page(&back, &top[1].1), Some(pages[1]));
    assert_eq!(root.get(b"Count"), Some(&Object::Integer(2)));
    assert_eq!(dest_names(&back), [("ch3".to_owned(), pages[1])]);
    let all = back.pages().unwrap();
    let Object::Array(annots) = back.get_key(&all[0].dict, b"Annots").unwrap() else {
        panic!()
    };
    assert_eq!(annots.len(), 1);
    let c = codes(&m);
    assert!(c.contains(&WarningCode::DroppedOutlines), "{c:?}");
    assert!(c.contains(&WarningCode::DroppedLinks), "{c:?}");
}

#[test]
fn heading_without_target_kept_for_its_children() {
    let a = open(navigated());
    // Page 1 only: Ch3's page is gone but its URI child stays, so Ch3 stays
    // without a destination.
    let m = merge(&[MergeInput {
        doc: &a,
        pages: Some(&[0]),
    }])
    .unwrap();
    let back = round_trip(&m);
    let top = outline_items(&back, &outline_root(&back));
    let titles: Vec<_> = top.iter().map(|(t, _)| t.as_str()).collect();
    assert_eq!(titles, ["Ch1", "Ch3"]);
    assert!(top[1].1.get(b"Dest").is_none() && top[1].1.get(b"A").is_none());
    assert_eq!(outline_items(&back, &top[1].1)[0].0, "Web");
}

#[test]
fn outlines_of_several_inputs_concatenated() {
    let a = open(navigated());
    let b = open(navigated());
    let m = merge(&[whole(&a), whole(&b)]).unwrap();
    let back = round_trip(&m);
    let pages: Vec<_> = back.pages().unwrap().iter().map(|p| p.id).collect();
    assert_eq!(pages.len(), 6);
    let root = outline_root(&back);
    assert_eq!(root.get(b"Count"), Some(&Object::Integer(8)));
    let top = outline_items(&back, &root);
    assert_eq!(top.len(), 6);
    assert_eq!(dest_page(&back, &top[3].1), Some(pages[3]), "second copy");
    assert_eq!(dest_page(&back, &top[4].1), Some(pages[4]));
    // Second input's links go to its own pages, even through names.
    let all = back.pages().unwrap();
    let Object::Array(annots) = back.get_key(&all[3].dict, b"Annots").unwrap() else {
        panic!()
    };
    let link = back.resolve(&annots[0]).unwrap().as_dict().unwrap().clone();
    assert_eq!(dest_page(&back, &link), Some(pages[4]));
    // Names: the first input wins, with a notice.
    assert_eq!(
        dest_names(&back),
        [("ch2".to_owned(), pages[1]), ("ch3".to_owned(), pages[2])]
    );
    assert!(
        m.warnings()
            .iter()
            .any(|w| w.code == WarningCode::DroppedNames && w.msg.contains("already used"))
    );
}

#[test]
fn same_document_twice_keeps_links_per_copy() {
    let a = open(navigated());
    let m = merge(&[whole(&a), whole(&a)]).unwrap();
    let back = round_trip(&m);
    let pages = back.pages().unwrap();
    for (first, target) in [(0usize, 1usize), (3, 4)] {
        let Object::Array(annots) = back.get_key(&pages[first].dict, b"Annots").unwrap() else {
            panic!()
        };
        let link = back.resolve(&annots[0]).unwrap().as_dict().unwrap().clone();
        assert_eq!(dest_page(&back, &link), Some(pages[target].id));
    }
    assert_eq!(outline_items(&back, &outline_root(&back)).len(), 6);
}

#[test]
fn outline_cycles_terminate() {
    let a = open(build(&[
        "<</Type /Catalog /Pages 2 0 R /Outlines 4 0 R>>",
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 10 10]>>",
        "<</Type /Page /Parent 2 0 R>>",
        "<</Type /Outlines /First 5 0 R>>",
        "<</Title (A) /Next 6 0 R /First 5 0 R /Dest [3 0 R /Fit] /Count 3>>",
        "<</Title (B) /Next 5 0 R /First 4 0 R /Dest [3 0 R /Fit]>>",
    ]));
    let m = merge(&[whole(&a)]).unwrap();
    let back = round_trip(&m);
    let top = outline_items(&back, &outline_root(&back));
    let titles: Vec<_> = top.iter().map(|(t, _)| t.as_str()).collect();
    assert_eq!(titles, ["A", "B"]);
}

#[test]
fn many_names_make_a_balanced_tree() {
    let mut bodies = vec![
        "<</Type /Catalog /Pages 2 0 R /Dests 4 0 R>>".to_owned(),
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 10 10]>>".to_owned(),
        "<</Type /Page /Parent 2 0 R>>".to_owned(),
    ];
    let mut dests = String::from("<<");
    for i in 0..200 {
        dests.push_str(&format!("/n{i:03} [3 0 R /Fit] "));
    }
    dests.push_str(">>");
    bodies.push(dests);
    let refs: Vec<&str> = bodies.iter().map(String::as_str).collect();
    let a = open(build(&refs));
    let m = merge(&[whole(&a)]).unwrap();
    let back = round_trip(&m);
    let names = dest_names(&back);
    assert_eq!(names.len(), 200);
    assert!(names.windows(2).all(|w| w[0].0 < w[1].0), "sorted");
}

// ---- Forms (D25) ----

/// A 2-page form. `person` (3 0 R) has kids `name` (widget on page 1) and
/// `age` (widget on page 2); `agree` (5 0 R) has one widget per page.
/// `/CO` lists `age`. `da` is the form's default appearance.
fn form_doc(da: &str) -> Vec<u8> {
    build(&[
        &format!(
            "<</Type /Catalog /Pages 2 0 R /AcroForm <</Fields [3 0 R 6 0 R] /DR <</Font <</Helv 11 0 R>>>> /DA ({da}) /NeedAppearances true /CO [5 0 R] /SigFlags 3>>>>"
        ),
        "<</Type /Pages /Kids [9 0 R 10 0 R] /Count 2 /MediaBox [0 0 200 200]>>",
        "<</T (person) /Kids [4 0 R 5 0 R]>>",
        "<</Type /Annot /Subtype /Widget /Rect [0 0 1 1] /T (name) /FT /Tx /Parent 3 0 R /P 9 0 R>>",
        "<</Type /Annot /Subtype /Widget /Rect [0 0 1 1] /T (age) /FT /Tx /Parent 3 0 R /P 10 0 R>>",
        "<</T (agree) /FT /Btn /Kids [7 0 R 8 0 R]>>",
        "<</Type /Annot /Subtype /Widget /Rect [0 0 1 1] /Parent 6 0 R /P 9 0 R>>",
        "<</Type /Annot /Subtype /Widget /Rect [0 0 1 1] /Parent 6 0 R /P 10 0 R>>",
        "<</Type /Page /Parent 2 0 R /Annots [4 0 R 7 0 R]>>",
        "<</Type /Page /Parent 2 0 R /Annots [5 0 R 8 0 R]>>",
        "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica>>",
    ])
}

fn acroform(doc: &Document) -> Dict {
    doc.get_key(doc.catalog().unwrap(), b"AcroForm")
        .unwrap()
        .as_dict()
        .unwrap()
        .clone()
}

fn text(doc: &Document, d: &Dict, key: &[u8]) -> Option<String> {
    match doc.get_key(d, key) {
        Ok(Object::String(s)) => Some(String::from_utf8_lossy(&s.bytes).into_owned()),
        _ => None,
    }
}

/// (fully qualified name, page index of each widget) for every terminal
/// field, walking /Fields and checking /Parent links on the way.
fn fields(doc: &Document) -> Vec<(String, Vec<usize>)> {
    let pages: Vec<_> = doc.pages().unwrap().iter().map(|p| p.id).collect();
    let page_of = |w: &Dict| {
        pages
            .iter()
            .position(|p| Some(*p) == w.get(b"P").and_then(Object::as_ref_id))
            .unwrap()
    };
    let Object::Array(top) = doc.get_key(&acroform(doc), b"Fields").unwrap().clone() else {
        panic!()
    };
    let mut out = Vec::new();
    let mut stack: Vec<(Object, String, Option<quire_pdf::ObjId>)> = top
        .into_iter()
        .rev()
        .map(|f| (f, String::new(), None))
        .collect();
    while let Some((f, prefix, parent)) = stack.pop() {
        let d = doc.resolve(&f).unwrap().as_dict().unwrap().clone();
        assert_eq!(d.get(b"Parent").and_then(Object::as_ref_id), parent);
        let name = match text(doc, &d, b"T") {
            Some(t) if prefix.is_empty() => t,
            Some(t) => format!("{prefix}.{t}"),
            None => prefix.clone(),
        };
        let kids = match doc.get_key(&d, b"Kids") {
            Ok(Object::Array(k)) => k.clone(),
            _ => Vec::new(),
        };
        let fields_below = kids
            .iter()
            .any(|k| text(doc, doc.resolve(k).unwrap().as_dict().unwrap(), b"T").is_some());
        if fields_below {
            for k in kids.into_iter().rev() {
                stack.push((k, name.clone(), f.as_ref_id()));
            }
        } else {
            let widgets = if kids.is_empty() {
                vec![page_of(&d)]
            } else {
                kids.iter()
                    .map(|k| page_of(doc.resolve(k).unwrap().as_dict().unwrap()))
                    .collect()
            };
            out.push((name, widgets));
        }
    }
    out
}

fn widgets_on(doc: &Document, page: usize) -> usize {
    let p = &doc.pages().unwrap()[page];
    match doc.get_key(&p.dict, b"Annots") {
        Ok(Object::Array(a)) => a.len(),
        _ => 0,
    }
}

#[test]
fn form_carried_whole() {
    let a = open(form_doc("/Helv 0 Tf 0 g"));
    let m = merge(&[whole(&a)]).unwrap();
    let back = round_trip(&m);
    assert_eq!(
        fields(&back),
        vec![
            ("person.name".to_owned(), vec![0]),
            ("person.age".to_owned(), vec![1]),
            ("agree".to_owned(), vec![0, 1]),
        ]
    );
    let f = acroform(&back);
    assert_eq!(f.get(b"NeedAppearances"), Some(&Object::Bool(true)));
    assert_eq!(text(&back, &f, b"DA").as_deref(), Some("/Helv 0 Tf 0 g"));
    let dr = back.get_key(&f, b"DR").unwrap().as_dict().unwrap();
    assert!(
        back.get_key(dr, b"Font")
            .unwrap()
            .as_dict()
            .unwrap()
            .get(b"Helv")
            .is_some()
    );
    let Ok(Object::Array(co)) = back.get_key(&f, b"CO") else {
        panic!("CO missing")
    };
    assert_eq!(co.len(), 1);
    assert!(f.get(b"SigFlags").is_none() && f.get(b"XFA").is_none());
    assert!(!codes(&m).contains(&WarningCode::DroppedAcroform));
}

#[test]
fn form_pruned_to_selection() {
    let a = open(form_doc("/Helv 0 Tf 0 g"));
    let m = merge(&[MergeInput {
        doc: &a,
        pages: Some(&[0]),
    }])
    .unwrap();
    let back = round_trip(&m);
    assert_eq!(
        fields(&back),
        vec![
            ("person.name".to_owned(), vec![0]),
            ("agree".to_owned(), vec![0]),
        ]
    );
    assert_eq!(widgets_on(&back, 0), 2);
    // `age` was pruned, so the calculation order is empty and left out.
    assert!(acroform(&back).get(b"CO").is_none());
    // Only page 2 kept: `person` keeps just `age`.
    let m = merge(&[MergeInput {
        doc: &a,
        pages: Some(&[1]),
    }])
    .unwrap();
    assert_eq!(
        fields(&round_trip(&m)),
        vec![
            ("person.age".to_owned(), vec![0]),
            ("agree".to_owned(), vec![0]),
        ]
    );
}

#[test]
fn form_same_document_twice_renamed() {
    let a = open(form_doc("/Helv 0 Tf 0 g"));
    let m = merge(&[
        whole(&a),
        MergeInput {
            doc: &a,
            pages: Some(&[1]),
        },
    ])
    .unwrap();
    let back = round_trip(&m);
    assert_eq!(
        fields(&back),
        vec![
            ("person.name".to_owned(), vec![0]),
            ("person.age".to_owned(), vec![1]),
            ("agree".to_owned(), vec![0, 1]),
            ("person_2.age".to_owned(), vec![2]),
            ("agree_2".to_owned(), vec![2]),
        ]
    );
    assert!(codes(&m).contains(&WarningCode::RenamedFields));
    // Each copy has its own widget objects.
    let p = back.pages().unwrap();
    let annots = |i: usize| back.get_key(&p[i].dict, b"Annots").unwrap().clone();
    assert_ne!(annots(1), annots(2));
}

#[test]
fn form_clash_between_documents() {
    let a = open(form_doc("/Helv 0 Tf 0 g"));
    let b = open(form_doc("/Helv 12 Tf 1 0 0 rg"));
    let m = merge(&[whole(&a), whole(&b), whole(&b)]).unwrap();
    let back = round_trip(&m);
    let names: Vec<String> = fields(&back).into_iter().map(|(n, _)| n).collect();
    assert_eq!(
        names,
        [
            "person.name",
            "person.age",
            "agree",
            "person_2.name",
            "person_2.age",
            "agree_2",
            "person_3.name",
            "person_3.age",
            "agree_3",
        ]
    );
    // The form keeps the first input's /DA; later roots carry their own.
    let f = acroform(&back);
    assert_eq!(text(&back, &f, b"DA").as_deref(), Some("/Helv 0 Tf 0 g"));
    let Object::Array(top) = back.get_key(&f, b"Fields").unwrap().clone() else {
        panic!()
    };
    let da = |i: usize| {
        text(
            &back,
            back.resolve(&top[i]).unwrap().as_dict().unwrap(),
            b"DA",
        )
    };
    assert_eq!(da(0), None);
    assert_eq!(da(2).as_deref(), Some("/Helv 12 Tf 1 0 0 rg"));
    assert_eq!(da(5).as_deref(), Some("/Helv 12 Tf 1 0 0 rg"));
}

#[test]
fn form_merged_with_formless_document() {
    let a = open(corpus("objstm.pdf"));
    let b = open(form_doc("/Helv 0 Tf 0 g"));
    let m = merge(&[whole(&a), whole(&b)]).unwrap();
    let back = round_trip(&m);
    assert_eq!(fields(&back).len(), 3);
    assert!(!codes(&m).contains(&WarningCode::RenamedFields));
}

#[test]
fn form_kid_without_parent_link_kept() {
    // The field lists the widget in /Kids, but the widget has no /Parent.
    let a = open(build(&[
        "<</Type /Catalog /Pages 2 0 R /AcroForm <</Fields [4 0 R]>>>>",
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200]>>",
        "<</Type /Page /Parent 2 0 R /Annots [5 0 R]>>",
        "<</T (r) /FT /Btn /Kids [5 0 R]>>",
        "<</Type /Annot /Subtype /Widget /Rect [0 0 1 1]>>",
    ]));
    let back = round_trip(&merge(&[whole(&a)]).unwrap());
    let f = acroform(&back);
    let Object::Array(top) = back.get_key(&f, b"Fields").unwrap().clone() else {
        panic!()
    };
    assert_eq!(top.len(), 1);
    let root = back.resolve(&top[0]).unwrap().as_dict().unwrap();
    let Ok(Object::Array(kids)) = back.get_key(root, b"Kids") else {
        panic!("kids pruned")
    };
    let page = &back.pages().unwrap()[0];
    let Ok(Object::Array(annots)) = back.get_key(&page.dict, b"Annots") else {
        panic!()
    };
    assert_eq!(kids, annots, "the page's widget is the field's kid");
}

// ---- Attachments (D26) ----

/// One page; attachment `a.txt` (content `body`) and document JavaScript.
fn attached(body: &str) -> Vec<u8> {
    build(&[
        "<</Type /Catalog /Pages 2 0 R /Names <</EmbeddedFiles 4 0 R /JavaScript <</Names []>>>>>>",
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200]>>",
        "<</Type /Page /Parent 2 0 R>>",
        "<</Names [(a.txt) 5 0 R]>>",
        "<</Type /Filespec /F (a.txt) /UF (a.txt) /EF <</F 6 0 R>>>>",
        &format!(
            "<</Type /EmbeddedFile /Length {}>>\nstream\n{body}\nendstream",
            body.len()
        ),
    ])
}

/// (name, embedded file content) of every attachment.
fn attachments(doc: &Document) -> Vec<(String, Vec<u8>)> {
    let names = doc
        .get_key(doc.catalog().unwrap(), b"Names")
        .unwrap()
        .as_dict()
        .unwrap();
    let tree = doc
        .get_key(names, b"EmbeddedFiles")
        .unwrap()
        .as_dict()
        .unwrap();
    let Ok(Object::Array(pairs)) = doc.get_key(tree, b"Names") else {
        panic!("expected one leaf")
    };
    pairs
        .chunks(2)
        .map(|kv| {
            let Object::String(k) = &kv[0] else { panic!() };
            let spec = doc.resolve(&kv[1]).unwrap().as_dict().unwrap();
            let ef = doc.get_key(spec, b"EF").unwrap().as_dict().unwrap();
            let Object::Stream(s) = doc.get_key(ef, b"F").unwrap() else {
                panic!()
            };
            (
                String::from_utf8_lossy(&k.bytes).into_owned(),
                doc.decoded(s).unwrap(),
            )
        })
        .collect()
}

#[test]
fn attachments_carried_and_renamed() {
    let a = open(attached("one"));
    let b = open(attached("two"));
    let m = merge(&[whole(&a), whole(&b)]).unwrap();
    let back = round_trip(&m);
    assert_eq!(
        attachments(&back),
        vec![
            ("a.txt".to_owned(), b"one".to_vec()),
            ("a.txt_2".to_owned(), b"two".to_vec()),
        ]
    );
    let c = codes(&m);
    assert!(c.contains(&WarningCode::RenamedAttachments), "{c:?}");
    // JavaScript is still dropped, with its notice naming it.
    let warnings = m.warnings();
    let js = warnings
        .iter()
        .find(|w| w.code == WarningCode::DroppedNames)
        .unwrap();
    assert!(js.msg.contains("JavaScript") && !js.msg.contains("EmbeddedFiles"));
}

#[test]
fn attachments_once_per_source() {
    let a = open(attached("one"));
    let m = merge(&[whole(&a), whole(&a)]).unwrap();
    let back = round_trip(&m);
    assert_eq!(
        attachments(&back),
        vec![("a.txt".to_owned(), b"one".to_vec())]
    );
    assert!(!codes(&m).contains(&WarningCode::RenamedAttachments));
}

#[test]
fn signed_fields_are_cleared() {
    let w = "/Type /Annot /Subtype /Widget /Rect [10 10 100 40] /P 3 0 R";
    let a = open(build(&[
        "<</Type /Catalog /Pages 2 0 R /AcroForm <</Fields [4 0 R 5 0 R 7 0 R] /SigFlags 3>> /Perms <</DocMDP 6 0 R>>>>",
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200]>>",
        "<</Type /Page /Parent 2 0 R /Annots [4 0 R 5 0 R 8 0 R]>>",
        &format!("<<{w} /FT /Sig /T (signed) /V 6 0 R /AP <</N 9 0 R>>>>"),
        &format!("<<{w} /FT /Sig /T (empty) /AP <</N 9 0 R>>>>"),
        "<</Type /Sig /Filter /Adobe.PPKLite /Contents <00>>>",
        "<</FT /Sig /T (parent) /V 6 0 R /Kids [8 0 R]>>",
        &format!("<<{w} /Parent 7 0 R /AP <</N 9 0 R>>>>"),
        "<</Type /XObject /Subtype /Form /BBox [0 0 90 30] /Length 0>>\nstream\n\nendstream",
    ]));
    let m = merge(&[whole(&a)]).unwrap();
    assert!(codes(&m).contains(&WarningCode::ClearedSignatures));
    let back = round_trip(&m);
    assert!(back.catalog().unwrap().get(b"Perms").is_none());
    let f = acroform(&back);
    assert!(f.get(b"SigFlags").is_none());
    let info: Vec<(String, Vec<String>)> = back
        .fields()
        .unwrap()
        .into_iter()
        .map(|f| (f.name, f.value))
        .collect();
    assert_eq!(
        info,
        [
            ("signed".to_owned(), vec![]),
            ("empty".to_owned(), vec![]),
            ("parent".to_owned(), vec![])
        ]
    );
    let p = &back.pages().unwrap()[0];
    let Object::Array(annots) = back.get_key(&p.dict, b"Annots").unwrap() else {
        panic!()
    };
    let has_ap: Vec<bool> = annots
        .iter()
        .map(|x| {
            back.resolve(x)
                .unwrap()
                .as_dict()
                .unwrap()
                .get(b"AP")
                .is_some()
        })
        .collect();
    assert_eq!(has_ap, [false, true, false]);
}

/// Two tagged pages: Document → [P (page 1, MCID 0), P (page 2, MCID 0 +
/// MCR 1), Link (OBJR → annotation on page 1), Figure (MCR on page 2)].
fn tagged() -> Vec<u8> {
    build(&[
        "<</Type /Catalog /Pages 2 0 R /StructTreeRoot 5 0 R /MarkInfo <</Marked true>>>>",
        "<</Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 200 200]>>",
        "<</Type /Page /Parent 2 0 R /StructParents 0 /Annots [11 0 R]>>",
        "<</Type /Page /Parent 2 0 R /StructParents 2>>",
        "<</Type /StructTreeRoot /K [6 0 R] /ParentTree 12 0 R /ParentTreeNextKey 3 /RoleMap <</Custom /P>>>>",
        "<</Type /StructElem /S /Document /P 5 0 R /K [7 0 R 8 0 R 9 0 R 10 0 R]>>",
        "<</Type /StructElem /S /P /P 6 0 R /Pg 3 0 R /K 0>>",
        "<</Type /StructElem /S /Custom /P 6 0 R /Pg 4 0 R /K [0 <</Type /MCR /MCID 1>>]>>",
        "<</Type /StructElem /S /Link /P 6 0 R /K <</Type /OBJR /Obj 11 0 R /Pg 3 0 R>>>>",
        "<</Type /StructElem /S /Figure /P 6 0 R /K <</Type /MCR /Pg 4 0 R /MCID 2>>>>",
        "<</Type /Annot /Subtype /Link /Rect [0 0 10 10] /StructParent 1 /A <</S /URI /URI (https://example.com)>>>>",
        "<</Nums [0 [7 0 R] 1 9 0 R 2 [8 0 R 8 0 R 10 0 R]]>>",
    ])
}

fn struct_root(doc: &Document) -> Dict {
    doc.get_key(doc.catalog().unwrap(), b"StructTreeRoot")
        .unwrap()
        .as_dict()
        .unwrap()
        .clone()
}

/// Element types below `d`, depth first.
fn elems(doc: &Document, d: &Dict) -> Vec<String> {
    let mut out = Vec::new();
    let k = match doc.get_key(d, b"K") {
        Ok(Object::Array(a)) => a.clone(),
        Ok(o) => vec![o.clone()],
        Err(_) => Vec::new(),
    };
    for x in k {
        if let Ok(Object::Dict(c)) = doc.resolve(&x)
            && let Some(s) = c.get(b"S").and_then(Object::as_name)
        {
            out.push(String::from_utf8_lossy(s).into_owned());
            out.extend(elems(doc, c));
        }
    }
    out
}

fn parent_tree_keys(doc: &Document, root: &Dict) -> Vec<i64> {
    let pt = doc.get_key(root, b"ParentTree").unwrap().as_dict().unwrap();
    let Ok(Object::Array(n)) = doc.get_key(pt, b"Nums") else {
        panic!()
    };
    n.iter()
        .step_by(2)
        .map(|k| match k {
            Object::Integer(i) => *i,
            _ => panic!(),
        })
        .collect()
}

fn struct_parents(doc: &Document) -> Vec<Option<i64>> {
    doc.pages()
        .unwrap()
        .iter()
        .map(|p| match p.dict.get(b"StructParents") {
            Some(Object::Integer(i)) => Some(*i),
            _ => None,
        })
        .collect()
}

#[test]
fn struct_tree_carried_whole() {
    let a = open(tagged());
    let m = merge(&[whole(&a)]).unwrap();
    assert!(!codes(&m).contains(&WarningCode::DroppedStructTree));
    let back = round_trip(&m);
    let root = struct_root(&back);
    assert_eq!(
        elems(&back, &root),
        ["Document", "P", "Custom", "Link", "Figure"]
    );
    assert_eq!(parent_tree_keys(&back, &root), [0, 1, 2]);
    assert_eq!(root.get(b"ParentTreeNextKey"), Some(&Object::Integer(3)));
    assert_eq!(struct_parents(&back), [Some(0), Some(2)]);
    let p = &back.pages().unwrap()[0];
    let Object::Array(annots) = back.get_key(&p.dict, b"Annots").unwrap() else {
        panic!()
    };
    let annot = back.resolve(&annots[0]).unwrap().as_dict().unwrap();
    assert_eq!(annot.get(b"StructParent"), Some(&Object::Integer(1)));
    // The document element's parent is the new root.
    let Object::Array(k) = root.get(b"K").unwrap() else {
        panic!()
    };
    let doc_elem = back.resolve(&k[0]).unwrap().as_dict().unwrap();
    let cat = back.catalog().unwrap();
    assert_eq!(doc_elem.get(b"P"), cat.get(b"StructTreeRoot"));
    let mi = back.get_key(cat, b"MarkInfo").unwrap().as_dict().unwrap();
    assert_eq!(mi.get(b"Marked"), Some(&Object::Bool(true)));
    assert!(
        back.get_key(&root, b"RoleMap")
            .unwrap()
            .as_dict()
            .unwrap()
            .get(b"Custom")
            .is_some()
    );
}

#[test]
fn struct_tree_pruned_to_selection() {
    let a = open(tagged());
    let m = merge(&[MergeInput {
        doc: &a,
        pages: Some(&[1]),
    }])
    .unwrap();
    let back = round_trip(&m);
    let root = struct_root(&back);
    assert_eq!(elems(&back, &root), ["Document", "Custom", "Figure"]);
    assert_eq!(parent_tree_keys(&back, &root), [0]);
    assert_eq!(struct_parents(&back), [Some(0)]);
}

#[test]
fn struct_tree_drops_tags_of_dropped_links() {
    // `tagged()` with its link pointing inside the file, at page 2. With
    // page 1 alone the link is dropped (its target isn't in the output),
    // so its `Link` element, whose only content is the link, goes too,
    // and so does its parent-tree entry (D160).
    let src = String::from_utf8_lossy(&tagged()).replace(
        "/A <</S /URI /URI (https://example.com)>>",
        "/Dest [4 0 R /Fit]",
    );
    let a = open(src.into_bytes());
    let m = merge(&[MergeInput {
        doc: &a,
        pages: Some(&[0]),
    }])
    .unwrap();
    assert!(codes(&m).contains(&WarningCode::DroppedLinks));
    let back = round_trip(&m);
    let root = struct_root(&back);
    assert_eq!(elems(&back, &root), ["Document", "P"]);
    assert_eq!(parent_tree_keys(&back, &root), [0]);
    // With both pages the link is kept, and its element with it.
    let m = merge(&[whole(&a)]).unwrap();
    let back = round_trip(&m);
    let root = struct_root(&back);
    assert_eq!(
        elems(&back, &root),
        ["Document", "P", "Custom", "Link", "Figure"]
    );
}

#[test]
fn struct_tree_keeps_rows_of_empty_cells() {
    // A table row whose only cell is empty: the row has no
    // content, like an empty element, and is kept beside its siblings, by
    // the first merge and by later ones, which use the cached index (D139).
    let a = open(build(&[
        "<</Type /Catalog /Pages 2 0 R /StructTreeRoot 5 0 R /MarkInfo <</Marked true>>>>",
        "<</Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 200 200]>>",
        "<</Type /Page /Parent 2 0 R /StructParents 0>>",
        "<</Type /Page /Parent 2 0 R /StructParents 1>>",
        "<</Type /StructTreeRoot /K [6 0 R] /ParentTree 11 0 R /ParentTreeNextKey 2>>",
        "<</Type /StructElem /S /Document /P 5 0 R /K [7 0 R 8 0 R 9 0 R]>>",
        "<</Type /StructElem /S /P /P 6 0 R /Pg 3 0 R /K 0>>",
        "<</Type /StructElem /S /TR /P 6 0 R /K [10 0 R]>>",
        "<</Type /StructElem /S /P /P 6 0 R /Pg 4 0 R /K 0>>",
        "<</Type /StructElem /S /TD /P 8 0 R /K []>>",
        "<</Nums [0 [7 0 R] 1 [9 0 R]]>>",
    ]));
    for _ in 0..2 {
        let m = merge(&[MergeInput {
            doc: &a,
            pages: Some(&[0]),
        }])
        .unwrap();
        let back = round_trip(&m);
        assert_eq!(
            elems(&back, &struct_root(&back)),
            ["Document", "P", "TR", "TD"]
        );
    }
}

#[test]
fn struct_tree_without_parent_tree_gets_none() {
    // Against the spec, but common: a tree with no `/ParentTree`. Readers
    // then find a page's elements by walking the tree, which an empty
    // parent tree in the output would stop.
    let a = open(build(&[
        "<</Type /Catalog /Pages 2 0 R /StructTreeRoot 5 0 R>>",
        "<</Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 200 200]>>",
        "<</Type /Page /Parent 2 0 R>>",
        "<</Type /Page /Parent 2 0 R>>",
        "<</Type /StructTreeRoot /K 6 0 R>>",
        "<</Type /StructElem /S /Document /P 5 0 R /K [7 0 R]>>",
        "<</Type /StructElem /S /P /P 6 0 R /Pg 3 0 R /K 0>>",
    ]));
    let back = round_trip(&merge(&[whole(&a)]).unwrap());
    let root = struct_root(&back);
    assert_eq!(elems(&back, &root), ["Document", "P"]);
    assert!(root.get(b"ParentTree").is_none());
    assert!(root.get(b"ParentTreeNextKey").is_none());
}

#[test]
fn struct_tree_page_twice_links_first_copy() {
    // A page selected twice: each copy has its own link annotation, and
    // only the first copy is tagged, so the `Link` element's `/OBJR` names
    // the first copy's annotation, and only that one has a `/StructParent`.
    let a = open(tagged());
    let m = merge(&[MergeInput {
        doc: &a,
        pages: Some(&[0, 0]),
    }])
    .unwrap();
    let back = round_trip(&m);
    let pages = back.pages().unwrap();
    let annot = |i: usize| {
        let Ok(Object::Array(a)) = back.get_key(&pages[i].dict, b"Annots") else {
            panic!()
        };
        a[0].as_ref_id().unwrap()
    };
    let (first, second) = (annot(0), annot(1));
    assert_ne!(first, second);
    let root = struct_root(&back);
    let Object::Array(k) = root.get(b"K").unwrap() else {
        panic!()
    };
    let doc_elem = back.resolve(&k[0]).unwrap().as_dict().unwrap();
    let Ok(Object::Array(kids)) = back.get_key(doc_elem, b"K") else {
        panic!()
    };
    let link = kids
        .iter()
        .filter_map(|x| back.resolve(x).ok()?.as_dict())
        .find(|d| d.get(b"S").and_then(Object::as_name) == Some(b"Link"))
        .unwrap();
    let objr = back.get_key(link, b"K").unwrap().as_dict().unwrap();
    assert_eq!(objr.get(b"Obj").and_then(Object::as_ref_id), Some(first));
    let sp = |id| {
        back.get(id)
            .unwrap()
            .as_dict()
            .unwrap()
            .get(b"StructParent")
            .cloned()
    };
    assert_eq!(sp(first), Some(Object::Integer(1)));
    assert_eq!(sp(second), None);
}

#[test]
fn struct_parent_without_entry_is_dropped() {
    // An annotation whose `/StructParent` has no parent-tree entry (a
    // broken source, or an untagged one) loses it: kept, it would name
    // whatever entry the output gives that key. Here the untagged second
    // input's link says 0, the first input's page key.
    let a = open(tagged());
    let b = open(build(&[
        "<</Type /Catalog /Pages 2 0 R>>",
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200]>>",
        "<</Type /Page /Parent 2 0 R /Annots [4 0 R]>>",
        "<</Type /Annot /Subtype /Link /Rect [0 0 10 10] /StructParent 0 /A <</S /URI /URI (https://example.com)>>>>",
    ]));
    let back = round_trip(&merge(&[whole(&a), whole(&b)]).unwrap());
    let pages = back.pages().unwrap();
    let Ok(Object::Array(annots)) = back.get_key(&pages[2].dict, b"Annots") else {
        panic!()
    };
    let annot = back.resolve(&annots[0]).unwrap().as_dict().unwrap();
    assert_eq!(annot.get(b"StructParent"), None);
    // The tagged input's link keeps its new key.
    let Ok(Object::Array(annots)) = back.get_key(&pages[0].dict, b"Annots") else {
        panic!()
    };
    let annot = back.resolve(&annots[0]).unwrap().as_dict().unwrap();
    assert_eq!(annot.get(b"StructParent"), Some(&Object::Integer(1)));
}

/// `tagged()` with a form XObject on page 2 whose own `/StructParent`
/// (key 3) names the `Figure`; untagged without the catalog's tree.
fn tagged_xobject(tagged: bool) -> Document {
    let cat = if tagged {
        "<</Type /Catalog /Pages 2 0 R /StructTreeRoot 5 0 R>>"
    } else {
        "<</Type /Catalog /Pages 2 0 R>>"
    };
    open(build(&[
        cat,
        "<</Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 200 200]>>",
        "<</Type /Page /Parent 2 0 R /StructParents 0>>",
        "<</Type /Page /Parent 2 0 R /StructParents 2 /Resources <</XObject <</X1 11 0 R>>>>>>",
        "<</Type /StructTreeRoot /K [6 0 R] /ParentTree 12 0 R /ParentTreeNextKey 4>>",
        "<</Type /StructElem /S /Document /P 5 0 R /K [7 0 R 8 0 R 10 0 R]>>",
        "<</Type /StructElem /S /P /P 6 0 R /Pg 3 0 R /K 0>>",
        "<</Type /StructElem /S /Custom /P 6 0 R /Pg 4 0 R /K [0 1]>>",
        "null",
        "<</Type /StructElem /S /Figure /P 6 0 R /K <</Type /MCR /Pg 4 0 R /MCID 2>>>>",
        "<</Type /XObject /Subtype /Form /BBox [0 0 10 10] /StructParent 3 /Length 0>>\nstream\n\nendstream",
        "<</Nums [0 [7 0 R] 2 [8 0 R 8 0 R 10 0 R] 3 10 0 R]>>",
    ]))
}

fn xobject_struct_parent(doc: &Document) -> Option<Object> {
    let page = &doc.pages().unwrap()[0];
    let res = doc
        .get_key(&page.dict, b"Resources")
        .unwrap()
        .as_dict()
        .unwrap();
    let xo = doc.get_key(res, b"XObject").unwrap().as_dict().unwrap();
    let Ok(Object::Stream(s)) = doc.get_key(xo, b"X1") else {
        panic!()
    };
    s.dict.get(b"StructParent").cloned()
}

#[test]
fn struct_parent_of_xobject_rekeyed() {
    // The XObject gets a new key after its page's, with its entry.
    let page2 = |a: &Document| {
        round_trip(
            &merge(&[MergeInput {
                doc: a,
                pages: Some(&[1]),
            }])
            .unwrap(),
        )
    };
    let back = page2(&tagged_xobject(true));
    let root = struct_root(&back);
    assert_eq!(parent_tree_keys(&back, &root), [0, 1]);
    assert_eq!(xobject_struct_parent(&back), Some(Object::Integer(1)));
    let pt = back
        .get_key(&root, b"ParentTree")
        .unwrap()
        .as_dict()
        .unwrap();
    let Ok(Object::Array(n)) = back.get_key(pt, b"Nums") else {
        panic!()
    };
    let fig = back.resolve(&n[3]).unwrap().as_dict().unwrap();
    assert_eq!(
        fig.get(b"S").and_then(Object::as_name),
        Some(&b"Figure"[..])
    );
    // Untagged, the key has no entry to name: it goes.
    let back = page2(&tagged_xobject(false));
    assert_eq!(xobject_struct_parent(&back), None);
}

/// `tagged()` plus a content-free element (`Note`) and a reference from
/// page 1's annotation to page 2's `Figure`.
fn tagged_split() -> Vec<u8> {
    build(&[
        "<</Type /Catalog /Pages 2 0 R /StructTreeRoot 5 0 R /MarkInfo <</Marked true>>>>",
        "<</Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 200 200]>>",
        "<</Type /Page /Parent 2 0 R /StructParents 0 /Annots [11 0 R]>>",
        "<</Type /Page /Parent 2 0 R /StructParents 2>>",
        "<</Type /StructTreeRoot /K [6 0 R] /ParentTree 12 0 R /ParentTreeNextKey 3>>",
        "<</Type /StructElem /S /Document /P 5 0 R /K [7 0 R 8 0 R 9 0 R 10 0 R 13 0 R]>>",
        "<</Type /StructElem /S /P /P 6 0 R /Pg 3 0 R /K 0>>",
        "<</Type /StructElem /S /Custom /P 6 0 R /Pg 4 0 R /K [0 <</Type /MCR /MCID 1>>]>>",
        "<</Type /StructElem /S /Link /P 6 0 R /K <</Type /OBJR /Obj 11 0 R /Pg 3 0 R>>>>",
        "<</Type /StructElem /S /Figure /P 6 0 R /K <</Type /MCR /Pg 4 0 R /MCID 2>>>>",
        "<</Type /Annot /Subtype /Link /Rect [0 0 10 10] /StructParent 1 /Extra 10 0 R>>",
        "<</Nums [0 [7 0 R] 1 9 0 R 2 [8 0 R 8 0 R 10 0 R]]>>",
        "<</Type /StructElem /S /Note /P 6 0 R>>",
    ])
}

/// Splitting page by page from one open document (the first merge walks
/// the whole tree, later ones use its cached index, D139): each page keeps
/// only its own elements (and content-free ones beside them), and elements
/// of other pages become null.
#[test]
fn struct_tree_split_page_by_page() {
    let a = open(tagged_split());
    let mut got = Vec::new();
    for i in [0, 1, 0, 1] {
        let m = merge(&[MergeInput {
            doc: &a,
            pages: Some(&[i]),
        }])
        .unwrap();
        let back = round_trip(&m);
        got.push(elems(&back, &struct_root(&back)));
        if i == 0 {
            let p = &back.pages().unwrap()[0];
            let Object::Array(annots) = back.get_key(&p.dict, b"Annots").unwrap() else {
                panic!()
            };
            let annot = back.resolve(&annots[0]).unwrap().as_dict().unwrap();
            assert_eq!(back.get_key(annot, b"Extra").ok(), Some(&Object::Null));
        }
    }
    for (n, page) in got.iter().enumerate() {
        let want: &[&str] = if n % 2 == 0 {
            &["Document", "P", "Link", "Note"]
        } else {
            &["Document", "Custom", "Figure", "Note"]
        };
        assert_eq!(page, want, "merge {n}");
    }
}

/// A tagged file whose elements need no pruning when every page is kept,
/// except one `/Pg` that names an object outside the page tree (an orphan
/// page): `Sect` (page 13, its kid is on page 2), `P` (an indirect `/K`
/// array of MCIDs on page 1) and `P` on page 2.
fn tagged_loose() -> Vec<u8> {
    build(&[
        "<</Type /Catalog /Pages 2 0 R /StructTreeRoot 5 0 R /MarkInfo <</Marked true>>>>",
        "<</Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 200 200]>>",
        "<</Type /Page /Parent 2 0 R /StructParents 0>>",
        "<</Type /Page /Parent 2 0 R /StructParents 1>>",
        "<</Type /StructTreeRoot /K [6 0 R] /ParentTree 12 0 R /ParentTreeNextKey 2>>",
        "<</Type /StructElem /S /Document /P 5 0 R /K [7 0 R 8 0 R]>>",
        "<</Type /StructElem /S /Sect /P 6 0 R /Pg 13 0 R /K [9 0 R]>>",
        "<</Type /StructElem /S /P /P 6 0 R /Pg 3 0 R /K 14 0 R>>",
        "<</Type /StructElem /S /P /P 7 0 R /Pg 4 0 R /K 0>>",
        "null",
        "null",
        "<</Nums [0 [8 0 R 8 0 R] 1 [9 0 R]]>>",
        "<</Type /Page /Parent 2 0 R>>",
        "[0 1]",
    ])
}

/// Elements of a tagged document by type (`S`), in depth-first order.
fn elem_dicts(doc: &Document) -> Vec<Dict> {
    fn walk(doc: &Document, d: &Dict, out: &mut Vec<Dict>) {
        let k = match d.get(b"K") {
            Some(Object::Array(a)) => a.clone(),
            Some(o) => vec![o.clone()],
            None => Vec::new(),
        };
        for x in k {
            if let Ok(Object::Dict(c)) = doc.resolve(&x)
                && c.get(b"S").is_some()
            {
                out.push(c.clone());
                walk(doc, c, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(doc, &struct_root(doc), &mut out);
    out
}

/// Pruning that changes nothing leaves an element as it is, and one that
/// changes only its `/Pg` drops just that, in a merge that keeps every
/// page (D181): `/K` given as a reference to an array is written inline
/// (as it always was), a `/Pg` outside the page tree goes, the rest stays.
#[test]
fn struct_tree_whole_merge_prunes_only_what_it_must() {
    let a = open(tagged_loose());
    for _ in 0..2 {
        let m = merge(&[whole(&a), whole(&a)]).unwrap();
        let back = round_trip(&m);
        let els = elem_dicts(&back);
        let types: Vec<_> = els
            .iter()
            .map(|d| {
                String::from_utf8_lossy(d.get(b"S").and_then(Object::as_name).unwrap()).into_owned()
            })
            .collect();
        assert_eq!(
            types,
            ["Document", "Sect", "P", "P", "Document", "Sect", "P", "P"]
        );
        // Sect: orphan page gone, kid kept.
        assert!(els[1].get(b"Pg").is_none());
        assert!(matches!(els[1].get(b"K"), Some(Object::Array(k)) if k.len() == 1));
        // The P under Sect, on page 2, is as it was.
        assert_eq!(els[2].get(b"K"), Some(&Object::Integer(0)));
        // The other P: its indirect /K array is inline, its page kept.
        assert_eq!(
            els[3].get(b"K"),
            Some(&Object::Array(vec![Object::Integer(0), Object::Integer(1)]))
        );
        assert!(els[3].get(b"Pg").is_some());
        let root = struct_root(&back);
        assert_eq!(parent_tree_keys(&back, &root), [0, 1, 2, 3]);
    }
}

/// Whole-document merges don't build the structure index (they would skip
/// nothing), and don't count towards the second merge that does (D139,
/// D181): a split after any number of them still prunes each page right.
#[test]
fn struct_tree_split_after_whole_merges() {
    let a = open(tagged_split());
    for _ in 0..3 {
        let m = merge(&[whole(&a), whole(&a)]).unwrap();
        let back = round_trip(&m);
        assert_eq!(
            elems(&back, &struct_root(&back)),
            [
                "Document", "P", "Custom", "Link", "Figure", "Note", "Document", "P", "Custom",
                "Link", "Figure", "Note"
            ]
        );
    }
    for i in [0, 1, 0, 1] {
        let m = merge(&[MergeInput {
            doc: &a,
            pages: Some(&[i]),
        }])
        .unwrap();
        let back = round_trip(&m);
        let want: &[&str] = if i == 0 {
            &["Document", "P", "Link", "Note"]
        } else {
            &["Document", "Custom", "Figure", "Note"]
        };
        assert_eq!(elems(&back, &struct_root(&back)), want, "page {i}");
    }
}

#[test]
fn struct_trees_of_several_inputs() {
    let a = open(tagged());
    let plain = open(linked());
    let m = merge(&[
        whole(&a),
        MergeInput {
            doc: &a,
            pages: Some(&[0, 0]),
        },
        whole(&plain),
    ])
    .unwrap();
    let back = round_trip(&m);
    let root = struct_root(&back);
    assert_eq!(
        elems(&back, &root),
        [
            "Document", "P", "Custom", "Link", "Figure", "Document", "P", "Link"
        ]
    );
    let Object::Array(k) = root.get(b"K").unwrap() else {
        panic!()
    };
    assert_ne!(k[0], k[1], "each input gets its own element copies");
    assert_eq!(parent_tree_keys(&back, &root), [0, 1, 2, 3, 4]);
    // Page 0 of the second input appears twice; only its first copy is tagged.
    let sp = struct_parents(&back);
    assert_eq!(&sp[..4], [Some(0), Some(2), Some(3), None]);
    // Not every input is tagged.
    assert!(back.catalog().unwrap().get(b"MarkInfo").is_none());
}

fn drop_tree() -> MergeOptions {
    let mut o = MergeOptions::default();
    o.drop_structure_tree = true;
    o
}

/// Every place the structure tree or a key into it could be left in `doc`:
/// the catalog's keys, and any object with a `/StructParent(s)` key or
/// shaped like a structure element or a parent-tree node.
fn struct_leftovers(doc: &Document) -> Vec<String> {
    let mut found = Vec::new();
    let cat = doc.catalog().unwrap();
    for key in ["StructTreeRoot", "MarkInfo"] {
        if cat.get(key.as_bytes()).is_some() {
            found.push(format!("catalog /{key}"));
        }
    }
    for id in doc.object_ids() {
        let d = match doc.get(id).unwrap() {
            Object::Dict(d) => d,
            Object::Stream(s) => &s.dict,
            _ => continue,
        };
        for key in ["StructParent", "StructParents", "ParentTree", "RoleMap"] {
            if d.get(key.as_bytes()).is_some() {
                found.push(format!("{id:?} /{key}"));
            }
        }
        let is_elem = d.get(b"S").is_some()
            && d.get(b"P").is_some()
            && (d.get(b"K").is_some() || d.get(b"Pg").is_some());
        let ty = d.get(b"Type").and_then(Object::as_name);
        if is_elem
            || matches!(
                ty,
                Some(b"StructTreeRoot" | b"StructElem" | b"OBJR" | b"MCR")
            )
        {
            found.push(format!("{id:?} structure element"));
        }
    }
    found
}

#[test]
fn drop_structure_tree_leaves_nothing_of_it() {
    let a = open(tagged());
    // Default: the tree is there (and the checker sees it).
    let kept = round_trip(&merge(&[whole(&a), whole(&a)]).unwrap());
    assert!(!struct_leftovers(&kept).is_empty());
    let m = merge_with(&[whole(&a), whole(&a)], &drop_tree()).unwrap();
    assert!(codes(&m).is_empty(), "{:?}", codes(&m));
    let back = round_trip(&m);
    assert_eq!(back.pages().unwrap().len(), 4);
    assert_eq!(struct_leftovers(&back), Vec::<String>::new());
    // The annotations are still there, without their key.
    let p = &back.pages().unwrap()[0];
    let Object::Array(annots) = back.get_key(&p.dict, b"Annots").unwrap() else {
        panic!()
    };
    let annot = back.resolve(&annots[0]).unwrap().as_dict().unwrap();
    assert!(annot.get(b"A").is_some());
    assert!(annot.get(b"StructParent").is_none());
}

#[test]
fn drop_structure_tree_drops_xobject_keys() {
    let a = tagged_xobject(true);
    let m = merge_with(
        &[MergeInput {
            doc: &a,
            pages: Some(&[1]),
        }],
        &drop_tree(),
    )
    .unwrap();
    let back = round_trip(&m);
    assert_eq!(xobject_struct_parent(&back), None);
    assert_eq!(struct_leftovers(&back), Vec::<String>::new());
    // Selecting every page of a file merged twice leaves none either.
    let m = merge_with(&[whole(&a), whole(&a)], &drop_tree()).unwrap();
    assert_eq!(struct_leftovers(&round_trip(&m)), Vec::<String>::new());
}

#[test]
fn drop_structure_tree_does_not_warn_about_an_unreadable_tree() {
    let bad = open(build(&[
        "<</Type /Catalog /Pages 2 0 R /StructTreeRoot 9 0 R /MarkInfo <</Marked true>>>>",
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100]>>",
        "<</Type /Page /Parent 2 0 R /StructParents 0>>",
    ]));
    let m = merge(&[whole(&bad)]).unwrap();
    assert!(codes(&m).contains(&WarningCode::DroppedStructTree));
    let m = merge_with(&[whole(&bad)], &drop_tree()).unwrap();
    assert!(codes(&m).is_empty(), "{:?}", codes(&m));
    assert_eq!(struct_leftovers(&round_trip(&m)), Vec::<String>::new());
}

#[test]
fn drop_structure_tree_default_is_off() {
    assert!(!MergeOptions::default().drop_structure_tree);
    // An explicit false is the same merge, byte for byte.
    let a = open(tagged());
    let mut o = MergeOptions::default();
    o.drop_structure_tree = false;
    assert_eq!(
        merge(&[whole(&a)])
            .unwrap()
            .save(&SaveOptions::default())
            .unwrap(),
        merge_with(&[whole(&a)], &o)
            .unwrap()
            .save(&SaveOptions::default())
            .unwrap()
    );
}

/// A two-page file without an outline.
fn plain() -> Vec<u8> {
    build(&[
        "<</Type /Catalog /Pages 2 0 R>>",
        "<</Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 100 100]>>",
        "<</Type /Page /Parent 2 0 R>>",
        "<</Type /Page /Parent 2 0 R>>",
    ])
}

fn bookmarks(titles: &[Option<&str>]) -> MergeOptions {
    let mut o = MergeOptions::default();
    o.bookmarks = true;
    o.titles = titles.iter().map(|t| t.map(str::to_owned)).collect();
    o
}

#[test]
fn bookmark_per_input_wraps_its_outline() {
    let a = open(navigated());
    let b = open(plain());
    let mut c = open(plain());
    c.set_metadata(&Metadata {
        title: Some("From metadata".into()),
        ..Metadata::default()
    })
    .unwrap();
    let d = open(plain());
    let m = merge_with(
        &[whole(&a), whole(&b), whole(&c), whole(&d)],
        &bookmarks(&[Some("a.pdf"), Some("Café 日本"), None, Some("  ")]),
    )
    .unwrap();
    let back = round_trip(&m);
    let pages: Vec<_> = back.pages().unwrap().iter().map(|p| p.id).collect();
    assert_eq!(pages.len(), 9);
    let root = outline_root(&back);
    let top = outline_items(&back, &root);
    let titles: Vec<_> = top.iter().map(|(t, _)| t.clone()).collect();
    assert_eq!(titles[0], "a.pdf");
    assert_eq!(titles[2], "From metadata", "metadata title as fallback");
    assert_eq!(titles[3], "Document 4", "blank title falls back");
    // Non-Latin titles are UTF-16BE with a byte-order mark.
    let Some(Object::String(s)) = top[1].1.get(b"Title") else {
        panic!()
    };
    assert_eq!(&s.bytes[..2], &[0xFE, 0xFF]);
    // Each points at its input's first page.
    for (item, page) in top.iter().zip([0, 3, 5, 7]) {
        assert_eq!(dest_page(&back, &item.1), Some(pages[page]), "{}", item.0);
    }
    // The first input's outline sits under its item, closed, with parents
    // and siblings rewired.
    let wrapper_id = root.get(b"First").and_then(Object::as_ref_id).unwrap();
    // Closed; opening it shows Ch1 (open, with Sec1.1), Ch2 and Ch3.
    assert_eq!(top[0].1.get(b"Count"), Some(&Object::Integer(-4)));
    let kids = outline_items(&back, &top[0].1);
    let kid_titles: Vec<_> = kids.iter().map(|(t, _)| t.as_str()).collect();
    assert_eq!(kid_titles, ["Ch1", "Ch2", "Ch3"]);
    for (_, k) in &kids {
        assert_eq!(
            k.get(b"Parent").and_then(Object::as_ref_id),
            Some(wrapper_id)
        );
    }
    assert!(kids[0].1.get(b"Prev").is_none() && kids[2].1.get(b"Next").is_none());
    assert_eq!(dest_page(&back, &kids[2].1), Some(pages[2]));
    assert_eq!(
        outline_items(&back, &kids[0].1).len(),
        1,
        "Sec1.1 still nested"
    );
    // Inputs without an outline get a childless item; the root counts the
    // four visible top-level items.
    assert!(top[1].1.get(b"First").is_none() && top[1].1.get(b"Count").is_none());
    assert_eq!(root.get(b"Count"), Some(&Object::Integer(4)));
}

#[test]
fn bookmarks_follow_page_selection() {
    let a = open(navigated());
    let b = open(plain());
    // Input 1 keeps only its page 3; input 2 keeps nothing, so it gets no item.
    let m = merge_with(
        &[
            MergeInput {
                doc: &a,
                pages: Some(&[2]),
            },
            MergeInput {
                doc: &b,
                pages: Some(&[]),
            },
            whole(&b),
        ],
        &bookmarks(&[Some("one"), Some("none"), Some("two")]),
    )
    .unwrap();
    let back = round_trip(&m);
    let pages: Vec<_> = back.pages().unwrap().iter().map(|p| p.id).collect();
    let top = outline_items(&back, &outline_root(&back));
    let titles: Vec<_> = top.iter().map(|(t, _)| t.as_str()).collect();
    assert_eq!(titles, ["one", "two"]);
    assert_eq!(dest_page(&back, &top[0].1), Some(pages[0]));
    assert_eq!(dest_page(&back, &top[1].1), Some(pages[1]));
    let kids = outline_items(&back, &top[0].1);
    let kid_titles: Vec<_> = kids.iter().map(|(t, _)| t.as_str()).collect();
    assert_eq!(kid_titles, ["Ch3"], "pruned to the selection, then wrapped");
}

#[test]
fn merge_without_bookmarks_is_unchanged() {
    let a = open(navigated());
    let b = open(plain());
    let plain_merge = merge(&[whole(&a), whole(&b)]).unwrap();
    let with_default = merge_with(&[whole(&a), whole(&b)], &MergeOptions::default()).unwrap();
    assert_eq!(
        plain_merge.save(&SaveOptions::default()).unwrap(),
        with_default.save(&SaveOptions::default()).unwrap()
    );
}

/// Fuzz regression (merge target): pages whose dictionaries decode to ~60 KB
/// each, merged and copied until the non-stream objects total over 1 MiB.
/// The saved file must reopen under a 1 MiB per-stream decode limit, so the
/// writer may not pack them all into one object stream.
#[test]
fn object_streams_stay_under_tight_decode_limits() {
    let path = format!(
        "{}/tests/data/large-objects.pdf",
        env!("CARGO_MANIFEST_DIR")
    );
    let limits = Limits {
        max_stream_decoded: 1 << 20,
        max_total_decoded: 4 << 20,
        ..Limits::default()
    };
    let opts = OpenOptions {
        strict: false,
        limits,
        ..OpenOptions::default()
    };
    let doc = Document::open(std::fs::read(path).unwrap(), opts.clone()).unwrap();
    let n = doc.pages().unwrap().len();
    let reversed: Vec<usize> = (0..n).rev().collect();
    let inputs = [
        MergeInput {
            doc: &doc,
            pages: None,
        },
        MergeInput {
            doc: &doc,
            pages: Some(&reversed),
        },
    ];
    let mut merged = merge(&inputs).unwrap();
    merged.insert_pages_from(n, &doc, &reversed).unwrap();
    merged.copy_pages(0, &reversed).unwrap();
    let out = merged.save(&SaveOptions::default()).unwrap();
    let back = Document::open(out, opts).unwrap();
    assert!(!back.xref().reconstructed);
    assert_eq!(back.pages().unwrap().len(), 4 * n);
}

/// A tagged page whose `Custom` elements have the attribute objects `attrs`
/// (objects 7 and up, one element each), with a `/ClassMap` naming the
/// second and third and a page resource that is the first.
fn attributed(attrs: &[&str]) -> Vec<u8> {
    let n = attrs.len();
    let first = 7;
    let elem = |i: usize| first + n + i;
    let kids: String = (0..n).map(|i| format!("{} 0 R ", elem(i))).collect();
    let owners: String = (0..n).map(|i| format!("{} 0 R ", elem(i))).collect();
    let mut objects = vec![
        "<</Type /Catalog /Pages 2 0 R /StructTreeRoot 4 0 R>>".to_owned(),
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200]>>".to_owned(),
        format!(
            "<</Type /Page /Parent 2 0 R /StructParents 0 /Resources <</Properties <</M {first} 0 R>>>>>>"
        ),
        format!(
            "<</Type /StructTreeRoot /K [5 0 R] /ParentTree <</Nums [0 [{owners}]]>> \
             /RoleMap <</Custom /P>> /ClassMap <</one {} 0 R /two [{} 0 R {} 0 R]>>>>",
            first + 1,
            first + 2,
            first + 1
        ),
        format!("<</Type /StructElem /S /Document /P 4 0 R /K [{kids}]>>"),
        "(unused)".to_owned(),
    ];
    objects.extend(attrs.iter().map(|a| (*a).to_owned()));
    objects.extend((0..n).map(|i| {
        format!(
            "<</Type /StructElem /S /Custom /P 5 0 R /Pg 3 0 R /K {i} /A {} 0 R>>",
            first + i
        )
    }));
    let bodies: Vec<&str> = objects.iter().map(String::as_str).collect();
    build(&bodies)
}

/// Each `Custom` element's `/A`: the reference and what it resolves to.
fn attributes(doc: &Document) -> Vec<(Object, Object)> {
    elem_dicts(doc)
        .iter()
        .filter(|d| d.get(b"S").and_then(Object::as_name) == Some(b"Custom"))
        .map(|d| {
            let a = d.get(b"A").unwrap();
            (a.clone(), doc.resolve(a).unwrap().clone())
        })
        .collect()
}

/// The direct value of a source object, as a saved copy reads back.
fn value(doc: &Document, num: u32) -> Object {
    doc.get(quire_pdf::ObjId::new(num, 0)).unwrap().clone()
}

/// Equal attribute objects that refer to nothing become one, within an
/// input and across inputs, of the same document or not (D250). Every
/// element still reads back the attributes it had, and the role and class
/// maps still say the same.
#[test]
fn struct_tree_equal_attributes_are_shared() {
    let plain = "<</O /Layout /Placement /Block>>";
    let a_attrs = [
        // 0: also the page's resource, so copied with the page first.
        "<</O /Table /RowSpan 9>>",
        plain,
        plain,
        "<</O /Layout /SpaceBefore 1>>",
        "<</O /Layout /SpaceBefore 2>>",
        plain,
    ];
    let a = open(attributed(&a_attrs));
    let same_doc = open(attributed(&a_attrs));
    // Another document, with the same class map.
    let other = open(attributed(&[
        "<</O /Table /RowSpan 9>>",
        plain,
        plain,
        "<</O /List /ListNumbering /Disc>>",
        "<</O /Layout /SpaceBefore 2>>",
    ]));
    for inputs in [
        vec![&a],
        vec![&a, &a],
        vec![&a, &same_doc],
        vec![&a, &other, &a],
    ] {
        let list: Vec<_> = inputs.iter().map(|d| whole(d)).collect();
        let m = merge(&list).unwrap();
        // Equal class map entries of two inputs are no clash.
        assert!(!codes(&m).contains(&WarningCode::DroppedStructTree));
        let back = round_trip(&m);
        let got = attributes(&back);
        let want: Vec<Object> = inputs
            .iter()
            .flat_map(|d| {
                let n = d.pages().unwrap().len();
                assert_eq!(n, 1);
                let count = if std::ptr::eq(*d, &other) { 5 } else { 6 };
                (0..count).map(|i| value(d, 7 + i))
            })
            .collect();
        assert_eq!(got.len(), want.len());
        for ((_, have), want) in got.iter().zip(&want) {
            assert_eq!(have, want);
        }
        // One object per distinct value. The page resource's value is apart:
        // its element uses the copy made with its page.
        for (i, (r, v)) in got.iter().enumerate() {
            for (s, w) in &got[..i] {
                let resource =
                    |o: &Object| matches!(o, Object::Dict(d) if d.get(b"RowSpan").is_some());
                if !resource(v) {
                    assert_eq!(r == s, v == w, "{v:?} {w:?}");
                }
            }
        }
        // Elements stay one per input.
        let elements = elem_dicts(&back);
        assert_eq!(elements.len(), want.len() + inputs.len());
        // The maps of the first input, pointing at equal objects.
        let root = struct_root(&back);
        let map = |key: &[u8]| back.get_key(&root, key).unwrap().as_dict().unwrap().clone();
        assert_eq!(map(b"RoleMap").get(b"Custom"), Some(&value_name("P")));
        let classes = map(b"ClassMap");
        let one = back.resolve(classes.get(b"one").unwrap()).unwrap();
        assert_eq!(one, &value(&a, 8));
        let Some(Object::Array(two)) = classes.get(b"two") else {
            panic!()
        };
        assert_eq!(back.resolve(&two[0]).unwrap(), &value(&a, 9));
        assert_eq!(back.resolve(&two[1]).unwrap(), &value(&a, 8));
        // The page's resource reads as before.
        let page = &back.pages().unwrap()[0].dict;
        let res = back.get_key(page, b"Resources").unwrap().as_dict().unwrap();
        let props = back.get_key(res, b"Properties").unwrap().as_dict().unwrap();
        assert_eq!(back.get_key(props, b"M").unwrap(), &value(&a, 7));
    }
}

fn value_name(n: &str) -> Object {
    Object::Name(quire_pdf::Name::from(n))
}

/// What is not an attribute object that refers to nothing keeps one copy
/// each, however equal (D250).
#[test]
fn struct_tree_shares_nothing_else() {
    let long = format!("<</O /Layout /T ({})>>", "x".repeat(600));
    let cases = [
        // Refers to an object, directly or in an array.
        "<</O /Layout /NS 6 0 R>>",
        "<</O /Layout /BBox [0 0 6 0 R 1]>>",
        // A parent-tree key of its own.
        "<</O /Layout /StructParent 7>>",
        // A stream.
        "<</O /Layout /Length 0>>\nstream\n\nendstream",
        // No attribute owner, and an owner that is no name.
        "<</Type /MCR /MCID 1>>",
        "<</O (Layout)>>",
        // Too large to compare.
        &long,
    ];
    for case in cases {
        let a = open(attributed(&["null", case, case]));
        let m = merge(&[whole(&a), whole(&a)]).unwrap();
        let back = round_trip(&m);
        let got = attributes_refs(&back);
        // Per input: `null` is written as a null, the other two objects
        // stay two.
        assert_eq!(got.len(), 4, "{case}: {got:?}");
        for (i, r) in got.iter().enumerate() {
            assert!(!got[..i].contains(r), "{case}: {got:?}");
        }
    }
    // Written differently: key order, and a literal or a hex string.
    let a = open(attributed(&[
        "null",
        "<</O /X /K (A)>>",
        "<</O /X /K <41>>>",
        "<</K (A) /O /X>>",
    ]));
    let back = round_trip(&merge(&[whole(&a)]).unwrap());
    let got = attributes_refs(&back);
    assert_eq!(got.len(), 3);
    assert!(got[0] != got[1] && got[1] != got[2] && got[0] != got[2]);
}

/// The `/A` references of the `Custom` elements.
fn attributes_refs(doc: &Document) -> Vec<quire_pdf::ObjId> {
    elem_dicts(doc)
        .iter()
        .filter_map(|d| d.get(b"A").and_then(Object::as_ref_id))
        .collect()
}

/// Structure elements are never one, even with an attribute owner and no
/// reference in them.
#[test]
fn struct_tree_equal_elements_stay_two() {
    let elem = "<</S /Span /O /Layout>>";
    let a = open(build(&[
        "<</Type /Catalog /Pages 2 0 R /StructTreeRoot 4 0 R>>",
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200]>>",
        "<</Type /Page /Parent 2 0 R>>",
        "<</Type /StructTreeRoot /K [5 0 R]>>",
        "<</Type /StructElem /S /Document /P 4 0 R /Pg 3 0 R /K [0 6 0 R 7 0 R]>>",
        elem,
        elem,
    ]));
    let back = round_trip(&merge(&[whole(&a)]).unwrap());
    let root = struct_root(&back);
    let Some(Object::Array(top)) = root.get(b"K") else {
        panic!()
    };
    let doc_elem = back.resolve(&top[0]).unwrap().as_dict().unwrap();
    let Some(Object::Array(kids)) = doc_elem.get(b"K") else {
        panic!()
    };
    assert_eq!(kids.len(), 3);
    assert_ne!(kids[1], kids[2]);
}
