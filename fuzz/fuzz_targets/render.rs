#![no_main]
//! Rendering (#113, #114, #115) must never panic: the fuzz input is used as
//! a page's content stream (so operators reach the interpreter directly),
//! as an embedded font program of each kind (so the TrueType, CFF and
//! Type 1 parsers and charstring interpreters see it), as a substitute font
//! for fonts that aren't embedded (#116), as image data under several
//! image dictionaries (#117), as JPEG 2000 data (D113), as JBIG2 data in streams built around it
//! (D112), as mesh shading data, PostScript functions
//! and tiling pattern content (#120), as an ICC profile (#119), and as a
//! whole document whose first page is rendered.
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

/// Image dictionaries the input is filed under as data (#117).
const IMAGE_DICTS: &[&str] = &[
    "/Width 7 /Height 5 /ColorSpace /DeviceRGB /BitsPerComponent 8 /SMask 6 0 R",
    "/Width 9 /Height 3 /ColorSpace [/Indexed /DeviceRGB 3 <ff0000 00ff00 0000ff ffffff>] /BitsPerComponent 2 /Mask [1 2]",
    "/Width 5 /Height 4 /ColorSpace /DeviceCMYK /BitsPerComponent 16 /Decode [1 0 0 1 1 0 0 1] /Interpolate true",
    "/Width 33 /Height 9 /ImageMask true /Decode [1 0]",
    "/Width 6 /Height 6 /ColorSpace /DeviceGray /BitsPerComponent 4 /Mask 6 0 R",
    "/Width 300 /Height 200 /ColorSpace /DeviceRGB /BitsPerComponent 1",
    "/Width 8 /Height 8 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode",
    "/Width 8 /Height 8 /ColorSpace /DeviceN /BitsPerComponent 8 /Filter /FlateDecode",
    // CCITT fax data (D110): Group 4, Group 3 one-dimensional with byte
    // alignment and Black1, and Group 3 two-dimensional as a stencil.
    "/Width 40 /Height 30 /ColorSpace /DeviceGray /BitsPerComponent 1 /Filter /CCITTFaxDecode /DecodeParms <</K -1 /Columns 40 /Rows 30>>",
    "/Width 1728 /Height 4 /ColorSpace /DeviceGray /BitsPerComponent 1 /Filter /CCITTFaxDecode /DecodeParms <</K 0 /Columns 1728 /EncodedByteAlign true /BlackIs1 true>>",
    "/Width 17 /Height 50 /ImageMask true /Filter /CCITTFaxDecode /DecodeParms <</K 4 /Columns 17>>",
    // JPEG 2000 data (D113): its own colour space with its alpha, and
    // indices for an Indexed space.
    "/Width 9 /Height 7 /SMaskInData 1 /Filter /JPXDecode",
    "/Width 9 /Height 7 /ColorSpace [/Indexed /DeviceRGB 1 <ff000000ff00>] /Filter /JPXDecode",
    // JBIG2 data (D112), on its own and as its own globals.
    "/Width 40 /Height 30 /ColorSpace /DeviceGray /BitsPerComponent 1 /Filter /JBIG2Decode",
    "/Width 40 /Height 30 /ImageMask true /Filter /JBIG2Decode /DecodeParms <</JBIG2Globals 6 0 R>>",
];

/// A JBIG2 segment: header (short forms, page 1) and data.
fn segment(number: u8, kind: u8, refs: &[u8], data: &[u8]) -> Vec<u8> {
    let mut s = vec![0, 0, 0, number, kind, (refs.len() as u8) << 5];
    s.extend_from_slice(refs);
    s.push(1);
    s.extend((data.len() as u32).to_be_bytes());
    s.extend_from_slice(data);
    s
}

