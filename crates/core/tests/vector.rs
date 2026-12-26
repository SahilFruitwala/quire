//! Vector output: SVG (#144) and PDF from the render device (#139), D152.
//!
//! Each scene is checked two ways: the page rendered from
//! `pages_to_pdf`'s output (reopened strictly) must match the page rendered
//! directly, and the SVG must use the constructs the scene needs.
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

use quire_pdf::render::VectorOptions;
use quire_pdf::{Document, ErrorKind, OpenOptions, Pixmap, RenderOptions, SaveOptions};

fn build(bodies: &[String]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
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

fn stream(dict: &str, data: &str) -> String {
    format!(
        "<<{dict} /Length {}>>\nstream\n{data}\nendstream",
        data.len()
    )
}

/// A one-page 200 × 100 document: `page` extra entries, `content`, more
/// objects from 5.
fn doc(page: &str, content: &str, extra: &[String]) -> Document {
    let mut objs = vec![
        "<</Type /Catalog /Pages 2 0 R>>".to_string(),
        "<</Type /Pages /Kids [3 0 R] /Count 1>>".to_string(),
        format!("<</Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R {page}>>"),
        stream("", content),
    ];
    objs.extend_from_slice(extra);
    Document::open(build(&objs), OpenOptions::default()).unwrap()
}

fn corpus(name: &str) -> Document {
    let p = format!(
        "{}/../../tests/corpus/generated/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    Document::open(std::fs::read(p).unwrap(), OpenOptions::default()).unwrap()
}

fn render(d: &Document) -> Pixmap {
    let mut o = RenderOptions::default();
    o.scale = 2.0;
    d.render_page(0, &o).unwrap()
}

fn px(p: &Pixmap, x: u32, y: u32) -> [u8; 4] {
    let i = (y as usize) * p.stride + (x as usize) * 4;
    [p.data[i], p.data[i + 1], p.data[i + 2], p.data[i + 3]]
}

/// `pages_to_pdf` of page 1, saved and reopened strictly.
fn as_pdf(d: &Document) -> Document {
    let out = d.pages_to_pdf(&[0], &VectorOptions::default()).unwrap();
    let bytes = out.save(&SaveOptions::default()).unwrap();
    let strict = OpenOptions {
        strict: true,
        ..OpenOptions::default()
    };
    Document::open(bytes, strict).unwrap()
}

/// The share of pixels whose colour differs by more than 64 in a channel.
fn differ(a: &Pixmap, b: &Pixmap) -> f64 {
    assert_eq!((a.width, a.height), (b.width, b.height));
    let bad = a
        .data
        .chunks(4)
        .zip(b.data.chunks(4))
        .filter(|(p, q)| p.iter().zip(q.iter()).any(|(x, y)| x.abs_diff(*y) > 64))
        .count();
    bad as f64 / f64::from(a.width * a.height)
}

/// The page drawn through `pages_to_pdf` looks like the page itself, and
/// its SVG holds each of `needles`. Returns the rewritten document.
fn check(d: &Document, needles: &[&str]) -> Document {
    let back = as_pdf(d);
    let (a, b) = (render(d), render(&back));
    let f = differ(&a, &b);
    assert!(f < 0.005, "{:.3}% of pixels differ", f * 100.0);
    let svg = d.render_page_svg(0, &VectorOptions::default()).unwrap();
    // QUIRE_VECTOR_DUMP=<dir> writes each scene's SVG and render, to look
    // at the SVG in a browser.
    if let Ok(dir) = std::env::var("QUIRE_VECTOR_DUMP") {
        let n = svg.len();
        std::fs::write(format!("{dir}/{n}.svg"), &svg).unwrap();
        std::fs::write(format!("{dir}/{n}.png"), a.to_png()).unwrap();
    }
    assert!(svg.starts_with("<?xml") && svg.trim_end().ends_with("</svg>"));
    assert!(
        svg.contains("width=\"200pt\" height=\"100pt\" viewBox=\"0 0 200 100\""),
        "{svg}"
    );
    for n in needles {
        assert!(svg.contains(n), "SVG lacks {n}: {svg}");
    }
    // Every element opened is closed.
    assert_eq!(svg.matches("<g").count(), svg.matches("</g>").count());
    back
}

fn content_of(d: &Document) -> String {
    let page = d.page_tree().unwrap().pages[0].clone();
    let c = d.get_key(&page.dict, b"Contents").unwrap();
    let quire_pdf::Object::Stream(s) = c else {
        panic!("contents not a stream")
    };
    String::from_utf8(d.decoded(s).unwrap()).unwrap()
}

#[test]
fn fills_strokes_and_clips() {
    let d = doc(
        "",
        "1 0 0 rg 10 10 50 50 re f \
         0 0 1 RG 4 w 1 J 1 j [6 3] 0 d 80 10 m 120 60 l 160 10 l S \
         q 0 0.5 0 rg 100 50 m 150 90 l 190 50 l h 120 60 m 170 60 l 145 95 l h f* Q \
         q 20 70 30 20 re W n 0 0 0 rg 0 0 200 100 re f Q \
         0.2 0.4 0.6 0.1 k 60 70 m 70 90 80 90 90 70 c f",
        &[],
    );
    let back = check(
        &d,
        &[
            "fill=\"#ff0000\"",
            "stroke=\"#0000ff\"",
            "stroke-linecap=\"round\"",
            "stroke-linejoin=\"round\"",
            "stroke-dasharray=\"6 3\"",
            "fill-rule=\"evenodd\"",
            "<clipPath",
        ],
    );
    // CMYK stays CMYK in the PDF, and the clip is a W n.
    let c = content_of(&back);
    assert!(c.contains(" k\n"), "{c}");
    assert!(c.contains("W n"), "{c}");
    assert!(c.contains("[6 3] 0 d"), "{c}");
}

#[test]
fn rotated_and_cropped_pages_come_out_upright() {
    let d = doc(
        "/Rotate 90 /CropBox [0 0 150 100]",
        "1 0 0 rg 0 0 20 20 re f",
        &[],
    );
    let back = as_pdf(&d);
    let (a, b) = (render(&d), render(&back));
    assert_eq!((b.width, b.height), (200, 300));
    assert!(differ(&a, &b) < 0.005);
    let info = back.page_tree().unwrap().pages[0].dict.clone();
    assert!(info.get(b"Rotate").is_none());
    let svg = d.render_page_svg(0, &VectorOptions::default()).unwrap();
    assert!(svg.contains("viewBox=\"0 0 100 150\""), "{svg}");
    // Red is drawn at the displayed top left.
    assert_eq!(px(&b, 5, 5), [255, 0, 0, 255]);
}

#[test]
fn text_becomes_shared_glyph_outlines() {
    for name in ["fonts-truetype-simple.pdf", "fonts-truetype-type0.pdf"] {
        let d = corpus(name);
        let back = as_pdf(&d);
        let (a, b) = (render(&d), render(&back));
        assert!(differ(&a, &b) < 0.005, "{name}");
        let svg = d.render_page_svg(0, &VectorOptions::default()).unwrap();
        let defs = svg.matches("<path id=\"g").count();
        let uses = svg.matches("<use xlink:href=\"#g").count();
        assert!(
            defs > 3 && uses > defs,
            "{name}: {defs} glyphs, {uses} uses"
        );
        // No fonts in the output: glyphs are form XObjects.
        let bytes = back.save(&SaveOptions::default()).unwrap();
        let s = String::from_utf8_lossy(&bytes);
        assert!(!s.contains("/Font"), "{name}");
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut s: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    s.push('>');
    s
}

#[test]
fn images_masks_and_stencils() {
    // A 2 × 2 RGB image with a soft mask, drawn twice: written once.
    let img = stream(
        "/Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceRGB /BitsPerComponent 8 /SMask 6 0 R /Filter /AHx",
        &hex(&[255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 0]),
    );
    let smask = stream(
        "/Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /AHx",
        &hex(&[255, 128, 255, 0]),
    );
    let d = doc(
        "/Resources <</XObject <</Im 5 0 R>>>>",
        "q 80 0 0 80 10 10 cm /Im Do Q q 80 0 0 80 110 10 cm /Im Do Q \
         0 0 1 rg q 40 0 0 20 80 40 cm BI /W 2 /H 1 /IM true /F /AHx ID 40> EI Q",
        &[img, smask],
    );
    let back = check(&d, &["data:image/png;base64,", "<use xlink:href=\"#i"]);
    let svg = d.render_page_svg(0, &VectorOptions::default()).unwrap();
    // The image and the stencil: two image definitions, three uses.
    assert_eq!(svg.matches("<image id=").count(), 2);
    assert_eq!(svg.matches("<use xlink:href=\"#i").count(), 3);
    let bytes = back.save(&SaveOptions::default()).unwrap();
    let s = String::from_utf8_lossy(&bytes);
    assert!(s.contains("/ImageMask true"));
    assert!(s.contains("/Predictor 15"));
    // The image, its soft mask, and the stencil.
    assert_eq!(s.matches("/Subtype /Image").count(), 3, "{s}");
}

const RED_BLUE: &str = "<</FunctionType 2 /Domain [0 1] /C0 [1 0 0] /C1 [0 0 1] /N 1>>";

#[test]
fn shadings_are_rasterised_inside_their_clip_and_pattern_cells_replayed() {
    let cell = stream(
        "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 10 10] /XStep 10 /YStep 10 /Resources <<>>",
        "1 0 0 rg 0 0 5 5 re f 0 0 1 rg 5 5 5 5 re f",
    );
    let d = doc(
        &format!(
            "/Resources <</Shading <</S <</ShadingType 2 /ColorSpace /DeviceRGB /Coords [10 0 90 0] /Function {RED_BLUE} /Extend [true true]>>>> /Pattern <</P 5 0 R>>>>"
        ),
        "q 10 10 80 80 re W n /S sh Q /Pattern cs /P scn 100 0 100 100 re f",
        &[cell],
    );
    let back = check(&d, &["<clipPath", "data:image/png"]);
    let p = render(&back);
    // Outside the clip, nothing.
    assert_eq!(px(&p, 10, 100), [255, 255, 255, 255]);
    let l = px(&p, 24, 100);
    assert!(l[0] > 240 && l[2] < 20, "{l:?}");
    // The shading is one image; the pattern's 100 cells are vectors.
    let svg = d.render_page_svg(0, &VectorOptions::default()).unwrap();
    assert_eq!(svg.matches("<image id=").count(), 1);
    assert!(svg.matches("fill=\"#0000ff\"").count() >= 100);
}

#[test]
fn transparency_groups_blend_modes_and_soft_masks() {
    let group = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 200 100] /Group <</S /Transparency>>",
        "1 0 0 rg 0 0 120 100 re f 0 0 1 rg 80 0 120 100 re f",
    );
    let mask = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 200 100] /Group <</S /Transparency /CS /DeviceGray>>",
        "1 g 0 0 100 100 re f 0.5 g 100 0 50 100 re f",
    );
    let d = doc(
        "/Resources <</ExtGState <</A <</ca 0.5>> /M <</BM /Multiply>> /S <</SMask <</S /Luminosity /G 6 0 R>>>>>> /XObject <</F 5 0 R>>>>",
        "q /A gs /F Do Q \
         q /M gs 0 1 0 rg 0 60 200 20 re f Q \
         q /S gs 0 0 0 rg 0 0 200 30 re f Q",
        &[group, mask],
    );
    let back = check(
        &d,
        &["opacity=\"0.5\"", "mix-blend-mode:multiply", "<mask id=\"m"],
    );
    let (p, q) = (render(&back), render(&d));
    // The group's overlap is plain half blue.
    assert_eq!(px(&p, 200, 100), [128, 128, 255, 255]);
    // Soft-masked black: opaque on the left, half in the middle (over the
    // group's half blue), none on the right.
    assert_eq!(px(&p, 50, 190), [0, 0, 0, 255]);
    let (m, n) = (px(&p, 250, 190), px(&q, 250, 190));
    assert!(
        m.iter().zip(n).all(|(a, b)| a.abs_diff(b) <= 3),
        "{m:?} {n:?}"
    );
    assert_eq!(px(&p, 350, 190), px(&q, 350, 190));
    let c = content_of(&back);
    assert!(c.contains(" gs\n"), "{c}");
}

