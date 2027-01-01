#![no_main]
//! PDF to Word (D315) must never panic: the fuzz input is used as a page's
//! content stream, as a whole document whose first pages are converted, and
//! as the SVG drawing and the pictures a [`DocxWriter`] is given, which the
//! WASM module takes from JavaScript.
use libfuzzer_sys::fuzz_target;
use quire_pdf::{
    DocxLayout, DocxMode, DocxOptions, DocxPage, DocxWriter, Document, OpenOptions, TextOptions,
};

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

/// Two pages of `content`, with fonts, an image, a form, a link and a free
/// text annotation at hand.
fn pages(content: &[u8]) -> Vec<u8> {
    let page = b"<</Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Contents 4 0 R /Annots [9 0 R 10 0 R] \
                 /Resources <</Font <</F 5 0 R /B 6 0 R>> /XObject <</I 7 0 R /X 8 0 R>>>>>>"
        .to_vec();
    pdf(&[
        b"<</Type /Catalog /Pages 2 0 R>>".to_vec(),
        b"<</Type /Pages /Kids [3 0 R 11 0 R] /Count 2>>".to_vec(),
        page.clone(),
        stream("", content),
        b"<</Type /Font /Subtype /Type1 /BaseFont /Helvetica>>".to_vec(),
        b"<</Type /Font /Subtype /Type1 /BaseFont /Times-Bold>>".to_vec(),
        stream("/Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 8", &[0, 128, 128, 255]),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 50 50] /Resources <</Font <</F 5 0 R>>>>", content),
        b"<</Type /Annot /Subtype /Link /Rect [0 0 300 400] /A <</S /URI /URI (https://example.com/)>>>>".to_vec(),
        b"<</Type /Annot /Subtype /FreeText /Rect [10 10 200 40] /DA (/Helv 10 Tf 0 g) /Contents (note)>>".to_vec(),
        page,
    ])
}

fn options(mode: DocxMode, page_breaks: bool, pages: usize) -> DocxOptions {
    DocxOptions {
        layout: DocxLayout {
            mode,
            page_breaks,
            borderless: !page_breaks,
            picture_dpi: 36.0,
            ..DocxLayout::default()
        },
        // The first pages, so that the target stays fast.
        pages: Some((0..pages).collect()),
        max_bytes: 4 << 20,
        ..DocxOptions::default()
    }
}

/// One conversion a document, its mode and page breaks picked by `turn`, so
/// that the target stays fast and still runs each.
fn convert(doc: &Document, turn: usize) {
    let count = doc.pages().map_or(0, |p| p.len()).min(3);
    let mode = [DocxMode::Flow, DocxMode::Fixed, DocxMode::Auto][turn % 3];
    let _ = doc.to_docx(&options(mode, turn & 4 == 0, count));
}

fuzz_target!(|data: &[u8]| {
    let Ok(doc) = Document::open(pages(data), OpenOptions::default()) else {
        return;
    };
    convert(&doc, data.len());
    if let Ok(doc) = Document::open(data.to_vec(), OpenOptions::default()) {
        convert(&doc, data.len());
    }

    // A writer of its own: real text, and the input as the drawing and as
    // each picture.
    let svg = String::from_utf8_lossy(data);
    for mode in [DocxMode::Flow, DocxMode::Fixed] {
        let Ok(mut writer) = DocxWriter::new(options(mode, true, 0).layout) else {
            return;
        };
        for jpeg in [false, true] {
            let (Ok(text), Ok(links)) = (doc.page_text(0, &TextOptions::default()), doc.links(0)) else {
                return;
            };
            let Ok(regions) = writer.add_page(DocxPage { text, svg: &svg, links }) else {
                return;
            };
            for _ in regions {
                let _ = writer.add_picture(data.to_vec(), jpeg);
            }
        }
        let _ = writer.finish(&doc.metadata().unwrap_or_default(), &[]);
    }
});