/// JBIG2 streams with the input as the coded data of each kind of region
/// (D112): page information, then a generic region (arithmetic, each
/// template, with and without TPGDON; MMR), or a symbol dictionary
/// (plain, and with refinement and aggregation) and a text region using
/// it, its coded data split from the input at its first byte.
fn jbig2_streams(data: &[u8]) -> Vec<Vec<u8>> {
    let page = |w: u32, h: u32| {
        let mut d = Vec::new();
        for v in [w, h, 0, 0] {
            d.extend(v.to_be_bytes());
        }
        d.extend([0, 0, 0]);
        segment(0, 48, &[], &d)
    };
    let region = |w: u32, h: u32, x: u32, y: u32| {
        let mut d = Vec::new();
        for v in [w, h, x, y] {
            d.extend(v.to_be_bytes());
        }
        d.push(0);
        d
    };
    let mut out = Vec::new();
    for flags in [0u8, 0x08, 0x02, 0x0A, 0x04, 0x06, 0x01] {
        let mut d = region(60, 40, 2, 3);
        d.push(flags);
        if flags & 1 == 0 {
            let at: &[u8] = if flags & 6 == 0 { &[3, 0xFF, 0xFD, 0xFF, 2, 0xFE, 0xFE, 0xFE] } else { &[2, 0xFF] };
            d.extend_from_slice(at);
        }
        d.extend_from_slice(data);
        let mut s = page(64, 48);
        s.extend(segment(1, 38, &[], &d));
        out.push(s);
    }
    let split = usize::from(data.first().copied().unwrap_or(0)).min(data.len());
    let (dict, text) = data.split_at(split);
    for refagg in [false, true] {
        let mut d = vec![0, if refagg { 2 } else { 0 }, 3, 0xFF, 0xFD, 0xFF, 2, 0xFE, 0xFE, 0xFE];
        if refagg {
            d.extend([0xFF, 0xFF, 0xFF, 0xFF]);
        }
        d.extend(8u32.to_be_bytes());
        d.extend(8u32.to_be_bytes());
        d.extend_from_slice(dict);
        let mut t = region(64, 48, 0, 0);
        // Refinement, 2 strips, top left, RTEMPLATE 0 with its pixels.
        t.extend([0x00, 0x16, 0xFF, 0xFF, 0xFF, 0xFF]);
        t.extend(50u32.to_be_bytes());
        t.extend_from_slice(text);
        let mut s = page(64, 48);
        s.extend(segment(1, 0, &[], &d));
        s.extend(segment(2, 6, &[1], &t));
        out.push(s);
    }
    out
}

/// A page drawing the input as an image enlarged, reduced, rotated and as
/// an inline image; the input is also object 6, a soft or stencil mask.
fn image_page(data: &[u8], dict: &str) -> Vec<u8> {
    let content = b"q 60 0 0 40 2 4 cm /I Do Q q 3 0 0 2 5 5 cm /I Do Q q 20 20 -20 20 30 0 cm /I Do Q \
                    q 50 0 0 30 0 0 cm BI /W 4 /H 4 /CS /G /BPC 8 /F /AHx ID 00ff00ff00ff00ff00ff> EI Q";
    let obj = |d: &str| [format!("<<{d} /Length {}>>\nstream\n", data.len()).into_bytes(), data.to_vec(), b"\nendstream".to_vec()].concat();
    pdf(&[
        b"<</Type /Catalog /Pages 2 0 R>>".to_vec(),
        b"<</Type /Pages /Kids [3 0 R] /Count 1>>".to_vec(),
        b"<</Type /Page /Parent 2 0 R /MediaBox [0 0 64 48] /Contents 4 0 R /Resources <</XObject <</I 5 0 R>>>>>>".to_vec(),
        format!("<</Length {}>>\nstream\n{}\nendstream", content.len(), String::from_utf8_lossy(content)).into_bytes(),
        obj(&format!("/Type /XObject /Subtype /Image {dict}")),
        obj("/Type /XObject /Subtype /Image /Width 7 /Height 5 /ColorSpace /DeviceGray /BitsPerComponent 8 /Matte [0.5 0.5 0.5]"),
    ])
}

/// Shading dictionaries the input is filed under as mesh data (#120).
const MESH_DICTS: &[&str] = &[
    "/ShadingType 4 /ColorSpace /DeviceRGB /BitsPerCoordinate 16 /BitsPerComponent 8 /BitsPerFlag 8 /Decode [0 64 0 48 0 1 0 1 0 1]",
    "/ShadingType 4 /ColorSpace /DeviceGray /BitsPerCoordinate 4 /BitsPerComponent 4 /BitsPerFlag 2 /Decode [-10 80 -10 60 0 1] /Function <</FunctionType 2 /Domain [0 1] /C0 [0] /C1 [1] /N 1>>",
    "/ShadingType 5 /ColorSpace /DeviceCMYK /VerticesPerRow 3 /BitsPerCoordinate 8 /BitsPerComponent 1 /Decode [0 64 0 48 0 1 0 1 0 1 0 1]",
    "/ShadingType 6 /ColorSpace /DeviceRGB /BitsPerCoordinate 8 /BitsPerComponent 8 /BitsPerFlag 8 /Decode [0 64 0 48 0 1 0 1 0 1]",
    "/ShadingType 7 /ColorSpace /DeviceGray /BitsPerCoordinate 32 /BitsPerComponent 16 /BitsPerFlag 8 /Decode [-1e5 1e5 -1e5 1e5 0 1]",
];