#[test]
fn several_pages_share_glyphs_and_images() {
    let d = corpus("fonts-truetype-simple.pdf");
    let one = d.pages_to_pdf(&[0], &VectorOptions::default()).unwrap();
    let two = d.pages_to_pdf(&[0, 0], &VectorOptions::default()).unwrap();
    assert_eq!(two.page_tree().unwrap().pages.len(), 2);
    let (a, b) = (
        one.save(&SaveOptions::default()).unwrap().len(),
        two.save(&SaveOptions::default()).unwrap().len(),
    );
    // The second copy adds a page and a content stream, not its glyphs.
    assert!(b < a + a / 2, "{a} → {b}");
}

#[test]
fn arguments_and_limits() {
    let d = doc("", "0 0 0 rg 0 0 10 10 re f", &[]);
    let o = VectorOptions::default();
    let kind = |r: quire_pdf::Result<Document>| r.err().map(|e| e.kind);
    assert_eq!(
        kind(d.pages_to_pdf(&[], &o)),
        Some(ErrorKind::InvalidArgument)
    );
    assert_eq!(
        kind(d.pages_to_pdf(&[1], &o)),
        Some(ErrorKind::InvalidArgument)
    );
    assert_eq!(
        d.render_page_svg(3, &o).err().map(|e| e.kind),
        Some(ErrorKind::InvalidArgument)
    );
    let mut bad = VectorOptions::default();
    bad.raster_dpi = 0.0;
    assert!(d.render_page_svg(0, &bad).is_err());
    bad.raster_dpi = f64::NAN;
    assert!(d.pages_to_pdf(&[0], &bad).is_err());
    // Output over the byte limit is refused, not cut short.
    let mut small = VectorOptions::default();
    small.max_bytes = 2000;
    let big = corpus("fonts-truetype-simple.pdf");
    assert!(big.render_page_svg(0, &small).is_err());
    assert!(big.pages_to_pdf(&[0], &small).is_err());
    // Annotations can be left out.
    let mut no_annots = VectorOptions::default();
    no_annots.annotations = false;
    assert!(d.render_page_svg(0, &no_annots).is_ok());
}

