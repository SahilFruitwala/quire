//! Document model and resolver (D13) against hand-built files and the
//! generated corpus.
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::arithmetic_side_effects
)]

use quire_pdf::{
    Document, ErrorKind, LimitKind, Limits, ObjId, Object, OpenOptions, StreamData, WarningCode,
};

fn corpus(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../tests/corpus/generated/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// Build a classic-xref PDF from object bodies (object i+1 = bodies[i]).
fn build(bodies: &[&[u8]]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, body) in bodies.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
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

const CATALOG: &[u8] = b"<</Type /Catalog /Pages 2 0 R>>";
const PAGES: &[u8] = b"<</Type /Pages /Kids [] /Count 0>>";

#[test]
fn every_corpus_file_resolves() {
    for name in [
        "classic.pdf",
        "objstm.pdf",
        "linearized.pdf",
        "incremental.pdf",
        "bad-startxref.pdf",
        "no-xref.pdf",
        "truncated-xref.pdf",
        "objstm-bad-startxref.pdf",
        "junk-before-header.pdf",
        "damaged-update-trailer.pdf",
    ] {
        let doc = Document::open(corpus(name), OpenOptions::default())
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let cat = doc.catalog().unwrap();
        let pages = doc.get_key(cat, b"Pages").unwrap();
        assert_eq!(
            pages
                .as_dict()
                .and_then(|d| d.get(b"Type"))
                .and_then(Object::as_name),
            Some(&b"Pages"[..]),
            "{name}"
        );
        for id in doc.object_ids() {
            let obj = doc.get(id).unwrap_or_else(|e| panic!("{name} {id:?}: {e}"));
            if let Object::Stream(s) = obj {
                doc.decoded(s)
                    .unwrap_or_else(|e| panic!("{name} {id:?}: {e}"));
            }
        }
        assert!(
            !doc.warnings()
                .iter()
                .any(|w| w.code == WarningCode::UnreadableObject),
            "{name}: {:?}",
            doc.warnings()
        );
    }
}

#[test]
fn encrypted_without_password_needs_one() {
    let err = Document::open(corpus("encrypted-aes128.pdf"), OpenOptions::default()).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Password);
    // Empty user password: opens without one.
    assert!(Document::open(corpus("encrypted-aes256.pdf"), OpenOptions::default()).is_ok());
}

#[test]
fn objstm_members_come_from_their_stream() {
    let doc = open(corpus("objstm.pdf"));
    let compressed = doc
        .xref()
        .entries
        .iter()
        .filter(|(_, e)| matches!(e, quire_pdf::XrefEntry::Compressed { .. }))
        .count();
    assert!(compressed > 0);
    // Catalog is normally compressed; it must be a real dictionary.
    assert!(doc.catalog().unwrap().get(b"Pages").is_some());
}

#[test]
fn lazy_and_cached() {
    let doc = open(build(&[CATALOG, PAGES, b"(hello)"]));
    let a = doc.get(ObjId::new(3, 0)).unwrap() as *const Object;
    let b = doc.get(ObjId::new(3, 0)).unwrap() as *const Object;
    assert_eq!(a, b, "second get returns the cached object");
}

#[test]
fn missing_and_free_are_null() {
    let doc = open(build(&[CATALOG, PAGES]));
    assert_eq!(doc.get(ObjId::new(0, 0)).unwrap(), &Object::Null);
    assert_eq!(doc.get(ObjId::new(99, 0)).unwrap(), &Object::Null);
    let r = Object::Ref(ObjId::new(99, 0));
    assert_eq!(doc.resolve(&r).unwrap(), &Object::Null);
}

#[test]
fn resolve_follows_chains() {
    let doc = open(build(&[CATALOG, PAGES, b"4 0 R", b"5 0 R", b"42"]));
    let r = Object::Ref(ObjId::new(3, 0));
    assert_eq!(doc.resolve(&r).unwrap(), &Object::Integer(42));
}

#[test]
fn resolve_detects_loops() {
    let doc = open(build(&[CATALOG, PAGES, b"4 0 R", b"3 0 R"]));
    let err = doc.resolve(&Object::Ref(ObjId::new(3, 0))).unwrap_err();
    assert_eq!(err.code, Some(WarningCode::ReferenceCycle));
}