/// A page painting the input as mesh data with `sh`, as a shading
/// pattern, and as the content of a tiling pattern drawn both cell by
/// cell and as a repeated tile; and running it as a PostScript function
/// in a tint transform and a function shading.
fn shading_page(data: &[u8], dict: &str) -> Vec<u8> {
    let content = "/M sh /Pattern cs /P scn 0 0 30 20 re f /Pattern CS /T SCN 4 w 0 0 m 64 48 l S \
                   /Pattern cs /T scn 40 30 4 4 re f /Sep cs 0.5 scn 30 0 9 9 re f /F sh";
    let obj = |d: &str| [format!("<<{d} /Length {}>>\nstream\n", data.len()).into_bytes(), data.to_vec(), b"\nendstream".to_vec()].concat();
    pdf(&[
        b"<</Type /Catalog /Pages 2 0 R>>".to_vec(),
        b"<</Type /Pages /Kids [3 0 R] /Count 1>>".to_vec(),
        b"<</Type /Page /Parent 2 0 R /MediaBox [0 0 64 48] /Contents 4 0 R /Resources <</Shading <</M 5 0 R /F <</ShadingType 1 /ColorSpace /DeviceRGB /Matrix [30 0 0 20 30 20] /Function 7 0 R>>>> /Pattern <</P <</PatternType 2 /Shading 5 0 R>> /T 6 0 R>> /ColorSpace <</Sep [/Separation /X /DeviceRGB 7 0 R]>>>>>>".to_vec(),
        format!("<</Length {}>>\nstream\n{content}\nendstream", content.len()).into_bytes(),
        obj(dict),
        obj("/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 3 2] /XStep 3 /YStep 2 /Resources <</Pattern <</T 6 0 R>>>>"),
        obj("/FunctionType 4 /Domain [0 1 0 1] /Range [0 1 0 1 0 1]"),
    ])
}

/// A page filling and drawing an image in an `ICCBased` space of `n`
/// components whose profile is the input (#119).
fn icc_page(data: &[u8], n: usize) -> Vec<u8> {
    let comps = vec!["0.3"; n].join(" ");
    let content = format!("/C cs {comps} sc 0 0 30 20 re f q 64 0 0 48 0 0 cm /Im Do Q");
    let samples: Vec<u8> = (0..16 * n).map(|i| (i * 37 % 256) as u8).collect();
    pdf(&[
        b"<</Type /Catalog /Pages 2 0 R>>".to_vec(),
        b"<</Type /Pages /Kids [3 0 R] /Count 1>>".to_vec(),
        b"<</Type /Page /Parent 2 0 R /MediaBox [0 0 64 48] /Contents 4 0 R /Resources <</ColorSpace <</C [/ICCBased 5 0 R]>> /XObject <</Im 6 0 R>>>>>>".to_vec(),
        format!("<</Length {}>>\nstream\n{content}\nendstream", content.len()).into_bytes(),
        [format!("<</N {n} /Length {}>>\nstream\n", data.len()).into_bytes(), data.to_vec(), b"\nendstream".to_vec()].concat(),
        [
            format!("<</Type /XObject /Subtype /Image /Width 4 /Height 4 /ColorSpace [/ICCBased 5 0 R] /BitsPerComponent 8 /Length {}>>\nstream\n", samples.len()).into_bytes(),
            samples,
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
    // Random mesh data is mostly page-sized triangles: render small so
    // the target stays fast; the parsers and the filler see the same work.
    let mut small = opts.clone();
    small.scale = 0.25;
    for dict in MESH_DICTS {
        if let Ok(doc) = Document::open(shading_page(data, dict), OpenOptions::default()) {
            let _ = doc.render_page(0, &small);
        }
    }
    for n in [1, 3, 4] {
        if let Ok(doc) = Document::open(icc_page(data, n), OpenOptions::default()) {
            let _ = doc.render_page(0, &opts);
        }
    }
    for stream in jbig2_streams(data) {
        let _ = quire_pdf::jbig2::decode(&stream, None);
    }
    let _ = quire_pdf::jbig2::decode(data, Some(data));
    for (palette, scale) in [(true, 1), (false, 1), (true, 4)] {
        let _ = quire_pdf::jpx::decode(data, &quire_pdf::JpxOptions { palette, scale });
    }
    for dict in IMAGE_DICTS {
        if let Ok(mut doc) = Document::open(image_page(data, dict), OpenOptions::default()) {
            let _ = doc.render_page(0, &opts);
            // Redaction paints the same images, codec data decoded (D115).
            let _ = doc.redact(0, &[quire_pdf::Rect::new(10.0, 0.0, 40.0, 20.0)]);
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