/// A knockout group is written out with `/K true`, so the page redrawn as
/// PDF knocks its objects out as the original does (D196). SVG has no
/// knockout and draws the group's objects over one another.
#[test]
fn a_knockout_group_stays_a_knockout_group() {
    let d = corpus("transparency-knockout.pdf");
    let back = as_pdf(&d);
    let f = differ(&render(&d), &render(&back));
    assert!(f < 0.005, "{:.3}% of pixels differ", f * 100.0);
    let out = d.pages_to_pdf(&[0], &VectorOptions::default()).unwrap();
    let bytes = out.save(&SaveOptions::default()).unwrap();
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.contains("/K true"), "no /K in the redrawn PDF");
    // A page without a knockout group gets no /K.
    let plain = corpus("transparency-smask-tr.pdf");
    let out = plain.pages_to_pdf(&[0], &VectorOptions::default()).unwrap();
    let bytes = out.save(&SaveOptions::default()).unwrap();
    assert!(!String::from_utf8_lossy(&bytes).contains("/K true"));
}

// ---- Selectable text (`VectorOptions::selectable_text`) ----

const HELVETICA: &str = "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica>>";

fn with_text() -> VectorOptions {
    let mut o = VectorOptions::default();
    o.selectable_text = true;
    o
}

fn svg_with(d: &Document, o: &VectorOptions) -> String {
    d.render_page_svg(0, o).unwrap()
}