#[test]
fn resolve_depth_limit() {
    let mut bodies: Vec<Vec<u8>> = vec![CATALOG.to_vec(), PAGES.to_vec()];
    for i in 3..40 {
        bodies.push(format!("{} 0 R", i + 1).into_bytes());
    }
    bodies.push(b"1".to_vec());
    let refs: Vec<&[u8]> = bodies.iter().map(Vec::as_slice).collect();
    let limits = Limits {
        max_resolve_depth: 10,
        ..Limits::default()
    };
    let doc = Document::open(
        build(&refs),
        OpenOptions {
            limits,
            ..OpenOptions::default()
        },
    )
    .unwrap();
    let err = doc.resolve(&Object::Ref(ObjId::new(3, 0))).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Limit(LimitKind::ResolveDepth));
}

#[test]
fn indirect_length_resolves() {
    let doc = open(build(&[
        CATALOG,
        PAGES,
        b"<</Length 4 0 R>>\nstream\nabcde\nendstream",
        b"5",
    ]));
    let Object::Stream(s) = doc.get(ObjId::new(3, 0)).unwrap() else {
        panic!()
    };
    assert_eq!(doc.decoded(s).unwrap(), b"abcde");
    assert!(doc.warnings().is_empty(), "{:?}", doc.warnings());
}

#[test]
fn self_referencing_length_falls_back_to_endstream() {
    let doc = open(build(&[
        CATALOG,
        PAGES,
        b"<</Length 3 0 R>>\nstream\nabcde\nendstream",
    ]));
    let Object::Stream(s) = doc.get(ObjId::new(3, 0)).unwrap() else {
        panic!()
    };
    assert_eq!(doc.decoded(s).unwrap(), b"abcde");
    assert!(
        doc.warnings()
            .iter()
            .any(|w| w.code == WarningCode::BadLength)
    );

    // Strict mode turns the fallback into an error.
    let strict = Document::open(
        build(&[
            CATALOG,
            PAGES,
            b"<</Length 3 0 R>>\nstream\nabcde\nendstream",
        ]),
        OpenOptions {
            strict: true,
            ..OpenOptions::default()
        },
    )
    .unwrap();
    assert_eq!(
        strict.get(ObjId::new(3, 0)).unwrap_err().code,
        Some(WarningCode::BadLength)
    );
}

#[test]
fn mutual_length_cycle_terminates() {
    // 3's /Length is 4, and 4 is a stream whose /Length is 3.
    let doc = open(build(&[
        CATALOG,
        PAGES,
        b"<</Length 4 0 R>>\nstream\nabc\nendstream",
        b"<</Length 3 0 R>>\nstream\nxy\nendstream",
    ]));
    let Object::Stream(s) = doc.get(ObjId::new(3, 0)).unwrap() else {
        panic!()
    };
    assert_eq!(doc.decoded(s).unwrap(), b"abc");
}

#[test]
fn unreadable_object_is_null_with_warning() {
    let doc = open(build(&[CATALOG, PAGES, b">> garbage"]));
    assert_eq!(doc.get(ObjId::new(3, 0)).unwrap(), &Object::Null);
    assert!(
        doc.warnings()
            .iter()
            .any(|w| w.code == WarningCode::UnreadableObject)
    );
}

#[test]
fn generation_mismatch_warns() {
    let doc = open(build(&[CATALOG, PAGES, b"7"]));
    assert_eq!(doc.get(ObjId::new(3, 2)).unwrap(), &Object::Integer(7));
    assert!(
        doc.warnings()
            .iter()
            .any(|w| w.code == WarningCode::GenerationMismatch)
    );
}

#[test]
fn overlay_shadows_and_numbers_new_objects() {
    let mut doc = open(build(&[CATALOG, PAGES, b"1"]));
    assert_eq!(doc.next_object_number(), 4);
    doc.set(ObjId::new(3, 0), Object::Integer(2));
    assert_eq!(doc.get(ObjId::new(3, 0)).unwrap(), &Object::Integer(2));
    let id = doc.add(Object::Bool(true)).unwrap();
    assert_eq!(id, ObjId::new(4, 0));
    assert_eq!(doc.get(id).unwrap(), &Object::Bool(true));
    assert_eq!(doc.overlay().len(), 2);
    assert!(doc.object_ids().contains(&id));
}

#[test]
fn owned_stream_decodes() {
    let doc = open(build(&[CATALOG, PAGES]));
    let s = quire_pdf::Stream {
        dict: quire_pdf::Dict::new(),
        data: StreamData::Owned {
            bytes: b"raw".to_vec(),
            encoded: false,
        },
    };
    assert_eq!(doc.decoded(&s).unwrap(), b"raw");
}

