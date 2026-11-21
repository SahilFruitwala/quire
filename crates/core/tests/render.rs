//! Rendering paths (#113, #114, D62).
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

use quire_pdf::{Document, ErrorKind, OpenOptions, PixelFormat, Pixmap, RenderOptions};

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

/// A one-page document: `page` extra entries, `content`, more objects from 5.
fn doc(page: &str, content: &str, extra: &[String]) -> Document {
    let mut objs = vec![
        "<</Type /Catalog /Pages 2 0 R>>".to_string(),
        "<</Type /Pages /Kids [3 0 R] /Count 1>>".to_string(),
        format!("<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 50] /Contents 4 0 R {page}>>"),
        stream("", content),
    ];
    objs.extend_from_slice(extra);
    Document::open(build(&objs), OpenOptions::default()).unwrap()
}

fn px(p: &Pixmap, x: u32, y: u32) -> [u8; 4] {
    let i = (y as usize) * p.stride + (x as usize) * 4;
    [p.data[i], p.data[i + 1], p.data[i + 2], p.data[i + 3]]
}

fn render(d: &Document) -> Pixmap {
    d.render_page(0, &RenderOptions::default()).unwrap()
}

#[test]
fn fills_strokes_and_geometry() {
    // A red box in the lower-left quarter of user space (y up).
    let d = doc("", "1 0 0 rg 0 0 50 25 re f", &[]);
    let p = render(&d);
    assert_eq!((p.width, p.height, p.stride), (100, 50, 400));
    assert_eq!(px(&p, 10, 40), [255, 0, 0, 255]); // bottom-left on screen
    assert_eq!(px(&p, 10, 10), [255, 255, 255, 255]);
    assert_eq!(px(&p, 60, 40), [255, 255, 255, 255]);

    // Scale and dpi.
    let mut o = RenderOptions::default();
    o.scale = 2.0;
    let p2 = d.render_page(0, &o).unwrap();
    assert_eq!((p2.width, p2.height), (200, 100));
    let mut o = RenderOptions::default();
    o.dpi = Some(36.0);
    assert_eq!(d.render_page(0, &o).unwrap().width, 50);
    let mut o = RenderOptions::default();
    o.width = Some(300);
    o.height = Some(60);
    let p3 = d.render_page(0, &o).unwrap();
    assert_eq!((p3.width, p3.height), (120, 60));

    // A 4-pt black stroke along y = 25 covers rows 23..27 on screen.
    let d = doc("", "4 w 0 25 m 100 25 l S", &[]);
    let p = render(&d);
    assert_eq!(px(&p, 50, 24), [0, 0, 0, 255]);
    assert_eq!(px(&p, 50, 21), [255, 255, 255, 255]);
    // Hairlines still show.
    let d = doc("", "0 w 0 10.5 m 100 10.5 l S", &[]);
    let p = render(&d);
    assert!(px(&p, 50, 39)[0] < 200, "{:?}", px(&p, 50, 39));
}

#[test]
fn rotation_crop_and_user_unit() {
    let d = doc("/Rotate 90", "0 0 1 rg 0 0 10 10 re f", &[]);
    let p = render(&d);
    assert_eq!((p.width, p.height), (50, 100));
    // User (0,0) is at the top-left when turned 90° clockwise.
    assert_eq!(px(&p, 2, 2), [0, 0, 255, 255]);
    assert_eq!(px(&p, 45, 95), [255, 255, 255, 255]);

    let d = doc("/CropBox [50 0 100 50]", "0 1 0 rg 50 0 10 10 re f", &[]);
    let p = render(&d);
    assert_eq!((p.width, p.height), (50, 50));
    assert_eq!(px(&p, 2, 47), [0, 255, 0, 255]);

    let d = doc("/UserUnit 2", "0 g 0 0 10 10 re f", &[]);
    let p = render(&d);
    assert_eq!((p.width, p.height), (200, 100));
    assert_eq!(px(&p, 15, 85), [0, 0, 0, 255]);
}

