//! Reading pages from a file whose bytes have only partly arrived (D292).
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects
)]

use std::ops::Range;

use quire_pdf::{
    Dict, Document, ErrorKind, Limits, Name, ObjId, Object, OpenOptions, PageInfo, RenderOptions,
    SaveOptions, Stream, StreamData, TextOptions, TextPage,
};

// `fn run`, shared with the fuzz target.
include!("../../../fuzz/fuzz_targets/partial_body.rs");

const GENERATED: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/corpus/generated");

fn corpus(name: &str) -> Vec<u8> {
    let path = format!("{GENERATED}/{name}");
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn corpus_names() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(GENERATED)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.ends_with(".pdf"))
        .collect();
    names.sort();
    names
}

fn with_password(password: Option<&str>) -> OpenOptions {
    OpenOptions {
        password: password.map(str::to_owned),
        ..OpenOptions::default()
    }
}

/// The options a corpus file opens with, if it opens at all.
fn options(file: &[u8]) -> Option<OpenOptions> {
    [None, Some("user"), Some("caf\u{e9} \u{65e5}\u{672c}")]
        .into_iter()
        .map(with_password)
        .find(|o| Document::open(file.to_vec(), o.clone()).is_ok())
}

/// Everything read from a page.
#[derive(PartialEq)]
struct Reading {
    info: Result<PageInfo, String>,
    pixels: Result<(u32, u32, Vec<u8>), String>,
    text: Result<TextPage, String>,
}

fn reading(doc: &Document, page: usize) -> Reading {
    Reading {
        info: doc.page_info(page).map_err(|e| e.to_string()),
        pixels: doc
            .render_page(page, &RenderOptions::default())
            .map(|p| (p.width, p.height, p.data))
            .map_err(|e| e.to_string()),
        text: doc
            .page_text(page, &TextOptions::default())
            .map_err(|e| e.to_string()),
    }
}

/// A file arriving: a partial document, and what it has been given.
struct Arriving<'a> {
    doc: Document,
    file: &'a [u8],
    have: Vec<bool>,
    rounds: usize,
}