#[test]
fn total_decode_limit() {
    let limits = Limits {
        max_total_decoded: 8,
        ..Limits::default()
    };
    let doc = Document::open(
        build(&[CATALOG, PAGES, b"<</Length 6>>\nstream\nabcdef\nendstream"]),
        OpenOptions {
            limits,
            ..OpenOptions::default()
        },
    )
    .unwrap();
    let Object::Stream(s) = doc.get(ObjId::new(3, 0)).unwrap() else {
        panic!()
    };
    doc.decoded(s).unwrap();
    // Unfiltered streams are copied as-is; a second pass exceeds 8 bytes total.
    let err = doc.decoded(s).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Limit(LimitKind::TotalDecoded));
}

#[test]
fn missing_catalog_is_fatal() {
    let err = Document::open(build(&[b"42", PAGES]), OpenOptions::default()).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Xref);
}

/// The xref sends /Root to the wrong object: lenient open rebuilds the xref
/// by scan and finds the catalog; strict open fails.
#[test]
fn root_not_resolving_triggers_rebuild() {
    let good = build(&[CATALOG, PAGES, b"42"]);
    let s = String::from_utf8(good).unwrap();
    let obj1 = s.find("1 0 obj").unwrap();
    let obj3 = s.find("3 0 obj").unwrap();
    let bad = s.replacen(
        &format!("{obj1:010} 00000 n "),
        &format!("{obj3:010} 00000 n "),
        1,
    );
    let doc = open(bad.clone().into_bytes());
    assert!(doc.catalog().is_ok());
    assert!(
        doc.warnings()
            .iter()
            .any(|w| w.code == WarningCode::XrefReconstructed)
    );
    let strict = Document::open(
        bad.into_bytes(),
        OpenOptions {
            strict: true,
            ..OpenOptions::default()
        },
    );
    assert!(strict.is_err());
}

/// Objects 1-4 as given, object 5 packed in object stream 4, and an
/// uncompressed xref stream as object 6.
fn with_objstm(objstm_filter: &str) -> Vec<u8> {
    let member = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>";
    with_members(&[member], |body| (objstm_filter.into(), body), None)
}

/// Objects 1-3 and object stream 4 holding `members` as objects 5 on, then
/// an uncompressed xref stream and, after it, `outside`. `encode` takes the
/// object stream's data and gives its filter entries and encoded data.
fn with_members(
    members: &[&str],
    encode: impl Fn(Vec<u8>) -> (String, Vec<u8>),
    outside: Option<&str>,
) -> Vec<u8> {
    let (mut header, mut packed) = (String::new(), String::new());
    for (i, member) in members.iter().enumerate() {
        header.push_str(&format!("{} {} ", 5 + i, packed.len()));
        packed.push_str(member);
        packed.push(' ');
    }
    let (filter, body) = encode([header.as_bytes(), packed.as_bytes()].concat());
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] /Resources << /Font << /F1 5 0 R >> >> >>".to_vec(),
        stream(
            &format!(
                "/Type /ObjStm /N {} /First {} {filter}",
                members.len(),
                header.len()
            ),
            &body,
        ),
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    let put = |out: &mut Vec<u8>, num: usize, body: &[u8]| {
        let at = out.len();
        out.extend_from_slice(format!("{num} 0 obj\n").as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
        at
    };
    for (i, o) in objs.iter().enumerate() {
        offsets.push(put(&mut out, i + 1, o));
    }
    let xref_num = 5 + members.len();
    let outside_at = outside.map(|body| put(&mut out, xref_num + 1, body.as_bytes()));
    let xref_at = out.len();
    let row = |t: u8, a: usize, b: u16| {
        let mut r = vec![t];
        r.extend_from_slice(&(a as u32).to_be_bytes());
        r.extend_from_slice(&b.to_be_bytes());
        r
    };
    let mut rows = row(0, 0, 65535);
    for off in &offsets {
        rows.extend(row(1, *off, 0));
    }
    for i in 0..members.len() {
        rows.extend(row(2, 4, i as u16));
    }
    rows.extend(row(1, xref_at, 0));
    if let Some(at) = outside_at {
        rows.extend(row(1, at, 0));
    }
    let size = rows.len() / 7;
    put(
        &mut out,
        xref_num,
        &stream(
            &format!("/Type /XRef /Size {size} /W [1 4 2] /Root 1 0 R"),
            &rows,
        ),
    );
    out.extend_from_slice(format!("startxref\n{xref_at}\n%%EOF\n").as_bytes());
    out
}

