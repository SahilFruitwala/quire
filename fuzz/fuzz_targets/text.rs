#![no_main]
//! Text extraction (#126) must never panic: the fuzz input is used as a
//! page's content stream (with simple, Type 3 and vertical composite
//! fonts, a `/ToUnicode` map and named property lists for `/ActualText`),
//! as a `/ToUnicode` CMap, and as a whole document whose pages are
//! extracted with every option combination, exported as text, JSON and
//! HTML, and searched (#127). The last two passes register an Adobe-Japan1
//! CID → Unicode map (D107), and the whole-document pass also the input
//! itself as one.
use libfuzzer_sys::fuzz_target;
use quire_pdf::{CidMaps, Document, OpenOptions, SearchOptions, TextOptions};

/// Objects into a PDF; object `i` is numbered `i + 1`.
fn pdf(objs: &[Vec<u8>]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(o);
        out.extend_from_slice(b"\nendobj\n");
    }
    let x = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offs {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<</Size {} /Root 1 0 R>>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

fn stream(dict: &str, data: &[u8]) -> Vec<u8> {
    [format!("<<{dict} /Length {}>>\nstream\n", data.len()).into_bytes(), data.to_vec(), b"\nendstream".to_vec()].concat()
}

/// A rotated page whose content is `content`, with fonts `/H` (Helvetica,
/// with `/Differences` naming ligatures and accents), `/T` (Type 3) and
/// `/V` (Identity-V with `cmap` as its `/ToUnicode`), and a property list
/// `/P` with `/ActualText`.
fn page(content: &[u8], cmap: &[u8]) -> Vec<u8> {
    pdf(&[
        b"<</Type /Catalog /Pages 2 0 R>>".to_vec(),
        b"<</Type /Pages /Kids [3 0 R] /Count 1>>".to_vec(),
        b"<</Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /CropBox [10 10 190 90] /Rotate 90 /Contents 4 0 R \
           /Resources <</Font <</H 5 0 R /T 6 0 R /V 7 0 R>> /Properties <</P <</ActualText (fi)>>>> \
           /XObject <</X 10 0 R>>>>>>"
            .to_vec(),
        stream("", content),
        b"<</Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding <</Differences [1 /fi /ffl /tilde /dieresis /parenleftBig /square]>>>>".to_vec(),
        b"<</Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.01 0 0 0.01 0 0] /CharProcs <<>> \
           /Encoding <</Differences [65 /g1 /g2]>> /FirstChar 65 /LastChar 66 /Widths [60 -60]>>"
            .to_vec(),
        b"<</Type /Font /Subtype /Type0 /BaseFont /V /Encoding /Identity-V /DescendantFonts [8 0 R] /ToUnicode 9 0 R>>".to_vec(),
        b"<</Type /Font /Subtype /CIDFontType0 /BaseFont /V /CIDSystemInfo <</Registry (Adobe) /Ordering (Japan1) /Supplement 5>> \
           /DW 1000 /W2 [1 [-1000 500 880]]>>"
            .to_vec(),
        stream("", cmap),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 50 50] /Matrix [0 1 -1 0 50 0] /Resources <</Font <</H 5 0 R>>>>", content),
    ])
}

const OPTIONS: [TextOptions; 4] = [
    TextOptions { dedupe: true, ligatures: false, reading_order: true },
    TextOptions { dedupe: false, ligatures: true, reading_order: true },
    TextOptions { dedupe: true, ligatures: false, reading_order: false },
    TextOptions { dedupe: false, ligatures: true, reading_order: false },
];

fn extract(doc: &Document, pages: usize) {
    for i in 0..pages {
        for o in &OPTIONS {
            if let Ok(t) = doc.page_text(i, o) {
                let _ = t.text();
                let _ = t.to_json(true);
                let _ = t.to_html();
                for q in ["a", "fi", "exam-ple", "AB  ba", "-"] {
                    let _ = t.search(q, &SearchOptions::default());
                    let _ = t.search(q, &SearchOptions { case_sensitive: true });
                }
            }
        }
    }
}

fuzz_target!(|data: &[u8]| {
    let cmap = b"/CIDInit /ProcSet findresource begin 1 begincodespacerange <0000> <FFFF> endcodespacerange \
                 1 beginbfrange <0000> <FFFF> <0041> endbfrange endcmap";
    if let Ok(doc) = Document::open(page(data, cmap), OpenOptions::default()) {
        extract(&doc, 1);
    }
    let mut maps = CidMaps::new();
    let _ = maps.add(
        b"/CMapName /Adobe-Japan1-UCS2 def 1 begincodespacerange <0000> <FFFF> endcodespacerange \
          2 beginbfrange <0001> <0003> <3042> <0004> <0005> [<D840DC0B> <00660069>] endbfrange",
    );
    let with_maps = |maps: &CidMaps| OpenOptions { cid_maps: maps.clone(), ..OpenOptions::default() };
    let content = b"BT /H 9 Tf 5 50 Td (\\001\\002ab\\003c\\004) Tj /P BDC (xy) Tj EMC 3 Tr /T 7 Tf [(AB) -900 (BA)] TJ \
                    /V 8 Tf <0001000200030004> Tj 0 Tr /H -6 Tf 2 Tz (back) Tj ET /X Do";
    if let Ok(doc) = Document::open(page(content, data), with_maps(&maps)) {
        extract(&doc, 1);
    }
    let _ = maps.add(data);
    if let Ok(doc) = Document::open(data.to_vec(), with_maps(&maps)) {
        let n = doc.pages().map_or(0, |p| p.len()).min(4);
        extract(&doc, n);
    }
});
