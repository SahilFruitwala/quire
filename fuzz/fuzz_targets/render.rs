#![no_main]
//! Rendering (#113, #114, #115) must never panic: the fuzz input is used as
//! a page's content stream (so operators reach the interpreter directly),
//! as an embedded font program of each kind (so the TrueType, CFF and
//! Type 1 parsers and charstring interpreters see it), as a substitute font
//! for fonts that aren't embedded (#116), and as a whole document whose
//! first page is rendered.
use libfuzzer_sys::fuzz_target;
use quire_pdf::{Document, FontSet, FontSlot, OpenOptions, RenderOptions};

/// A page showing every code in non-embedded Helvetica, Symbol and a
/// Japan1 composite font, for the substitute path.
fn substitute_page() -> Vec<u8> {
    let all: String = (0u8..=255).map(|b| format!("{b:02x}")).collect();
    let content = format!(
        "BT /H 24 Tf 2 Tr 5 20 Td <{all}> Tj /S 12 Tf 7 Tr <{all}> Tj /J 12 Tf 0 Tr <{all}> Tj ET 0 g 0 0 9 9 re f"
    );
    pdf(&[
        b"<</Type /Catalog /Pages 2 0 R>>".to_vec(),
        b"<</Type /Pages /Kids [3 0 R] /Count 1>>".to_vec(),
        b"<</Type /Page /Parent 2 0 R /MediaBox [0 0 64 48] /Contents 4 0 R /Resources <</Font <</H 5 0 R /S 6 0 R /J 7 0 R>>>>>>".to_vec(),
        format!("<</Length {}>>\nstream\n{content}\nendstream", content.len()).into_bytes(),
        b"<</Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold>>".to_vec(),
        b"<</Type /Font /Subtype /Type1 /BaseFont /Symbol>>".to_vec(),
        b"<</Type /Font /Subtype /Type0 /BaseFont /J /Encoding /UniJIS-UCS2-H /DescendantFonts [<</Type /Font /Subtype /CIDFontType0 /BaseFont /J /CIDSystemInfo <</Registry (Adobe) /Ordering (Japan1) /Supplement 6>> /FontDescriptor <</Type /FontDescriptor /FontName /J /Flags 4>>>>]>>".to_vec(),
    ])
}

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

/// A page showing every byte value in font `/F`, whose program is `font`
/// filed under `key` (with `sub` as the stream's /Subtype, if any).
fn font_page(font: &[u8], kind: &str, key: &str, sub: &str) -> Vec<u8> {
    let all: String = (0u8..=255).map(|b| format!("{b:02x}")).collect();
    let content = format!("BT /F 24 Tf 2 Tr 5 20 Td <{all}> Tj 7 Tr <41424344> Tj ET 0 g 0 0 9 9 re f");
    let font_dict = match kind {
        "Type0" => b"<</Type /Font /Subtype /Type0 /BaseFont /X /Encoding /Identity-H /DescendantFonts [7 0 R]>>".to_vec(),
        k => format!("<</Type /Font /Subtype /{k} /BaseFont /X /FirstChar 0 /LastChar 255 /FontDescriptor 6 0 R>>").into_bytes(),
    };
    let cid_kind = if key == "FontFile2" { "CIDFontType2" } else { "CIDFontType0" };
    pdf(&[
        b"<</Type /Catalog /Pages 2 0 R>>".to_vec(),
        b"<</Type /Pages /Kids [3 0 R] /Count 1>>".to_vec(),
        b"<</Type /Page /Parent 2 0 R /MediaBox [0 0 64 48] /Contents 4 0 R /Resources <</Font <</F 5 0 R>>>>>>".to_vec(),
        format!("<</Length {}>>\nstream\n{content}\nendstream", content.len()).into_bytes(),
        font_dict,
        format!("<</Type /FontDescriptor /FontName /X /Flags 4 /{key} 8 0 R>>").into_bytes(),
        format!("<</Type /Font /Subtype /{cid_kind} /BaseFont /X /CIDSystemInfo <</Registry (A) /Ordering (B) /Supplement 0>> /FontDescriptor 6 0 R>>").into_bytes(),
        [
            format!("<</Length {} {sub}>>\nstream\n", font.len()).into_bytes(),
            font.to_vec(),
            b"\nendstream".to_vec(),
        ]
        .concat(),
    ])
}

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
    for (kind, key, sub) in [
        ("TrueType", "FontFile2", ""),
        ("Type1", "FontFile3", "/Subtype /Type1C"),
        ("Type1", "FontFile", ""),
        ("Type0", "FontFile2", ""),
        ("Type0", "FontFile3", "/Subtype /CIDFontType0C"),
    ] {
        if let Ok(doc) = Document::open(font_page(data, kind, key, sub), OpenOptions::default()) {
            let _ = doc.render_page(0, &opts);
        }
    }
    let mut fonts = FontSet::new();
    for slot in [FontSlot::SansBold, FontSlot::Symbol, FontSlot::CjkJapanese] {
        if fonts.add(slot, data).is_err() {
            break;
        }
    }
    if !fonts.is_empty() {
        opts.fonts = fonts;
        if let Ok(doc) = Document::open(substitute_page(), OpenOptions::default()) {
            let _ = doc.render_page(0, &opts);
        }
    }
    opts.width = Some(64);
    opts.height = Some(64);
    if let Ok(doc) = Document::open(data.to_vec(), OpenOptions::default()) {
        let _ = doc.render_page(0, &opts);
    }
});