#[test]
fn clipping_and_state() {
    // Clip to the left half, fill everything; Q restores the clip.
    let d = doc(
        "",
        "q 0 0 50 50 re W n 1 0 0 rg 0 0 100 50 re f Q 0 0 1 rg 90 0 10 10 re f",
        &[],
    );
    let p = render(&d);
    assert_eq!(px(&p, 25, 25), [255, 0, 0, 255]);
    assert_eq!(px(&p, 75, 25), [255, 255, 255, 255]);
    assert_eq!(px(&p, 95, 45), [0, 0, 255, 255]);
    // Even-odd clip with a hole.
    let d = doc(
        "",
        "0 0 100 50 re 40 15 20 20 re W* n 0 g 0 0 100 50 re f",
        &[],
    );
    let p = render(&d);
    assert_eq!(px(&p, 50, 25), [255, 255, 255, 255]);
    assert_eq!(px(&p, 10, 10), [0, 0, 0, 255]);
    // Unbalanced q with a clip doesn't leak out of the page run.
    let d = doc("", "q q 0 0 1 1 re W n", &[]);
    let _ = render(&d);
}

#[test]
fn colour_spaces_and_alpha() {
    let res = "/Resources <</ColorSpace <</CS0 [/Indexed /DeviceRGB 1 <ff000000ff00>] \
               /Sep [/Separation /Spot /DeviceCMYK 6 0 R] /Lab [/Lab <</WhitePoint [0.9505 1 1.089]>>]>> \
               /ExtGState <</Half <</ca 0.5>>>>>>";
    let content = "/CS0 cs 1 sc 0 0 10 10 re f \
                   0 0 0 1 k 10 0 10 10 re f \
                   /Sep cs 0.5 scn 20 0 10 10 re f \
                   /Lab cs 100 0 0 scn 30 0 10 10 re f \
                   /Half gs 0 0 1 rg 40 0 10 10 re f";
    let d = doc(
        res,
        content,
        &[stream(
            "/FunctionType 4 /Domain [0 1] /Range [0 1 0 1 0 1 0 1]",
            "{0 0 0 4 -1 roll}",
        )],
    );
    let p = render(&d);
    assert_eq!(px(&p, 5, 45), [0, 255, 0, 255]); // Indexed entry 1
    assert_eq!(px(&p, 15, 45), [0, 0, 0, 255]); // CMYK black
    let sep = px(&p, 25, 45);
    assert!((120..=135).contains(&sep[0]), "{sep:?}"); // 50% spot tint as gray
    let lab = px(&p, 35, 45);
    assert!(lab[0] > 250 && lab[2] > 250, "{lab:?}"); // L=100 is white
    let half = px(&p, 45, 45);
    assert!((126..=129).contains(&half[0]) && half[2] == 255, "{half:?}");
}

#[test]
fn forms_nest_and_cycles_stop() {
    let res = "/Resources <</XObject <</F 5 0 R /Loop 6 0 R>>>>";
    let form = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 10 10] /Matrix [1 0 0 1 20 0]",
        "1 0 0 rg 0 0 30 30 re f",
    );
    let looping = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 100 100] /Resources <</XObject <</L 6 0 R>>>>",
        "0 0 1 rg 60 0 5 5 re f /L Do",
    );
    let d = doc(res, "/F Do /Loop Do", &[form, looping]);
    let p = render(&d);
    assert_eq!(px(&p, 25, 45), [255, 0, 0, 255]); // inside the form's BBox
    assert_eq!(px(&p, 35, 45), [255, 255, 255, 255]); // clipped by it
    assert_eq!(px(&p, 62, 47), [0, 0, 255, 255]);
}

#[test]
fn formats_and_transparency() {
    let d = doc("", "0 0 0 rg 0 0 50 50 re f", &[]);
    let mut o = RenderOptions::default();
    o.format = PixelFormat::Gray;
    let g = d.render_page(0, &o).unwrap();
    assert_eq!((g.stride, g.data.len()), (100, 5000));
    assert_eq!((g.data[10], g.data[90]), (0, 255));
    o.format = PixelFormat::Rgb;
    assert_eq!(d.render_page(0, &o).unwrap().data.len(), 15_000);
    o.format = PixelFormat::GrayAlpha;
    o.transparent = true;
    let ga = d.render_page(0, &o).unwrap();
    assert_eq!(&ga.data[..2], &[0, 255]);
    assert_eq!(&ga.data[180..182], &[0, 0]);
}