/// The text layer of an SVG, and the SVG without it.
fn split_layer(svg: &str) -> (String, String) {
    let Some(at) = svg.find("<style>.quire-text ") else {
        return (String::new(), svg.to_owned());
    };
    let end = svg.rfind("\n</svg>").unwrap();
    (
        svg[at..end].to_owned(),
        format!("{}{}", &svg[..at], &svg[end..]),
    )
}

/// Every `<tspan>`: its text, `x`, `y` and `textLength` (0 without one).
fn words(svg: &str) -> Vec<(String, f64, f64, f64)> {
    split_layer(svg)
        .0
        .split("<tspan")
        .skip(1)
        .map(|t| {
            let (attrs, rest) = t.split_once('>').unwrap();
            let num = |name: &str| {
                attrs
                    .split_once(&format!(" {name}=\""))
                    .map_or(0.0, |(_, v)| v.split('"').next().unwrap().parse().unwrap())
            };
            let text = rest.split_once("</tspan>").unwrap().0;
            (text.to_owned(), num("x"), num("y"), num("textLength"))
        })
        .collect()
}

fn texts(svg: &str) -> Vec<String> {
    words(svg).into_iter().map(|w| w.0).collect()
}

#[track_caller]
fn near(w: &(String, f64, f64, f64), text: &str, x: f64, y: f64, len: f64) {
    assert_eq!(w.0, text);
    for (got, want) in [(w.1, x), (w.2, y), (w.3, len)] {
        assert!((got - want).abs() < 0.01, "{w:?}: {got} is not {want}");
    }
}