/// A stream object's body.
fn stream(dict: &str, data: &[u8]) -> Vec<u8> {
    [
        format!("<< {dict} /Length {} >>\nstream\n", data.len()).as_bytes(),
        data,
        b"\nendstream",
    ]
    .concat()
}

/// `data`, in rows of `row` bytes with `bpp` to a pixel, PNG predicted
/// (Sub) and Flate encoded.
fn predicted(data: &[u8], row: usize, bpp: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for line in data.chunks(row) {
        out.push(1);
        for (i, &v) in line.iter().enumerate() {
            let left = if i < bpp { 0 } else { line[i - bpp] };
            out.push(v.wrapping_sub(left));
        }
    }
    miniz_oxide::deflate::compress_to_vec_zlib(&out, 6)
}

#[test]
fn indirect_filter_entries_are_followed() {
    let want: Vec<u8> = (0..60u8).map(|i| i.wrapping_mul(17)).collect();
    let data = predicted(&want, 12, 3);
    let parms = "<< /Predictor 15 /Colors 3 /Columns 4 /BitsPerComponent 8 >>";
    for entries in [
        "/Filter /FlateDecode /DecodeParms 4 0 R".to_string(),
        "/Filter /FlateDecode /DP 4 0 R".to_string(),
        "/Filter [/FlateDecode] /DecodeParms [4 0 R]".to_string(),
        "/Filter /FlateDecode /DecodeParms << /Predictor 15 /Colors 6 0 R /Columns 5 0 R >>"
            .to_string(),
        "/Filter [/FlateDecode] /DecodeParms [<< /Predictor 15 /Colors 3 /Columns 5 0 R >>]"
            .to_string(),
        format!("/Filter 7 0 R /DecodeParms {parms}"),
        format!("/F 7 0 R /DecodeParms {parms}"),
        format!("/Filter [7 0 R] /DecodeParms [{parms}]"),
        "/Filter 8 0 R /DecodeParms 9 0 R".to_string(),
    ] {
        let body = stream(&entries, &data);
        let doc = open(build(&[
            CATALOG,
            PAGES,
            &body,
            parms.as_bytes(),
            b"4",
            b"3",
            b"/FlateDecode",
            b"[7 0 R]",
            b"[4 0 R]",
        ]));
        let Object::Stream(s) = doc.get(ObjId::new(3, 0)).unwrap() else {
            panic!("not a stream");
        };
        assert_eq!(doc.decoded(s).unwrap(), want, "{entries}");
    }
}

/// The object stream's data as one PNG predicted row, its parameters given
/// by `parms` from the row's length.
fn one_row(parms: impl Fn(usize) -> String) -> impl Fn(Vec<u8>) -> (String, Vec<u8>) {
    move |body| {
        let entries = format!("/Filter /FlateDecode /DecodeParms {}", parms(body.len()));
        (entries, predicted(&body, body.len(), 1))
    }
}

#[test]
fn objstm_with_indirect_parms_outside_it_opens() {
    let font = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>";
    // Objects: 5 the member, 6 the xref stream, 7 the parameters. The row
    // is the header "5 0 " and the member with a space after it.
    let parms = format!("<< /Predictor 12 /Columns {} >>", 4 + font.len() + 1);
    let file = with_members(&[font], one_row(|_| "7 0 R".into()), Some(parms.as_str()));
    for strict in [false, true] {
        let opts = OpenOptions {
            strict,
            ..OpenOptions::default()
        };
        let doc = Document::open(file.clone(), opts).unwrap();
        let member = doc.get(ObjId::new(5, 0)).unwrap().as_dict().unwrap();
        assert_eq!(
            member.get(b"BaseFont").and_then(Object::as_name),
            Some(&b"Helvetica"[..])
        );
        assert!(doc.warnings().is_empty(), "{:?}", doc.warnings());
    }
}