#[test]
fn errors_and_limits() {
    let d = doc("", "0 g 0 0 10 10 re f", &[]);
    assert_eq!(
        d.render_page(1, &RenderOptions::default())
            .unwrap_err()
            .kind,
        ErrorKind::InvalidArgument
    );
    let mut o = RenderOptions::default();
    o.scale = 0.0;
    assert_eq!(
        d.render_page(0, &o).unwrap_err().kind,
        ErrorKind::InvalidArgument
    );
    o.scale = 1000.0;
    o.max_bytes = 1 << 20;
    assert_eq!(
        d.render_page(0, &o).unwrap_err().kind,
        ErrorKind::InvalidArgument
    );
    // Junk content renders what it can.
    let d = doc("", "1 0 0 rg ] 0 0 10 >> re f ( 5 5 m 50 50 l S", &[]);
    let _ = render(&d);
    // Content in an unknown filter renders nothing, without failing.
    let objs = vec![
        "<</Type /Catalog /Pages 2 0 R>>".to_string(),
        "<</Type /Pages /Kids [3 0 R] /Count 1>>".to_string(),
        "<</Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] /Contents 4 0 R>>".to_string(),
        stream("/Filter /Bogus", "abc"),
    ];
    let d = Document::open(build(&objs), OpenOptions::default()).unwrap();
    let p = render(&d);
    assert!(p.data.iter().all(|v| *v == 255));
}

// ---- text (#115) -----------------------------------------------------------