#[test]
fn selectable_text_leaves_the_drawing_as_it_is() {
    for d in [
        corpus("fonts-truetype-simple.pdf"),
        corpus("fonts-truetype-type0.pdf"),
    ] {
        let plain = svg_with(&d, &VectorOptions::default());
        assert!(!plain.contains("<text") && !plain.contains("quire-text"));
        let svg = svg_with(&d, &with_text());
        let (layer, rest) = split_layer(&svg);
        assert_eq!(rest, plain);
        assert!(layer.starts_with(
            "<style>.quire-text ::selection{fill:none;background:rgba(0,90,255,.3)}</style>\
             <g class=\"quire-text\" fill-opacity=\"0\" font-family=\"sans-serif\"><text "
        ));
        assert!(layer.ends_with("</tspan></text></g>"), "{layer}");
        assert!(!texts(&svg).is_empty());
        // The redrawn PDF has no use for it.
        let a = d.pages_to_pdf(&[0], &with_text()).unwrap();
        assert_eq!(content_of(&a), content_of(&as_pdf(&d)));
    }
    // A page without text gets nothing.
    let d = doc("", "0 0 0 rg 0 0 10 10 re f", &[]);
    assert_eq!(
        svg_with(&d, &with_text()),
        svg_with(&d, &VectorOptions::default())
    );
}