/// The same in a partial document, where the parameters arrive after the
/// object stream that needs them.
#[test]
fn objstm_with_indirect_parms_reads_as_they_arrive() {
    let font = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>";
    // Longer than the end of the file that is read first.
    let parms = format!(
        "<< /Predictor 12 /Columns {} /Pad ({}) >>",
        4 + font.len() + 1,
        "-".repeat(4000)
    );
    let file = with_members(&[font], one_row(|_| "7 0 R".into()), Some(parms.as_str()));
    let mut doc = Document::open_partial(file.len(), OpenOptions::default()).unwrap();
    loop {
        let mut asked = doc.prepare_page(0).unwrap();
        if asked.is_empty() {
            let _ = doc.get(ObjId::new(5, 0)).unwrap();
            asked = doc.take_missing();
            if asked.is_empty() {
                break;
            }
        }
        for r in asked {
            doc.supply(r.start, &file[r]).unwrap();
        }
    }
    let member = doc.get(ObjId::new(5, 0)).unwrap().as_dict().unwrap();
    assert_eq!(
        member.get(b"BaseFont").and_then(Object::as_name),
        Some(&b"Helvetica"[..])
    );
}

/// The parameters an object stream needs can't be among its own objects:
/// every lookup in such a file ends, as null or as the cycle it is.
#[test]
fn objstm_with_parms_among_its_own_members_terminates() {
    let parms = "<< /Predictor 12 /Columns 64 >>";
    let font = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>";
    let file = with_members(&[parms, font], one_row(|_| "5 0 R".into()), None);
    for strict in [false, true] {
        for order in [[5, 6], [6, 5]] {
            let opts = OpenOptions {
                strict,
                ..OpenOptions::default()
            };
            let Ok(doc) = Document::open(file.clone(), opts) else {
                continue;
            };
            for num in order {
                if let Err(e) = doc.get(ObjId::new(num, 0))
                    && !strict
                {
                    assert_eq!(e.code, Some(WarningCode::ReferenceCycle), "{num}: {e}");
                }
            }
        }
    }
}

#[test]
fn objstm_with_unknown_filter_reads_as_missing() {
    // Sanity: unfiltered, object 5 resolves from the object stream.
    let ok = Document::open(with_objstm(""), OpenOptions::default()).unwrap();
    assert!(matches!(ok.get(ObjId::new(5, 0)).unwrap(), Object::Dict(_)));

    let doc = Document::open(with_objstm("/Filter /XXXDecode"), OpenOptions::default()).unwrap();
    assert_eq!(doc.pages().unwrap().len(), 1);
    assert!(matches!(doc.get(ObjId::new(5, 0)).unwrap(), Object::Null));
    assert!(
        doc.warnings()
            .iter()
            .any(|w| w.code == WarningCode::UnreadableObject)
    );

    let strict = Document::open(
        with_objstm("/Filter /XXXDecode"),
        OpenOptions {
            strict: true,
            ..OpenOptions::default()
        },
    )
    .unwrap();
    assert_eq!(
        strict.get(ObjId::new(5, 0)).unwrap_err().kind,
        ErrorKind::Unsupported
    );
}

#[test]
fn direct_root_dictionary_becomes_a_catalog() {
    let data = b"%PDF-1.7\n\
1 0 obj\n<< /Type /Pages /Kids [2 0 R] /Count 1 >>\nendobj\n\
2 0 obj\n<< /Type /Page /Parent 1 0 R /MediaBox [0 0 10 10] >>\nendobj\n\
trailer\n<< /Size 3 /Root << /Type /Catalog /Pages 1 0 R >> >>\n%%EOF\n";
    let doc = Document::open(data.to_vec(), OpenOptions::default()).unwrap();
    assert_eq!(doc.pages().unwrap().len(), 1);
    assert!(
        doc.warnings()
            .iter()
            .any(|w| w.code == WarningCode::XrefReconstructed)
    );
}

#[test]
fn catalog_hidden_by_runaway_stream_is_found() {
    // Object 3's stream has no endstream of its own, so a scan that skips
    // stream bodies runs to object 4's endstream and misses objects 1 and 2.
    let data = b"%PDF-1.7\n\
3 0 obj\n<< /Length 999999 >>\nstream\nbroken\n\
1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n\
2 0 obj\n<< /Type /Pages /Kids [5 0 R] /Count 1 >>\nendobj\n\
5 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] >>\nendobj\n\
4 0 obj\n<< /Length 2 >>\nstream\nxx\nendstream\nendobj\n%%EOF\n";
    let doc = Document::open(data.to_vec(), OpenOptions::default()).unwrap();
    assert_eq!(doc.pages().unwrap().len(), 1);
}