fn corpus(name: &str) -> Document {
    let p = format!(
        "{}/../../tests/corpus/generated/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    Document::open(std::fs::read(p).unwrap(), OpenOptions::default()).unwrap()
}

/// Dark pixels (any channel under 128) in a pixmap.
fn ink(p: &Pixmap) -> usize {
    p.data
        .chunks(4)
        .filter(|px| px[..3].iter().any(|c| *c < 128))
        .count()
}

#[test]
fn embedded_truetype_text_draws() {
    for name in [
        "fonts-truetype-simple.pdf",
        "fonts-truetype-type0.pdf",
        "fonts-truetype-differences.pdf",
    ] {
        let d = corpus(name);
        let p = d.render_page(0, &RenderOptions::default()).unwrap();
        assert!(ink(&p) > 100, "{name}: {} dark pixels", ink(&p));
    }
}

/// A page with a Type 3 font whose glyph `a` is a 600×700 box (d1, so it
/// takes the fill colour) and `b` a red box (d0, its own colour).
fn type3_doc(content: &str) -> Document {
    let res = "/Resources <</Font <</T3 5 0 R /H 8 0 R>>>>";
    let font = "<</Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] \
                /CharProcs <</a 6 0 R /b 7 0 R>> /Encoding <</Differences [97 /a /b]>> \
                /FirstChar 97 /LastChar 98 /Widths [1000 1000]>>"
        .to_string();
    let a = stream("", "1000 0 0 0 1000 1000 d1 0 0 600 700 re f");
    let b = stream("", "1000 0 d0 1 0 0 rg 0 0 600 700 re f");
    let helv = "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica>>".to_string();
    doc(res, content, &[font, a, b, helv])
}

#[test]
fn type3_glyphs_and_render_modes() {
    // Size 20: each glyph is 12×14 pt, advancing 20 pt.
    let d = type3_doc("0 0 1 rg BT /T3 20 Tf 10 10 Td (ab) Tj ET");
    let p = render(&d);
    assert_eq!(px(&p, 15, 33), [0, 0, 255, 255]); // a: fill colour (d1)
    assert_eq!(px(&p, 35, 33), [255, 0, 0, 255]); // b: its own red (d0)
    assert_eq!(px(&p, 25, 33), [255, 255, 255, 255]); // the gap
    // Tz, Tc and Ts move glyphs.
    let d = type3_doc("0 g BT /T3 20 Tf 50 Tz 5 Tc 3 Ts 10 10 Td (aa) Tj ET");
    let p = render(&d);
    assert_eq!(px(&p, 12, 30), [0, 0, 0, 255]); // first a, 6 pt wide
    assert_eq!(px(&p, 17, 30), [255, 255, 255, 255]);
    assert_eq!(px(&p, 27, 30), [0, 0, 0, 255]); // second a at 10 + 10·0.5 + 5·0.5
    // Mode 3 is invisible.
    let d = type3_doc("0 g BT /T3 20 Tf 3 Tr 10 10 Td (a) Tj ET");
    assert_eq!(ink(&render(&d)), 0);
}

#[test]
fn text_clip_with_undrawable_font_clips_to_nothing() {
    // Helvetica isn't embedded (fallback fonts are #116): its clip is empty,
    // so the box after ET must not show.
    let d = type3_doc("BT /H 30 Tf 7 Tr 10 10 Td (Hello) Tj ET 0 g 0 0 100 50 re f");
    assert_eq!(ink(&render(&d)), 0);
    // Without a clipping mode the box shows.
    let d = type3_doc("BT /H 30 Tf 10 10 Td (Hello) Tj ET 0 g 0 0 100 50 re f");
    assert_eq!(ink(&render(&d)), 5000);
}

// ---- substitute fonts (#116) -----------------------------------------------

/// The DejaVu Sans subset embedded in the font corpus, as a substitute.
fn corpus_truetype() -> Vec<u8> {
    let d = corpus("fonts-truetype-simple.pdf");
    for id in d.object_ids() {
        if let Ok(quire_pdf::Object::Stream(s)) = d.get(id) {
            let data = d.decoded(s).unwrap();
            if data.starts_with(&[0, 1, 0, 0]) {
                return data;
            }
        }
    }
    panic!("no TrueType program in the corpus file");
}

#[test]
fn substitute_fonts_draw_text_that_isnt_embedded() {
    let content = "0 g BT /H 30 Tf 5 15 Td (Hi) Tj ET";
    let d = type3_doc(content);
    // Nothing registered: not drawn.
    assert_eq!(ink(&render(&d)), 0);
    let mut fonts = quire_pdf::FontSet::new();
    fonts
        .add(quire_pdf::FontSlot::Sans, &corpus_truetype())
        .unwrap();
    let mut o = RenderOptions::default();
    o.fonts = fonts.clone();
    let p = d.render_page(0, &o).unwrap();
    assert!(ink(&p) > 50, "{} dark pixels", ink(&p));
    // "H" is stretched to Helvetica's 722/1000 em (21.7 pt at 30 pt, from
    // x = 5), so "i" starts near 26.7 and ends before 34.
    let col = |x: u32| (0..50).any(|y| px(&p, x, y)[0] < 128);
    let cols: Vec<u32> = (0..100).filter(|x| col(*x)).collect();
    assert!(col(9) && col(22) && !col(26) && col(29), "{cols:?}");
    assert!(!(36..100).any(col), "nothing past the i");
    // A serif request falls back to the sans face.
    let serif = "<</Type /Font /Subtype /Type1 /BaseFont /Times-Bold>>".to_string();
    let res = "/Resources <</Font <</T 5 0 R>>>>";
    let d = doc(res, "BT /T 30 Tf 5 15 Td (Hi) Tj ET", &[serif]);
    assert!(ink(&d.render_page(0, &o).unwrap()) > 50);
    // Clipping text in a substitute clips to its glyphs, not to nothing.
    let d = type3_doc("BT /H 30 Tf 7 Tr 5 15 Td (Hi) Tj ET 0 g 0 0 100 50 re f");
    let n = ink(&d.render_page(0, &o).unwrap());
    assert!(n > 50 && n < 1000, "{n} dark pixels");
}

#[test]
fn substitute_font_set_rejects_non_fonts() {
    let mut fonts = quire_pdf::FontSet::new();
    let e = fonts.add(quire_pdf::FontSlot::Serif, b"%PDF").unwrap_err();
    assert_eq!(e.kind, ErrorKind::InvalidArgument);
    assert!(fonts.is_empty());
}