#[test]
fn selectable_words_sit_where_they_are_drawn() {
    let page = "/Resources <</Font <</F1 5 0 R>>>>";
    let content = "BT /F1 10 Tf 20 70 Td (Hello World) Tj /F1 6 Tf 3 Ts (2) Tj ET";
    let font = [HELVETICA.to_string()];
    let svg = svg_with(&doc(page, content, &font), &with_text());
    let w = words(&svg);
    assert_eq!(w.len(), 2, "{w:?}");
    near(&w[0], "Hello", 20.0, 30.0, 22.78);
    // The raised 2 is part of the second word, which starts on the line.
    near(&w[1], "World2", 45.56, 30.0, 26.11 + 3.336);
    assert!(
        split_layer(&svg).0.contains(
            "<text font-size=\"10\"><tspan x=\"20\" y=\"30\" textLength=\"22.78\" \
             lengthAdjust=\"spacingAndGlyphs\">Hello</tspan> <tspan x=\"45.56\""
        ),
        "{svg}"
    );
    // A smaller word says its size.
    let content = "BT /F1 10 Tf 20 70 Td (big ) Tj /F1 8 Tf (small) Tj ET";
    let svg = svg_with(&doc(page, content, &font), &with_text());
    assert!(svg.contains("font-size=\"8\">small</tspan>"), "{svg}");

    // A cropped and rotated page: the line runs down it.
    let page = format!("{page} /CropBox [10 10 110 90] /Rotate 90");
    let svg = svg_with(
        &doc(&page, "BT /F1 10 Tf 20 70 Td (Hello) Tj ET", &font),
        &with_text(),
    );
    assert!(
        svg.contains("<text transform=\"matrix(0 1 -1 0 0 0)\" font-size=\"10\">"),
        "{svg}"
    );
    near(&words(&svg)[0], "Hello", 10.0, -60.0, 22.78);
}

#[test]
fn selectable_text_runs_any_way() {
    let page = "/Resources <</Font <</F1 5 0 R>>>>";
    // Turned a quarter anticlockwise.
    let font = [HELVETICA.to_string()];
    let content = "BT /F1 10 Tf 0 1 -1 0 50 20 Tm (up) Tj ET";
    let svg = svg_with(&doc(page, content, &font), &with_text());
    assert!(svg.contains("matrix(0 -1 1 0 0 0)"), "{svg}");
    near(&words(&svg)[0], "up", -80.0, 50.0, 11.12);

    // Hebrew is drawn right to left, and read in logical order.
    let cmap = stream(
        "",
        "begincmap 1 begincodespacerange <00> <FF> endcodespacerange \
         3 beginbfchar <61> <05D2> <62> <05D1> <63> <05D0> endbfchar endcmap",
    );
    let font = [
        "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica /ToUnicode 6 0 R>>".to_string(),
        cmap,
    ];
    let content = "BT /F1 10 Tf 20 50 Td (abc) Tj ET";
    let svg = svg_with(&doc(page, content, &font), &with_text());
    near(&words(&svg)[0], "\u{5D0}\u{5D1}\u{5D2}", 20.0, 50.0, 16.12);

    // Vertical writing: one line down the page.
    let cmap = stream(
        "",
        "begincmap 1 begincodespacerange <0000> <FFFF> endcodespacerange \
         2 beginbfchar <0001> <7E26> <0002> <66F8> endbfchar endcmap",
    );
    let font = [
        "<</Type /Font /Subtype /Type0 /BaseFont /X /Encoding /Identity-V /ToUnicode 6 0 R \
         /DescendantFonts [<</Type /Font /Subtype /CIDFontType2 /BaseFont /X /DW 1000 \
         /CIDSystemInfo <</Registry (Adobe) /Ordering (Identity) /Supplement 0>>>>]>>"
            .to_string(),
        cmap,
    ];
    let content = "BT /F1 10 Tf 100 90 Td <00010002> Tj ET";
    let svg = svg_with(&doc(page, content, &font), &with_text());
    assert!(svg.contains("matrix(0 1 -1 0 0 0)"), "{svg}");
    let w = words(&svg);
    assert_eq!(w[0].0, "\u{7E26}\u{66F8}");
    assert!((w[0].3 - 20.0).abs() < 0.01, "{w:?}");
    // The baseline, a fifth of the size from the column's left side.
    assert!((-w[0].2 - 97.0).abs() < 0.01, "{w:?}");
}