impl<'a> Arriving<'a> {
    fn new(file: &'a [u8], opts: OpenOptions) -> Arriving<'a> {
        Arriving {
            doc: Document::open_partial(file.len(), opts).unwrap(),
            file,
            have: vec![false; file.len()],
            rounds: 0,
        }
    }

    /// Supply exactly what was asked for.
    fn give(&mut self, asked: &[Range<usize>]) {
        let mut after = 0;
        for r in asked {
            assert!(r.start >= after, "not sorted and apart: {asked:?}");
            assert!(r.start < r.end && r.end <= self.file.len(), "{asked:?}");
            assert!(!self.have[r.clone()].contains(&true), "asked again: {r:?}");
            after = r.end + 1;
            self.doc.supply(r.start, &self.file[r.clone()]).unwrap();
            self.have[r.clone()].fill(true);
        }
        self.rounds += 1;
        assert!(self.rounds < 200, "too many rounds");
    }

    fn supplied(&self) -> usize {
        self.have.iter().filter(|h| **h).count()
    }

    /// Ask, supply and read until the page is read with nothing missing.
    fn read(&mut self, page: usize) -> Result<Reading, quire_pdf::Error> {
        loop {
            let mut asked = self.doc.prepare_page(page)?;
            if asked.is_empty() {
                let got = reading(&self.doc, page);
                asked = self.doc.take_missing();
                if asked.is_empty() {
                    return Ok(got);
                }
            }
            self.give(&asked);
        }
    }

    fn finish(mut self) -> Document {
        for i in 0..self.file.len() {
            if !self.have[i] {
                self.doc.supply(i, &self.file[i..=i]).unwrap();
            }
        }
        self.doc.finish_partial().unwrap()
    }
}

fn warnings(doc: &Document) -> String {
    format!("{:?}", doc.warnings())
}

#[test]
fn every_corpus_page_reads_as_from_the_whole_file() {
    let mut files = 0;
    for name in corpus_names() {
        let file = corpus(&name);
        let Some(opts) = options(&file) else {
            continue;
        };
        files += 1;
        let open = || Document::open(file.clone(), opts.clone()).unwrap();
        let count = open().pages().unwrap().len();
        let mut kept = Arriving::new(&file, opts.clone());
        for page in 0..count {
            let want = reading(&open(), page);
            // A document that has read the pages before, and a fresh one.
            let got = kept.read(page).unwrap();
            assert!(got == want, "{name} page {page}");
            let mut fresh = Arriving::new(&file, opts.clone());
            let got = fresh.read(page).unwrap();
            assert!(got == want, "{name} page {page}, fresh");
            println!(
                "{name} page {page}: {} of {} bytes, {} rounds",
                fresh.supplied(),
                file.len(),
                fresh.rounds
            );
        }
        assert_eq!(warnings(&kept.finish()), warnings(&open()), "{name}");
    }
    assert!(files >= 25, "{files}");
}

#[test]
fn the_page_count_is_asked_for_the_same_way() {
    for name in [
        "classic.pdf",
        "objstm.pdf",
        "linearized.pdf",
        "incremental.pdf",
    ] {
        let file = corpus(name);
        let mut a = Arriving::new(&file, OpenOptions::default());
        let count = loop {
            match a.doc.prepare_count().unwrap() {
                Ok(n) => break n,
                Err(asked) => a.give(&asked),
            }
        };
        assert_eq!(count, 3, "{name}");
    }
}

// ---- built files ---------------------------------------------------------

const PAGES: usize = 300;

/// Distinct content of about 20 KB.
fn content(page: usize) -> Vec<u8> {
    let mut s = format!("BT /F1 12 Tf 10 180 Td (page {page}) Tj ET\n");
    let mut i = 0;
    while s.len() < 20_000 {
        s += &format!(
            "{} {} {} {} re f\n",
            (i * 7 + page) % 190,
            (i * 13) % 170,
            1 + (i + page) % 5,
            1 + i % 3
        );
        i += 1;
    }
    s.into_bytes()
}

fn dict(entries: &[(&str, Object)]) -> Dict {
    let mut d = Dict::new();
    for (k, v) in entries {
        d.insert(Name::from(*k), v.clone());
    }
    d
}

fn name(n: &str) -> Object {
    Object::Name(Name::from(n))
}

fn refs(ids: &[ObjId]) -> Object {
    Object::Array(ids.iter().map(|i| Object::Ref(*i)).collect())
}

/// A 300-page document, the media box and resources inherited from the
/// root, saved by Quire's writer.
fn big(nested: bool, xref_stream: bool) -> Vec<u8> {
    let mut doc = Document::empty(OpenOptions::default());
    let root = ObjId::new(2, 0);
    let font = doc
        .add(Object::Dict(dict(&[
            ("Type", name("Font")),
            ("Subtype", name("Type1")),
            ("BaseFont", name("Helvetica")),
        ])))
        .unwrap();
    let per = if nested { 30 } else { PAGES };
    let mut nodes = Vec::new();
    let mut leaves = Vec::new();
    for at in (0..PAGES).step_by(per) {
        let node = if nested {
            doc.add(Object::Null).unwrap()
        } else {
            root
        };
        let mut kids = Vec::new();
        for page in at..at + per {
            let bytes = content(page);
            let data = StreamData::Owned {
                bytes,
                encoded: false,
            };
            let stream = Stream {
                dict: Dict::new(),
                data,
            };
            let contents = doc.add(Object::Stream(Box::new(stream))).unwrap();
            let leaf = dict(&[
                ("Type", name("Page")),
                ("Parent", Object::Ref(node)),
                ("Contents", Object::Ref(contents)),
            ]);
            kids.push(doc.add(Object::Dict(leaf)).unwrap());
        }
        leaves.extend(kids.iter().copied());
        if nested {
            let d = dict(&[
                ("Type", name("Pages")),
                ("Parent", Object::Ref(root)),
                ("Kids", refs(&kids)),
                ("Count", Object::Integer(per as i64)),
            ]);
            doc.set(node, Object::Dict(d));
            nodes.push(node);
        }
    }
    let fonts = Object::Dict(dict(&[("F1", Object::Ref(font))]));
    let d = dict(&[
        ("Type", name("Pages")),
        ("Kids", refs(if nested { &nodes } else { &leaves })),
        ("Count", Object::Integer(PAGES as i64)),
        (
            "MediaBox",
            Object::Array([0, 0, 200, 200].map(Object::Integer).to_vec()),
        ),
        ("Resources", Object::Dict(dict(&[("Font", fonts)]))),
    ]);
    doc.set(root, Object::Dict(d));
    let opts = SaveOptions {
        xref_stream,
        ..SaveOptions::default()
    };
    doc.save(&opts).unwrap()
}

#[test]
fn a_page_of_a_large_file_needs_a_small_part_of_it() {
    for (nested, xref_stream) in [(false, false), (false, true), (true, false), (true, true)] {
        let file = big(nested, xref_stream);
        let whole = Document::open(file.clone(), OpenOptions::default()).unwrap();
        assert!(whole.warnings().is_empty());
        assert_eq!(whole.pages().unwrap().len(), PAGES);
        let mut a = Arriving::new(&file, OpenOptions::default());
        let got = a.read(150).unwrap();
        assert!(got == reading(&whole, 150));
        assert!(got.text.unwrap().lines().count() == 1);
        assert!(a.doc.warnings().is_empty(), "{}", warnings(&a.doc));
        let (bytes, rounds) = (a.supplied(), a.rounds);
        println!(
            "nested {nested}, xref stream {xref_stream}: page 150 took {bytes} of {} bytes \
             in {rounds} rounds",
            file.len()
        );
        assert!(bytes < file.len() / 10, "{bytes} of {}", file.len());
        assert!(rounds <= 8, "{rounds}");
        // The next page costs little more.
        let got = a.read(151).unwrap();
        assert!(got == reading(&whole, 151));
        println!(
            "  page 151: {} more bytes, {} more rounds",
            a.supplied() - bytes,
            a.rounds - rounds
        );
        assert!(a.supplied() - bytes < 100_000);
        // An unprepared page is never read as blank.
        reading(&a.doc, 7);
        assert!(!a.doc.take_missing().is_empty());
        let a = a.finish();
        assert_eq!(a.save(&SaveOptions::default()).unwrap().len(), {
            whole.save(&SaveOptions::default()).unwrap().len()
        });
    }
}

/// A linearized file (Annex F) by hand: the first page's objects and their
/// section first, then `pages - 1` more pages of about 5 KB, then the main
/// section. `short` is taken from the stated length.
fn linearized(pages: usize, short: usize) -> Vec<u8> {
    let build = |len: usize, end: usize, main: usize| {
        let mut out = b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n".to_vec();
        let first_at = |out: &Vec<u8>| out.len();
        let mut at = vec![0usize; 6 + 2 * pages];
        let obj = |out: &mut Vec<u8>, at: &mut Vec<usize>, num: usize, body: &[u8]| {
            at[num] = out.len();
            out.extend_from_slice(format!("{num} 0 obj\n").as_bytes());
            out.extend_from_slice(body);
            out.extend_from_slice(b"\nendobj\n");
        };
        let lin = format!(
            "<</Linearized 1 /L {len:010} /O 3 /E {end:010} /N {pages} /H [0 0] /T {main:010}>>"
        );
        obj(&mut out, &mut at, 1, lin.as_bytes());
        let size = 6 + 2 * pages;
        // The first page's section, whose offsets are filled in below.
        let section = first_at(&out);
        out.extend_from_slice(b"xref\n0 6\n0000000000 65535 f \n");
        let table = out.len();
        out.extend_from_slice(&b"0000000000 00000 n \n".repeat(5));
        out.extend_from_slice(
            format!(
                "trailer\n<</Size {size} /Root 2 0 R /Prev {main:010}>>\nstartxref\n0\n%%EOF\n"
            )
            .as_bytes(),
        );
        obj(&mut out, &mut at, 2, b"<</Type /Catalog /Pages 6 0 R>>");
        let page = |contents: usize| {
            format!(
                "<</Type /Page /Parent 6 0 R /MediaBox [0 0 200 200] \
                 /Resources <</Font <</F1 5 0 R>>>> /Contents {contents} 0 R>>"
            )
        };
        let stream = |i: usize| {
            let c = content(i);
            let mut s = b"<</Length 5000>>\nstream\n".to_vec();
            s.extend_from_slice(&c[..5000]);
            s.extend_from_slice(b"\nendstream");
            s
        };
        obj(&mut out, &mut at, 3, page(4).as_bytes());
        obj(&mut out, &mut at, 4, &stream(0));
        obj(
            &mut out,
            &mut at,
            5,
            b"<</Type /Font /Subtype /Type1 /BaseFont /Helvetica>>",
        );
        let end_of_first = out.len();
        let kids: String = (1..pages)
            .map(|i| format!(" {} 0 R", 6 + 2 * i - 1))
            .collect();
        let root = format!("<</Type /Pages /Count {pages} /Kids [3 0 R{kids}]>>");
        obj(&mut out, &mut at, 6, root.as_bytes());
        for i in 1..pages {
            let num = 6 + 2 * i - 1;
            obj(&mut out, &mut at, num, page(num + 1).as_bytes());
            obj(&mut out, &mut at, num + 1, &stream(i));
        }
        let main_at = out.len();
        let last = 6 + 2 * (pages - 1);
        out.extend_from_slice(format!("xref\n6 {}\n", last - 5).as_bytes());
        for o in &at[6..=last] {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!("trailer\n<</Size {size}>>\nstartxref\n{section}\n%%EOF\n").as_bytes(),
        );
        for (i, o) in at[1..6].iter().enumerate() {
            let entry = format!("{o:010}");
            out[table + 20 * i..table + 20 * i + 10].copy_from_slice(entry.as_bytes());
        }
        (out, end_of_first, main_at)
    };
    let (draft, end, main) = build(0, 0, 0);
    build(draft.len() - short, end, main).0
}

/// Supply `file` from the start, `step` bytes at a time, until page 0 reads.
/// Returns how much that took.
fn arrive(file: &[u8], step: usize) -> usize {
    let whole = Document::open(file.to_vec(), OpenOptions::default()).unwrap();
    let want = reading(&whole, 0);
    let mut doc = Document::open_partial(file.len(), OpenOptions::default()).unwrap();
    let mut sent = 0;
    loop {
        if doc.prepare_page(0).unwrap().is_empty() {
            let got = reading(&doc, 0);
            if doc.take_missing().is_empty() {
                assert!(got == want, "after {sent} bytes");
                return sent;
            }
        }
        assert!(sent < file.len(), "not ready with every byte");
        let n = step.min(file.len() - sent);
        doc.supply(sent, &file[sent..sent + n]).unwrap();
        sent += n;
    }
}

#[test]
fn the_first_page_of_a_linearized_file_reads_before_the_end() {
    let file = corpus("linearized.pdf");
    let sent = arrive(&file, 1);
    println!(
        "linearized.pdf: page 0 after {sent} of {} bytes",
        file.len()
    );
    assert!(sent < file.len() * 2 / 3, "{sent}");

    let file = linearized(50, 0);
    let whole = Document::open(file.clone(), OpenOptions::default()).unwrap();
    assert!(whole.warnings().is_empty(), "{}", warnings(&whole));
    assert_eq!(whole.pages().unwrap().len(), 50);
    let sent = arrive(&file, 512);
    println!(
        "built linearized: page 0 after {sent} of {} bytes",
        file.len()
    );
    assert!(sent < 8 * 1024, "{sent}");

    // With byte ranges, later pages ask for the main section and go on.
    let mut a = Arriving::new(&file, OpenOptions::default());
    assert_eq!(a.doc.prepare_count().unwrap().unwrap_err()[0].start, 0);
    for page in [0, 30, 0] {
        let got = a.read(page).unwrap();
        assert!(got == reading(&whole, page), "page {page}");
    }
    assert!(a.supplied() < file.len());
    assert_eq!(warnings(&a.finish()), warnings(&whole));
}

#[test]
fn a_file_longer_than_it_says_is_not_taken_as_linearized() {
    let file = linearized(50, 1);
    assert_eq!(arrive(&file, 512), file.len());
}

// ---- the API ---------------------------------------------------------------

#[test]
fn bytes_may_come_in_any_order_and_overlap() {
    let file = corpus("classic.pdf");
    let mut doc = Document::open_partial(file.len(), OpenOptions::default()).unwrap();
    let mut at = file.len();
    while at > 0 {
        let from = at.saturating_sub(100);
        let to = (at + 30).min(file.len());
        doc.supply(from, &file[from..to]).unwrap();
        at = from;
    }
    doc.supply(file.len(), &[]).unwrap();
    assert!(doc.prepare_page(1).unwrap().is_empty());
    let whole = Document::open(file.clone(), OpenOptions::default()).unwrap();
    assert!(reading(&doc, 1) == reading(&whole, 1));
    assert!(doc.take_missing().is_empty());
}

#[test]
fn bad_arguments_saving_and_finishing_early_are_refused() {
    let file = corpus("classic.pdf");
    let len = file.len();
    let mut doc = Document::open_partial(len, OpenOptions::default()).unwrap();
    let invalid = |e: quire_pdf::Error| assert_eq!(e.kind, ErrorKind::InvalidArgument, "{e}");
    invalid(doc.supply(len, b"x").unwrap_err());
    invalid(doc.supply(usize::MAX, b"x").unwrap_err());
    invalid(doc.supply(1, &file).unwrap_err());
    doc.supply(0, &file[..10]).unwrap();
    for incremental in [false, true] {
        let opts = SaveOptions {
            incremental,
            ..SaveOptions::default()
        };
        invalid(doc.save(&opts).unwrap_err());
    }
    invalid(doc.finish_partial().unwrap_err());

    let mut whole = Document::open(file.clone(), OpenOptions::default()).unwrap();
    invalid(whole.supply(0, b"%").unwrap_err());
    assert!(whole.take_missing().is_empty());
    assert!(whole.prepare_page(0).unwrap().is_empty());
    invalid(whole.into_partial_bytes().unwrap_err());

    let small = OpenOptions {
        limits: Limits {
            max_file_size: 10,
            ..Limits::default()
        },
        ..OpenOptions::default()
    };
    let e = Document::open_partial(11, small).unwrap_err();
    assert!(matches!(e.kind, ErrorKind::Limit(_)));
    assert!(Document::open_partial(usize::MAX, OpenOptions::default()).is_err());

    // Every byte there: still partial until finished.
    let mut doc = Document::open_partial(len, OpenOptions::default()).unwrap();
    doc.supply(0, &file).unwrap();
    assert_eq!(doc.prepare_count().unwrap(), Ok(3));
    invalid(doc.save(&SaveOptions::default()).unwrap_err());
    let (bytes, _) = doc.into_partial_bytes().unwrap();
    assert_eq!(bytes, file);
}

#[test]
fn a_page_past_the_end_is_refused() {
    for name in ["classic.pdf", "linearized.pdf"] {
        let file = corpus(name);
        let mut a = Arriving::new(&file, OpenOptions::default());
        for page in [3, usize::MAX] {
            // Before and after the rest of the file is there.
            let e = loop {
                match a.doc.prepare_page(page) {
                    Ok(asked) => a.give(&asked),
                    Err(e) => break e,
                }
            };
            assert_eq!(e.kind, ErrorKind::InvalidArgument, "{name}: {e}");
        }
        a.doc.supply(0, &file).unwrap();
        let e = a.doc.prepare_page(3).unwrap_err();
        assert_eq!(e.kind, ErrorKind::InvalidArgument, "{name}: {e}");
    }
}

#[test]
fn a_wrong_password_is_an_error() {
    for name in ["encrypted-rc4-128.pdf", "encrypted-aes256-objstm.pdf"] {
        let file = corpus(name);
        for password in [None, Some("wrong")] {
            let mut a = Arriving::new(&file, with_password(password));
            let e = a.read(0).err().unwrap();
            assert_eq!(e.kind, ErrorKind::Password, "{name}: {e}");
            // And again, not read as if unencrypted.
            let e = a.doc.prepare_page(0).unwrap_err();
            assert_eq!(e.kind, ErrorKind::Password, "{name}: {e}");
        }
    }
}

/// A classic-xref PDF from object bodies (object i+1 = bodies[i]), with a
/// further object of `far` bytes before each, to keep them apart.
fn build(bodies: &[Vec<u8>], far: usize, trailer: &str) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let size = 1 + bodies.len() * if far > 0 { 2 } else { 1 };
    let mut offsets = vec![0; size];
    let mut obj = |out: &mut Vec<u8>, num: usize, body: &[u8]| {
        offsets[num] = out.len();
        out.extend_from_slice(format!("{num} 0 obj\n").as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    };
    for (i, body) in bodies.iter().enumerate() {
        if far > 0 {
            let filler = format!("({})", "-".repeat(far));
            obj(&mut out, bodies.len() + 1 + i, filler.as_bytes());
        }
        obj(&mut out, i + 1, body);
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for o in &offsets[1..] {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    let trailer = trailer.replace("XREF", &xref.to_string());
    out.extend_from_slice(
        format!("trailer\n<</Size {size} /Root 1 0 R{trailer}>>\nstartxref\n{xref}\n%%EOF\n")
            .as_bytes(),
    );
    out
}

fn body(s: &str) -> Vec<u8> {
    s.as_bytes().to_vec()
}

fn page(parent: usize, contents: usize) -> Vec<u8> {
    body(&format!(
        "<</Type /Page /Parent {parent} 0 R /MediaBox [0 0 100 100] /Contents {contents} 0 R>>"
    ))
}

fn drawing(n: usize) -> Vec<u8> {
    let c = format!("{n} {n} 40 40 re f");
    body(&format!("<</Length {}>>\nstream\n{c}\nendstream", c.len()))
}

/// Every page reads as from the whole file, and the finished document warns
/// as the whole file does. Returns how much the pages took.
fn same_as_whole(file: &[u8]) -> usize {
    let open = || Document::open(file.to_vec(), OpenOptions::default()).unwrap();
    let count = open().pages().unwrap().len();
    let mut a = Arriving::new(file, OpenOptions::default());
    for page in 0..count {
        let mut fresh = Arriving::new(file, OpenOptions::default());
        assert!(
            fresh.read(page).unwrap() == reading(&open(), page),
            "{page}"
        );
        // A count the file overstates or understates may refuse the page.
        match a.read(page) {
            Ok(got) => assert!(got == reading(&open(), page), "page {page}, kept"),
            Err(e) => assert_eq!(e.kind, ErrorKind::InvalidArgument),
        }
    }
    let supplied = a.supplied();
    assert_eq!(warnings(&a.finish()), warnings(&open()));
    supplied
}

const CATALOG: &str = "<</Type /Catalog /Pages 2 0 R>>";
const FAR: usize = 100_000;

#[test]
fn damaged_and_unusual_page_trees() {
    let tree = |root: &str| {
        let bodies = [
            body(CATALOG),
            body(root),
            body("<</Type /Pages /Parent 2 0 R /Kids [4 0 R 5 0 R] /Count 2>>"),
            page(3, 6),
            page(3, 7),
            drawing(1),
            drawing(2),
            page(2, 6),
        ];
        build(&bodies, FAR, "")
    };
    // Sound: a node and a page.
    let file = tree("<</Type /Pages /Kids [3 0 R 8 0 R] /Count 3>>");
    assert!(same_as_whole(&file) < file.len() / 2);
    for root in [
        // A loop, a repeated kid, a direct kid, a null kid.
        "<</Type /Pages /Kids [3 0 R 2 0 R] /Count 4>>",
        "<</Type /Pages /Kids [8 0 R 8 0 R] /Count 2>>",
        "<</Type /Pages /Kids [3 0 R 3 0 R] /Count 4>>",
        "<</Type /Pages /Kids [<</Type /Page>> 8 0 R] /Count 2>>",
        "<</Type /Pages /Kids [99 0 R 8 0 R] /Count 2>>",
        // A count too high, one too low for the kids, none.
        "<</Type /Pages /Kids [3 0 R 8 0 R] /Count 90>>",
        "<</Type /Pages /Kids [3 0 R 8 0 R] /Count 1>>",
        "<</Type /Pages /Kids [3 0 R 8 0 R]>>",
    ] {
        same_as_whole(&tree(root));
    }
}

#[test]
fn an_indirect_length_elsewhere_in_the_file() {
    let content = "5 5 40 40 re f";
    let bodies = [
        body(CATALOG),
        body("<</Type /Pages /Kids [3 0 R] /Count 1>>"),
        page(2, 4),
        body(&format!("<</Length 6 0 R>>\nstream\n{content}\nendstream")),
        drawing(9),
        body(&content.len().to_string()),
    ];
    let file = build(&bodies, FAR, "");
    assert!(same_as_whole(&file) < file.len() - FAR);
}

#[test]
fn an_object_that_runs_past_where_another_is_said_to_start() {
    // Object 5's offset is inside object 4's stream.
    let inner = "5 0 obj\n(inside)\nendobj\n";
    let content = format!("5 5 40 40 re f\n%\n{inner}10 10 5 5 re f");
    let bodies = [
        body(CATALOG),
        body("<</Type /Pages /Kids [3 0 R] /Count 1>>"),
        page(2, 4),
        body(&format!(
            "<</Length {}>>\nstream\n{content}\nendstream",
            content.len()
        )),
        body("(replaced)"),
    ];
    let mut file = build(&bodies, 0, "");
    let inside = file
        .windows(inner.len())
        .position(|w| w == inner.as_bytes())
        .unwrap();
    let listed = file
        .windows(b"5 0 obj\n(replaced)".len())
        .position(|w| w == b"5 0 obj\n(replaced)")
        .unwrap();
    let entry = format!("{listed:010} 00000 n ");
    let at = file
        .windows(entry.len())
        .position(|w| w == entry.as_bytes())
        .unwrap();
    file[at..at + 10].copy_from_slice(format!("{inside:010}").as_bytes());
    same_as_whole(&file);
}

#[test]
fn a_prev_chain_that_loops() {
    let bodies = [
        body(CATALOG),
        body("<</Type /Pages /Kids [3 0 R] /Count 1>>"),
        page(2, 4),
        drawing(3),
    ];
    same_as_whole(&build(&bodies, FAR, " /Prev XREF"));
    same_as_whole(&build(&bodies, FAR, " /Prev 3"));
}

/// A hybrid file (§7.5.8.4): a classic table, and a stream far from it that
/// lists what the table marks free.
#[test]
fn a_hybrid_file_needs_its_stream_too() {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut at = Vec::new();
    let pad = vec![b'-'; FAR];
    let drawn = drawing(3);
    let bodies = [
        body(CATALOG),
        body("<</Type /Pages /Kids [3 0 R] /Count 1>>"),
        page(2, 4),
        drawn,
    ];
    let obj = |out: &mut Vec<u8>, num: usize, body: &[u8]| {
        let start = out.len();
        out.extend_from_slice(format!("{num} 0 obj\n").as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
        start
    };
    for (i, b) in bodies.iter().enumerate() {
        at.push(obj(&mut out, i + 1, b));
    }
    let mut filler = b"(".to_vec();
    filler.extend(&pad);
    filler.push(b')');
    at.push(obj(&mut out, 5, &filler));
    // Object 4 in the stream: type 1, a 4-byte offset, generation 0.
    let mut row = vec![1u8];
    row.extend(u32::try_from(at[3]).unwrap().to_be_bytes());
    row.push(0);
    let mut stm = b"<</Type /XRef /Size 7 /W [1 4 1] /Index [4 1] /Length 6>>\nstream\n".to_vec();
    stm.extend(row);
    stm.extend_from_slice(b"\nendstream");
    let stm_at = obj(&mut out, 6, &stm);
    let mut filler_after = b"(".to_vec();
    filler_after.extend(&pad);
    filler_after.push(b')');
    at.push(obj(&mut out, 7, &filler_after));
    let xref = out.len();
    out.extend_from_slice(b"xref\n0 8\n0000000000 65535 f \n");
    for o in &at[..3] {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(b"0000000000 00000 f \n");
    for o in [at[4], stm_at, at[5]] {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!("trailer\n<</Size 8 /Root 1 0 R /XRefStm {stm_at}>>\nstartxref\n{xref}\n%%EOF\n")
            .as_bytes(),
    );
    let whole = Document::open(out.clone(), OpenOptions::default()).unwrap();
    assert!(whole.warnings().is_empty(), "{}", warnings(&whole));
    assert!(reading(&whole, 0).pixels.unwrap().2.contains(&0));
    assert!(same_as_whole(&out) < out.len());
}

#[test]
fn a_large_cross_reference_table_takes_few_rounds() {
    let mut bodies = vec![
        body(CATALOG),
        body("<</Type /Pages /Kids [3 0 R] /Count 1>>"),
        page(2, 4),
        drawing(3),
    ];
    bodies.resize(40_000, body("()"));
    let file = build(&bodies, 0, "");
    let mut a = Arriving::new(&file, OpenOptions::default());
    a.read(0).unwrap();
    println!(
        "800 KB table: {} of {} bytes in {} rounds",
        a.supplied(),
        file.len(),
        a.rounds
    );
    assert!(a.rounds <= 10, "{}", a.rounds);
    assert!(a.supplied() < file.len() * 3 / 4);
}

// ---- hostile input ---------------------------------------------------------

/// Mutated files through the fuzz target's body.
#[test]
fn mutated_files_only_ask_for_what_is_absent_and_never_panic() {
    let mut seeds: Vec<Vec<u8>> = corpus_names()
        .iter()
        // The R6 password hash is too slow unoptimised; R5 covers AES-256.
        .filter(|n| !n.starts_with("encrypted-aes256") || n.ends_with("-r5.pdf"))
        .map(|n| corpus(n))
        .filter(|f| f.len() < 10_000)
        .collect();
    seeds.push(linearized(3, 0));
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut below = move |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % n.max(1) as u64) as usize
    };
    for round in 0..4000 {
        let mut file = seeds[round % seeds.len()].clone();
        for _ in 0..below(6) {
            let at = below(file.len());
            match below(6) {
                0 => file[at] = below(256) as u8,
                1 => file[at] = b"0123456789 []<>/R"[below(17)],
                2 => file.truncate(at.max(1)),
                3 => {
                    let n = below(40).min(file.len() - at);
                    file.drain(at..at + n);
                }
                4 => {
                    let n = below(200).min(file.len() - at);
                    let copy = file[at..at + n].to_vec();
                    let to = below(file.len());
                    file.splice(to..to, copy);
                }
                // Padding, so that the rounds are more than one.
                _ => {
                    let n = below(3000);
                    file.splice(at..at, std::iter::repeat_n(b' ', n));
                }
            }
        }
        let mut input = (below(usize::MAX) as u64).to_le_bytes().to_vec();
        input.extend(file);
        run(&input);
    }
}