#[test]
fn empty_page_tree_recovers_pages_by_scanning() {
    // /Kids is empty, but two pages exist and point at the tree via /Parent.
    let doc = open(build(&[
        CATALOG,
        b"<</Type /Pages /Kids [] /Count 0 /MediaBox [0 0 200 300]>>",
        b"<</Type /Page /Parent 2 0 R>>",
        b"<</Type /Page /Parent 2 0 R /MediaBox [0 0 10 10]>>",
    ]));
    let pages = doc.pages().unwrap();
    assert_eq!(
        pages.iter().map(|p| p.id).collect::<Vec<_>>(),
        [ObjId::new(3, 0), ObjId::new(4, 0)]
    );
    // MediaBox inherited from the parent on page 1, own value kept on page 2.
    let mb = |i: usize| pages[i].dict.get(b"MediaBox").cloned();
    assert_ne!(mb(0), mb(1));
    assert!(mb(0).is_some());
    assert!(
        doc.warning_counts()
            .contains_key(&WarningCode::BrokenPageTree)
    );
}

#[test]
fn missing_pages_entry_recovers_pages_by_scanning() {
    let doc = open(build(&[
        b"<</Type /Catalog>>",
        b"<</Type /Page /MediaBox [0 0 1 1]>>",
    ]));
    assert_eq!(doc.pages().unwrap().len(), 1);
}

#[test]
fn genuinely_empty_tree_stays_empty() {
    let doc = open(build(&[CATALOG, PAGES]));
    assert!(doc.pages().unwrap().is_empty());
}

#[test]
fn missing_kid_becomes_blank_page() {
    // Kid 4 0 R does not exist; page 3 is intact.
    let doc = open(build(&[
        CATALOG,
        b"<</Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 200 300]>>",
        b"<</Type /Page /Parent 2 0 R /Contents 5 0 R>>",
    ]));
    let pages = doc.pages().unwrap();
    assert_eq!(pages.len(), 2);
    let blank = &pages[1].dict;
    assert_eq!(
        blank.get(b"Type").and_then(Object::as_name),
        Some(&b"Page"[..])
    );
    assert!(blank.get(b"Contents").is_none());
    // Inherits the tree's MediaBox like a real page would.
    assert_eq!(blank.get(b"MediaBox"), pages[0].dict.get(b"MediaBox"));
    assert!(
        doc.warning_counts()
            .contains_key(&WarningCode::BrokenPageTree)
    );
}

#[test]
fn only_missing_kids_prefers_scanned_pages() {
    // The tree points only at a destroyed object, but a real page survives.
    let doc = open(build(&[
        b"<</Type /Catalog /Pages 2 0 R>>",
        b"<</Type /Pages /Kids [9 0 R] /Count 1>>",
        b"<</Type /Page /Parent 2 0 R /MediaBox [0 0 1 1]>>",
    ]));
    let pages = doc.pages().unwrap();
    assert_eq!(
        pages.iter().map(|p| p.id).collect::<Vec<_>>(),
        [ObjId::new(3, 0)]
    );
}

#[test]
fn only_missing_kids_and_nothing_to_scan_gives_blank_pages() {
    let doc = open(build(&[
        CATALOG,
        b"<</Type /Pages /Kids [7 0 R 8 0 R] /Count 2>>",
    ]));
    assert_eq!(doc.pages().unwrap().len(), 2);
}

#[test]
fn lost_prev_chain_is_rebuilt_from_scan() {
    // Base section holds the page tree; the update's trailer has no /Prev,
    // so only the new catalog (5) is in the loaded xref and its /Pages
    // (2 0 R) looks missing.
    let mut data = build(&[
        CATALOG,
        b"<</Type /Pages /Kids [3 0 R] /Count 1>>",
        b"<</Type /Page /Parent 2 0 R /MediaBox [0 0 1 1]>>",
    ]);
    let at = data.len();
    data.extend_from_slice(b"5 0 obj\n<</Type /Catalog /Pages 2 0 R>>\nendobj\n");
    let xref = data.len();
    data.extend_from_slice(
        format!("xref\n5 1\n{at:010} 00000 n \ntrailer\n<</Size 6 /Root 5 0 R>>\nstartxref\n{xref}\n%%EOF\n")
            .as_bytes(),
    );
    let doc = open(data);
    assert_eq!(doc.pages().unwrap().len(), 1);
    assert!(
        doc.warning_counts()
            .contains_key(&WarningCode::XrefReconstructed)
    );
}

