#![no_main]
//! Rendering (#113, #114) must never panic: the fuzz input is used as a
//! page's content stream (so operators reach the interpreter directly), and
//! also opened as a whole document whose first page is rendered.
use libfuzzer_sys::fuzz_target;
use quire_pdf::{Document, OpenOptions, RenderOptions};

fn page_with(content: &[u8]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::new();
    let objs: [Vec<u8>; 4] = [
        b"<</Type /Catalog /Pages 2 0 R>>".to_vec(),
        b"<</Type /Pages /Kids [3 0 R] /Count 1>>".to_vec(),
        b"<</Type /Page /Parent 2 0 R /MediaBox [0 0 64 48] /Contents 4 0 R \
           /Resources <</XObject <</F 4 0 R>> /ExtGState <</G <</ca 0.5 /LW 3 /D [[2 1] 0]>>>>>>>>"
            .to_vec(),
        [
            format!("<</Type /XObject /Subtype /Form /BBox [0 0 50 50] /Length {}>>\nstream\n", content.len())
                .into_bytes(),
            content.to_vec(),
            b"\nendstream".to_vec(),
        ]
        .concat(),
    ];
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(o);
        out.extend_from_slice(b"\nendobj\n");
    }
    let x = out.len();
    out.extend_from_slice(b"xref\n0 5\n0000000000 65535 f \n");
    for o in offs {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<</Size 5 /Root 1 0 R>>\nstartxref\n{x}\n%%EOF\n").as_bytes());
    out
}

fuzz_target!(|data: &[u8]| {
    let mut opts = RenderOptions::default();
    opts.max_bytes = 16 << 20;
    if let Ok(doc) = Document::open(page_with(data), OpenOptions::default()) {
        let _ = doc.render_page(0, &opts);
    }
    opts.width = Some(64);
    opts.height = Some(64);
    if let Ok(doc) = Document::open(data.to_vec(), OpenOptions::default()) {
        let _ = doc.render_page(0, &opts);
    }
});