#[test]
fn selectable_text_is_escaped_and_includes_invisible_text() {
    let page = "/Resources <</Font <</F1 5 0 R>>>>";
    let font = [HELVETICA.to_string()];
    let content = "BT /F1 10 Tf 10 80 Td (<a>&\"b\") Tj 0 -20 Td 3 Tr (scanned) Tj 0 -20 Td \
                   /Span <</ActualText <FEFF0041FFFE0042FFFF00010043>>> BDC (x) Tj EMC \
                   0 -20 Td /Span <</ActualText <FEFFFFFE>>> BDC (y) Tj EMC ET";
    let svg = svg_with(&doc(page, content, &font), &with_text());
    assert_eq!(
        texts(&svg),
        ["&lt;a&gt;&amp;&quot;b&quot;", "scanned", "ABC"]
    );
    assert!(!svg.contains(['\u{FFFE}', '\u{FFFF}', '\u{1}']), "{svg}");
    // A line left with nothing has no element.
    assert_eq!(svg.matches("<text").count(), 3, "{svg}");
}

/// A page whose layer (object 5) is off, with content in it every way.
fn layered() -> Document {
    let form = |dict: &str, content: &str| {
        stream(
            &format!(
                "/Type /XObject /Subtype /Form /BBox [0 0 200 100] \
                 /Resources <</Font <</F1 6 0 R>> /Properties <</L 5 0 R>>>> {dict}"
            ),
            content,
        )
    };
    let text = |y: u32, s: &str| format!("BT /F1 10 Tf 10 {y} Td ({s}) Tj ET");
    let content = [
        text(90, "shown"),
        format!(
            "/OC /L BDC /P BMC {} EMC /P <</MCID 0>> BDC EMC {} EMC",
            text(80, "nested"),
            text(70, "still")
        ),
        text(60, "between"),
        "/Fm Do /Open Do".to_string(),
        text(40, "after"),
        format!(
            "/Span <</ActualText (stand-in)>> BDC /OC /L BDC {} EMC EMC",
            text(20, "secret")
        ),
    ]
    .join(" ");
    let objs = [
        "<</Type /Catalog /Pages 2 0 R /OCProperties <</OCGs [5 0 R] /D <</OFF [5 0 R]>>>>>>"
            .to_string(),
        "<</Type /Pages /Kids [3 0 R] /Count 1>>".to_string(),
        "<</Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R /Annots [9 0 R] \
         /Resources <</Font <</F1 6 0 R>> /Properties <</L 5 0 R>> \
         /XObject <</Fm 7 0 R /Open 8 0 R>>>>>>"
            .to_string(),
        stream("", &content),
        "<</Type /OCG /Name (l)>>".to_string(),
        HELVETICA.to_string(),
        form("/OC 5 0 R", &format!("EMC {}", text(50, "form"))),
        // A section left open ends with its form.
        form("", &format!("/OC /L BDC {}", text(30, "unclosed"))),
        "<</Type /Annot /Subtype /FreeText /OC 5 0 R /Rect [100 0 200 20] /AP <</N 10 0 R>>>>"
            .to_string(),
        form("", &text(5, "note")),
    ];
    Document::open(build(&objs), OpenOptions::default()).unwrap()
}

#[test]
fn selectable_text_leaves_out_hidden_layers() {
    let d = layered();
    let page_text = |d: &Document| {
        d.page_text(0, &quire_pdf::TextOptions::default())
            .unwrap()
            .text()
    };
    let before = page_text(&d);
    let svg = svg_with(&d, &with_text());
    assert_eq!(texts(&svg), ["shown", "between", "after"]);

    let mut o = with_text();
    o.layers = vec![(quire_pdf::ObjId::new(5, 0), true)];
    let shown = texts(&svg_with(&d, &o));
    for word in [
        "shown", "nested", "still", "between", "form", "unclosed", "after", "stand-in", "note",
    ] {
        assert!(shown.iter().any(|w| w == word), "{word}: {shown:?}");
    }
    // `page_text` still reads what is hidden.
    for word in ["nested", "still", "form", "unclosed", "stand-in"] {
        assert!(before.contains(word), "{word}: {before}");
    }
    assert_eq!(page_text(&d), before);
}