#[test]
fn dangling_pages_without_a_better_xref_is_kept_and_resaves_cleanly() {
    // /Pages points at nothing and no scan can find a tree: keep the loaded
    // xref (no reconstruction), and the saved output must reopen the same
    // way (fuzz `save` invariant).
    let doc = open(build(&[b"<</Type /Catalog /Pages 9 0 R>>"]));
    assert!(!doc.xref().reconstructed);
    let out = doc.save(&quire_pdf::SaveOptions::default()).unwrap();
    let back = open(out);
    assert!(!back.xref().reconstructed);
}

/// Where `needle` ends in `data`.
fn end_of(data: &[u8], needle: &[u8]) -> usize {
    data.windows(needle.len())
        .position(|w| w == needle)
        .unwrap()
        + needle.len()
}

/// `data` with its classic xref cut off and a bare trailer, so that opening
/// it rebuilds the xref by scanning.
fn without_xref(data: &[u8], trailer: &str) -> Vec<u8> {
    let cut = data.windows(4).position(|w| w == b"xref").unwrap();
    let mut out = data[..cut].to_vec();
    out.extend_from_slice(format!("trailer\n{trailer}\n").as_bytes());
    out
}

fn runs_into_next(doc: &Document) -> Vec<quire_pdf::Warning> {
    doc.warnings()
        .into_iter()
        .filter(|w| w.msg.contains("runs into the next object"))
        .collect()
}

#[test]
fn object_running_into_the_next_keeps_what_came_before_and_pages_still_open() {
    // /Info has a `(` that is never closed (tier-C 0000459): the string runs
    // on through the following objects until a `)` and the `>>` that close it
    // (D192). The entries before it are kept.
    let mut data = build(&[
        CATALOG,
        b"<</Type /Pages /Kids [4 0 R] /Count 1>>",
        b"<</Creator (x)\n/CreatorDate (\n/Author (Oracle Reports)\n/Title (T)>>",
        b"<</Type /Page /Parent 2 0 R /MediaBox [0 0 200 300]>>",
        b"[1 2] )>>",
    ]);
    let at = end_of(&data, b"/Root 1 0 R");
    data.splice(at..at, b" /Info 3 0 R".iter().copied());
    let doc = open(data);
    assert!(!doc.xref().reconstructed);
    assert_eq!(doc.pages().unwrap().len(), 1);

    let info = doc.trailer().get(b"Info").unwrap();
    let info = doc.resolve(info).unwrap().as_dict().unwrap().clone();
    assert_eq!(info.len(), 1, "{info:?}");
    assert!(info.get(b"Creator").is_some());
    let w = runs_into_next(&doc);
    assert_eq!(w.len(), 1);
    assert_eq!(w[0].code, WarningCode::UnterminatedString);
    assert_eq!(w[0].obj, Some(ObjId::new(3, 0)));
    assert!(
        !doc.warnings()
            .iter()
            .any(|w| w.code == WarningCode::UnreadableObject)
    );

    // The same from an xref rebuilt by scanning, and in what is saved.
    let out = doc.save(&quire_pdf::SaveOptions::default()).unwrap();
    assert!(
        !out.windows(b"Oracle Reports".len())
            .any(|w| w == b"Oracle Reports")
    );
    for bytes in [out, without_xref(doc.data(), "<</Root 1 0 R /Info 3 0 R>>")] {
        let back = open(bytes);
        assert_eq!(back.pages().unwrap().len(), 1);
        let info = back.trailer().get(b"Info").unwrap();
        let info = back.resolve(info).unwrap().as_dict().unwrap().clone();
        assert_eq!(info.len(), 1, "{info:?}");
        assert!(info.get(b"Creator").is_some());
    }
}

