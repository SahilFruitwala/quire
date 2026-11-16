//! Content-stream parser and rewriter (#93) over the tier-A corpus.
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects
)]

use std::path::PathBuf;

use quire_pdf::content::{self, Op};
use quire_pdf::{Document, OpenOptions, SaveOptions};

fn corpus() -> Vec<(String, Vec<u8>)> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/generated");
    let mut out: Vec<(String, Vec<u8>)> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| {
            let p = e.ok()?.path();
            (p.extension()? == "pdf").then(|| {
                let name = p.file_name().unwrap().to_string_lossy().into_owned();
                (name, std::fs::read(&p).unwrap())
            })
        })
        .collect();
    out.sort();
    out
}

#[test]
fn parse_write_parse_is_stable_on_every_page() {
    let mut pages = 0;
    for (name, bytes) in corpus() {
        let Ok(doc) = Document::open(bytes, OpenOptions::default()) else {
            continue;
        };
        for page in doc.pages().unwrap() {
            let Ok(ops) = doc.page_ops(&page) else {
                continue;
            };
            let again = content::parse(&content::write(&ops));
            assert_eq!(ops, again, "{name} page {}", page.id.num);
            pages += 1;
        }
    }
    assert!(pages > 20, "only {pages} pages checked");
}

#[test]
fn rewritten_pages_save_and_reopen() {
    for (name, bytes) in corpus() {
        let Ok(mut doc) = Document::open(bytes, OpenOptions::default()) else {
            continue;
        };
        let Ok(before) = doc
            .pages()
            .unwrap()
            .iter()
            .map(|p| doc.page_ops(p))
            .collect::<Result<Vec<Vec<Op>>, _>>()
        else {
            continue;
        };
        for (page, ops) in doc.pages().unwrap().iter().zip(&before) {
            doc.set_page_ops(page.id, ops).unwrap();
        }
        let out = doc.save(&SaveOptions::default()).unwrap();
        let re = Document::open(out, OpenOptions::default()).unwrap();
        let after: Vec<Vec<Op>> = re
            .pages()
            .unwrap()
            .iter()
            .map(|p| re.page_ops(p).unwrap())
            .collect();
        assert_eq!(before, after, "{name}");
    }
}

#[test]
fn walk_follows_forms() {
    // The page draws a form under a scale; the form draws text.
    let body = "q 2 0 0 2 0 0 cm /Fm0 Do Q";
    let form = "BT /F1 10 Tf 5 5 Td (x) Tj ET";
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /Resources << /XObject << /Fm0 5 0 R >> >> >>".to_string(),
        format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()),
        format!("<< /Type /XObject /Subtype /Form /BBox [0 0 50 50] /Matrix [1 0 0 1 10 0] /Length {} >>\nstream\n{form}\nendstream", form.len()),
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for off in offsets {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objs.len() + 1
        )
        .as_bytes(),
    );
    let doc = Document::open(pdf, OpenOptions::default()).unwrap();
    let page = &doc.pages().unwrap()[0];
    let mut seen = Vec::new();
    content::walk_page(&doc, page, &mut |op, state, loc| {
        if op.operator() == b"Tj" {
            seen.push((state.ctm, state.clip, loc.depth, state.text.font.clone()));
        }
    })
    .unwrap();
    assert_eq!(seen.len(), 1);
    let (ctm, clip, depth, font) = &seen[0];
    assert_eq!(*ctm, [2.0, 0.0, 0.0, 2.0, 20.0, 0.0]);
    assert_eq!(*clip, Some(content::Rect::new(20.0, 0.0, 120.0, 100.0)));
    assert_eq!(*depth, 1);
    assert_eq!(font.as_ref().map(|n| n.as_bytes()), Some(&b"F1"[..]));
}

#[test]
fn undecodable_content_is_an_error() {
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] /Contents 4 0 R >>",
        "<< /Filter /JBIG2Decode /Length 3 >>\nstream\nabc\nendstream",
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    for (i, o) in objs.iter().enumerate() {
        pdf.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    pdf.extend_from_slice(b"trailer\n<< /Root 1 0 R >>\n%%EOF\n");
    let doc = Document::open(pdf, OpenOptions::default()).unwrap();
    let page = &doc.pages().unwrap()[0];
    assert!(doc.page_ops(page).is_err());
    assert!(content::walk_page(&doc, page, &mut |_, _, _| {}).is_err());
}