/// A page with a text field without an appearance and a FreeText
/// annotation, `/F` flags for both.
fn annotated(flags: u32) -> Document {
    let objs = [
        "<</Type /Catalog /Pages 2 0 R /AcroForm <</Fields [6 0 R] \
         /DA (/F1 10 Tf 0 g) /DR <</Font <</F1 5 0 R>>>>>>>>"
            .to_string(),
        "<</Type /Pages /Kids [3 0 R] /Count 1>>".to_string(),
        "<</Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R \
         /Resources <</Font <</F1 5 0 R>>>> /Annots [6 0 R 7 0 R]>>"
            .to_string(),
        stream("", "BT /F1 10 Tf 10 20 Td (Name:) Tj ET"),
        HELVETICA.to_string(),
        format!(
            "<</Type /Annot /Subtype /Widget /FT /Tx /T (n) /V (Jane Doe) /F {flags} \
             /Rect [50 15 150 30] /P 3 0 R>>"
        ),
        format!(
            "<</Type /Annot /Subtype /FreeText /F {flags} /Rect [50 40 150 60] \
             /AP <</N 8 0 R>>>>"
        ),
        stream(
            "/Subtype /Form /BBox [0 0 100 20] /Resources <</Font <</F1 5 0 R>>>>",
            // The second is clipped away.
            "BT /F1 10 Tf 2 5 Td (note) Tj 118 0 Td (clipped) Tj ET",
        ),
    ];
    Document::open(build(&objs), OpenOptions::default()).unwrap()
}

#[test]
fn selectable_text_includes_annotations_and_fields() {
    let d = annotated(4);
    let svg = svg_with(&d, &with_text());
    // The page's text, then each annotation's on its own, though the field
    // is on the page line's baseline.
    assert_eq!(texts(&svg), ["Name:", "Jane", "Doe", "note"]);
    assert_eq!(svg.matches("<text").count(), 3, "{svg}");
    near(&words(&svg)[3], "note", 52.0, 55.0, 19.46);
    let w = &words(&svg)[1];
    assert!(
        w.1 >= 50.0 && w.1 < 60.0 && w.2 > 70.0 && w.2 < 85.0,
        "{w:?}"
    );

    let mut o = with_text();
    o.annotations = false;
    assert_eq!(texts(&svg_with(&d, &o)), ["Name:"]);
    // Hidden.
    assert_eq!(texts(&svg_with(&annotated(2), &with_text())), ["Name:"]);
}

#[test]
fn selectable_text_keeps_to_the_byte_limit() {
    let page = "/Resources <</Font <</F1 5 0 R>>>>";
    let content = format!("BT /F1 2 Tf 5 50 Td ({}) Tj ET", "word ".repeat(40));
    let d = doc(page, &content, &[HELVETICA.to_string()]);
    let plain = svg_with(&d, &VectorOptions::default());
    let mut o = with_text();
    o.max_bytes = plain.len() + 200;
    let e = d.render_page_svg(0, &o).unwrap_err();
    assert_eq!(e.kind, ErrorKind::InvalidArgument);
    o.selectable_text = false;
    assert_eq!(svg_with(&d, &o), plain);

    // Characters drawn over each other come out once, but gathering them
    // counts.
    let content = format!(
        "BT /F1 10 Tf 3 Tr {} ET",
        "1 0 0 1 5 50 Tm (a) Tj ".repeat(2000)
    );
    let d = doc(page, &content, &[HELVETICA.to_string()]);
    assert_eq!(texts(&svg_with(&d, &with_text())), ["a"]);
    let mut o = with_text();
    o.max_bytes = 50_000;
    let e = d.render_page_svg(0, &o).unwrap_err();
    assert_eq!(e.kind, ErrorKind::InvalidArgument);
}