#[test]
fn catalog_running_into_the_next_object_keeps_type_and_pages() {
    // A `/Lang (` left open in the catalog (tier-C 0000279, bit-flipped): the
    // string swallows the rest of the catalog and the objects after it. The
    // catalog keeps what came before, so the document opens with its pages.
    let data = build(&[
        b"<</Type /Catalog /Pages 2 0 R /Lang (en-US- /StructTreeRoot 68 0 R>>",
        b"<</Type /Pages /Kids [3 0 R] /Count 1>>",
        b"<</Type /Page /Parent 2 0 R /MediaBox [0 0 200 300]>>",
        b"[1 2] )>>",
    ]);
    let doc = open(data.clone());
    assert!(!doc.xref().reconstructed);
    assert_eq!(doc.pages().unwrap().len(), 1);
    let catalog = doc.get(ObjId::new(1, 0)).unwrap();
    let catalog = catalog.as_dict().unwrap();
    assert_eq!(catalog.len(), 2, "{catalog:?}");
    assert_eq!(catalog.get(b"Pages"), Some(&Object::Ref(ObjId::new(2, 0))));
    assert_eq!(runs_into_next(&doc).len(), 1);

    // And when the xref is rebuilt: the scan finds the catalog by its /Type.
    let rebuilt = open(without_xref(&data, "<</Root 1 0 R>>"));
    assert!(rebuilt.xref().reconstructed);
    assert_eq!(rebuilt.pages().unwrap().len(), 1);
    let out = rebuilt.save(&quire_pdf::SaveOptions::default()).unwrap();
    assert_eq!(open(out).pages().unwrap().len(), 1);
}

#[test]
fn catalog_whose_first_value_runs_into_the_next_object_still_opens() {
    // The broken string is the catalog's first value (tier-C 0000749): there
    // is nothing before it, so the catalog is an empty dictionary. It has no
    // /Pages, and the page tree is found by scanning (`broken-page-tree`).
    let data = build(&[
        b"<</Lang(x-unkn /Metadata 3 0 R /Pages 2 0 R /Type /Catalog>>",
        b"<</Type /Pages /Kids [3 0 R] /Count 1>>",
        b"<</Type /Page /Parent 2 0 R /MediaBox [0 0 200 300]>>",
        b"[1 2] )>>",
    ]);
    let doc = open(data.clone());
    assert_eq!(doc.pages().unwrap().len(), 1);
    let catalog = doc.get(ObjId::new(1, 0)).unwrap();
    assert_eq!(catalog.as_dict().map(quire_pdf::Dict::len), Some(0));
    assert_eq!(runs_into_next(&doc).len(), 1);
    assert!(
        doc.warning_counts()
            .contains_key(&WarningCode::BrokenPageTree)
    );
    let out = doc.save(&quire_pdf::SaveOptions::default()).unwrap();
    assert_eq!(open(out).pages().unwrap().len(), 1);

    let rebuilt = open(without_xref(&data, "<</Root 1 0 R>>"));
    assert_eq!(rebuilt.pages().unwrap().len(), 1);
}

#[test]
fn object_running_into_the_next_is_an_error_in_strict_mode() {
    let data = build(&[
        CATALOG,
        PAGES,
        b"<</Author (Oracle\n/Title (T)>>",
        b"<</K 1>>",
        b"[1 2] )>>",
    ]);
    let doc = Document::open(
        data,
        OpenOptions {
            strict: true,
            ..OpenOptions::default()
        },
    )
    .unwrap();
    let err = doc.get(ObjId::new(3, 0)).unwrap_err();
    assert!(err.message().contains("runs into the next object"));
}

#[test]
fn huge_dictionary_parses_and_resaves_in_order() {
    let mut big = String::from("<<");
    for i in 0..1000 {
        big.push_str(&format!("/K{i} {i} "));
    }
    big.push_str("/K7 -1>>");
    let doc = open(build(&[
        b"<</Type /Catalog /Pages 2 0 R /Big 3 0 R>>",
        PAGES,
        big.as_bytes(),
    ]));
    let expected: Vec<(String, i64)> = (0..1000)
        .map(|i| (format!("K{i}"), if i == 7 { -1 } else { i }))
        .collect();
    let entries = |doc: &Document| -> Vec<(String, i64)> {
        let big = doc.get_key(doc.catalog().unwrap(), b"Big").unwrap();
        let dict = big.as_dict().unwrap();
        assert_eq!(dict.get(b"K999"), Some(&Object::Integer(999)));
        dict.iter()
            .map(|(k, v)| {
                let key = String::from_utf8_lossy(k.as_bytes()).into_owned();
                (key, v.as_integer().unwrap())
            })
            .collect()
    };
    let duplicates = |doc: &Document| {
        doc.warnings()
            .iter()
            .filter(|w| w.code == WarningCode::DuplicateKey)
            .count()
    };
    assert_eq!(entries(&doc), expected);
    assert_eq!(duplicates(&doc), 1);

    let out = doc.save(&quire_pdf::SaveOptions::default()).unwrap();
    let saved = open(out);
    assert_eq!(entries(&saved), expected);
    assert_eq!(duplicates(&saved), 0);
}
