//! Full-rewrite save (D15): round trips, determinism, format rules.
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::arithmetic_side_effects
)]

use quire_pdf::{
    Document, MergeInput, Name, ObjId, Object, OpenOptions, SaveOptions, StreamData, XrefEntry,
    merge,
};

const FILES: &[&str] = &[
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
];

fn corpus(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../tests/corpus/generated/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn open(data: Vec<u8>) -> Document {
    Document::open(data, OpenOptions::default()).unwrap()
}

fn strict(data: Vec<u8>) -> Document {
    Document::open(
        data,
        OpenOptions {
            strict: true,
            ..OpenOptions::default()
        },
    )
    .unwrap_or_else(|e| panic!("saved output must open strictly: {e}"))
}

fn classic() -> SaveOptions {
    SaveOptions {
        xref_stream: false,
        ..SaveOptions::default()
    }
}

/// Page count via the page tree root's /Count.
fn page_count(doc: &Document) -> i64 {
    let cat = doc.catalog().unwrap();
    let pages = doc.get_key(cat, b"Pages").unwrap();
    pages
        .as_dict()
        .unwrap()
        .get(b"Count")
        .unwrap()
        .as_integer()
        .unwrap()
}

/// Structural equality: resolve both graphs from the root and compare,
/// ignoring object numbers and stream `/Length`.
fn same_graph(a: &Document, ao: &Object, b: &Document, bo: &Object, depth: u32) -> bool {
    if depth > 64 {
        return true;
    }
    let ao = a.resolve(ao).unwrap();
    let bo = b.resolve(bo).unwrap();
    match (ao, bo) {
        (Object::Array(x), Object::Array(y)) => {
            x.len() == y.len()
                && x.iter()
                    .zip(y)
                    .all(|(p, q)| same_graph(a, p, b, q, depth + 1))
        }
        (Object::Dict(x), Object::Dict(y)) => same_dict(a, x, b, y, depth),
        (Object::Stream(x), Object::Stream(y)) => {
            same_dict(a, &x.dict, b, &y.dict, depth) && a.raw(x).unwrap() == b.raw(y).unwrap()
        }
        (x, y) => x == y,
    }
}

fn same_dict(a: &Document, x: &quire_pdf::Dict, b: &Document, y: &quire_pdf::Dict, d: u32) -> bool {
    let skip = |k: &[u8]| matches!(k, b"Length" | b"Parent" | b"Version");
    let xs: Vec<_> = x.iter().filter(|(k, _)| !skip(k.as_bytes())).collect();
    let ys: Vec<_> = y.iter().filter(|(k, _)| !skip(k.as_bytes())).collect();
    xs.len() == ys.len()
        && xs
            .iter()
            .zip(&ys)
            .all(|((k1, v1), (k2, v2))| k1 == k2 && same_graph(a, v1, b, v2, d + 1))
}

#[test]
fn corpus_round_trips_in_both_modes() {
    for name in FILES {
        let src = open(corpus(name));
        for opts in [SaveOptions::default(), classic()] {
            let out = src.save(&opts).unwrap();
            let back = strict(out.clone());
            assert!(!back.xref().reconstructed, "{name}");
            assert_eq!(page_count(&src), page_count(&back), "{name}");
            let root_a = Object::Ref(src.xref().root().unwrap());
            let root_b = Object::Ref(back.xref().root().unwrap());
            assert!(
                same_graph(&src, &root_a, &back, &root_b, 0),
                "{name} {opts:?}"
            );
            assert!(back.warnings().is_empty(), "{name}: {:?}", back.warnings());
        }
    }
}

#[test]
fn output_is_deterministic() {
    for name in FILES {
        let a = open(corpus(name)).save(&SaveOptions::default()).unwrap();
        let b = open(corpus(name)).save(&SaveOptions::default()).unwrap();
        assert_eq!(a, b, "{name}");
    }
}

#[test]
fn save_is_idempotent_after_one_pass() {
    let once = open(corpus("incremental.pdf"))
        .save(&SaveOptions::default())
        .unwrap();
    let twice = open(once.clone()).save(&SaveOptions::default()).unwrap();
    assert_eq!(once, twice);
}

#[test]
fn dense_numbering_and_object_streams() {
    let out = open(corpus("linearized.pdf"))
        .save(&SaveOptions::default())
        .unwrap();
    let doc = open(out);
    assert_eq!(
        doc.xref().root(),
        Some(ObjId::new(1, 0)),
        "catalog is first"
    );
    let nums: Vec<u32> = doc.xref().entries.keys().copied().collect();
    assert_eq!(nums, (0..nums.len() as u32).collect::<Vec<_>>(), "no gaps");
    assert!(
        doc.xref()
            .entries
            .values()
            .any(|e| matches!(e, XrefEntry::Compressed { .. }))
    );
    // Linearization dictionary is unreachable and dropped.
    for id in doc.object_ids() {
        let o = doc.get(id).unwrap();
        assert!(o.as_dict().is_none_or(|d| d.get(b"Linearized").is_none()));
    }
}

#[test]
fn header_version_rule() {
    let out = open(corpus("classic.pdf"))
        .save(&SaveOptions::default())
        .unwrap();
    let v = &out[..8];
    assert!(v >= &b"%PDF-1.5"[..], "{}", String::from_utf8_lossy(v));
    assert_eq!(&out[8..10], b"\n%");
}

#[test]
fn id_keeps_first_element_and_hashes_second() {
    let src = open(corpus("classic.pdf"));
    let out = src.save(&classic()).unwrap();
    let back = open(out);
    let Some(Object::Array(id)) = back.trailer().get(b"ID") else {
        panic!("no /ID")
    };
    assert_eq!(id.len(), 2);
    if let Some(Object::Array(orig)) = src.trailer().get(b"ID") {
        let (Object::String(a), Object::String(b)) = (&orig[0], &id[0]) else {
            panic!()
        };
        assert_eq!(a.bytes, b.bytes);
    }
    let Object::String(h) = &id[1] else { panic!() };
    assert_eq!(h.bytes.len(), 16);
}

#[test]
fn edits_and_new_streams_are_written() {
    let mut doc = open(corpus("classic.pdf"));
    let content = doc
        .add(Object::Stream(Box::new(quire_pdf::Stream {
            dict: quire_pdf::Dict::new(),
            data: StreamData::Owned {
                bytes: b"BT ET".repeat(50),
                encoded: false,
            },
        })))
        .unwrap();
    let root = doc.xref().root().unwrap();
    let mut cat = doc.get(root).unwrap().as_dict().unwrap().clone();
    cat.insert(Name::from("Extra"), Object::Ref(content));
    cat.insert(Name::from("Version"), Object::Name(Name::from("1.7")));
    doc.set(root, Object::Dict(cat));
    // An unreachable addition is not written.
    doc.add(Object::Integer(12345)).unwrap();

    let out = doc.save(&SaveOptions::default()).unwrap();
    assert!(
        out.starts_with(b"%PDF-1.7"),
        "catalog /Version raises the header"
    );
    let back = strict(out);
    let cat = back.catalog().unwrap();
    assert!(cat.get(b"Version").is_none(), "catalog /Version is dropped");
    let Object::Stream(s) = back.get_key(cat, b"Extra").unwrap() else {
        panic!()
    };
    assert_eq!(
        s.dict.get(b"Filter").and_then(Object::as_name),
        Some(&b"FlateDecode"[..])
    );
    assert_eq!(back.decoded(s).unwrap(), b"BT ET".repeat(50));
    assert!(
        !back
            .object_ids()
            .iter()
            .any(|id| back.get(*id).unwrap() == &Object::Integer(12345))
    );
}

/// `classic.pdf` with `count` more objects made by `object`, listed from the
/// catalog, saved; and the cross-reference stream's part of the output.
fn saved_with_extras(count: i64, object: impl Fn(i64) -> Object) -> (Vec<u8>, String) {
    let mut doc = open(corpus("classic.pdf"));
    let refs = (0..count)
        .map(|i| Object::Ref(doc.add(object(i)).unwrap()))
        .collect();
    let root = doc.xref().root().unwrap();
    let mut cat = doc.get(root).unwrap().as_dict().unwrap().clone();
    cat.insert(Name::from("Extra"), Object::Array(refs));
    doc.set(root, Object::Dict(cat));
    let out = doc.save(&SaveOptions::default()).unwrap();
    let at = out.windows(10).rposition(|w| w == b"/Type /XRe").unwrap();
    let xref = String::from_utf8_lossy(&out[at..]).into_owned();
    (out, xref)
}

/// A large cross-reference stream over objects in object streams is written
/// as row differences (`/Predictor 12`), a small one or one mostly of file
/// offsets as plain rows; both read back.
#[test]
fn xref_rows_are_predicted_when_that_is_smaller() {
    let stream = |i: i64| {
        Object::Stream(Box::new(quire_pdf::Stream {
            dict: quire_pdf::Dict::new(),
            data: StreamData::Owned {
                bytes: i.to_string().into_bytes(),
                encoded: false,
            },
        }))
    };
    type Make<'a> = &'a dyn Fn(i64) -> Object;
    let cases: [(i64, Make, bool); 3] = [
        (6000, &Object::Integer, true),
        (100, &Object::Integer, false),
        (1500, &stream, false),
    ];
    for (count, object, predicted) in cases {
        let (out, xref) = saved_with_extras(count, object);
        assert_eq!(
            xref.contains("/DecodeParms <</Columns 7/Predictor 12>>"),
            predicted,
            "{count} objects"
        );
        let back = strict(out);
        assert!(!back.xref().reconstructed);
        let cat = back.catalog().unwrap();
        let Object::Array(refs) = back.get_key(cat, b"Extra").unwrap() else {
            panic!("no /Extra")
        };
        assert_eq!(refs.len() as i64, count);
        for (i, r) in (0..).zip(refs) {
            match back.resolve(r).unwrap() {
                Object::Integer(n) => assert_eq!(*n, i),
                Object::Stream(s) => {
                    assert_eq!(back.decoded(s).unwrap(), i.to_string().into_bytes());
                }
                other => panic!("object {i} read back as {other:?}"),
            }
        }
        assert!(back.warnings().is_empty(), "{:?}", back.warnings());
    }
}

#[test]
fn qpdf_accepts_output() {
    if std::process::Command::new("qpdf")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("qpdf not installed; skipped");
        return;
    }
    let dir = std::env::temp_dir().join(format!("quire-writer-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for name in FILES {
        for (tag, opts) in [("xs", SaveOptions::default()), ("cl", classic())] {
            let out = open(corpus(name)).save(&opts).unwrap();
            let path = dir.join(format!("{tag}-{name}"));
            std::fs::write(&path, out).unwrap();
            let r = std::process::Command::new("qpdf")
                .arg("--check")
                .arg(&path)
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&r.stdout).into_owned()
                + &String::from_utf8_lossy(&r.stderr);
            assert!(
                r.status.success() && !text.contains("WARNING"),
                "{tag} {name}: {text}"
            );
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A sink that records how it was called (#53).
#[derive(Default)]
struct Recorder {
    total: Option<u64>,
    chunks: Vec<Vec<u8>>,
    fail_after: Option<usize>,
}

impl quire_pdf::Sink for Recorder {
    fn begin(&mut self, total: u64) -> quire_pdf::Result<()> {
        assert!(self.total.is_none(), "begin is called once");
        assert!(self.chunks.is_empty(), "begin comes first");
        self.total = Some(total);
        Ok(())
    }

    fn write(&mut self, bytes: &[u8]) -> quire_pdf::Result<()> {
        if self.fail_after == Some(self.chunks.len()) {
            return Err(quire_pdf::Error::new(
                quire_pdf::ErrorKind::InvalidArgument,
                "disk full",
            ));
        }
        self.chunks.push(bytes.to_vec());
        Ok(())
    }
}

#[test]
fn save_to_streams_exactly_what_save_returns() {
    for name in [
        "classic.pdf",
        "objstm.pdf",
        "incremental.pdf",
        "image.pdf",
        "linearized.pdf",
    ] {
        let doc = open(corpus(name));
        for opts in [
            SaveOptions::default(),
            SaveOptions {
                xref_stream: false,
                ..SaveOptions::default()
            },
            SaveOptions {
                compress: true,
                ..SaveOptions::default()
            },
            SaveOptions {
                incremental: true,
                ..SaveOptions::default()
            },
        ] {
            let whole = doc.save(&opts).unwrap();
            let mut rec = Recorder::default();
            let n = doc.save_to(&opts, &mut rec).unwrap();
            assert_eq!(n, whole.len() as u64, "{name}");
            assert_eq!(rec.total, Some(n), "{name}: size announced up front");
            assert_eq!(rec.chunks.concat(), whole, "{name}: same bytes");
        }
    }
    // Large stream data arrives as its own chunk, not copied into a buffer.
    let doc = open(corpus("image.pdf"));
    let mut rec = Recorder::default();
    doc.save_to(&SaveOptions::default(), &mut rec).unwrap();
    assert!(
        rec.chunks.len() > 2,
        "image data is passed through separately"
    );
}

#[test]
fn save_to_stops_at_a_sink_error() {
    let doc = open(corpus("image.pdf"));
    let mut rec = Recorder {
        fail_after: Some(1),
        ..Recorder::default()
    };
    let err = doc.save_to(&SaveOptions::default(), &mut rec).unwrap_err();
    assert!(err.to_string().contains("disk full"));
    assert_eq!(rec.chunks.len(), 1);
    // The document is unaffected.
    assert!(doc.save(&SaveOptions::default()).is_ok());
}

/// Compress writes at `compress_level` (D92): lower levels are no smaller,
/// the default is 6, and every level decodes to the same content.
#[test]
fn compress_level_is_honoured() {
    // ~200 KB of varied text, unfiltered, so compress Flate-encodes it.
    let mut words = Vec::new();
    let mut x: u32 = 1;
    for _ in 0..30_000 {
        x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        words.push(format!("w{} ", (x >> 16) % 997));
    }
    let text = words.concat();
    let objs = [
        "<</Type /Catalog /Pages 2 0 R>>".to_string(),
        "<</Type /Pages /Kids [3 0 R] /Count 1>>".to_string(),
        "<</Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] /Contents 4 0 R>>".to_string(),
        format!("<</Length {}>>\nstream\n{text}\nendstream", text.len()),
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(b"xref\n0 5\n0000000000 65535 f \n");
    for o in offsets {
        pdf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!("trailer\n<</Size 5 /Root 1 0 R>>\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
    );
    let doc = open(pdf);
    let at = |level: u8| {
        doc.save(&SaveOptions {
            compress: true,
            compress_level: level,
            ..SaveOptions::default()
        })
        .unwrap()
    };
    let (l1, l6, l9) = (at(1), at(6), at(9));
    assert!(
        l9.len() <= l6.len() && l6.len() < l1.len(),
        "{} {} {}",
        l1.len(),
        l6.len(),
        l9.len()
    );
    let default = doc
        .save(&SaveOptions {
            compress: true,
            ..SaveOptions::default()
        })
        .unwrap();
    assert_eq!(default, l6);
    assert_eq!(quire_pdf::DEFAULT_COMPRESS_LEVEL, 6);
    for out in [l1, l6, l9] {
        let d = strict(out);
        let page = d.page_tree().unwrap().pages[0].clone();
        assert_eq!(
            d.page_content(&page).unwrap().trim_ascii(),
            text.trim_ascii().as_bytes()
        );
    }
}

/// A one-page file whose content stream is `data` as stored, with `extra`
/// in its dictionary.
fn one_stream_pdf(extra: &str, data: &[u8]) -> Vec<u8> {
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    let head = [
        "<</Type /Catalog /Pages 2 0 R>>".to_string(),
        "<</Type /Pages /Kids [3 0 R] /Count 1>>".to_string(),
        "<</Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] /Contents 4 0 R>>".to_string(),
    ];
    for (i, o) in head.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    offsets.push(pdf.len());
    pdf.extend_from_slice(
        format!("4 0 obj\n<</Length {} {extra}>>\nstream\n", data.len()).as_bytes(),
    );
    pdf.extend_from_slice(data);
    pdf.extend_from_slice(b"\nendstream\nendobj\n");
    let xref = pdf.len();
    pdf.extend_from_slice(b"xref\n0 5\n0000000000 65535 f \n");
    for o in offsets {
        pdf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!("trailer\n<</Size 5 /Root 1 0 R>>\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
    );
    pdf
}

/// Long runs of one byte are written apart from the rest (D183): a stream
/// stored with the fastest Flate level, mostly white with some content
/// between, is smaller after compress and decodes to the same bytes.
#[test]
fn compress_recompresses_run_heavy_streams() {
    let mut x: u32 = 7;
    let mut plain = Vec::new();
    for band in 0..12u32 {
        for _ in 0..3000 {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            plain.push((x >> 20) as u8);
        }
        // Not the byte the band ended on, whatever it is.
        plain.extend(std::iter::repeat_n(255u8, 40_000 + 7919 * band as usize));
    }
    plain.extend_from_slice(b"tail");
    let fast = miniz_oxide::deflate::compress_to_vec_zlib(&plain, 1);
    let doc = open(one_stream_pdf("/Filter /FlateDecode", &fast));
    let out = doc
        .save(&SaveOptions {
            compress: true,
            ..SaveOptions::default()
        })
        .unwrap();
    assert!(out.len() < fast.len(), "{} vs {}", out.len(), fast.len());
    let d = strict(out);
    let page = d.page_tree().unwrap().pages[0].clone();
    assert_eq!(d.page_content(&page).unwrap(), [&plain[..], b"\n"].concat());
}

/// A stream already within 70% of its decoded size is left as written
/// (D183), so it is byte for byte what the input had.
#[test]
fn compress_keeps_nearly_incompressible_flate_streams() {
    let mut x: u32 = 99;
    let plain: Vec<u8> = (0..400_000)
        .map(|_| {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            // Noise with a little redundancy: it deflates to ~90%.
            ((x >> 16) as u8) & 0xfe
        })
        .collect();
    let fast = miniz_oxide::deflate::compress_to_vec_zlib(&plain, 1);
    assert!(fast.len() * 10 >= plain.len() * 7);
    let doc = open(one_stream_pdf("/Filter /FlateDecode", &fast));
    let out = doc
        .save(&SaveOptions {
            compress: true,
            ..SaveOptions::default()
        })
        .unwrap();
    assert!(
        out.windows(fast.len()).any(|w| w == &fast[..]),
        "stored bytes were rewritten"
    );
    let d = strict(out);
    let page = d.page_tree().unwrap().pages[0].clone();
    assert_eq!(d.page_content(&page).unwrap(), [&plain[..], b"\n"].concat());
}

/// A one-page file whose catalog's `/Big` is a dictionary holding `zeros`
/// zero integers (2 bytes each as written).
fn with_big_object(zeros: usize) -> Document {
    let body = "0 ".repeat(zeros);
    let objs = [
        "<</Type /Catalog /Pages 2 0 R /Big 4 0 R>>".to_string(),
        "<</Type /Pages /Kids [3 0 R] /Count 1>>".to_string(),
        "<</Type /Page /Parent 2 0 R /MediaBox [0 0 10 10]>>".to_string(),
        format!("<</Nums [{body}] /Tail (end)>>"),
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(b"xref\n0 5\n0000000000 65535 f \n");
    for o in offsets {
        pdf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!("trailer\n<</Size 5 /Root 1 0 R>>\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
    );
    open(pdf)
}

/// The saved `/Big` object: its xref entry and the length of its `/Nums`.
fn big_entry(out: Vec<u8>) -> (XrefEntry, usize) {
    let back = open(out);
    let cat = back.catalog().unwrap();
    let Some(Object::Ref(id)) = cat.get(b"Big") else {
        panic!("no /Big reference")
    };
    let entry = back.xref().entries[&id.num];
    let big = back.get(*id).unwrap().as_dict().unwrap();
    let Some(Object::Array(nums)) = big.get(b"Nums") else {
        panic!("no /Nums")
    };
    assert!(matches!(big.get(b"Tail"), Some(Object::String(s)) if s.bytes == b"end"));
    (entry, nums.len())
}

fn has_run_of_zeros(out: &[u8]) -> bool {
    let run = b"0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0";
    out.windows(run.len()).any(|w| w == run)
}

/// An object over 64 KiB, up to 512 KiB, gets an object stream of its own
/// (D191) rather than being written directly.
#[test]
fn large_object_gets_its_own_object_stream() {
    let out = with_big_object(50_000)
        .save(&SaveOptions::default())
        .unwrap(); // ~100 KB
    assert!(out.len() < 10_000, "{} bytes", out.len());
    assert!(!has_run_of_zeros(&out), "written directly");
    let (entry, n) = big_entry(out);
    assert!(matches!(entry, XrefEntry::Compressed { index: 0, .. }));
    assert_eq!(n, 50_000);
}

/// Over 512 KiB it is still written directly.
#[test]
fn huge_object_is_written_directly() {
    let out = with_big_object(300_000)
        .save(&SaveOptions::default())
        .unwrap(); // ~600 KB
    assert!(out.len() > 600_000, "{} bytes", out.len());
    assert!(has_run_of_zeros(&out));
    let (entry, n) = big_entry(out);
    assert!(matches!(entry, XrefEntry::InUse { .. }), "{entry:?}");
    assert_eq!(n, 300_000);
}

// ---- a page's /Contents keeps only streams (D193) ----------------------------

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

const OPS: &str = "0 0 m 10 10 l S";

/// One page (object 3, with no `/Type`) whose `/Contents` is `contents`;
/// object 4 is a dictionary, 5 a stream, 9 does not exist.
fn contents_pdf(contents: &str) -> Vec<u8> {
    let key = if contents.is_empty() {
        String::new()
    } else {
        format!("/Contents {contents}")
    };
    let stream = format!("<</Length {}>>\nstream\n{OPS}\nendstream", OPS.len());
    build(&[
        "<</Type /Catalog /Pages 2 0 R>>",
        "<</Type /Pages /Kids [3 0 R] /Count 1>>",
        &format!("<</Parent 2 0 R /MediaBox [0 0 100 100] {key}>>"),
        "<</Foo /Bar>>",
        &stream,
    ])
}

/// Save with each of the forms, reopen strictly and return the page's
/// `/Contents` as written plus its decoded content.
fn saved_contents(data: Vec<u8>, opts: &SaveOptions) -> (Option<Object>, Vec<u8>) {
    let out = open(data).save(opts).unwrap();
    let doc = strict(out);
    let pages = doc.pages().unwrap();
    assert_eq!(pages.len(), 1);
    (
        pages[0].dict.get(b"Contents").cloned(),
        doc.page_content(&pages[0]).unwrap(),
    )
}

fn each_form() -> [SaveOptions; 3] {
    [
        SaveOptions::default(),
        classic(),
        SaveOptions {
            compress: true,
            ..SaveOptions::default()
        },
    ]
}

fn assert_one_stream(c: Option<Object>) {
    match c {
        Some(Object::Array(a)) => {
            assert_eq!(a.len(), 1, "{a:?}");
            assert!(matches!(a[0], Object::Ref(_)), "{a:?}");
        }
        other => panic!("expected a one-element array, got {other:?}"),
    }
}

#[test]
fn contents_array_drops_missing_entry() {
    for opts in each_form() {
        let (c, content) = saved_contents(contents_pdf("[5 0 R 9 0 R]"), &opts);
        assert_one_stream(c);
        assert_eq!(content, format!("{OPS}\n").into_bytes());
        let (c, _) = saved_contents(contents_pdf("[9 0 R 5 0 R]"), &opts);
        assert_one_stream(c);
    }
}

#[test]
fn contents_array_of_only_missing_entries_is_removed() {
    for opts in each_form() {
        for form in ["[9 0 R]", "[9 0 R null 9 0 R]", "[null]"] {
            let (c, content) = saved_contents(contents_pdf(form), &opts);
            assert!(c.is_none(), "{form}: {c:?}");
            assert!(content.is_empty());
        }
    }
}

#[test]
fn contents_single_missing_or_non_stream_is_removed() {
    for opts in each_form() {
        for form in ["9 0 R", "4 0 R", "null", "42"] {
            let (c, content) = saved_contents(contents_pdf(form), &opts);
            assert!(c.is_none(), "{form}: {c:?}");
            assert!(content.is_empty());
        }
    }
}

#[test]
fn contents_array_drops_non_stream_entries() {
    for opts in each_form() {
        for form in [
            "[4 0 R 5 0 R]",
            "[5 0 R 4 0 R]",
            "[5 0 R 42 (x) <</A 1>> [5 0 R]]",
        ] {
            let (c, content) = saved_contents(contents_pdf(form), &opts);
            assert_one_stream(c);
            assert_eq!(content, format!("{OPS}\n").into_bytes(), "{form}");
        }
    }
}

/// Streams are never dropped or reshaped: a valid `/Contents` is written as
/// it was, as an array, a reference or an empty array.
#[test]
fn valid_contents_is_unchanged() {
    for (form, array) in [("5 0 R", false), ("[5 0 R]", true), ("[5 0 R 5 0 R]", true)] {
        let (c, _) = saved_contents(contents_pdf(form), &SaveOptions::default());
        match (c, array) {
            (Some(Object::Ref(_)), false) => {}
            (Some(Object::Array(a)), true) => {
                assert_eq!(a.len(), form.matches("5 0 R").count());
            }
            (other, _) => panic!("{form}: {other:?}"),
        }
    }
    let (c, _) = saved_contents(contents_pdf("[]"), &SaveOptions::default());
    assert!(matches!(c, Some(Object::Array(a)) if a.is_empty()));
}

/// Merge builds its own pages; the written `/Contents` still has no `null`.
#[test]
fn contents_through_merge_has_only_streams() {
    for form in ["[5 0 R 9 0 R]", "[9 0 R]", "9 0 R", "[4 0 R 5 0 R]"] {
        let d = open(contents_pdf(form));
        let inputs = [
            MergeInput {
                doc: &d,
                pages: None,
            },
            MergeInput {
                doc: &d,
                pages: None,
            },
        ];
        let out = merge(&inputs).unwrap().save(&classic()).unwrap();
        let doc = strict(out);
        let pages = doc.pages().unwrap();
        assert_eq!(pages.len(), 2, "{form}");
        for p in &pages {
            let valid = form.contains("5 0 R");
            match p.dict.get(b"Contents") {
                None => assert!(!valid, "{form}"),
                Some(Object::Array(a)) => {
                    assert!(valid, "{form}");
                    assert_eq!(a.len(), 1, "{form}: {a:?}");
                    assert!(
                        matches!(doc.resolve(&a[0]).unwrap(), Object::Stream(_)),
                        "{form}"
                    );
                }
                Some(other) => panic!("{form}: {other:?}"),
            }
            let content = doc.page_content(p).unwrap();
            assert_eq!(
                content,
                if form.contains("5 0 R") {
                    format!("{OPS}\n").into_bytes()
                } else {
                    Vec::new()
                }
            );
        }
    }
}

// ---- the page tree a save writes is valid ------------------------------------

/// Checks the tree under `/Root /Pages` as a validator does and returns
/// its page count: only `/Type /Page` and `/Type /Pages` kids, each node's
/// `/Count` the number of pages beneath it.
fn checked_tree(doc: &Document) -> i64 {
    fn walk(doc: &Document, node: &Object, depth: u32) -> i64 {
        assert!(depth < 16, "page tree too deep");
        let d = doc
            .resolve(node)
            .unwrap()
            .as_dict()
            .unwrap_or_else(|| panic!("page tree entry is not a dictionary: {node:?}"));
        match d.get(b"Type").and_then(Object::as_name) {
            Some(b"Page") => 1,
            Some(b"Pages") => {
                let Some(Object::Array(kids)) = d.get(b"Kids") else {
                    panic!("/Pages node without a /Kids array: {d:?}");
                };
                let n: i64 = kids.iter().map(|k| walk(doc, k, depth + 1)).sum();
                assert_eq!(
                    d.get(b"Count").and_then(Object::as_integer),
                    Some(n),
                    "{d:?}"
                );
                n
            }
            other => panic!("page tree entry of type {other:?}: {d:?}"),
        }
    }
    let cat = doc.catalog().unwrap();
    let root = cat.get(b"Pages").unwrap();
    assert!(matches!(root, Object::Ref(_)), "{root:?}");
    let top = doc.resolve(root).unwrap().as_dict().unwrap();
    assert_eq!(
        top.get(b"Type").and_then(Object::as_name),
        Some(&b"Pages"[..])
    );
    walk(doc, root, 0)
}

/// Saves `data` in each form and checks the output's tree has `pages`
/// pages (and that Quire reads the same number back).
fn assert_valid_tree(name: &str, data: Vec<u8>, pages: i64) {
    assert_eq!(
        open(data.clone()).pages().unwrap().len() as i64,
        pages,
        "{name}: opened page count"
    );
    for opts in each_form() {
        let out = open(data.clone()).save(&opts).unwrap();
        let doc = strict(out);
        assert_eq!(checked_tree(&doc), pages, "{name}");
        assert_eq!(doc.pages().unwrap().len() as i64, pages, "{name}");
    }
}

#[test]
fn damaged_pages_node_is_written_with_a_count_and_typed_kids() {
    // As qpdf's bad-direct-root.pdf: the /Count key is damaged and the
    // page has no /Type.
    assert_valid_tree(
        "no /Count",
        build(&[
            "<</Type /Catalog /Pages 2 0 R>>",
            "<</Type /Pages /Kids [3 0 R] /Cou#6et 1>>",
            "<</Parent 2 0 R /MediaBox [0 0 100 100]>>",
        ]),
        1,
    );
    assert_valid_tree(
        "wrong /Count, no /Type on the node",
        build(&[
            "<</Type /Catalog /Pages 2 0 R>>",
            "<</Kids [3 0 R 4 0 R] /Count 7>>",
            "<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 100]>>",
            "<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 100]>>",
        ]),
        2,
    );
}

#[test]
fn damaged_page_type_is_kept_and_relabelled() {
    // Regression: a page whose /Type is damaged (e.g. /Pag) is counted when
    // opening and must not be dropped on full save.
    assert_valid_tree(
        "damaged /Type /Pag",
        build(&[
            "<</Type /Catalog /Pages 2 0 R>>",
            "<</Type /Pages /Kids [3 0 R 4 0 R] /Count 2>>",
            "<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 100]>>",
            "<</Type /Pag /Parent 2 0 R /MediaBox [0 0 100 100]>>",
        ]),
        2,
    );
    assert_valid_tree(
        "root leaf with damaged /Type /Pag",
        build(&[
            "<</Type /Catalog /Pages 2 0 R>>",
            "<</Type /Pag /MediaBox [0 0 100 100]>>",
        ]),
        1,
    );
    assert_valid_tree(
        "catalog /Pages pointing to itself",
        build(&["<</Type /Catalog /Pages 1 0 R>>"]),
        1,
    );
}

#[test]
fn non_ref_and_repeated_kids_are_dropped_and_dict_kids_relabelled() {
    let data = build(&[
        "<</Type /Catalog /Pages 2 0 R>>",
        "<</Type /Pages /Kids [3 0 R 4 0 R 3 0 R 12 /Foo (x) 5 0 R] /Count 99>>",
        "<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 100]>>",
        "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica>>",
        "<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 100]>>",
    ]);
    assert_valid_tree("font and repeated kids", data, 3);
    // A nested node: counts at every level.
    assert_valid_tree(
        "nested",
        build(&[
            "<</Type /Catalog /Pages 2 0 R>>",
            "<</Type /Pages /Kids [3 0 R 6 0 R] /Count 1>>",
            "<</Type /Pages /Parent 2 0 R /Kids [4 0 R 5 0 R 7 0 R 12] /Count 5>>",
            "<</Type /Page /Parent 3 0 R /MediaBox [0 0 100 100]>>",
            "<</Type /Page /Parent 3 0 R /MediaBox [0 0 100 100]>>",
            "<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 100]>>",
            "<</Type /Font>>",
        ]),
        4,
    );
}

#[test]
fn tree_without_pages_is_written_empty() {
    // As tier-c/0000399.pdf, cut short: /Pages points at an object that
    // is not in the file.
    assert_valid_tree(
        "missing /Pages object",
        build(&["<</Type /Catalog /Pages 3 0 R /PageLayout /SinglePage>>"]),
        0,
    );
    assert_valid_tree("no /Pages", build(&["<</Type /Catalog>>"]), 0);
    assert_valid_tree(
        "direct /Pages",
        build(&["<</Type /Catalog /Pages <</Type /Pages /Kids [] /Count 0>>>>"]),
        0,
    );
    assert_valid_tree(
        "only non-ref kids",
        build(&[
            "<</Type /Catalog /Pages 2 0 R>>",
            "<</Type /Pages /Kids [12 /Foo (x)] /Count 1>>",
        ]),
        0,
    );
}

#[test]
fn pages_root_that_is_a_page_is_wrapped() {
    assert_valid_tree(
        "page as root",
        build(&[
            "<</Type /Catalog /Pages 2 0 R>>",
            "<</Type /Page /MediaBox [0 0 100 100]>>",
        ]),
        1,
    );
}

#[test]
fn missing_kid_keeps_a_valid_tree() {
    // The blank stand-in goes through merge's fresh tree.
    assert_valid_tree(
        "missing kid",
        build(&[
            "<</Type /Catalog /Pages 2 0 R>>",
            "<</Type /Pages /Kids [3 0 R 9 0 R] /Count 5>>",
            "<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 100]>>",
        ]),
        2,
    );
}

#[test]
fn damaged_or_missing_mediabox_gets_us_letter_fallback_on_save() {
    let letter = Object::Array([0, 0, 612, 792].map(Object::Integer).to_vec());
    let cases = [
        ("missing", "", ""),
        ("non-array name", "", "/MediaBox /Bad"),
        ("non-array integer", "", "/MediaBox 42"),
        ("too few numbers", "", "/MediaBox [0 0 100]"),
        ("too many numbers", "", "/MediaBox [0 0 100 100 5]"),
        ("non-number element", "", "/MediaBox [0 0 100 /x]"),
        ("zero area", "", "/MediaBox [0 0 0 100]"),
        ("dangling indirect box", "", "/MediaBox 99 0 R"),
        (
            "dangling indirect element",
            "",
            "/MediaBox [0 0 99 0 R 100]",
        ),
        ("inherited non-array", "/MediaBox /Bad", ""),
        ("inherited malformed array", "/MediaBox [0 0 100]", ""),
        (
            "direct damaged shadows valid parent",
            "/MediaBox [0 0 300 400]",
            "/MediaBox /Bad",
        ),
    ];
    let has_qpdf = std::process::Command::new("qpdf")
        .arg("--version")
        .output()
        .is_ok();
    for (name, parent_extra, page_extra) in cases {
        let data = build(&[
            "<</Type /Catalog /Pages 2 0 R>>",
            &format!("<</Type /Pages /Kids [3 0 R] /Count 1 {parent_extra}>>"),
            &format!("<</Type /Page /Parent 2 0 R /Resources <<>> {page_extra}>>"),
        ]);
        // Full save (plain + compress) and merge must all write a valid /MediaBox.
        for (mode, out) in [
            (
                "save",
                open(data.clone()).save(&SaveOptions::default()).unwrap(),
            ),
            (
                "compress",
                open(data.clone())
                    .save(&SaveOptions {
                        compress: true,
                        ..SaveOptions::default()
                    })
                    .unwrap(),
            ),
            (
                "merge",
                quire_pdf::merge(&[quire_pdf::MergeInput {
                    doc: &open(data.clone()),
                    pages: None,
                }])
                .unwrap()
                .save(&SaveOptions::default())
                .unwrap(),
            ),
        ] {
            let doc = strict(out.clone());
            let pages = doc.pages().unwrap();
            assert_eq!(pages.len(), 1, "{name} ({mode})");
            assert_eq!(
                pages[0].dict.get(b"MediaBox"),
                Some(&letter),
                "{name} ({mode})"
            );
            if has_qpdf {
                let p = std::env::temp_dir()
                    .join(format!("quire-mediabox-{}.pdf", name.replace(' ', "-")));
                std::fs::write(&p, &out).unwrap();
                let r = std::process::Command::new("qpdf")
                    .args(["--check", p.to_str().unwrap()])
                    .output()
                    .unwrap();
                let _ = std::fs::remove_file(&p);
                assert!(
                    r.status.success(),
                    "{name} ({mode}): qpdf status {:?}\nstdout:\n{}\nstderr:\n{}",
                    r.status,
                    String::from_utf8_lossy(&r.stdout),
                    String::from_utf8_lossy(&r.stderr)
                );
            }
        }
    }
}

#[test]
fn valid_inherited_mediabox_is_preserved_without_duplicating() {
    let data = build(&[
        "<</Type /Catalog /Pages 2 0 R>>",
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 400]>>",
        "<</Type /Page /Parent 2 0 R>>",
    ]);
    let out = open(data).save(&SaveOptions::default()).unwrap();
    let doc = strict(out);
    let pages = doc.pages().unwrap();
    assert_eq!(pages.len(), 1);
    let raw_page = doc.get(pages[0].id).unwrap().as_dict().unwrap();
    assert!(
        raw_page.get(b"MediaBox").is_none(),
        "valid inherited /MediaBox should not be duplicated onto the page leaf"
    );
    let info = doc.page_info(0).unwrap();
    assert_eq!((info.width, info.height), (300.0, 400.0));
}

/// A page drawing an image and a form, all carrying data no viewer shows.
/// Every such object is a dictionary or stream holding a `HIDDEN-*` mark.
fn hidden_data_pdf() -> Vec<u8> {
    let stream = |dict: &str, data: &str| {
        format!(
            "<< {dict} /Length {} >>\nstream\n{data}\nendstream",
            data.len()
        )
    };
    let xobject_extra = |m: &str| {
        format!(
            "/Metadata 8 0 R /PieceInfo << /App << /Private (HIDDEN-{m}-piece) >> >> \
             /Alternates [<< /Image 9 0 R >>] /OPI << /2.0 << /F (HIDDEN-{m}-opi) >> >>"
        )
    };
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R /Metadata 10 0 R \
         /PieceInfo << /App << /Private (HIDDEN-catalog-piece) >> >> >>"
            .to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R /Thumb 5 0 R \
         /PieceInfo << /App << /Private (HIDDEN-page-piece) >> >> \
         /Resources << /XObject << /Im 6 0 R /Fm 7 0 R >> >> >>"
            .to_string(),
        stream("", "q /Im Do Q q /Fm Do Q"),
        stream(
            "/Width 8 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8",
            "HIDDEN!!",
        ),
        stream(
            &format!(
                "/Type /XObject /Subtype /Image /Width 8 /Height 1 /ColorSpace /DeviceGray \
                 /BitsPerComponent 8 {}",
                xobject_extra("image")
            ),
            "SHOWNPIX",
        ),
        stream(
            &format!(
                "/Type /XObject /Subtype /Form /BBox [0 0 10 10] {}",
                xobject_extra("form")
            ),
            "0 0 5 5 re f",
        ),
        stream("/Type /Metadata /Subtype /XML", "HIDDEN-xobject-xmp"),
        stream(
            "/Type /XObject /Subtype /Image /Width 8 /Height 1 /ColorSpace /DeviceGray \
             /BitsPerComponent 8",
            "HIDDENAL",
        ),
        stream("/Type /Metadata /Subtype /XML", "SHOWN-document-xmp"),
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    let n = objs.len() + 1;
    out.extend_from_slice(format!("xref\n0 {n}\n0000000000 65535 f \n").as_bytes());
    for off in offsets {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!("trailer\n<< /Size {n} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
    );
    out
}

/// Every object of `data`: dictionaries as written and streams decoded.
fn everything(data: Vec<u8>) -> String {
    let doc = strict(data);
    let mut out = Vec::new();
    for id in doc.object_ids() {
        match doc.get(id).unwrap() {
            Object::Stream(s) => {
                quire_pdf::writer::write_object(&mut out, &Object::Dict(s.dict.clone()));
                out.extend(doc.decoded(s).unwrap());
            }
            o => quire_pdf::writer::write_object(&mut out, o),
        }
        out.push(b'\n');
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[test]
fn strip_hidden_removes_data_nothing_shows() {
    let doc = open(hidden_data_pdf());
    for compress in [false, true] {
        for xref_stream in [false, true] {
            let opts = SaveOptions {
                compress,
                xref_stream,
                strip_hidden: true,
                ..SaveOptions::default()
            };
            let all = everything(doc.save(&opts).unwrap());
            assert!(!all.contains("HIDDEN"), "{all}");
            for key in ["/PieceInfo", "/Thumb", "/Alternates", "/OPI"] {
                assert!(!all.contains(key), "{key} stayed: {all}");
            }
            // The document's own metadata and what the page shows stay.
            assert!(all.contains("SHOWN-document-xmp"));
            assert!(all.contains("SHOWNPIX") && all.contains("0 0 5 5 re f"));
        }
    }
}

#[test]
fn hidden_data_stays_without_strip_hidden() {
    let doc = open(hidden_data_pdf());
    for opts in [
        SaveOptions::default(),
        SaveOptions {
            compress: true,
            clean: true,
            ..SaveOptions::default()
        },
    ] {
        let all = everything(doc.save(&opts).unwrap());
        for mark in [
            "HIDDEN-catalog-piece",
            "HIDDEN-page-piece",
            "HIDDEN!!",
            "HIDDEN-image-piece",
            "HIDDEN-image-opi",
            "HIDDEN-form-piece",
            "HIDDEN-form-opi",
            "HIDDEN-xobject-xmp",
            "HIDDENAL",
        ] {
            assert!(all.contains(mark), "{mark} went");
        }
    }
}

#[test]
fn strip_hidden_cannot_be_incremental() {
    let doc = open(hidden_data_pdf());
    let e = doc
        .save(&SaveOptions {
            incremental: true,
            strip_hidden: true,
            ..SaveOptions::default()
        })
        .unwrap_err();
    assert_eq!(e.kind, quire_pdf::ErrorKind::InvalidArgument);
}

/// Object numbers far apart, so that the writer's list by number is much
/// shorter than the largest of them: the same graph is written, renumbered
/// from 1 (D250).
#[test]
fn sparse_object_numbers() {
    let far = 4_000_000_000u32;
    let bodies = [
        (1, format!("<</Type /Catalog /Pages {far} 0 R>>")),
        (7, "<</Title (t) /Self 7 0 R>>".to_owned()),
        (
            far,
            format!("<</Type /Pages /Kids [{} 0 R] /Count 1>>", far + 5),
        ),
        (
            far + 5,
            format!("<</Type /Page /Parent {far} 0 R /MediaBox [0 0 9 9] /Own 7 0 R /Gone 9 0 R>>"),
        ),
    ];
    let mut data = b"%PDF-1.4\n".to_vec();
    let mut table = "xref\n0 1\n0000000000 65535 f \n".to_owned();
    for (num, body) in &bodies {
        table.push_str(&format!("{num} 1\n{:010} 00000 n \n", data.len()));
        data.extend_from_slice(format!("{num} 0 obj\n{body}\nendobj\n").as_bytes());
    }
    let at = data.len();
    data.extend_from_slice(
        format!(
            "{table}trailer\n<</Size {} /Root 1 0 R /Info 7 0 R>>\nstartxref\n{at}\n%%EOF\n",
            far + 6
        )
        .as_bytes(),
    );
    let src = strict(data);
    assert_eq!(src.object_ids().last(), Some(&ObjId::new(far + 5, 0)));
    for opts in [SaveOptions::default(), classic()] {
        let back = strict(src.save(&opts).unwrap());
        let root = |d: &Document| Object::Ref(d.xref().root().unwrap());
        assert!(same_graph(&src, &root(&src), &back, &root(&back), 0));
        assert!(back.object_ids().iter().all(|id| id.num < 16));
    }
    // And through a merge, which copies into numbers of its own.
    let merged = merge(&[
        MergeInput {
            doc: &src,
            pages: None,
        },
        MergeInput {
            doc: &src,
            pages: None,
        },
    ])
    .unwrap();
    let back = strict(merged.save(&SaveOptions::default()).unwrap());
    assert_eq!(page_count(&back), 2);
}
