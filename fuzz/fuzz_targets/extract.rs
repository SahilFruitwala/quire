#![no_main]
//! Tables, Markdown, listing and extracting images and fonts, and pattern
//! search (D296) must never panic: on the fuzz input as a page's content,
//! after a small table, and as a whole document. The input is also a search pattern.
use libfuzzer_sys::fuzz_target;
use quire_pdf::{
    Document, ExtractImageOptions, MarkdownOptions, OpenOptions, PatternOptions, SearchOptions,
    TableOptions, TextOptions, TextPattern,
};

/// Images over this many bytes are refused, to keep each run short.
const MAX_BYTES: usize = 4 << 20;

/// A page with a 2 × 2 ruled table and then `content`, in Helvetica (`/H`)
/// and Courier (`/C`). It has no xref table, so it opens by repair.
fn page(content: &[u8]) -> Vec<u8> {
    let table = b"20 20 80 40 re 60 20 m 60 60 l 20 40 m 100 40 l S BT /H 9 Tf 25 45 Td (a) Tj 40 0 Td (1) Tj \
                  -40 -20 Td (b) Tj 40 0 Td (2) Tj ET\n";
    let mut out = b"%PDF-1.7\n1 0 obj\n<</Type /Catalog /Pages 2 0 R>>\nendobj\n\
        2 0 obj\n<</Type /Pages /Kids [3 0 R] /Count 1>>\nendobj\n\
        3 0 obj\n<</Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R /Resources <</Font <<\
        /H <</Type /Font /Subtype /Type1 /BaseFont /Helvetica>> /C <</Type /Font /Subtype /Type1 /BaseFont /Courier>>>>>>>>\nendobj\n"
        .to_vec();
    out.extend_from_slice(format!("4 0 obj\n<</Length {}>>\nstream\n", table.len() + content.len()).as_bytes());
    out.extend_from_slice(table);
    out.extend_from_slice(content);
    out.extend_from_slice(b"\nendstream\nendobj\ntrailer\n<</Root 1 0 R>>\n");
    out
}

fn read(doc: &Document, pages: usize, pattern: &str) {
    for page in 0..pages {
        for on in [false, true] {
            let _ = doc.page_tables(page, &TableOptions { borderless: on, ..TableOptions::default() });
            let _ = doc.page_markdown(page, &MarkdownOptions { borderless: on, ..MarkdownOptions::default() });
        }
        let Ok(text) = doc.page_text(page, &TextOptions::default()) else { continue };
        let _ = text.search_ignoring_accents(pattern, &SearchOptions::default());
        for on in [false, true] {
            let opts = PatternOptions { case_sensitive: on, multi_line: on, ignore_accents: on };
            for p in [pattern, r"(?s)\w+.\S*$"] {
                if let Ok(p) = TextPattern::new(p, &opts) {
                    let _ = text.search_pattern(&p);
                }
            }
        }
    }
}

fuzz_target!(|data: &[u8]| {
    let start: String = String::from_utf8_lossy(data).chars().take(40).collect();
    if let Ok(doc) = Document::open(page(data), OpenOptions::default()) {
        read(&doc, 1, &start);
    }
    let Ok(doc) = Document::open(data.to_vec(), OpenOptions::default()) else { return };
    read(&doc, doc.pages().map_or(0, |p| p.len()).min(2), &start);
    for page in [None, Some(0)] {
        for image in doc.images(page).unwrap_or_default().iter().take(4) {
            for png in [false, true] {
                let opts = ExtractImageOptions { png, max_bytes: MAX_BYTES, ..ExtractImageOptions::default() };
                let _ = doc.extract_image(image.id, &opts);
            }
        }
        for font in doc.fonts(page).unwrap_or_default().iter().take(4) {
            if let Some(id) = font.id.or(font.file) {
                let _ = doc.extract_font(id);
            }
        }
    }
});
