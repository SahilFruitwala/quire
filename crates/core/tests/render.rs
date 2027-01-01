//! Rendering paths (#113, #114, D62).
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

use quire_pdf::{
    Bilevel, Codecs, Document, ErrorKind, OpenOptions, PixelFormat, Pixmap, RenderCache,
    RenderOptions, WarningCode,
};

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

fn render_with(d: &Document, fonts: &quire_pdf::FontSet) -> Pixmap {
    let mut o = RenderOptions::default();
    o.fonts = fonts.clone();
    d.render_page(0, &o).unwrap()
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
    assert_eq!(px(&p, 15, 45), [44, 46, 53, 255]); // CMYK black, as pdf.js shows it (D71)
    let sep = px(&p, 25, 45);
    assert!((150..=160).contains(&sep[0]), "{sep:?}"); // 50% spot tint: K 0.5 (D71)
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
fn a_render_without_text_keeps_the_rest_and_the_clips() {
    let mut o = RenderOptions::default();
    o.text = false;
    let render = |content: &str| type3_doc(content).render_page(0, &o).unwrap();
    // The glyphs are left out, the box stays.
    let p = render("0 g BT /T3 20 Tf 10 10 Td (ab) Tj ET 0 g 0 0 5 5 re f");
    assert_eq!(ink(&p), 25);
    // Text in a clipping mode still clips: the box shows only in the glyph.
    let p = render("BT /T3 20 Tf 7 Tr 10 10 Td (a) Tj ET 0 g 0 0 100 50 re f");
    assert_eq!(px(&p, 15, 33), [0, 0, 0, 255]);
    assert_eq!(px(&p, 25, 33), [255, 255, 255, 255]);
}

#[test]
fn text_clip_with_undrawable_font_clips_to_nothing() {
    // With no substitute fonts, Helvetica is undrawable: its clip is empty,
    // so the box after ET must not show.
    let mut o = RenderOptions::default();
    o.fonts = quire_pdf::FontSet::new();
    let d = type3_doc("BT /H 30 Tf 7 Tr 10 10 Td (Hello) Tj ET 0 g 0 0 100 50 re f");
    assert_eq!(ink(&d.render_page(0, &o).unwrap()), 0);
    // Without a clipping mode the box shows.
    let d = type3_doc("BT /H 30 Tf 10 10 Td (Hello) Tj ET 0 g 0 0 100 50 re f");
    assert_eq!(ink(&d.render_page(0, &o).unwrap()), 5000);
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
    // Empty FontSet: not drawn.
    let mut empty = RenderOptions::default();
    empty.fonts = quire_pdf::FontSet::new();
    assert_eq!(ink(&d.render_page(0, &empty).unwrap()), 0);
    // Default RenderOptions (bundled standard-14 fonts): drawn out of the box.
    #[cfg(feature = "bundled-fonts")]
    assert!(ink(&render(&d)) > 50, "{} dark pixels", ink(&render(&d)));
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
    // Stroked glyphs thinner than a pixel keep their width (pdf.js and
    // MuPDF draw text so), unlike thin paths, which widen to one pixel.
    // Total ink (darkness) of "Hi" stroked at 0.2, 1 and 0 (a hairline).
    let stroked = |w: &str| -> u32 {
        let d = type3_doc(&format!("0 G {w} w BT /H 30 Tf 1 Tr 5 15 Td (Hi) Tj ET"));
        let p = d.render_page(0, &o).unwrap();
        p.data.chunks(4).map(|px| u32::from(255 - px[0])).sum()
    };
    let (thin, one, hair) = (stroked("0.2"), stroked("1"), stroked("0"));
    assert!(thin * 3 < one, "0.2: {thin}, 1: {one}");
    assert!(hair * 10 > one * 9, "0: {hair}, 1: {one}");
}

/// A simple font that isn't embedded, with `entries` in its dictionary.
fn unembedded(base: &str, entries: &str) -> String {
    format!("<</Type /Font /Subtype /Type1 /BaseFont /{base} {entries}>>")
}

/// `345lab` in an unembedded `base` font, as page content.
fn symbol_text(base: &str, entries: &str) -> Pixmap {
    let res = "/Resources <</Font <</S 5 0 R>>>>";
    let content = "0 g BT /S 14 Tf 3 20 Td (345lab) Tj ET";
    render(&doc(res, content, &[unembedded(base, entries)]))
}

/// §9.6.6, D267: Symbol and ZapfDingbats that aren't embedded start from
/// their own encodings, whatever encoding the font names.
#[test]
#[cfg(feature = "bundled-fonts")]
fn unembedded_symbol_fonts_ignore_named_encodings() {
    for base in ["ZapfDingbats", "Symbol"] {
        let plain = symbol_text(base, "");
        assert!(ink(&plain) > 50, "{base}: {} dark pixels", ink(&plain));
        for enc in [
            "/WinAnsiEncoding",
            "/MacRomanEncoding",
            "/StandardEncoding",
            "<</BaseEncoding /WinAnsiEncoding>>",
        ] {
            let p = symbol_text(base, &format!("/Encoding {enc}"));
            assert!(p.data == plain.data, "{base} {enc}");
        }
        // `/Differences` still apply, on top of the built-in encoding.
        let diffs = "/Differences [52 /space]";
        let own = symbol_text(base, &format!("/Encoding <<{diffs}>>"));
        let over = symbol_text(
            base,
            &format!("/Encoding <</BaseEncoding /WinAnsiEncoding {diffs}>>"),
        );
        assert!(own.data != plain.data && ink(&own) > 50, "{base}");
        assert!(over.data == own.data, "{base}");
    }

    // A check box whose appearance draws (3), as common form tools write.
    let check_box = |entries: &str| {
        let objs = [
            "<</Type /Catalog /Pages 2 0 R>>".to_string(),
            "<</Type /Pages /Kids [3 0 R] /Count 1>>".to_string(),
            "<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 50] /Contents 4 0 R /Annots [5 0 R]>>"
                .to_string(),
            stream("", ""),
            "<</Type /Annot /Subtype /Widget /FT /Btn /T (a) /V /Yes /AS /Yes /Rect [30 10 60 40] /AP <</N <</Yes 6 0 R>>>>>>"
                .to_string(),
            stream(
                "/Subtype /Form /BBox [0 0 30 30] /Resources <</Font <</ZaDb 7 0 R>>>>",
                "0 g BT /ZaDb 24 Tf 3 6 Td (3) Tj ET",
            ),
            unembedded("ZapfDingbats", entries),
        ];
        render(&Document::open(build(&objs), OpenOptions::default()).unwrap())
    };
    let plain = check_box("");
    assert!(ink(&plain) > 50, "{} dark pixels", ink(&plain));
    assert!(check_box("/Encoding /WinAnsiEncoding").data == plain.data);
}

#[test]
fn substitute_font_set_rejects_non_fonts() {
    let mut fonts = quire_pdf::FontSet::new();
    let e = fonts.add(quire_pdf::FontSlot::Serif, b"%PDF").unwrap_err();
    assert_eq!(e.kind, ErrorKind::InvalidArgument);
    assert!(fonts.is_empty());
}

/// The `missing-font` messages after rendering page 0 twice with `fonts`.
fn missing_fonts(d: &Document, fonts: quire_pdf::FontSet) -> Vec<String> {
    let mut o = RenderOptions::default();
    o.fonts = fonts;
    for _ in 0..2 {
        d.render_page(0, &o).unwrap();
    }
    d.warnings()
        .into_iter()
        .filter(|w| w.code == WarningCode::MissingFont)
        .map(|w| w.msg.into())
        .collect()
}

#[test]
fn text_with_no_font_to_draw_it_warns_once() {
    let none = quire_pdf::FontSet::new;
    let d = type3_doc("BT /H 30 Tf 5 15 Td (Hello) Tj /H 9 Tf (world) Tj ET");
    assert_eq!(
        missing_fonts(&d, none()),
        [
            "text in font Helvetica isn't drawn: the PDF has no usable copy of the font, \
             and no registered font has the characters"
        ]
    );
    assert_eq!(WarningCode::MissingFont.as_str(), "missing-font");
    // A font dictionary written in the resources is loaded at each `Tf`.
    let res = "/Resources <</Font <</H <</Type /Font /Subtype /Type1 /BaseFont /Helvetica>>>>>>";
    let d = doc(res, "BT /H 30 Tf (a) Tj /H 9 Tf (b) Tj ET", &[]);
    assert_eq!(missing_fonts(&d, none()).len(), 1);
    // A notice: strict mode renders.
    let strict = OpenOptions {
        strict: true,
        ..Default::default()
    };
    let objs = [
        "<</Type /Catalog /Pages 2 0 R>>".to_string(),
        "<</Type /Pages /Kids [3 0 R] /Count 1>>".to_string(),
        format!("<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 50] /Contents 4 0 R {res}>>"),
        stream("", "BT /H 30 Tf (a) Tj ET"),
    ];
    let d = Document::open(build(&objs), strict).unwrap();
    assert_eq!(missing_fonts(&d, none()).len(), 1);

    // A registered font with the characters.
    let mut latin = quire_pdf::FontSet::new();
    latin
        .add(quire_pdf::FontSlot::Sans, &corpus_truetype())
        .unwrap();
    let d = type3_doc("BT /H 30 Tf 5 15 Td (Hi) Tj ET");
    assert!(missing_fonts(&d, latin.clone()).is_empty());
    // Blanks, hidden text, a clip-only mode, size 0 and Type 3 glyphs.
    for content in [
        "BT /H 30 Tf (   ) Tj ET",
        "BT /H 30 Tf 3 Tr (Hello) Tj ET",
        "BT /H 30 Tf 7 Tr (Hello) Tj ET",
        "BT /H 0 Tf (Hello) Tj ET",
        "BT /T3 30 Tf (abz) Tj ET",
    ] {
        let d = type3_doc(content);
        assert!(missing_fonts(&d, none()).is_empty(), "{content}");
    }
    // Embedded fonts.
    let d = corpus("fonts-truetype-simple.pdf");
    assert!(missing_fonts(&d, none()).is_empty());

    // CJK text with only a Latin font, and with the bundled ones.
    let res = "/Resources <</Font <</J 5 0 R>>>>";
    let fonts = [
        "<</Type /Font /Subtype /Type0 /BaseFont /MS-Mincho /Encoding /UniJIS-UCS2-H \
         /DescendantFonts [6 0 R]>>"
            .to_string(),
        "<</Type /Font /Subtype /CIDFontType2 /BaseFont /MS-Mincho /CIDSystemInfo \
         <</Registry (Adobe) /Ordering (Japan1) /Supplement 6>>>>"
            .to_string(),
    ];
    let cjk = || doc(res, "BT /J 30 Tf 5 15 Td <3042> Tj ET", &fonts);
    let msgs = missing_fonts(&cjk(), latin);
    assert_eq!(msgs.len(), 1);
    assert!(msgs[0].starts_with("text in font MS-Mincho "), "{msgs:?}");
    #[cfg(feature = "bundled-fonts")]
    assert_eq!(
        missing_fonts(&cjk(), quire_pdf::FontSet::default()).len(),
        1
    );
}

/// What rendering page 0 with `fonts` lacked: `slot << 16 | block`.
fn lacking(d: &Document, fonts: &quire_pdf::FontSet) -> Vec<u32> {
    let mut o = RenderOptions::default();
    o.fonts = fonts.clone();
    d.render_page(0, &o).unwrap();
    d.take_missing_glyphs()
}

fn entry(slot: quire_pdf::FontSlot, unicode: u32) -> u32 {
    let at = quire_pdf::FontSlot::all().position(|s| s == slot).unwrap();
    (at as u32) << 16 | (unicode >> 6)
}

#[test]
fn a_render_says_which_fonts_it_lacked() {
    use quire_pdf::{FontSet, FontSlot};
    let none = FontSet::new();
    let mut sans = FontSet::new();
    sans.add(FontSlot::Sans, &corpus_truetype()).unwrap();
    let helvetica = || type3_doc("BT /H 30 Tf 5 15 Td (Hello) Tj ET");

    // Nothing registered: one entry a block, and taking empties the list.
    let d = helvetica();
    assert!(d.take_missing_glyphs().is_empty());
    assert_eq!(lacking(&d, &none), [entry(FontSlot::Sans, 0x40)]);
    assert!(d.take_missing_glyphs().is_empty());
    assert_eq!(lacking(&d, &none).len(), 1);
    // The wanted slot holds the glyphs.
    assert!(lacking(&d, &sans).is_empty());

    // Times drawn in sans still asks for serif.
    let res = "/Resources <</Font <</F 5 0 R>>>>";
    let times = [unembedded("Times-Roman", "")];
    let d = doc(res, "0 g BT /F 30 Tf 5 15 Td (Hi) Tj ET", &times);
    assert!(ink(&render_with(&d, &sans)) > 20);
    assert_eq!(d.take_missing_glyphs(), [entry(FontSlot::Serif, 0x40)]);

    // Blanks, hidden text and embedded fonts ask for nothing.
    for content in [
        "BT /H 30 Tf (  \\240) Tj ET",
        "BT /H 30 Tf 3 Tr (Hello) Tj ET",
        "BT /H 0 Tf (Hello) Tj ET",
        "BT /T3 30 Tf (abz) Tj ET",
    ] {
        assert!(lacking(&type3_doc(content), &none).is_empty(), "{content}");
    }
    assert!(lacking(&corpus("fonts-truetype-simple.pdf"), &none).is_empty());

    // A CJK font: its collection's slot, and the hiragana block.
    let fonts = [
        "<</Type /Font /Subtype /Type0 /BaseFont /MS-Mincho /Encoding /UniJIS-UCS2-H \
         /DescendantFonts [6 0 R]>>"
            .to_string(),
        "<</Type /Font /Subtype /CIDFontType2 /BaseFont /MS-Mincho /CIDSystemInfo \
         <</Registry (Adobe) /Ordering (Japan1) /Supplement 6>>>>"
            .to_string(),
    ];
    let res = "/Resources <</Font <</J 5 0 R>>>>";
    let cjk = || doc(res, "BT /J 30 Tf 5 15 Td <3042> Tj ET", &fonts);
    for set in [&none, &sans] {
        assert_eq!(lacking(&cjk(), set), [entry(FontSlot::CjkJapanese, 0x3042)]);
    }
}

/// Characters that show nothing, and code points that name no character,
/// ask for no font.
#[test]
fn a_render_asks_for_no_font_for_characters_that_show_nothing() {
    use quire_pdf::{FontSet, FontSlot};
    // Code A is the character, by its glyph name.
    let asks = |u: u32| {
        let name = if u > 0xFFFF {
            format!("u{u:X}")
        } else {
            format!("uni{u:04X}")
        };
        let font = unembedded(
            "Helvetica",
            &format!("/Encoding <</Differences [65 /{name}]>>"),
        );
        let d = doc(
            "/Resources <</Font <</F 5 0 R>>>>",
            "BT /F 30 Tf 5 15 Td (A) Tj ET",
            &[font],
        );
        !lacking(&d, &FontSet::new()).is_empty()
    };
    for u in [
        0x20, 0x85, 0xA0, 0x1680, 0x2003, 0x2009, 0x2028, 0x202F, 0x3000, 0x7F, 0x9F, 0x200B,
        0x200C, 0x200F, 0x2060, 0xFEFF, 0xFFFD, 0xFFFE, 0xFFFF, 0x1FFFE, 0x10FFFF,
    ] {
        assert!(!asks(u), "U+{u:04X}");
    }
    for u in [0x41, 0x2010, 0x2061, 0x3001, 0xFFFC, 0x1F600] {
        assert!(asks(u), "U+{u:04X}");
    }
    assert_eq!(entry(FontSlot::Sans, 0x41), 1);
}

/// A `RenderCache` keeps fonts and their glyphs, which aren't reported
/// again until it is cleared.
#[test]
fn a_cleared_render_cache_reports_missing_fonts_again() {
    let d = type3_doc("BT /H 30 Tf (Hi) Tj ET");
    let mut o = RenderOptions::default();
    o.fonts = quire_pdf::FontSet::new();
    let mut cache = RenderCache::new();
    d.render_page_with(0, &o, &mut cache).unwrap();
    assert_eq!(d.take_missing_glyphs().len(), 1);
    d.render_page_with(0, &o, &mut cache).unwrap();
    assert!(d.take_missing_glyphs().is_empty());
    cache.clear();
    d.render_page_with(0, &o, &mut cache).unwrap();
    assert_eq!(d.take_missing_glyphs().len(), 1);
}

// ---- images (#117) ---------------------------------------------------------

fn hex(bytes: &[u8]) -> String {
    let mut s: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    s.push('>');
    s
}

/// An image XObject (object 5) over the whole 100 × 50 page, with `dict`
/// entries and `data` written as ASCIIHex ahead of `filter`, and more
/// objects from 6.
fn image_doc(dict: &str, filter: &str, data: &[u8], extra: &[String]) -> Document {
    let mut objs = vec![stream(
        &format!("/Type /XObject /Subtype /Image /Filter [/AHx {filter}] {dict}"),
        &hex(data),
    )];
    objs.extend_from_slice(extra);
    doc(
        "/Resources <</XObject <</Im 5 0 R>>>>",
        "q 100 0 0 50 0 0 cm /Im Do Q",
        &objs,
    )
}

#[test]
fn images_in_colour_spaces_and_depths() {
    // 2 × 2 RGB, 8 bits: row 0 (top) red, green; row 1 blue, white.
    let rgb = [255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255];
    let d = image_doc(
        "/Width 2 /Height 2 /ColorSpace /DeviceRGB /BitsPerComponent 8",
        "",
        &rgb,
        &[],
    );
    let p = render(&d);
    assert_eq!(px(&p, 25, 12), [255, 0, 0, 255]);
    assert_eq!(px(&p, 75, 12), [0, 255, 0, 255]);
    assert_eq!(px(&p, 25, 37), [0, 0, 255, 255]);
    assert_eq!(px(&p, 75, 37), [255, 255, 255, 255]);
    // Enlarged 50×: the nearest sample, so the edge between pixels is sharp.
    assert_eq!(px(&p, 49, 12), [255, 0, 0, 255]);
    assert_eq!(px(&p, 50, 12), [0, 255, 0, 255]);

    // 1-bit gray, a row padded to a byte: 1 0 / 0 1.
    let d = image_doc(
        "/Width 2 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 1",
        "",
        &[0x80, 0x40],
        &[],
    );
    let p = render(&d);
    assert_eq!(px(&p, 25, 12), [255, 255, 255, 255]);
    assert_eq!(px(&p, 75, 12), [0, 0, 0, 255]);
    assert_eq!(px(&p, 75, 37), [255, 255, 255, 255]);

    // The same with /Decode [1 0] inverts.
    let d = image_doc(
        "/Width 2 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 1 /Decode [1 0]",
        "",
        &[0x80, 0x40],
        &[],
    );
    assert_eq!(px(&render(&d), 25, 12), [0, 0, 0, 255]);

    // 4-bit Indexed: index 1 then 0.
    let d = image_doc(
        "/Width 2 /Height 1 /ColorSpace [/Indexed /DeviceRGB 1 <0000ff ffff00>] /BitsPerComponent 4",
        "",
        &[0x10],
        &[],
    );
    let p = render(&d);
    assert_eq!(px(&p, 25, 25), [255, 255, 0, 255]);
    assert_eq!(px(&p, 75, 25), [0, 0, 255, 255]);

    // 16-bit gray: half, then full.
    let d = image_doc(
        "/Width 2 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 16",
        "",
        &[0x80, 0x00, 0xff, 0xff],
        &[],
    );
    let p = render(&d);
    assert_eq!(px(&p, 25, 25)[0], 128);
    assert_eq!(px(&p, 75, 25)[0], 255);

    // CMYK: cyan, as pdf.js converts it (D71).
    let d = image_doc(
        "/Width 1 /Height 1 /ColorSpace /DeviceCMYK /BitsPerComponent 8",
        "",
        &[255, 0, 0, 0],
        &[],
    );
    assert_eq!(px(&render(&d), 50, 25), [0, 185, 242, 255]);

    // Short data: the missing samples are 0.
    let d = image_doc(
        "/Width 2 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 8",
        "",
        &[255],
        &[],
    );
    let p = render(&d);
    assert_eq!(px(&p, 25, 12), [255, 255, 255, 255]);
    assert_eq!(px(&p, 75, 37), [0, 0, 0, 255]);

    // JPX isn't decoded yet (#118): nothing drawn, no error.
    let d = image_doc(
        "/Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8",
        "/JPXDecode",
        &[0],
        &[],
    );
    assert!(render(&d).data.iter().all(|v| *v == 255));
}

/// A reduced image with a soft mask is averaged by alpha (D77): only the
/// opaque pixels' colour shows, at the block's mean alpha.
#[test]
fn reduced_soft_mask_weighs_by_alpha() {
    // 400 × 200 drawn at 100 × 50: 4 × 4 blocks. Columns alternate opaque
    // red and fully transparent blue.
    let (w, h) = (400usize, 200usize);
    let rgb: Vec<u8> = (0..w * h)
        .flat_map(|i| if i % 2 == 0 { [255, 0, 0] } else { [0, 0, 255] })
        .collect();
    let alpha: Vec<u8> = (0..w * h)
        .map(|i| if i % 2 == 0 { 255 } else { 0 })
        .collect();
    let smask = stream(
        &format!(
            "/Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /AHx"
        ),
        &hex(&alpha),
    );
    let d = image_doc(
        &format!("/Width {w} /Height {h} /ColorSpace /DeviceRGB /BitsPerComponent 8 /SMask 6 0 R"),
        "",
        &rgb,
        &[smask],
    );
    // Half-covered red over white; no blue mixed in.
    let m = px(&render(&d), 50, 25);
    assert!(
        m[0] == 255 && (126..=130).contains(&m[1]) && m[1] == m[2],
        "{m:?}"
    );

    // Wholly transparent: the page shows through.
    let clear = stream(
        &format!(
            "/Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /AHx"
        ),
        &hex(&vec![0u8; w * h]),
    );
    let d = image_doc(
        &format!("/Width {w} /Height {h} /ColorSpace /DeviceRGB /BitsPerComponent 8 /SMask 6 0 R"),
        "",
        &rgb,
        &[clear],
    );
    assert_eq!(px(&render(&d), 50, 25), [255, 255, 255, 255]);
}

#[test]
fn image_masks_and_alpha() {
    let red = [255u8, 0, 0, 255, 0, 0];
    let rgb2 = "/Width 2 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8";
    // Soft mask: transparent, then opaque.
    let smask = stream(
        "/Type /XObject /Subtype /Image /Width 2 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /AHx",
        &hex(&[0, 255]),
    );
    let d = image_doc(&format!("{rgb2} /SMask 6 0 R"), "", &red, &[smask]);
    let p = render(&d);
    assert_eq!(px(&p, 25, 25), [255, 255, 255, 255]);
    assert_eq!(px(&p, 75, 25), [255, 0, 0, 255]);

    // Half alpha with a white matte: stored colour (255, 128, 128) is red
    // premultiplied against white.
    let smask = stream(
        "/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Matte [1 1 1] /Filter /AHx",
        &hex(&[128]),
    );
    let d = image_doc(
        "/Width 1 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8 /SMask 6 0 R",
        "",
        &[255, 128, 128],
        &[smask],
    );
    let m = px(&render(&d), 50, 25);
    assert!(m[0] == 255 && (125..=131).contains(&m[1]), "{m:?}");

    // Explicit mask: painted where the mask sample is 0.
    let mask = stream(
        "/Type /XObject /Subtype /Image /Width 2 /Height 1 /ImageMask true /Filter /AHx",
        &hex(&[0x40]),
    );
    let d = image_doc(&format!("{rgb2} /Mask 6 0 R"), "", &red, &[mask]);
    let p = render(&d);
    assert_eq!(px(&p, 25, 25), [255, 0, 0, 255]);
    assert_eq!(px(&p, 75, 25), [255, 255, 255, 255]);

    // Colour key: pure black is masked out.
    let d = image_doc(
        &format!("{rgb2} /Mask [0 0 0 0 0 10]"),
        "",
        &[0, 0, 5, 0, 255, 0],
        &[],
    );
    let p = render(&d);
    assert_eq!(px(&p, 25, 25), [255, 255, 255, 255]);
    assert_eq!(px(&p, 75, 25), [0, 255, 0, 255]);

    // Constant alpha applies to images.
    let d = doc(
        "/Resources <</XObject <</Im 5 0 R>> /ExtGState <</H <</ca 0.5>>>>>>",
        "/H gs q 100 0 0 50 0 0 cm /Im Do Q",
        &[stream(
            "/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /AHx",
            &hex(&[0]),
        )],
    );
    assert!((126..=129).contains(&px(&render(&d), 50, 25)[0]));
}

#[test]
fn stencil_mask_images_of_other_sizes_and_senses() {
    // A 4 × 1 red image under a coarser 2 × 1 stencil with `/Decode [1 0]`
    // (§8.9.6.2: sample 1 paints), bits 01: the left half is masked out.
    let red = [255u8, 0, 0].repeat(4);
    let rgb4 = "/Width 4 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8";
    let mask = stream(
        "/Type /XObject /Subtype /Image /Width 2 /Height 1 /ImageMask true /Decode [1 0] /Filter /AHx",
        &hex(&[0b0100_0000]),
    );
    let d = image_doc(&format!("{rgb4} /Mask 6 0 R"), "", &red, &[mask]);
    let p = render(&d);
    assert_eq!(px(&p, 20, 25), [255, 255, 255, 255]);
    assert_eq!(px(&p, 40, 25), [255, 255, 255, 255]);
    assert_eq!(px(&p, 60, 25), [255, 0, 0, 255]);
    assert_eq!(px(&p, 80, 25), [255, 0, 0, 255]);
    // The same mask over an image taller than it is wide, drawn once with
    // a taller mask: each mask pixel covers whole image pixels.
    let mask = stream(
        "/Type /XObject /Subtype /Image /Width 1 /Height 2 /ImageMask true /Filter /AHx",
        &hex(&[0x00, 0x80]),
    );
    let d = image_doc(
        "/Width 2 /Height 4 /ColorSpace /DeviceGray /BitsPerComponent 8 /Mask 6 0 R",
        "",
        &[0; 8],
        &[mask],
    );
    let p = render(&d);
    // The page shows the image 100 × 50: its top half is painted (mask
    // row 0 is 0), the bottom half masked out.
    assert_eq!(px(&p, 50, 10), [0, 0, 0, 255]);
    assert_eq!(px(&p, 50, 40), [255, 255, 255, 255]);
}

/// A JPEG 2000 stencil: its first component is the mask, 128 and over
/// being sample 1. `jpx-rgb.jp2` is red (255) on the left half, blue (0)
/// on the right.
#[cfg(feature = "jpx")]
#[test]
fn jpx_stencil_masks() {
    let red = [255u8, 0, 0].repeat(2);
    let mask = stream(
        "/Type /XObject /Subtype /Image /Width 16 /Height 8 /ImageMask true /Filter [/AHx /JPXDecode]",
        &hex(&jpx("jpx-rgb.jp2")),
    );
    // As an image's `/Mask`: the left half is sample 1, unpainted.
    let d = image_doc(
        "/Width 2 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Mask 6 0 R",
        "",
        &red,
        std::slice::from_ref(&mask),
    );
    let p = render(&d);
    assert_eq!(px(&p, 20, 25), [255, 255, 255, 255]);
    assert_eq!(px(&p, 80, 25), [255, 0, 0, 255]);
    // With `/Decode [1 0]` the halves swap.
    let flipped = mask.replace("/ImageMask true", "/ImageMask true /Decode [1 0]");
    let d = image_doc(
        "/Width 2 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Mask 6 0 R",
        "",
        &red,
        &[flipped],
    );
    let p = render(&d);
    assert_eq!(px(&p, 20, 25), [255, 0, 0, 255]);
    assert_eq!(px(&p, 80, 25), [255, 255, 255, 255]);
    // A stream in `/Mask` without `/ImageMask` is read the same way.
    let plain = mask.replace("/ImageMask true", "");
    let d = image_doc(
        "/Width 2 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Mask 6 0 R",
        "",
        &red,
        &[plain],
    );
    let p = render(&d);
    assert_eq!(px(&p, 20, 25), [255, 255, 255, 255]);
    assert_eq!(px(&p, 80, 25), [255, 0, 0, 255]);
    // Drawn itself, the stencil paints the fill colour (black) on the right.
    let d = image_doc(
        "/Width 16 /Height 8 /ImageMask true",
        "/JPXDecode",
        &jpx("jpx-rgb.jp2"),
        &[],
    );
    let p = render(&d);
    assert_eq!(px(&p, 20, 25), [255, 255, 255, 255]);
    assert_eq!(px(&p, 80, 25), [0, 0, 0, 255]);
}

#[test]
fn stencil_masks_and_inline_images() {
    // An inline stencil in the fill colour: bit 0 paints, bit 1 doesn't.
    let d = doc(
        "",
        "1 0 0 rg q 100 0 0 50 0 0 cm BI /W 2 /H 1 /IM true /F /AHx ID 40> EI Q",
        &[],
    );
    let p = render(&d);
    assert_eq!(px(&p, 25, 25), [255, 0, 0, 255]);
    assert_eq!(px(&p, 75, 25), [255, 255, 255, 255]);
    // /D [1 0] inverts.
    let d = doc(
        "",
        "0 0 1 rg q 100 0 0 50 0 0 cm BI /W 2 /H 1 /IM true /D [1 0] /F /AHx ID 40> EI Q",
        &[],
    );
    let p = render(&d);
    assert_eq!(px(&p, 25, 25), [255, 255, 255, 255]);
    assert_eq!(px(&p, 75, 25), [0, 0, 255, 255]);
    // Abbreviated inline colour image, with a named colour space.
    let d = doc(
        "/Resources <</ColorSpace <</P [/Indexed /RGB 1 <00ff00 ff00ff>]>>>>",
        "q 100 0 0 50 0 0 cm BI /W 2 /H 1 /CS /P /BPC 8 /F /AHx ID 0100> EI Q",
        &[],
    );
    let p = render(&d);
    assert_eq!(px(&p, 25, 25), [255, 0, 255, 255]);
    assert_eq!(px(&p, 75, 25), [0, 255, 0, 255]);
    // Degenerate and huge matrices draw nothing and don't fail.
    let d = doc(
        "",
        "q 0 0 0 0 0 0 cm BI /W 1 /H 1 /CS /G /BPC 8 ID \0 EI Q q 1e30 0 0 1e30 0 0 cm BI /W 1 /H 1 /IM true ID \0 EI Q",
        &[],
    );
    let _ = render(&d);
}

#[test]
fn jpeg_images_decode() {
    let (w, h) = (16u16, 8u16);
    let mut px_in = Vec::new();
    for _ in 0..h {
        for x in 0..w {
            px_in.extend_from_slice(if x < 8 { &[255, 0, 0] } else { &[0, 0, 255] });
        }
    }
    let mut jpg = Vec::new();
    jpeg_encoder::Encoder::new(&mut jpg, 95)
        .encode(&px_in, w, h, jpeg_encoder::ColorType::Rgb)
        .unwrap();
    // ASCIIHex ahead of DCT exercises the filters before the codec; the
    // stated size is wrong and the JPEG's own wins.
    let d = image_doc(
        "/Width 3 /Height 3 /ColorSpace /DeviceRGB /BitsPerComponent 8",
        "/DCTDecode",
        &jpg,
        &[],
    );
    let p = render(&d);
    let (l, r) = (px(&p, 20, 25), px(&p, 80, 25));
    assert!(l[0] > 240 && l[2] < 20, "{l:?}");
    assert!(r[2] > 240 && r[0] < 20, "{r:?}");
}

/// A JBIG2 stream (T.88 embedded organisation): page information, an
/// 8 × 2 MMR generic region black at x 0–3 in both rows, end of page.
fn jbig2_mmr() -> Vec<u8> {
    let mut s = Vec::new();
    // Segment 0: page information, 19 bytes.
    s.extend([0, 0, 0, 0, 48, 0, 1, 0, 0, 0, 19]);
    s.extend([0, 0, 0, 8, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    // Segment 1: immediate generic region, MMR, 21 bytes.
    s.extend([0, 0, 0, 1, 38, 0, 1, 0, 0, 0, 21]);
    s.extend([0, 0, 0, 8, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);
    s.extend([0x26, 0xAF, 0xC0]);
    // Segment 2: end of page.
    s.extend([0, 0, 0, 2, 49, 0, 1, 0, 0, 0, 0]);
    s
}

#[test]
fn jbig2_images_decode() {
    let dict = "/Width 8 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 1";
    // Built in (the `jbig2` feature): the left half is black.
    #[cfg(feature = "jbig2")]
    {
        let d = image_doc(dict, "/JBIG2Decode", &jbig2_mmr(), &[]);
        let p = render(&d);
        assert!(px(&p, 20, 25)[0] < 20, "{:?}", px(&p, 20, 25));
        assert!(px(&p, 80, 25)[0] > 235, "{:?}", px(&p, 80, 25));
    }
    // Without a decoder the image isn't drawn. (A new document: the
    // first keeps the image it decoded, D73.)
    let d = image_doc(dict, "/JBIG2Decode", &jbig2_mmr(), &[]);
    let mut o = RenderOptions::default();
    o.codecs = Codecs::none();
    assert!(!o.codecs.has_jbig2());
    let p = d.render_page(0, &o).unwrap();
    assert!(px(&p, 20, 25)[0] > 235, "{:?}", px(&p, 20, 25));
    // A decoder of the caller's own gets the data after the filters
    // ahead of JBIG2Decode, and `/JBIG2Globals` decoded. Its 2 × 1
    // image is black on the left; the sizes in the dictionary don't
    // matter.
    let globals = stream("/Filter /AHx", "474C4F42414C53>");
    let d = image_doc(
        &format!("{dict} /DecodeParms [null <</JBIG2Globals 6 0 R>>]"),
        "/JBIG2Decode",
        b"DATA",
        &[globals],
    );
    o.codecs = Codecs::none().with_jbig2(|data, globals| {
        (data == b"DATA" && globals == b"GLOBALS").then(|| Bilevel {
            width: 2,
            height: 1,
            data: vec![0x40],
        })
    });
    let p = d.render_page(0, &o).unwrap();
    assert!(px(&p, 20, 25)[0] < 20, "{:?}", px(&p, 20, 25));
    assert!(px(&p, 80, 25)[0] > 235, "{:?}", px(&p, 80, 25));
    // Too little data for the size it gives: not drawn.
    let d = image_doc(
        &format!("{dict} /DecodeParms [null <</JBIG2Globals 6 0 R>>]"),
        "/JBIG2Decode",
        b"DATA",
        &[stream("", "")],
    );
    o.codecs = Codecs::none().with_jbig2(|_, _| {
        Some(Bilevel {
            width: 64,
            height: 64,
            data: vec![0; 8],
        })
    });
    let p = d.render_page(0, &o).unwrap();
    assert!(px(&p, 20, 25)[0] > 235);
    // The built-in decoder is shared, so defaults compare equal.
    assert_eq!(Codecs::default(), Codecs::builtin());
    assert_eq!(Codecs::default().has_jbig2(), cfg!(feature = "jbig2"));
}

/// A JPEG 2000 fixture from `tests/data` (written losslessly by Pillow
/// with OpenJPEG, black box, D7): `jpx-rgb.jp2` 16 × 8 red then blue,
/// `jpx-rgba.jp2` green, transparent on the right half, `jpx-index.j2k`
/// a bare codestream, gray 0 then 1.
fn jpx(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/data/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

#[test]
fn jpx_images_decode() {
    let none = || {
        let mut o = RenderOptions::default();
        o.codecs = Codecs::none();
        o
    };
    // The colour space from the JP2 header when the dictionary has none;
    // the dictionary's /Decode is ignored (§8.9.5.2).
    let dict = "/Width 16 /Height 8 /Decode [1 0 1 0 1 0]";
    #[cfg(feature = "jpx")]
    {
        let d = image_doc(dict, "/JPXDecode", &jpx("jpx-rgb.jp2"), &[]);
        let p = render(&d);
        let (l, r) = (px(&p, 20, 25), px(&p, 80, 25));
        assert!(l[0] > 240 && l[2] < 15, "{l:?}");
        assert!(r[2] > 240 && r[0] < 15, "{r:?}");
        // /SMaskInData 1: the alpha channel is the soft mask.
        let d = image_doc(
            "/Width 16 /Height 8 /SMaskInData 1",
            "/JPXDecode",
            &jpx("jpx-rgba.jp2"),
            &[],
        );
        let p = render(&d);
        let (l, r) = (px(&p, 20, 25), px(&p, 80, 25));
        assert!(l[1] > 100 && l[0] < 20, "{l:?}");
        assert_eq!(r, [255, 255, 255, 255]);
        // Without /SMaskInData the alpha is ignored.
        let d = image_doc(
            "/Width 16 /Height 8",
            "/JPXDecode",
            &jpx("jpx-rgba.jp2"),
            &[],
        );
        let r = px(&render(&d), 80, 25);
        assert!(r[1] > 100 && r[0] < 20, "{r:?}");
        // An Indexed colour space looks up the samples as indices.
        let d = image_doc(
            "/Width 16 /Height 8 /ColorSpace [/Indexed /DeviceRGB 1 <00ff00ff00ff>]",
            "/JPXDecode",
            &jpx("jpx-index.j2k"),
            &[],
        );
        let p = render(&d);
        assert_eq!(px(&p, 20, 25), [0, 255, 0, 255]);
        assert_eq!(px(&p, 80, 25), [255, 0, 255, 255]);
        // Damaged data draws nothing.
        let mut bad = jpx("jpx-rgb.jp2");
        bad.truncate(60);
        let d = image_doc(dict, "/JPXDecode", &bad, &[]);
        assert_eq!(px(&render(&d), 20, 25), [255, 255, 255, 255]);
    }
    // Without a decoder: not drawn.
    let d = image_doc(dict, "/JPXDecode", &jpx("jpx-rgb.jp2"), &[]);
    let p = d.render_page(0, &none()).unwrap();
    assert_eq!(px(&p, 20, 25), [255, 255, 255, 255]);
    // A caller's decoder: told to resolve the palette unless the
    // dictionary is Indexed, and given the data after earlier filters.
    let d = image_doc("/Width 2 /Height 1", "/JPXDecode", b"J2K", &[]);
    let mut o = none();
    o.codecs = Codecs::none().with_jpx(|data, opts| {
        (data == b"J2K" && opts.palette).then(|| quire_pdf::JpxImage {
            width: 2,
            height: 1,
            channels: 1,
            alpha: false,
            space: quire_pdf::JpxSpace::Gray,
            data: vec![0, 255],
        })
    });
    let p = d.render_page(0, &o).unwrap();
    assert_eq!(px(&p, 20, 25), [0, 0, 0, 255]);
    assert_eq!(px(&p, 80, 25), [255, 255, 255, 255]);
    assert_eq!(Codecs::default().has_jpx(), cfg!(feature = "jpx"));
}

#[test]
fn reduced_jpx_images_decode_at_lower_resolution() {
    use std::sync::{Arc, Mutex};
    // A caller's decoder is asked for 1/scale of an image drawn reduced
    // (D114), and whatever size it returns is drawn over the image's area.
    let d = image_doc("/Width 1600 /Height 800", "/JPXDecode", b"J2K", &[]);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut o = RenderOptions::default();
    let log = Arc::clone(&seen);
    o.codecs = Codecs::none().with_jpx(move |_, opts| {
        log.lock().unwrap().push(opts.scale);
        Some(quire_pdf::JpxImage {
            width: 2,
            height: 1,
            channels: 1,
            alpha: false,
            space: quire_pdf::JpxSpace::Gray,
            data: vec![0, 255],
        })
    });
    let p = d.render_page(0, &o).unwrap();
    assert_eq!(*seen.lock().unwrap(), [8]);
    assert_eq!(px(&p, 20, 25), [0, 0, 0, 255]);
    assert_eq!(px(&p, 80, 25), [255, 255, 255, 255]);
    // Drawn at about its own size: full size.
    seen.lock().unwrap().clear();
    let d = image_doc("/Width 16 /Height 8", "/JPXDecode", b"J2K", &[]);
    d.render_page(0, &o).unwrap();
    assert_eq!(*seen.lock().unwrap(), [1]);

    #[cfg(feature = "jpx")]
    {
        use quire_pdf::JpxOptions;
        // The built-in decoder drops a resolution level for scale 2.
        let half = JpxOptions {
            scale: 2,
            ..JpxOptions::FULL
        };
        let img = quire_pdf::jpx::decode(&jpx("jpx-rgb.jp2"), &half).unwrap();
        assert_eq!((img.width, img.height, img.channels), (8, 4, 3));
        assert!(
            img.data[0] > 240 && img.data[2] < 15,
            "{:?}",
            &img.data[..3]
        );
        let last = img.data.len() - 3;
        assert!(img.data[last + 2] > 240 && img.data[last] < 15);
        // Palette indices can't be averaged: always full size.
        let indices = JpxOptions {
            palette: false,
            scale: 2,
        };
        let img = quire_pdf::jpx::decode(&jpx("jpx-index.j2k"), &indices).unwrap();
        assert_eq!((img.width, img.height), (16, 8));
    }
}

#[test]
fn large_images_are_reduced_and_smoothed() {
    // A 400 × 200 1-bit checkerboard drawn 100 × 50: averages to mid gray.
    let mut data = Vec::new();
    for y in 0..200 {
        for _ in 0..50 {
            data.push(if y % 2 == 0 { 0xAA } else { 0x55 });
        }
    }
    let d = image_doc(
        "/Width 400 /Height 200 /ColorSpace /DeviceGray /BitsPerComponent 1",
        "",
        &data,
        &[],
    );
    let p = render(&d);
    for (x, y) in [(10, 10), (50, 25), (90, 40)] {
        let v = px(&p, x, y)[0];
        assert!((120..=136).contains(&v), "({x}, {y}) {v}");
    }
    // A reduced image whose height isn't a multiple of its box factor
    // ends in a partial block, and rows still land where they belong:
    // 399 rows drawn 50 high are reduced by 4 (99.75 rows of raster). Black
    // down to row 380, at 380 / 399 × 50 = 47.62 px, so device row 47 is
    // 62% black. Stretching the 100 raster rows over the page put the edge
    // at 47.5 px, and the row came out mid gray (128).
    // 100 wide, so only rows are reduced (drawn 1:1 across, and smoothed).
    let rows: Vec<u8> = (0..399 * 100)
        .map(|i| if i / 100 < 380 { 0 } else { 255 })
        .collect();
    let d = image_doc(
        "/Width 100 /Height 399 /ColorSpace /DeviceGray /BitsPerComponent 8",
        "",
        &rows,
        &[],
    );
    let p = render(&d);
    let col: Vec<u8> = (45..49).map(|y| px(&p, 50, y)[0]).collect();
    assert!(col[0] < 8 && col[1] < 8 && col[3] > 247, "{col:?}");
    assert!((40..=100).contains(&col[2]), "row 47: {col:?}");
    // Enlarged 1.5 times, the middle device pixel samples exactly on the
    // boundary of image pixels 0 and 1, and takes the one before, as
    // pdf.js does (every third pixel at 1.5×).
    let d = doc(
        "/Resources <</XObject <</Im 5 0 R>>>>",
        "q 3 0 0 1 10 10 cm /Im Do Q",
        &[stream(
            "/Type /XObject /Subtype /Image /Width 2 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /AHx",
            "00ff>",
        )],
    );
    let p = render(&d);
    let row: Vec<u8> = (10..13).map(|x| px(&p, x, 39)[0]).collect();
    assert_eq!(row, [0, 0, 255], "1.5× tie");
    // /Interpolate blends neighbours when enlarged.
    let d = image_doc(
        "/Width 2 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Interpolate true",
        "",
        &[0, 255],
        &[],
    );
    let v = px(&render(&d), 50, 25)[0];
    assert!((100..=155).contains(&v), "{v}");
    // A rotated image draws with anti-aliased edges inside the page.
    let d = doc(
        "/Resources <</XObject <</Im 5 0 R>>>>",
        "q 20 20 -20 20 50 5 cm /Im Do Q",
        &[stream(
            "/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /AHx",
            &hex(&[0]),
        )],
    );
    let p = render(&d);
    assert_eq!(px(&p, 50, 25), [0, 0, 0, 255]);
    assert_eq!(px(&p, 5, 5), [255, 255, 255, 255]);
}

// ---- shadings and patterns (#120) -------------------------------------------

/// Red at t = 0 to blue at t = 1.
const RED_BLUE: &str = "<</FunctionType 2 /Domain [0 1] /C0 [1 0 0] /C1 [0 0 1] /N 1>>";

#[test]
fn axial_radial_and_function_shadings() {
    // Axial across the middle half of the 100 × 50 page, not extended.
    let d = doc(
        &format!(
            "/Resources <</Shading <</S <</ShadingType 2 /ColorSpace /DeviceRGB /Coords [25 0 75 0] /Function {RED_BLUE}>>>>>>"
        ),
        "/S sh",
        &[],
    );
    let p = render(&d);
    assert_eq!(px(&p, 10, 25), [255, 255, 255, 255]); // before the start
    let l = px(&p, 26, 25);
    assert!(l[0] > 245 && l[2] < 10, "{l:?}");
    let m = px(&p, 50, 25);
    assert!(
        (120..=135).contains(&m[0]) && (120..=135).contains(&m[2]),
        "{m:?}"
    );
    assert_eq!(px(&p, 90, 25), [255, 255, 255, 255]);
    // Extended both ways, and clipped by the shading's /BBox.
    let d = doc(
        &format!(
            "/Resources <</Shading <</S <</ShadingType 2 /ColorSpace /DeviceRGB /Coords [25 0 75 0] /Extend [true true] /BBox [0 0 100 25] /Function {RED_BLUE}>>>>>>"
        ),
        "/S sh",
        &[],
    );
    let p = render(&d);
    assert_eq!(px(&p, 5, 40), [255, 0, 0, 255]);
    assert_eq!(px(&p, 95, 40), [0, 0, 255, 255]);
    assert_eq!(px(&p, 50, 10), [255, 255, 255, 255]); // above the BBox

    // Radial: red at the centre, blue at radius 20, nothing beyond.
    let d = doc(
        &format!(
            "/Resources <</Shading <</S <</ShadingType 3 /ColorSpace /DeviceRGB /Coords [50 25 0 50 25 20] /Function {RED_BLUE}>>>>>>"
        ),
        "/S sh",
        &[],
    );
    let p = render(&d);
    let c = px(&p, 50, 25);
    assert!(c[0] > 240, "{c:?}");
    let e = px(&p, 68, 25);
    assert!(e[2] > 200 && e[0] < 60, "{e:?}");
    assert_eq!(px(&p, 95, 25), [255, 255, 255, 255]);

    // Function-based: gray = x over the page.
    let d = doc(
        "/Resources <</Shading <</S <</ShadingType 1 /ColorSpace /DeviceGray /Matrix [100 0 0 50 0 0] /Function 5 0 R>>>>>>",
        "/S sh",
        &[stream(
            "/FunctionType 4 /Domain [0 1 0 1] /Range [0 1]",
            "{ pop }",
        )],
    );
    let p = render(&d);
    assert!(px(&p, 2, 25)[0] < 10);
    assert!((120..=135).contains(&px(&p, 50, 25)[0]));
    assert!(px(&p, 98, 25)[0] > 245);
}

/// Text drawn as a fine mask over a tiny image, reduced: images of 1, 2 and
/// 4 bits look as the same colours in 8 bits do (D264).
#[test]
fn small_samples_under_a_finer_mask_look_as_bytes() {
    let (w, h, mw, mh) = (5usize, 3usize, 640usize, 330usize);
    let mask: Vec<u8> = (0..mw / 8 * mh)
        .map(|i| {
            let (x, y) = (i % (mw / 8), i / (mw / 8));
            if (x / 5 + y / 40) % 3 == 0 {
                0xFF
            } else {
                (i * 37 % 251) as u8
            }
        })
        .collect();
    let mask = stream(
        &format!(
            "/Type /XObject /Subtype /Image /Filter /AHx /ImageMask true /Width {mw} /Height {mh} /BitsPerComponent 1"
        ),
        &hex(&mask),
    );
    for (space, n) in [("DeviceGray", 1usize), ("DeviceRGB", 3), ("DeviceCMYK", 4)] {
        for bits in [1u8, 2, 4] {
            let max = (1u8 << bits) - 1;
            let sample =
                |x: usize, y: usize| ((x * 7 + y * 5 + x * y) % (usize::from(max) + 1)) as u8;
            let (mut small, mut bytes) = (Vec::new(), Vec::new());
            for y in 0..h {
                let row: Vec<u8> = (0..w * n).map(|x| sample(x, y)).collect();
                for part in row.chunks(usize::from(8 / bits)) {
                    let mut b = 0u8;
                    for i in 0..usize::from(8 / bits) {
                        b = (b << bits) | part.get(i).copied().unwrap_or(0);
                    }
                    small.push(b);
                }
                bytes.extend(row.iter().map(|v| v * (255 / max)));
            }
            let draw = |bits: u8, data: &[u8]| {
                let image = stream(
                    &format!(
                        "/Type /XObject /Subtype /Image /Filter /AHx /Width {w} /Height {h} /BitsPerComponent {bits} /ColorSpace /{space} /Mask 6 0 R"
                    ),
                    &hex(data),
                );
                let d = doc(
                    "/Resources <</XObject <</A 5 0 R>>>>",
                    "0.2 0.9 0.4 rg 0 0 60 50 re f q 100 0 0 50 0 0 cm /A Do Q",
                    &[image, mask.clone()],
                );
                render(&d)
            };
            let (a, b) = (draw(bits, &small), draw(8, &bytes));
            assert!(ink(&a) > 100);
            for (i, (a, b)) in a.data.iter().zip(&b.data).enumerate() {
                assert!(a.abs_diff(*b) <= 1, "{space} {bits}, byte {i}: {a}, {b}");
            }
        }
    }
}

/// Wide CMYK images are converted sixteen pixels at a time, narrow ones
/// one by one: the same picture in strips looks the same, as it is and
/// inverted by `/Decode` (D261).
#[test]
fn cmyk_images_in_groups_look_as_in_strips() {
    let (w, h, strip) = (77usize, 24usize, 7usize);
    let mut x = 0x2545_F491u32;
    let mut data: Vec<u8> = (0..w * h * 4)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x >> 11) as u8
        })
        .collect();
    // Single precision rounds a value of each of these the wrong way.
    let hard = [
        [79, 111, 241, 79],
        [5, 35, 221, 8],
        [0, 172, 17, 165],
        [98, 249, 207, 14],
        [22, 110, 68, 235],
    ];
    for (p, hard) in data.as_chunks_mut::<4>().0.iter_mut().zip(
        hard.iter()
            .flat_map(|p| [*p, p.map(|v| 255 - v)])
            .cycle()
            .take(w * 4),
    ) {
        *p = hard;
    }
    // Some whole groups and some single pixels are transparent.
    let alpha: Vec<u8> = (0..w * h)
        .map(|i| match i % w / 16 {
            2 if i / w < 12 => 0,
            _ => [255, 0, 90, 7, 200][i * 3 % 5],
        })
        .collect();
    let smask = |from: usize, to: usize| {
        let data: Vec<u8> = alpha
            .chunks_exact(w)
            .flat_map(|row| row[from..to].to_vec())
            .collect();
        stream(
            &format!(
                "/Type /XObject /Subtype /Image /Filter /AHx /Width {} /Height {h} /BitsPerComponent 8 /ColorSpace /DeviceGray",
                to - from
            ),
            &hex(&data),
        )
    };
    let image = |from: usize, to: usize, extra: &str| {
        let data: Vec<u8> = data
            .chunks_exact(w * 4)
            .flat_map(|row| row[from * 4..to * 4].to_vec())
            .collect();
        stream(
            &format!(
                "/Type /XObject /Subtype /Image /Filter /AHx /Width {} /Height {h} /BitsPerComponent 8 /ColorSpace /DeviceCMYK {extra}",
                to - from
            ),
            &hex(&data),
        )
    };
    for extra in [
        "",
        "/Decode [1 0 1 0 1 0 1 0]",
        "/Decode [0.2 0.9 0 1 1 0 0 1]",
    ] {
        for masked in [false, true] {
            let with = |mask: usize| match masked {
                true => format!("{extra} /SMask {mask} 0 R"),
                false => extra.to_string(),
            };
            let whole = doc(
                "/Resources <</XObject <</A 5 0 R>>>>",
                &format!("{w} 0 0 {h} 0 0 cm /A Do"),
                &[image(0, w, &with(6)), smask(0, w)],
            );
            let (mut names, mut content, mut objs) = (String::new(), String::new(), Vec::new());
            for i in 0..w / strip {
                names.push_str(&format!("/S{i} {} 0 R ", 5 + 2 * i));
                content.push_str(&format!("q {strip} 0 0 {h} {} 0 cm /S{i} Do Q ", i * strip));
                objs.push(image(i * strip, (i + 1) * strip, &with(6 + 2 * i)));
                objs.push(smask(i * strip, (i + 1) * strip));
            }
            let strips = doc(
                &format!("/Resources <</XObject <<{names}>>>>"),
                &content,
                &objs,
            );
            let (a, b) = (render(&whole), render(&strips));
            assert!(ink(&a) > w * h / 3);
            for (i, (a, b)) in a.data.chunks(4).zip(b.data.chunks(4)).enumerate() {
                // At its edges a strip has no neighbour to be blended with.
                let edge = matches!(i % 100 % strip, 0 | 6);
                let near = a.iter().zip(b).all(|(a, b)| a.abs_diff(*b) <= 2);
                assert!(
                    a == b || edge && near,
                    "{extra} {masked} at {}, {}: {a:?}, {b:?}",
                    i % 100,
                    i / 100
                );
            }
        }
    }
}

/// An image drawn on its side is turned first, but not for a small part of
/// it: both ways show the same pixels, with and without a clip (D259).
#[test]
fn images_on_their_side_draw_the_same_in_parts() {
    let (w, h) = (90usize, 40usize);
    let rgb: Vec<u8> = (0..w * h * 3)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
        .collect();
    let mask: Vec<u8> = (0..w * h).map(|i| (i * 7 % 256) as u8).collect();
    let image = |extra: &str| {
        stream(
            &format!(
                "/Type /XObject /Subtype /Image /Filter /AHx /Width {w} /Height {h} /BitsPerComponent 8 {extra}"
            ),
            &hex(if extra.contains("RGB") { &rgb } else { &mask }),
        )
    };
    let objs = [
        image("/ColorSpace /DeviceRGB /SMask 6 0 R"),
        image("/ColorSpace /DeviceGray"),
        image("/ColorSpace /DeviceRGB"),
        image("/ColorSpace /DeviceGray /Decode [1 0]"),
    ];
    let res = "/Resources <</XObject <</A 5 0 R /B 7 0 R /C 8 0 R>>>>";
    for turn in ["0 47.3 -99 0 99.6 1", "0 -47 99 0 0.4 49", "0 47 99 0 0 1"] {
        for name in ["A", "B", "C"] {
            for clip in ["", "50 25 m 99 0 l 50 50 l h W n"] {
                let content =
                    format!("0.5 1 0.8 rg 0 0 70 50 re f q {clip} {turn} cm /{name} Do Q");
                let d = doc(res, &content, &objs);
                let whole = render(&d);
                assert_eq!((whole.width, whole.height), (100, 50));
                let mut o = RenderOptions::default();
                for x in 0..5 {
                    for y in 0..5 {
                        o.region = Some([x * 20, y * 10, 20, 10]);
                        let part = d.render_page(0, &o).unwrap();
                        for (i, j) in (0..200).map(|i| (i % 20, i / 20)) {
                            assert_eq!(
                                px(&part, i, j),
                                px(&whole, x * 20 + i, y * 10 + j),
                                "{turn} {name} {clip} at {i}, {j} of {x}, {y}"
                            );
                        }
                    }
                }
            }
        }
    }
}

/// Shadings wide enough to be worked out in blocks, under clips that cut
/// pixels or cover them all (D258).
#[test]
fn wide_shadings_and_their_clips() {
    let gray = "<</FunctionType 2 /Domain [0 1] /C0 [0] /C1 [1] /N 1>>";
    for shading in [
        "/ShadingType 2 /Coords [0 0 100 0]",
        "/ShadingType 3 /Coords [0 25 0 0 25 100]",
    ] {
        let page = format!(
            "/Resources <</Shading <</S <<{shading} /ColorSpace /DeviceGray /Extend [true true] /Function {gray}>>>>>>"
        );
        let at = |content: &str| {
            let d = doc(&page, content, &[]);
            let mut o = RenderOptions::default();
            o.scale = 3.0;
            d.render_page(0, &o).unwrap()
        };
        // Along the middle, gray is x over the page.
        let whole = at("/S sh");
        for x in 0..300 {
            let want = (f64::from(x) + 0.5) / 300.0 * 255.0;
            let got = f64::from(px(&whole, x, 74)[0]);
            assert!((got - want).abs() < 1.5, "{shading} {x}: {got} for {want}");
        }
        // A rectangle whose edges cut pixels in half: those are half white.
        let cut = 0.5 / 3.0;
        let c = at(&format!("{cut} {cut} 60 40 re W n /S sh"));
        for x in 2..178 {
            let (full, half) = (px(&whole, x, 149)[0], px(&c, x, 149)[0]);
            let want = u8::midpoint(full, 255);
            assert!(half.abs_diff(want) <= 2, "{shading} {x}: {half} for {want}");
            assert_eq!(px(&c, x, 74), px(&whole, x, 74));
        }
        // A rectangle within a triangle: nothing shows outside either.
        let c = at("0 0 m 100 0 l 0 50 l h W n 0 0 100 50 re W n /S sh");
        assert_eq!(px(&c, 10, 100), px(&whole, 10, 100));
        assert_eq!(px(&c, 290, 10), [255; 4]);
    }
}

#[test]
fn mesh_shadings() {
    // One free-form triangle over the left of the page, red/green/blue.
    let data = [
        0u8, 0, 0, 255, 0, 0, 0, 100, 0, 0, 255, 0, 0, 0, 255, 0, 0, 255,
    ];
    let mut objs = vec![format!(
        "<</ShadingType 4 /ColorSpace /DeviceRGB /BitsPerCoordinate 8 /BitsPerComponent 8 /BitsPerFlag 8 /Decode [0 255 0 255 0 1 0 1 0 1] /Length {}>>\nstream\n",
        data.len()
    )];
    // `stream` takes text; build the binary object by hand.
    let mut body = objs.remove(0).into_bytes();
    body.extend_from_slice(&data);
    body.extend_from_slice(b"\nendstream");
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let bodies: Vec<Vec<u8>> = vec![
        b"<</Type /Catalog /Pages 2 0 R>>".to_vec(),
        b"<</Type /Pages /Kids [3 0 R] /Count 1>>".to_vec(),
        b"<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 50] /Contents 4 0 R /Resources <</Shading <</S 5 0 R>>>>>>".to_vec(),
        stream("", "/S sh").into_bytes(),
        body,
    ];
    let mut offs = Vec::new();
    for (i, b) in bodies.iter().enumerate() {
        offs.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        pdf.extend_from_slice(b);
        pdf.extend_from_slice(b"\nendobj\n");
    }
    let x = pdf.len();
    pdf.extend_from_slice(b"xref\n0 6\n0000000000 65535 f \n");
    for o in offs {
        pdf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!("trailer\n<</Size 6 /Root 1 0 R>>\nstartxref\n{x}\n%%EOF\n").as_bytes(),
    );
    let d = Document::open(pdf, OpenOptions::default()).unwrap();
    let p = render(&d);
    let near = px(&p, 2, 47); // by the red corner (0, 0)
    assert!(near[0] > 200 && near[1] < 40, "{near:?}");
    // At page (40, 45): weights about 0.42 red, 0.40 green, 0.18 blue.
    let mid = px(&p, 40, 5);
    assert!(
        mid[0] > 80 && mid[1] > 80 && (30..80).contains(&mid[2]),
        "{mid:?}"
    );
    assert_eq!(px(&p, 90, 5), [255, 255, 255, 255]); // outside
}

#[test]
fn tiling_patterns() {
    // A coloured 10 × 10 checker cell: red lower-left, blue upper-right.
    let cell = stream(
        "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 10 10] /XStep 10 /YStep 10 /Resources <<>>",
        "1 0 0 rg 0 0 5 5 re f 0 0 1 rg 5 5 5 5 re f",
    );
    let res = "/Resources <</Pattern <</P 5 0 R>>>>";
    // Over the whole page: many cells, drawn into a tile and repeated.
    let d = doc(
        res,
        "/Pattern cs /P scn 0 0 100 50 re f",
        std::slice::from_ref(&cell),
    );
    let p = render(&d);
    assert_eq!(px(&p, 72, 47), [255, 0, 0, 255]); // cell (7, 0), lower left
    assert_eq!(px(&p, 77, 42), [0, 0, 255, 255]); // its upper right
    assert_eq!(px(&p, 72, 42), [255, 255, 255, 255]);
    // A small area: a few cells, each drawn straight onto the page.
    let d = doc(
        res,
        "/Pattern cs /P scn 20 0 10 10 re f",
        std::slice::from_ref(&cell),
    );
    let p = render(&d);
    assert_eq!(px(&p, 22, 47), [255, 0, 0, 255]);
    assert_eq!(px(&p, 27, 42), [0, 0, 255, 255]);
    assert_eq!(px(&p, 40, 47), [255, 255, 255, 255]); // outside the fill
    // Stroked with the pattern.
    let d = doc(res, "/Pattern CS /P SCN 10 w 0 2.5 m 100 2.5 l S", &[cell]);
    assert_eq!(px(&render(&d), 72, 47), [255, 0, 0, 255]);

    // Uncoloured: shape from the cell, colour from `scn`; colour
    // operators in the cell are ignored.
    let d = doc(
        "/Resources <</ColorSpace <</Pat [/Pattern /DeviceRGB]>> /Pattern <</P 5 0 R>>>>",
        "/Pat cs 0 1 0 /P scn 0 0 100 50 re f",
        &[stream(
            "/PatternType 1 /PaintType 2 /TilingType 1 /BBox [0 0 10 10] /XStep 10 /YStep 10 /Resources <<>>",
            "1 0 0 rg 0 0 5 5 re f",
        )],
    );
    let p = render(&d);
    assert_eq!(px(&p, 12, 47), [0, 255, 0, 255]);
    assert_eq!(px(&p, 17, 42), [255, 255, 255, 255]);

    // A pattern whose cell fills with itself stops.
    let d = doc(
        res,
        "/Pattern cs /P scn 0 0 100 50 re f",
        &[stream(
            "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 10 10] /XStep 10 /YStep 10 /Resources <</Pattern <</P 5 0 R>>>>",
            "/Pattern cs /P scn 0 0 5 5 re f",
        )],
    );
    let _ = render(&d);
}

#[test]
fn shading_patterns_and_tint_transforms() {
    // A shading pattern fills a path in pattern space (the page's here).
    let d = doc(
        &format!(
            "/Resources <</Pattern <</P <</PatternType 2 /Shading <</ShadingType 2 /ColorSpace /DeviceRGB /Coords [0 0 100 0] /Function {RED_BLUE}>>>>>>>>"
        ),
        "/Pattern cs /P scn 0 0 50 50 re f",
        &[],
    );
    let p = render(&d);
    assert!(px(&p, 1, 25)[0] > 245);
    let m = px(&p, 49, 25);
    assert!((120..=135).contains(&m[0]), "{m:?}");
    assert_eq!(px(&p, 75, 25), [255, 255, 255, 255]);
    // /Background shows under the pattern; a pattern colour set by `cs`
    // alone (no name) paints nothing.
    let d = doc(
        "/Resources <</Pattern <</P <</PatternType 2 /Shading <</ShadingType 2 /ColorSpace /DeviceRGB /Background [0 1 0] /Coords [0 0 10 0] /Function <</FunctionType 2 /Domain [0 1] /C0 [1 0 0] /C1 [1 0 0] /N 1>>>>>>>>>>",
        "/Pattern cs /P scn 0 0 50 50 re f /Pattern cs 50 0 50 50 re f",
        &[],
    );
    let p = render(&d);
    assert_eq!(px(&p, 5, 25), [255, 0, 0, 255]);
    assert_eq!(px(&p, 30, 25), [0, 255, 0, 255]);
    assert_eq!(px(&p, 75, 25), [255, 255, 255, 255]);

    // Separation through its tint transform into DeviceRGB: orange.
    let d = doc(
        "/Resources <</ColorSpace <</S [/Separation /Orange /DeviceRGB <</FunctionType 2 /Domain [0 1] /C0 [1 1 1] /C1 [1 0.5 0] /N 1>>]>>>>",
        "/S cs 1 scn 0 0 100 50 re f",
        &[],
    );
    assert_eq!(px(&render(&d), 50, 25), [255, 128, 0, 255]);
}

/// Decoded images are kept on the document between renders (D73); an edit
/// clears them, so the next render shows the new image.
#[test]
fn image_cache_follows_edits() {
    let mut d = image_doc(
        "/Width 1 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8",
        "",
        &[255, 0, 0],
        &[],
    );
    assert_eq!(px(&render(&d), 50, 25), [255, 0, 0, 255]);
    assert_eq!(px(&render(&d), 50, 25), [255, 0, 0, 255]); // from the cache
    // Replace the image's data with one blue pixel, unfiltered.
    let id = quire_pdf::object::ObjId::new(5, 0);
    let Ok(quire_pdf::object::Object::Stream(mut s)) = d.get(id).cloned() else {
        panic!("object 5 is the image");
    };
    s.dict.remove(b"Filter");
    s.data = quire_pdf::object::StreamData::Owned {
        bytes: vec![0, 0, 255],
        encoded: false,
    };
    d.set(id, quire_pdf::object::Object::Stream(s));
    assert_eq!(px(&render(&d), 50, 25), [0, 0, 255, 255]);
}

/// Parsed content is kept on the document between renders (plan 3.4b);
/// an edit to a form or to the page's contents clears it, so the next
/// render shows the change.
#[test]
fn content_cache_follows_edits() {
    let mut d = doc(
        "/Resources <</XObject <</F 5 0 R>>>>",
        "/F Do",
        &[stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 100 50]",
            "1 0 0 rg 0 0 100 50 re f",
        )],
    );
    assert_eq!(px(&render(&d), 50, 25), [255, 0, 0, 255]);
    assert_eq!(px(&render(&d), 50, 25), [255, 0, 0, 255]); // from the cache
    let set = |d: &mut Document, n: u32, content: &[u8]| {
        let id = quire_pdf::object::ObjId::new(n, 0);
        let Ok(quire_pdf::object::Object::Stream(mut s)) = d.get(id).cloned() else {
            panic!("object {n} is a stream");
        };
        s.dict.remove(b"Filter");
        s.data = quire_pdf::object::StreamData::Owned {
            bytes: content.to_vec(),
            encoded: false,
        };
        d.set(id, quire_pdf::object::Object::Stream(s));
    };
    set(&mut d, 5, b"0 0 1 rg 0 0 100 50 re f");
    assert_eq!(px(&render(&d), 50, 25), [0, 0, 255, 255]);
    set(&mut d, 4, b"0 1 0 rg 0 0 100 50 re f");
    assert_eq!(px(&render(&d), 50, 25), [0, 255, 0, 255]);
}

/// A decoded image serves every size it would be decoded the same at
/// (plan 2.9): renders through a zoom, on one document, match renders on
/// fresh ones, with an image reduced at most sizes and one whose soft mask
/// is finer than it (so its grid is the mask's).
#[test]
fn image_cache_serves_sizes_that_decode_alike() {
    let (w, h) = (400usize, 200usize);
    let rgb: Vec<u8> = (0..w * h)
        .flat_map(|i| {
            let (x, y) = (i % w, i / w);
            [
                (x * 255 / w) as u8,
                (y * 255 / h) as u8,
                ((x ^ y) & 0xFF) as u8,
            ]
        })
        .collect();
    let mask: Vec<u8> = (0..4 * w * h)
        .map(|i| ((i % (2 * w)) * 7 % 256) as u8)
        .collect();
    let smask = stream(
        &format!(
            "/Type /XObject /Subtype /Image /Width {} /Height {} /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /AHx",
            2 * w,
            2 * h
        ),
        &hex(&mask),
    );
    let dict = format!("/Width {w} /Height {h} /ColorSpace /DeviceRGB /BitsPerComponent 8");
    let make = |masked: bool| {
        if masked {
            image_doc(
                &format!("{dict} /SMask 6 0 R"),
                "",
                &rgb,
                std::slice::from_ref(&smask),
            )
        } else {
            image_doc(&dict, "", &rgb, &[])
        }
    };
    for masked in [false, true] {
        let d = make(masked);
        for scale in [1.0, 0.9, 1.3, 2.0, 0.6, 1.0, 4.0, 3.1] {
            let mut o = RenderOptions::default();
            o.scale = scale;
            let warm = d.render_page(0, &o).unwrap();
            let cold = make(masked).render_page(0, &o).unwrap();
            assert!(warm.data == cold.data, "scale {scale}, masked {masked}");
        }
    }
}

/// Documents stay `Send` (D13): caches hold `Arc`s, not `Rc`s.
#[test]
fn document_is_send() {
    fn send<T: Send>() {}
    send::<Document>();
}

/// A `RenderCache` keeps fonts and glyphs between renders (D74): cached
/// renders match uncached ones, and the cache empties itself when the
/// substitute fonts or the document change.
#[test]
fn render_cache_follows_fonts_and_edits() {
    let mut d = type3_doc("0 g BT /H 30 Tf 5 15 Td (Hi) Tj ET");
    let mut cache = quire_pdf::RenderCache::new();
    let mut o = RenderOptions::default();
    o.fonts = quire_pdf::FontSet::new();
    // Nothing registered: the font can't be drawn, and the cache holds it so.
    assert_eq!(ink(&d.render_page_with(0, &o, &mut cache).unwrap()), 0);
    // Registering a substitute must not leave the undrawable font cached.
    let mut fonts = quire_pdf::FontSet::new();
    fonts
        .add(quire_pdf::FontSlot::Sans, &corpus_truetype())
        .unwrap();
    o.fonts = fonts;
    let first = d.render_page_with(0, &o, &mut cache).unwrap();
    assert!(ink(&first) > 50, "{} dark pixels", ink(&first));
    // A second render from the cache matches, and an uncached one too.
    assert_eq!(
        d.render_page_with(0, &o, &mut cache).unwrap().data,
        first.data
    );
    assert_eq!(d.render_page(0, &o).unwrap().data, first.data);
    // Editing the page's content shows in the next cached render.
    let id = quire_pdf::object::ObjId::new(4, 0);
    let Ok(quire_pdf::object::Object::Stream(mut s)) = d.get(id).cloned() else {
        panic!("object 4 is the content");
    };
    s.dict.remove(b"Filter");
    s.data = quire_pdf::object::StreamData::Owned {
        bytes: b"0 g BT /H 30 Tf 5 15 Td (HiHi) Tj ET".to_vec(),
        encoded: false,
    };
    d.set(id, quire_pdf::object::Object::Stream(s));
    let edited = d.render_page_with(0, &o, &mut cache).unwrap();
    assert_eq!(edited.data, d.render_page(0, &o).unwrap().data);
    assert!(ink(&edited) > ink(&first));
    // Editing the font itself (Helvetica becomes the Type 3 font, which has
    // no "H" or "i") must not leave the old font cached.
    let t3 = d.get(quire_pdf::object::ObjId::new(5, 0)).unwrap().clone();
    d.set(quire_pdf::object::ObjId::new(8, 0), t3);
    let refont = d.render_page_with(0, &o, &mut cache).unwrap();
    assert_eq!(refont.data, d.render_page(0, &o).unwrap().data);
    assert_eq!(ink(&refont), 0);
}

/// A page whose ExtGState `GS0` is `gs0`, with `content` and more objects
/// from 5.
fn gs_doc(gs0: &str, xobjects: &str, content: &str, extra: &[String]) -> Document {
    doc(
        &format!("/Resources <</ExtGState <</GS0 <<{gs0}>>>> /XObject <<{xobjects}>>>>"),
        content,
        extra,
    )
}

/// Red on the left (x < 60), then blue on the right (x ≥ 40) in the
/// ExtGState's blend mode: x = 10 is red, 50 the overlap, 80 blue.
const OVERLAP: &str = "1 0 0 rg 0 0 60 50 re f /GS0 gs 0 0 1 rg 40 0 60 50 re f";

#[test]
fn blend_modes() {
    let p = render(&gs_doc("/BM /Multiply", "", OVERLAP, &[]));
    assert_eq!(px(&p, 10, 25), [255, 0, 0, 255]);
    assert_eq!(px(&p, 50, 25), [0, 0, 0, 255]); // red × blue
    assert_eq!(px(&p, 80, 25), [0, 0, 255, 255]); // blue × white
    let p = render(&gs_doc("/BM /Screen", "", OVERLAP, &[]));
    assert_eq!(px(&p, 50, 25), [255, 0, 255, 255]);
    // An array: the first mode known.
    let p = render(&gs_doc("/BM [/NoSuchMode /Difference]", "", OVERLAP, &[]));
    assert_eq!(px(&p, 50, 25), [255, 0, 255, 255]);
    // Over empty page the source shows: the page is an isolated group
    // (§11.4.7, D266), so there is no white to take the difference with.
    assert_eq!(px(&p, 80, 25), [0, 0, 255, 255]);
    // Normal and Compatible draw as before.
    let p = render(&gs_doc("/BM /Compatible", "", OVERLAP, &[]));
    assert_eq!(px(&p, 50, 25), [0, 0, 255, 255]);
    // A blended image, too: a 1 × 1 blue image multiplied over red.
    let img = stream(
        "/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /AHx",
        &hex(&[0, 0, 255]),
    );
    let p = render(&gs_doc(
        "/BM /Multiply",
        "/Im 5 0 R",
        "1 0 0 rg 0 0 100 50 re f /GS0 gs q 100 0 0 50 0 0 cm /Im Do Q",
        &[img],
    ));
    assert_eq!(px(&p, 50, 25), [0, 0, 0, 255]);
}

/// Every blend mode but Normal.
const MODES: [&str; 15] = [
    "Multiply",
    "Screen",
    "Overlay",
    "Darken",
    "Lighten",
    "ColorDodge",
    "ColorBurn",
    "HardLight",
    "SoftLight",
    "Difference",
    "Exclusion",
    "Hue",
    "Saturation",
    "Color",
    "Luminosity",
];

/// A page is an isolated group (§11.4.7, D266): over empty page every mode
/// gives the source colour, whatever the paper's colour, whether the page
/// or a form of it sets the mode.
#[test]
fn blend_modes_over_empty_page_show_the_source() {
    const PAINT: &str = "/GS0 gs 0.2 0.4 0.6 rg 0 0 50 50 re f";
    const SOURCE: [u8; 4] = [51, 102, 153, 255];
    let mut tinted = RenderOptions::default();
    tinted.background = [1.0, 0.8, 0.4];
    let mut clear = RenderOptions::default();
    clear.transparent = true;
    let papers = [
        (RenderOptions::default(), [255, 255, 255, 255]),
        (tinted, [255, 204, 102, 255]),
        (clear, [0, 0, 0, 0]),
    ];
    let form = |group: &str, resources: &str, content: &str| {
        stream(
            &format!("/Type /XObject /Subtype /Form /BBox [0 0 100 50] {group} {resources}"),
            content,
        )
    };
    for mode in MODES {
        let gs = format!("/BM /{mode}");
        let own = format!("/Resources <</ExtGState <</GS0 <<{gs}>>>>>>");
        let mut docs = vec![("page", gs_doc(&gs, "", PAINT, &[]))];
        for (what, group) in [
            ("form", ""),
            ("group", "/Group <</S /Transparency>>"),
            ("isolated group", "/Group <</S /Transparency /I true>>"),
        ] {
            let f = form(group, &own, PAINT);
            docs.push((what, gs_doc("", "/F 5 0 R", "/F Do", &[f])));
        }
        // A form without `/Resources` takes the page's.
        let f = form("", "", PAINT);
        docs.push(("inherited", gs_doc(&gs, "/F 5 0 R", "/F Do", &[f])));
        // A form in a form, after one that draws itself.
        let outer = form(
            "",
            "/Resources <</XObject <</F 5 0 R /G 6 0 R>>>>",
            "/F Do /G Do",
        );
        docs.push((
            "nested",
            gs_doc("", "/F 5 0 R", "/F Do", &[outer, form("", &own, PAINT)]),
        ));
        for (what, d) in &docs {
            for (o, paper) in &papers {
                let p = d.render_page(0, o).unwrap();
                assert_eq!(px(&p, 25, 25), SOURCE, "{mode} {what}");
                assert_eq!(px(&p, 75, 25), *paper, "{mode} {what}");
            }
        }
    }
    // In a CMYK page group the content is shown as that space can, and the
    // paper goes under it afterwards (D188).
    let shown = |gs: &str| {
        let d = doc(
            &format!(
                "/Group <</S /Transparency /CS /DeviceCMYK>> /Resources <</ExtGState <</GS0 <<{gs}>>>>>>"
            ),
            "/GS0 gs 0 1 0 rg 0 0 50 50 re f",
            &[],
        );
        let p = d.render_page(0, &papers[1].0).unwrap();
        (px(&p, 25, 25), px(&p, 75, 25))
    };
    assert_eq!(shown("/BM /Screen"), shown("/BM /Normal"));
    assert_eq!(shown("/BM /Screen").1, papers[1].1);
}

/// Annotations are drawn after the page is on its paper (D266): one set to
/// Screen still blends with it.
#[test]
fn annotations_blend_with_the_paper() {
    let appearance = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 40 50] /Resources <</ExtGState <</S <</BM /Screen>>>>>>",
        "/S gs 0 0 1 rg 0 0 40 50 re f",
    );
    let annot = "<</Type /Annot /Subtype /Stamp /Rect [60 0 100 50] /AP <</N 5 0 R>>>>";
    let d = doc(
        "/Annots [6 0 R] /Resources <</ExtGState <</GS0 <</BM /Screen>>>>>>",
        "/GS0 gs 1 0 0 rg 0 0 50 50 re f",
        &[appearance, annot.to_string()],
    );
    let p = render(&d);
    assert_eq!(px(&p, 25, 25), [255, 0, 0, 255]);
    assert_eq!(px(&p, 80, 25), [255, 255, 255, 255]);
    // It is drawn: on green paper it screens to cyan.
    let mut green = RenderOptions::default();
    green.background = [0.0, 1.0, 0.0];
    let p = d.render_page(0, &green).unwrap();
    assert_eq!(px(&p, 25, 25), [255, 0, 0, 255]);
    assert_eq!(px(&p, 80, 25), [0, 255, 255, 255]);
}

/// Drawing a page as an isolated group changes nothing for Normal content,
/// and only the modes the content sets ask for it (D266).
#[test]
fn isolating_a_page_keeps_what_needs_none() {
    // At most two partly covering objects meet on a pixel here: each rounds
    // to 8 bits, over paper or over nothing.
    const SHAPES: &str = "1 0 0 rg 5 5 m 20 60 80 -10 95 45 c f \
        /H gs 0 0.5 1 rg 3.3 7.7 60.4 30.2 re f 0 g 2.5 w 66 0 m 100 47 l S";
    let resources = "/H <</ca 0.5 /CA 0.3>> /M <</BM /Multiply>> /S <</BM /Screen>>";
    let page = |resources: &str, content: &str| {
        doc(
            &format!("/Resources <</ExtGState <<{resources}>>>>"),
            content,
            &[],
        )
    };
    let mut tinted = RenderOptions::default();
    tinted.background = [0.9, 0.7, 0.2];
    for o in [RenderOptions::default(), tinted] {
        let at = |d: Document| d.render_page(0, &o).unwrap().data;
        // Defined but never set: Multiply content is drawn as before.
        let multiply = format!("/M gs {SHAPES}");
        assert_eq!(
            at(page(resources, &multiply)),
            at(page(
                "/H <</ca 0.5 /CA 0.3>> /M <</BM /Multiply>>",
                &multiply
            ))
        );
        let plain = at(page(resources, SHAPES));
        let isolated = at(page(resources, &format!("q /S gs Q {SHAPES}")));
        assert!(
            plain
                .iter()
                .zip(&isolated)
                .all(|(a, b)| a.abs_diff(*b) <= 1)
        );
    }
}

/// A region of a page drawn as an isolated group is that part of the page.
#[test]
fn a_region_of_an_isolated_page_is_that_part_of_the_page() {
    let d = gs_doc("/BM /Difference /ca 0.7", "", OVERLAP, &[]);
    let mut o = RenderOptions::default();
    o.background = [0.9, 0.7, 0.2];
    let whole = d.render_page(0, &o).unwrap();
    o.region = Some([33, 11, 52, 27]);
    let part = d.render_page(0, &o).unwrap();
    for y in 0..27 {
        for x in 0..52 {
            assert_eq!(px(&part, x, y), px(&whole, x + 33, y + 11), "{x} {y}");
        }
    }
    // Blue at 0.7 over empty page, then on the paper.
    assert_eq!(px(&whole, 80, 25), [69, 53, 194, 255]);
}

/// A transparency group at half opacity: its overlapping objects are
/// composited together first, so the overlap is plain half blue, not blue
/// over half red.
#[test]
fn group_opacity() {
    let form = |group: &str| {
        stream(
            &format!("/Type /XObject /Subtype /Form /BBox [0 0 100 50] {group}"),
            "1 0 0 rg 0 0 60 50 re f 0 0 1 rg 40 0 60 50 re f",
        )
    };
    let p = render(&gs_doc(
        "/ca 0.5",
        "/F 5 0 R",
        "/GS0 gs /F Do",
        &[form("/Group <</S /Transparency>>")],
    ));
    assert_eq!(px(&p, 10, 25), [255, 128, 128, 255]);
    assert_eq!(px(&p, 50, 25), [128, 128, 255, 255]);
    // Without a group each object takes the alpha: half blue over half
    // red.
    let p = render(&gs_doc("/ca 0.5", "/F 5 0 R", "/GS0 gs /F Do", &[form("")]));
    assert_eq!(px(&p, 50, 25), [128, 64, 192, 255]);
}

/// Inside a non-isolated group, objects blend with the page below; inside
/// an isolated one, with the group's own transparent start.
#[test]
fn isolated_and_non_isolated_groups() {
    let form = |i: &str| {
        stream(
            &format!(
                "/Type /XObject /Subtype /Form /BBox [0 0 100 50] /Group <</S /Transparency {i}>> /Resources <</ExtGState <</M <</BM /Multiply>>>>>>"
            ),
            "/M gs 0 0 1 rg 0 0 100 50 re f",
        )
    };
    let content = "1 0 0 rg 0 0 100 50 re f /F Do";
    let p = render(&gs_doc("", "/F 5 0 R", content, &[form("")]));
    assert_eq!(px(&p, 50, 25), [0, 0, 0, 255]);
    let p = render(&gs_doc("", "/F 5 0 R", content, &[form("/I true")]));
    assert_eq!(px(&p, 50, 25), [0, 0, 255, 255]);
}

/// Soft masks (§11.6.5.2): luminosity over the backdrop colour, alpha,
/// the transfer function, and the mask ending with its `Q`.
#[test]
fn soft_masks() {
    // A group painting the left half (x < 50) white, or opaque.
    let group = |paint: &str, cs: &str| {
        stream(
            &format!(
                "/Type /XObject /Subtype /Form /BBox [0 0 100 50] /Group <</S /Transparency {cs}>>"
            ),
            &format!("{paint} 0 0 50 50 re f"),
        )
    };
    let red = "/GS0 gs 1 0 0 rg 0 0 100 50 re f";
    let lum = |extra: &str| format!("/SMask <</S /Luminosity /G 5 0 R {extra}>>");

    let p = render(&gs_doc(
        &lum(""),
        "",
        red,
        &[group("1 g", "/CS /DeviceGray")],
    ));
    assert_eq!(px(&p, 25, 25), [255, 0, 0, 255]);
    assert_eq!(px(&p, 75, 25), [255, 255, 255, 255]); // black backdrop: masked
    // A white backdrop shows everything.
    let p = render(&gs_doc(
        &lum("/BC [1]"),
        "",
        red,
        &[group("1 g", "/CS /DeviceGray")],
    ));
    assert_eq!(px(&p, 75, 25), [255, 0, 0, 255]);
    // Mid gray: half.
    let p = render(&gs_doc(
        &lum(""),
        "",
        red,
        &[group("0.5 g", "/CS /DeviceGray")],
    ));
    let m = px(&p, 25, 25);
    assert!(m[0] == 255 && (126..=130).contains(&m[1]), "{m:?}");

    // Alpha: what the group covers, whatever its colour.
    let alpha = "/SMask <</S /Alpha /G 5 0 R>>";
    let p = render(&gs_doc(alpha, "", red, &[group("0 g", "")]));
    assert_eq!(px(&p, 25, 25), [255, 0, 0, 255]);
    assert_eq!(px(&p, 75, 25), [255, 255, 255, 255]);
    // An inverting transfer function swaps the halves.
    let inverted =
        "/SMask <</S /Alpha /G 5 0 R /TR <</FunctionType 2 /Domain [0 1] /C0 [1] /C1 [0] /N 1>>>>";
    let p = render(&gs_doc(inverted, "", red, &[group("0 g", "")]));
    assert_eq!(px(&p, 25, 25), [255, 255, 255, 255]);
    assert_eq!(px(&p, 75, 25), [255, 0, 0, 255]);

    // `Q` ends the mask, and `/SMask /None` too.
    let p = render(&gs_doc(
        alpha,
        "",
        "q /GS0 gs Q 1 0 0 rg 0 0 100 50 re f",
        &[group("0 g", "")],
    ));
    assert_eq!(px(&p, 75, 25), [255, 0, 0, 255]);
    let none = doc(
        "/Resources <</ExtGState <</GS0 <</SMask <</S /Alpha /G 5 0 R>>>> /GS1 <</SMask /None>>>>>>",
        "/GS0 gs /GS1 gs 1 0 0 rg 0 0 100 50 re f",
        &[group("0 g", "")],
    );
    assert_eq!(px(&render(&none), 75, 25), [255, 0, 0, 255]);
}

/// A soft mask's group is drawn only over its BBox (D89); beyond it the
/// mask is the backdrop's level, through the transfer function, also under
/// a clip that is not a rectangle.
#[test]
fn soft_mask_beyond_its_bbox() {
    // The group covers only the left half, x < 50.
    let group = |paint: &str, cs: &str| {
        stream(
            &format!(
                "/Type /XObject /Subtype /Form /BBox [0 0 50 50] /Group <</S /Transparency {cs}>>"
            ),
            &format!("{paint} 0 0 50 50 re f"),
        )
    };
    let red = "/GS0 gs 1 0 0 rg 0 0 100 50 re f";
    let lum = |bc: &str| format!("/SMask <</S /Luminosity /G 5 0 R {bc}>>");
    let gray = || group("0 g", "/CS /DeviceGray");
    // White backdrop: shown beyond the BBox, hidden inside (black there).
    let p = render(&gs_doc(&lum("/BC [1]"), "", red, &[gray()]));
    assert_eq!(px(&p, 25, 25), [255, 255, 255, 255]);
    assert_eq!(px(&p, 75, 25), [255, 0, 0, 255]);
    // Black backdrop: hidden on both sides.
    let p = render(&gs_doc(&lum(""), "", red, &[gray()]));
    assert_eq!(px(&p, 75, 25), [255, 255, 255, 255]);
    // Mid-gray backdrop: half, beyond the BBox.
    let p = render(&gs_doc(&lum("/BC [0.5]"), "", red, &[gray()]));
    let m = px(&p, 75, 25);
    assert!(m[0] == 255 && (126..=130).contains(&m[1]), "{m:?}");
    // Alpha, inverted: nothing beyond the BBox becomes everything.
    let inverted =
        "/SMask <</S /Alpha /G 5 0 R /TR <</FunctionType 2 /Domain [0 1] /C0 [1] /C1 [0] /N 1>>>>";
    let p = render(&gs_doc(inverted, "", red, &[group("0 g", "")]));
    assert_eq!(px(&p, 25, 25), [255, 255, 255, 255]);
    assert_eq!(px(&p, 75, 25), [255, 0, 0, 255]);
    // The same under a triangular clip, which is multiplied by the mask.
    let clipped = format!("0 0 m 160 0 l 0 80 l h W n {red}");
    let p = render(&gs_doc(inverted, "", &clipped, &[group("0 g", "")]));
    assert_eq!(px(&p, 75, 25), [255, 0, 0, 255]);
    assert_eq!(px(&p, 95, 5), [255, 255, 255, 255]); // outside the clip
}

/// A soft mask is drawn only where something is painted through it, and
/// grown as later painting reaches further (render-speed plan 2.4): every
/// kind of painting, anywhere, still gets the whole mask. The mask here is
/// mid gray, so each page must match the same page at constant alpha 0.5,
/// pixel for pixel.
#[test]
fn soft_masks_drawn_where_painted() {
    let mask = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 100 50] /Group <</S /Transparency /CS /DeviceGray>>",
        "0.5 g 0 0 100 50 re f",
    );
    let form = stream(
        "/Type /XObject /Subtype /Form /BBox [60 0 80 50] /Group <</S /Transparency /I true>>",
        "1 0 0 rg 60 0 20 50 re f",
    );
    let shading = "<</ShadingType 2 /ColorSpace /DeviceRGB /Coords [0 0 100 0] \
                   /Function <</FunctionType 2 /Domain [0 1] /C0 [1 0 0] /C1 [0 0 1] /N 1>>>>";
    let d = |gs: &str, content: &str| {
        doc(
            &format!(
                "/Resources <</ExtGState <</GS0 <<{gs}>>>> /XObject <</F 6 0 R>> /Shading <</Sh 7 0 R>>>>"
            ),
            content,
            &[mask.clone(), form.clone(), shading.to_string()],
        )
    };
    let same = |content: &str| {
        let masked = render(&d("/SMask <</S /Luminosity /G 5 0 R>>", content));
        let halved = render(&d("/ca 0.5 /CA 0.5", content));
        let worst = masked
            .data
            .iter()
            .zip(&halved.data)
            .map(|(a, b)| a.abs_diff(*b))
            .max();
        assert!(worst <= Some(2), "{content}: off by {worst:?}");
        // Something was painted.
        assert!(halved.data.iter().any(|v| *v < 250), "{content}");
    };
    // Fills far apart: the second needs more than the first drew.
    same("/GS0 gs 1 0 0 rg 2 2 6 6 re f 90 40 6 6 re f 40 20 4 4 re f");
    // A wide stroke reaches beyond its points; a miter further.
    same("/GS0 gs 1 0 0 RG 12 w 50 10 m 50 40 l S");
    same("/GS0 gs 1 0 0 RG 6 w 10 M 20 10 m 50 30 l 80 10 l S");
    // The mask set under a narrow clip, then used again under a wider one.
    same(
        "q 0 0 20 50 re W n /GS0 gs 1 0 0 rg 0 0 100 50 re f Q \
         q /GS0 gs 0 0 1 rg 30 0 70 50 re f Q",
    );
    // A transparency group, composited through the mask.
    same("/GS0 gs 1 0 0 rg 2 2 4 4 re f /F Do");
    // An image, a shading over the clip, and a non-rectangular clip.
    same("/GS0 gs q 20 0 0 20 5 5 cm BI /W 1 /H 1 /CS /RGB /BPC 8 ID \u{ff}\0\0 EI Q");
    same("/GS0 gs q 1 0 0 rg 2 2 4 4 re f Q /Sh sh");
    same("/GS0 gs 1 0 0 rg 2 2 4 4 re f 60 10 m 95 10 l 77 45 l h W n 0 0 100 50 re f");
}

/// Groups one after another reuse a layer buffer: a later, smaller group
/// shows none of the earlier one's pixels, inside or outside its bounds.
#[test]
fn consecutive_groups_start_clean() {
    let form = |bbox: &str, paint: &str| {
        stream(
            &format!(
                "/Type /XObject /Subtype /Form /BBox [{bbox}] /Group <</S /Transparency /I true>>"
            ),
            paint,
        )
    };
    let d = doc(
        "/Resources <</ExtGState <</H <</ca 0.5>>>> /XObject <</A 5 0 R /B 6 0 R>>>>",
        "/H gs /A Do /B Do",
        &[
            form("0 0 100 50", "1 0 0 rg 0 0 100 50 re f"),
            // Paints nothing over its left half, blue over its right.
            form("0 0 50 50", "0 0 1 rg 25 0 25 50 re f"),
        ],
    );
    let p = render(&d);
    assert_eq!(px(&p, 75, 25), [255, 128, 128, 255]); // A only
    assert_eq!(px(&p, 10, 25), [255, 128, 128, 255]); // A only: B left it clear
    assert_eq!(px(&p, 40, 25), [128, 64, 192, 255]); // half blue over A
}

/// A mask finer than its image (text exported as a solid-colour image
/// whose shape is all in the mask) draws at the mask's size.
#[test]
fn mask_finer_than_its_image() {
    // A 2 × 1 red image; its soft mask is 8 × 1, 1-bit: 11001100.
    let smask = stream(
        "/Type /XObject /Subtype /Image /Width 8 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 1 /Filter /AHx",
        &hex(&[0b1100_1100]),
    );
    let d = image_doc(
        "/Width 2 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8 /SMask 6 0 R",
        "",
        &[255, 0, 0, 255, 0, 0],
        &[smask],
    );
    // Each mask column is 12.5 pixels of the 100-pixel-wide image.
    let p = render(&d);
    assert_eq!(px(&p, 6, 25), [255, 0, 0, 255]); // column 0
    assert_eq!(px(&p, 31, 25), [255, 255, 255, 255]); // column 2
    assert_eq!(px(&p, 56, 25), [255, 0, 0, 255]); // column 4
    assert_eq!(px(&p, 94, 25), [255, 255, 255, 255]); // column 7
    // An explicit mask the same way: painted where the mask is 0.
    let mask = stream(
        "/Type /XObject /Subtype /Image /Width 8 /Height 1 /ImageMask true /Filter /AHx",
        &hex(&[0b1100_1100]),
    );
    let d = image_doc(
        "/Width 2 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Mask 6 0 R",
        "",
        &[255, 0, 0, 255, 0, 0],
        &[mask],
    );
    let p = render(&d);
    assert_eq!(px(&p, 6, 25), [255, 255, 255, 255]);
    assert_eq!(px(&p, 31, 25), [255, 0, 0, 255]);
}

#[test]
fn reduced_mask_finer_than_its_image() {
    // A 128 × 64 RGB image under a 512 × 256 soft mask, drawn at 100 × 50,
    // so reduced 4×: each image pixel spans 4 × 4 mask pixels, and must
    // draw exactly as the same image expanded to the mask's size (D159).
    let (w, h, k) = (128usize, 64usize, 4usize);
    let colour = |x: usize, y: usize| [(x * 2) as u8, (y * 4) as u8, ((x ^ y) * 3) as u8];
    let alpha: Vec<u8> = (0..w * k * h * k)
        .map(|i| {
            let (x, y) = (i % (w * k), i / (w * k));
            if (x / 3 + y / 5) % 4 == 0 {
                0
            } else {
                ((x * 7 + y * 13) % 256) as u8
            }
        })
        .collect();
    let smask = stream(
        &format!(
            "/Type /XObject /Subtype /Image /Width {} /Height {} /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /AHx",
            w * k,
            h * k
        ),
        &hex(&alpha),
    );
    let small: Vec<u8> = (0..w * h).flat_map(|i| colour(i % w, i / w)).collect();
    let large: Vec<u8> = (0..w * k * h * k)
        .flat_map(|i| colour(i % (w * k) / k, i / (w * k) / k))
        .collect();
    let draw = |iw: usize, ih: usize, data: &[u8]| {
        let d = image_doc(
            &format!(
                "/Width {iw} /Height {ih} /ColorSpace /DeviceRGB /BitsPerComponent 8 /SMask 6 0 R"
            ),
            "",
            data,
            std::slice::from_ref(&smask),
        );
        render(&d).data
    };
    assert_eq!(draw(w, h, &small), draw(w * k, h * k, &large));
}

#[test]
fn annotation_appearances() {
    // Objects from 5: a square annotation (no `/Subtype` on its form), a
    // widget in state /On whose form is rotated by its `/Matrix`, a widget
    // whose appearance takes its ExtGState from the form's `/DR`, and a
    // hidden annotation and a pop-up, neither drawn.
    let extra = [
        "<</Type /Annot /Subtype /Square /Rect [10 10 30 40] /AP <</N 6 0 R>>>>".to_string(),
        stream("/BBox [0 0 1 1]", "1 0 0 rg 0 0 1 1 re f"),
        "<</Type /Annot /Subtype /Widget /Rect [50 10 70 40] /AS /On /AP <</N <</On 8 0 R /Off 9 0 R>>>>>>"
            .to_string(),
        stream(
            "/Subtype /Form /BBox [0 0 30 20] /Matrix [0 1 -1 0 0 0]",
            "0 1 0 rg 0 0 30 20 re f",
        ),
        stream("/Subtype /Form /BBox [0 0 30 20]", "0 0 1 rg 0 0 30 20 re f"),
        "<</Type /Annot /Subtype /Square /F 2 /Rect [75 5 85 45] /AP <</N 6 0 R>>>>".to_string(),
        "<</Type /Annot /Subtype /Popup /Rect [88 5 98 45] /AP <</N 6 0 R>>>>".to_string(),
        "<</Type /Annot /Subtype /Widget /Rect [35 10 45 40] /AP <</N 13 0 R>>>>".to_string(),
        stream("/Subtype /Form /BBox [0 0 10 30]", "/H gs 0 g 0 0 10 30 re f"),
        "<</Fields [] /DR <</ExtGState <</H <</ca 0.5>>>>>>>>".to_string(),
    ];
    let mut objs = vec![
        "<</Type /Catalog /Pages 2 0 R /AcroForm 14 0 R>>".to_string(),
        "<</Type /Pages /Kids [3 0 R] /Count 1>>".to_string(),
        "<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 50] /Contents 4 0 R /Annots [5 0 R 7 0 R 10 0 R 11 0 R 12 0 R]>>"
            .to_string(),
        stream("", ""),
    ];
    objs.extend_from_slice(&extra);
    let d = Document::open(build(&objs), OpenOptions::default()).unwrap();
    let p = render(&d);
    let white = [255, 255, 255, 255];
    assert_eq!(px(&p, 20, 25), [255, 0, 0, 255]);
    assert_eq!(px(&p, 9, 25), white);
    assert_eq!(px(&p, 60, 25), [0, 255, 0, 255]);
    assert_eq!(px(&p, 51, 11), [0, 255, 0, 255]);
    assert_eq!(px(&p, 71, 25), white);
    let gray = px(&p, 40, 25);
    assert!((120..=135).contains(&gray[0]), "{gray:?}");
    assert_eq!(px(&p, 80, 25), white);
    assert_eq!(px(&p, 93, 25), white);

    let mut o = RenderOptions::default();
    o.annotations = false;
    let p = d.render_page(0, &o).unwrap();
    assert!(p.data.iter().all(|&b| b == 255));
}

#[test]
fn generated_field_appearances() {
    // A text field with no /AP and a red /MK background; a combo box whose
    // stale green /AP is replaced only under /NeedAppearances; a hidden
    // text field (not drawn); a check box without /AP (its /MK background
    // is generated since D96).
    let build_doc = |need: bool| {
        let objs = vec![
            format!("<</Type /Catalog /Pages 2 0 R /AcroForm <</Fields [5 0 R 6 0 R 8 0 R 9 0 R] /DA (/Helv 0 Tf 0 g) /NeedAppearances {need}>>>>"),
            "<</Type /Pages /Kids [3 0 R] /Count 1>>".to_string(),
            "<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 50] /Contents 4 0 R /Annots [5 0 R 6 0 R 8 0 R 9 0 R]>>"
                .to_string(),
            stream("", ""),
            "<</Type /Annot /Subtype /Widget /FT /Tx /T (a) /V (Hi) /Rect [10 10 30 40] /MK <</BG [1 0 0]>>>>"
                .to_string(),
            "<</Type /Annot /Subtype /Widget /FT /Ch /Ff 131072 /T (b) /Opt [(x) (y)] /V (x) /Rect [40 10 60 40] /MK <</BG [0 0 1]>> /AP <</N 7 0 R>>>>"
                .to_string(),
            stream("/BBox [0 0 20 30]", "0 1 0 rg 0 0 20 30 re f"),
            "<</Type /Annot /Subtype /Widget /FT /Tx /T (c) /F 2 /Rect [65 10 75 40] /MK <</BG [1 0 0]>>>>"
                .to_string(),
            "<</Type /Annot /Subtype /Widget /FT /Btn /T (d) /V /Yes /AS /Yes /Rect [80 10 95 40] /MK <</BG [1 0 0]>>>>"
                .to_string(),
        ];
        Document::open(build(&objs), OpenOptions::default()).unwrap()
    };
    let white = [255, 255, 255, 255];
    let p = render(&build_doc(false));
    assert_eq!(px(&p, 20, 12), [255, 0, 0, 255]); // generated: no /AP
    assert_eq!(px(&p, 50, 12), [0, 255, 0, 255]); // its own /AP
    assert_eq!(px(&p, 70, 25), white);
    assert_eq!(px(&p, 88, 12), [255, 0, 0, 255]);
    let p = render(&build_doc(true));
    assert_eq!(px(&p, 20, 12), [255, 0, 0, 255]);
    assert_eq!(px(&p, 50, 12), [0, 0, 255, 255]); // regenerated
    assert_eq!(px(&p, 70, 25), white);
    assert_eq!(px(&p, 88, 12), [255, 0, 0, 255]);
    // Rendering doesn't change the document.
    let d = build_doc(true);
    let before = d.save(&quire_pdf::SaveOptions::default()).unwrap();
    render(&d);
    assert_eq!(d.save(&quire_pdf::SaveOptions::default()).unwrap(), before);
}

#[test]
fn optional_content() {
    // OCG 5 is on and 6 off in the default configuration. Strips, left to
    // right (10 pt each): in OCG on; in OCG off; nested BMC inside off; a
    // form whose /OC is off; OCMD AllOn [on off]; OCMD AnyOn [on off];
    // OCMD /VE [/Not off]; OCMD /VE [/And on off]; after all of that, a
    // plain fill; a fill under a clip set inside hidden content.
    let content = "\
        /OC /On BDC 1 0 0 rg 0 0 10 50 re f EMC \
        /OC /Off BDC 1 0 0 rg 10 0 10 50 re f EMC \
        /OC /Off BDC /Span BMC 1 0 0 rg 20 0 10 50 re f EMC EMC \
        /Fm Do \
        /OC /All BDC 1 0 0 rg 40 0 10 50 re f EMC \
        /OC /Any BDC 1 0 0 rg 50 0 10 50 re f EMC \
        /OC /NotOff BDC 1 0 0 rg 60 0 10 50 re f EMC \
        /OC /AndBoth BDC 1 0 0 rg 70 0 10 50 re f EMC \
        0 0 1 rg 80 0 10 50 re f \
        q /OC /Off BDC 90 0 10 25 re W n EMC 0 1 0 rg 90 0 10 50 re f Q";
    let doc_with = |base: &str| {
        let objs = vec![
            format!("<</Type /Catalog /Pages 2 0 R /OCProperties <</OCGs [5 0 R 6 0 R] /D <<{base}>>>>>>"),
            "<</Type /Pages /Kids [3 0 R] /Count 1>>".to_string(),
            "<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 50] /Contents 4 0 R /Resources <</Properties <</On 5 0 R /Off 6 0 R /All 8 0 R /Any 9 0 R /NotOff 10 0 R /AndBoth 11 0 R>> /XObject <</Fm 7 0 R>>>>>>".to_string(),
            stream("", content),
            "<</Type /OCG /Name (on)>>".to_string(),
            "<</Type /OCG /Name (off)>>".to_string(),
            stream("/Type /XObject /Subtype /Form /BBox [0 0 100 50] /OC 6 0 R", "1 0 0 rg 30 0 10 50 re f"),
            "<</Type /OCMD /OCGs [5 0 R 6 0 R] /P /AllOn>>".to_string(),
            "<</Type /OCMD /OCGs [5 0 R 6 0 R]>>".to_string(),
            "<</Type /OCMD /VE [/Not 6 0 R]>>".to_string(),
            "<</Type /OCMD /VE [/And 5 0 R 6 0 R]>>".to_string(),
        ];
        Document::open(build(&objs), OpenOptions::default()).unwrap()
    };
    let (red, white) = ([255, 0, 0, 255], [255, 255, 255, 255]);
    let p = render(&doc_with("/OFF [6 0 R]"));
    let row: Vec<[u8; 4]> = (0..8).map(|i| px(&p, i * 10 + 5, 25)).collect();
    assert_eq!(row, [red, white, white, white, white, red, red, white]);
    assert_eq!(px(&p, 85, 25), [0, 0, 255, 255]);
    // The clip set inside hidden content still applies: only the top half.
    assert_eq!(px(&p, 95, 40), [0, 255, 0, 255]);
    assert_eq!(px(&p, 95, 10), white);

    // /BaseState /OFF with /ON [5]: the same groups.
    let p = render(&doc_with("/BaseState /OFF /ON [5 0 R]"));
    let row2: Vec<[u8; 4]> = (0..8).map(|i| px(&p, i * 10 + 5, 25)).collect();
    assert_eq!(row2, row);

    // Nothing off: every strip is drawn.
    let p = render(&doc_with(""));
    let all: Vec<[u8; 4]> = (0..8).map(|i| px(&p, i * 10 + 5, 25)).collect();
    assert_eq!(all, [red, red, red, red, red, red, white, red]);
}

#[test]
fn generated_buttons_and_no_rotate() {
    // A checked box without /AP (blue background, red mark from /DA), an
    // unchecked one (background only), and a radio button whose on-state
    // appearance is missing (drawn) on a /Rotate 0 page. Marks need a
    // dingbats substitute, so only the backgrounds are checked here.
    let objs = vec![
        "<</Type /Catalog /Pages 2 0 R /AcroForm <</Fields [5 0 R 6 0 R 7 0 R]>>>>".to_string(),
        "<</Type /Pages /Kids [3 0 R] /Count 1>>".to_string(),
        "<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 50] /Contents 4 0 R /Annots [5 0 R 6 0 R 7 0 R]>>".to_string(),
        stream("", ""),
        "<</Type /Annot /Subtype /Widget /FT /Btn /T (a) /V /Yes /AS /Yes /DA (/ZaDb 0 Tf 1 0 0 rg) /Rect [10 10 30 40] /MK <</BG [0 0 1]>>>>".to_string(),
        "<</Type /Annot /Subtype /Widget /FT /Btn /T (b) /V /Off /Rect [40 10 60 40] /MK <</BG [0 1 0]>>>>".to_string(),
        "<</Type /Annot /Subtype /Widget /FT /Btn /Ff 32768 /T (c) /V /On /AS /On /Rect [70 10 90 40] /MK <</BG [1 0 0]>> /AP <</N <</On 8 0 R>>>>>>".to_string(),
    ];
    let mut objs = objs;
    // The radio's /AP /N /On points at an object that isn't a stream.
    objs.push("null".to_string());
    let d = Document::open(build(&objs), OpenOptions::default()).unwrap();
    let p = render(&d);
    assert_eq!(px(&p, 12, 12), [0, 0, 255, 255]);
    assert_eq!(px(&p, 50, 12), [0, 255, 0, 255]);
    // The radio's background is round: its ring is red, its corner white;
    // with bundled dingbats, its centre holds the black radio dot.
    #[cfg(feature = "bundled-fonts")]
    {
        assert_eq!(px(&p, 80, 25), [0, 0, 0, 255]);
        assert_eq!(px(&p, 80, 17), [255, 0, 0, 255]);
    }
    #[cfg(not(feature = "bundled-fonts"))]
    assert_eq!(px(&p, 80, 25), [255, 0, 0, 255]);
    assert_eq!(px(&p, 71, 11), [255, 255, 255, 255]);

    // NoRotate on a /Rotate 90 page: the appearance stays upright, turned
    // about its rectangle's upper-left corner (20, 80).
    let page = |flags: u32| {
        let objs = vec![
            "<</Type /Catalog /Pages 2 0 R>>".to_string(),
            "<</Type /Pages /Kids [3 0 R] /Count 1>>".to_string(),
            "<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Rotate 90 /Contents 4 0 R /Annots [5 0 R]>>".to_string(),
            stream("", ""),
            format!("<</Type /Annot /Subtype /Square /F {flags} /Rect [20 50 80 80] /AP <</N 6 0 R>>>>"),
            // A bar along the left (black) and one along the top (red).
            stream("/BBox [0 0 60 30]", "0 g 0 0 6 30 re f 1 0 0 rg 0 24 60 6 re f"),
        ];
        render(&Document::open(build(&objs), OpenOptions::default()).unwrap())
    };
    let turned = page(0);
    // Rotated with the page: the red bar runs down the right side.
    assert_eq!(px(&turned, 77, 50), [255, 0, 0, 255]);
    let upright = page(16);
    // Upright: the red bar runs across the top from the pivot, which shows
    // at (80, 20), and the black bar down its left.
    assert_eq!(px(&upright, 90, 22), [255, 0, 0, 255]);
    assert_eq!(px(&upright, 82, 40), [0, 0, 0, 255]);
    assert_eq!(px(&upright, 77, 50), [255, 255, 255, 255]);
}

#[test]
fn render_into_reuses_the_buffer() {
    // A colour gradient of boxes so every format conversion has work to do.
    let d = doc(
        "",
        "1 0 0 rg 0 0 30 50 re f 0 0.5 1 rg 30 0 30 50 re f 0.2 0.9 0.1 rg 60 10 33 21 re f",
        &[],
    );
    let mut cache = RenderCache::new();
    let mut buf = Vec::new();
    let mut ptr = None;
    for (format, transparent) in [
        (PixelFormat::Rgba, false),
        (PixelFormat::Rgb, false),
        (PixelFormat::Gray, false),
        (PixelFormat::GrayAlpha, true),
        (PixelFormat::Rgba, true),
        (PixelFormat::Rgb, false),
    ] {
        let mut o = RenderOptions::default();
        o.scale = 1.37;
        o.format = format;
        o.transparent = transparent;
        let l = d.render_page_into(0, &o, &mut cache, &mut buf).unwrap();
        let want = d.render_page(0, &o).unwrap();
        assert_eq!(
            (l.width, l.height, l.stride, l.format),
            (want.width, want.height, want.stride, want.format)
        );
        assert_eq!(buf, want.data, "{format:?}");
        // The canvas is allocated by the first render and reused after.
        assert_eq!(*ptr.get_or_insert(buf.as_ptr()), buf.as_ptr());
    }
}

/// A page with what a window could draw differently from the whole page,
/// if it drew in its own coordinates (plan 3.2): a non-rectangular clip, a
/// soft mask from a shading, a group with a blend mode, a rotated image, a
/// stencil mask, a dashed stroke and a radial shading.
fn region_doc() -> Document {
    let rgb: String = (0..36u32)
        .map(|i| format!("{:02x}", (i * 53 + 17) % 256))
        .collect();
    // Line art: a gray image of hard black and white strokes, drawn reduced
    // (as scans are) and slightly rotated, so its samples step across many
    // pixels per row.
    let art: String = (0..197u32 * 131)
        .map(|i| {
            let (x, y) = (i % 197, i / 197);
            if (x * 7 + y * 3) % 23 < 4 || (x + 2 * y) % 31 == 0 {
                "00"
            } else {
                "ff"
            }
        })
        .collect();
    let content = format!(
        "q 10 5 m 90 12 l 70 45 l 20 40 l h W n /S sh Q \
         q /G gs 1 0 0 rg 5 5 90 40 re f Q \
         q 1 0.3 -0.3 1 30 8 cm 40 0 0 25 0 0 cm BI /W 4 /H 3 /CS /RGB /BPC 8 /F /AHx ID {rgb}> EI Q \
         q 0.5 0 0.5 rg 50 0 0 10 45 30 cm BI /W 8 /H 2 /IM true /F /AHx ID 0FF0> EI Q \
         q 0 0 1 RG 1.3 w [3 2] 0 d 5 45 m 95 3 l S Q \
         q /B gs /H Do Q q /B gs /F Do Q \
         q 60 2 30 20 re W n /R sh Q \
         q 0.99 0.07 -0.07 0.99 4 3 cm 41 0 0 27 0 0 cm BI /W 197 /H 131 /CS /G /BPC 8 /F /AHx ID {art}> EI Q"
    );
    let grey = "<</FunctionType 2 /Domain [0 1] /C0 [0 0 0] /C1 [1 1 1] /N 1>>";
    doc(
        "/Resources <</ExtGState <</G 5 0 R /B 8 0 R>> /Shading <</S 7 0 R /R 10 0 R>> /XObject <</F 9 0 R /H 11 0 R>>>>",
        &content,
        &[
            "<</Type /ExtGState /SMask <</S /Luminosity /G 6 0 R>>>>".to_string(),
            stream(
                "/Type /XObject /Subtype /Form /BBox [0 0 100 50] /Group <</S /Transparency /CS /DeviceGray>> /Resources <</Shading <</S 7 0 R>>>>",
                "/S sh",
            ),
            format!(
                "<</ShadingType 2 /ColorSpace /DeviceRGB /Coords [0 0 100 30] /Extend [true true] /Function {grey}>>"
            ),
            "<</Type /ExtGState /BM /Multiply /ca 0.7>>".to_string(),
            stream(
                "/Type /XObject /Subtype /Form /BBox [0 0 100 50] /Group <</S /Transparency /I true>>",
                "0 1 0 rg 30.3 10.4 40.2 30.1 re f 1 0 1 RG 0.7 w 2 2 m 98 47 l S",
            ),
            "<</ShadingType 3 /ColorSpace /DeviceRGB /Coords [75 12 0 75 12 12] /Function <</FunctionType 2 /Domain [0 1] /C0 [1 1 0] /C1 [0 0.5 1] /N 1>>>>".to_string(),
            // A group drawing a shading over a clip wider than most tiles,
            // then another group (9) in the buffer it leaves.
            stream(
                "/Type /XObject /Subtype /Form /BBox [0 0 100 50] /Group <</S /Transparency>> /Resources <</Shading <</R 10 0 R>>>>",
                "5 30 90 15 re W n /R sh",
            ),
        ],
    )
}

#[test]
fn region_is_exactly_that_part_of_the_page() {
    let d = region_doc();
    for scale in [1.0, 3.3, 0.7] {
        let mut o = RenderOptions::default();
        o.scale = scale;
        let full = d.render_page(0, &o).unwrap();
        assert!(ink(&full) > 50, "the page draws something");
        let (w, h) = (full.width, full.height);
        // Uneven tiles over the whole page, and some lone regions.
        let cuts = |n: u32| {
            let mut v = vec![0, n * 3 / 10 + 1, n * 7 / 10, n];
            v.dedup();
            v
        };
        let (xs, ys) = (cuts(w), cuts(h));
        let mut regions = Vec::new();
        for x in xs.windows(2) {
            for y in ys.windows(2) {
                regions.push([x[0], y[0], x[1] - x[0], y[1] - y[0]]);
            }
        }
        regions.extend([
            [w / 3, h / 4, w / 2, h / 3],
            [w - 1, h - 1, 1, 1],
            [0, 0, w, h],
            [7.min(w - 1), 0, 1, h],
        ]);
        for r in regions {
            o.region = Some(r);
            let tile = d.render_page(0, &o).unwrap();
            assert_eq!(
                (tile.width, tile.height, tile.stride),
                (r[2], r[3], r[2] as usize * 4)
            );
            for y in 0..r[3] as usize {
                let at = (r[1] as usize + y) * full.stride + r[0] as usize * 4;
                assert_eq!(
                    &tile.data[y * tile.stride..(y + 1) * tile.stride],
                    &full.data[at..at + tile.stride],
                    "scale {scale}, region {r:?}, row {y}"
                );
            }
        }
        o.region = None;
    }
    // Other formats convert the same pixels.
    let mut o = RenderOptions::default();
    o.scale = 2.0;
    o.format = PixelFormat::Rgb;
    let full = d.render_page(0, &o).unwrap();
    o.region = Some([20, 10, 50, 30]);
    let tile = d.render_page(0, &o).unwrap();
    for y in 0..30 {
        let at = (10 + y) * full.stride + 20 * 3;
        assert_eq!(&tile.data[y * 150..(y + 1) * 150], &full.data[at..at + 150]);
    }
    // A region must be a non-empty part of the page.
    for r in [
        [0, 0, 0, 10],
        [0, 0, 10, 0],
        [150, 0, 51, 10],
        [0, 90, 10, 11],
        [u32::MAX, 0, 2, 2],
    ] {
        o.region = Some(r);
        assert_eq!(
            d.render_page(0, &o).unwrap_err().kind,
            ErrorKind::InvalidArgument,
            "{r:?}"
        );
    }
}

// ---- colour: CalRGB, CalGray, intents, output intents (#119, D184) ---------

fn fixed(v: f64) -> [u8; 4] {
    ((v * 65536.0).round() as i32).to_be_bytes()
}

/// An ICC profile of class `mntr` with `tags` (signature, element bytes).
fn icc(space: &[u8; 4], pcs: &[u8; 4], tags: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
    let mut head = vec![0u8; 128];
    head[12..16].copy_from_slice(b"mntr");
    head[16..20].copy_from_slice(space);
    head[20..24].copy_from_slice(pcs);
    let mut table = (tags.len() as u32).to_be_bytes().to_vec();
    let mut body = Vec::new();
    let start = 128 + 4 + 12 * tags.len();
    for (sig, data) in tags {
        table.extend_from_slice(*sig);
        table.extend_from_slice(&((start + body.len()) as u32).to_be_bytes());
        table.extend_from_slice(&(data.len() as u32).to_be_bytes());
        body.extend_from_slice(data);
        while body.len() % 4 != 0 {
            body.push(0);
        }
    }
    [head, table, body].concat()
}

fn xyz_tag(v: [f64; 3]) -> Vec<u8> {
    [
        b"XYZ ".to_vec(),
        vec![0; 4],
        fixed(v[0]).to_vec(),
        fixed(v[1]).to_vec(),
        fixed(v[2]).to_vec(),
    ]
    .concat()
}

fn gamma_tag(g: f64) -> Vec<u8> {
    [
        b"curv".to_vec(),
        vec![0; 4],
        1u32.to_be_bytes().to_vec(),
        ((g * 256.0) as u16).to_be_bytes().to_vec(),
    ]
    .concat()
}

/// A gamma 2.2 RGB matrix profile (D50 primaries) whose media white point
/// is tinted, so that absolute colorimetric shows the paper's colour.
fn tinted_rgb_profile() -> Vec<u8> {
    icc(
        b"RGB ",
        b"XYZ ",
        &[
            (b"rXYZ", xyz_tag([0.4361, 0.2225, 0.0139])),
            (b"gXYZ", xyz_tag([0.3851, 0.7169, 0.0971])),
            (b"bXYZ", xyz_tag([0.1431, 0.0606, 0.7141])),
            (b"rTRC", gamma_tag(2.2)),
            (b"gTRC", gamma_tag(2.2)),
            (b"bTRC", gamma_tag(2.2)),
            (b"wtpt", xyz_tag([0.9, 0.95, 0.7])),
        ],
    )
}

/// A CMYK profile (`mft2`, 2-point grid, legacy Lab) where no ink is white
/// and any ink is `l_ink` (0x7F80 is L* 50).
fn cmyk_table(l_ink: u16) -> Vec<u8> {
    let mut t = b"mft2".to_vec();
    t.extend_from_slice(&[0; 4]);
    t.extend_from_slice(&[4, 3, 2, 0]);
    for i in 0..9 {
        t.extend_from_slice(&fixed(if i % 4 == 0 { 1.0 } else { 0.0 }));
    }
    t.extend_from_slice(&2u16.to_be_bytes());
    t.extend_from_slice(&2u16.to_be_bytes());
    let ramp = |t: &mut Vec<u8>| t.extend_from_slice(&[0, 0, 0xFF, 0xFF]);
    for _ in 0..4 {
        ramp(&mut t);
    }
    for corner in 0..16 {
        let l: u16 = if corner == 0 { 0xFF00 } else { l_ink };
        for v in [l, 0x8000, 0x8000] {
            t.extend_from_slice(&v.to_be_bytes());
        }
    }
    for _ in 0..3 {
        ramp(&mut t);
    }
    t
}

fn hex_stream(dict: &str, data: &[u8]) -> String {
    stream(&format!("{dict} /Filter /ASCIIHexDecode"), &hex(data))
}

#[test]
fn cal_gray_and_cal_rgb() {
    // CalGray: A^gamma is luminance, then sRGB's encoding. Gamma 1: 0.5 is
    // 188; gamma 2.2: 0.5 is 128.
    let d = doc(
        "/Resources <</ColorSpace <</G1 [/CalGray <</WhitePoint [0.9505 1 1.089] /Gamma 1>>] \
         /G2 [/CalGray <</WhitePoint [0.9505 1 1.089] /Gamma 2.2>>]>>>>",
        "/G1 cs 0.5 sc 0 0 10 10 re f /G2 cs 0.5 sc 10 0 10 10 re f",
        &[],
    );
    let p = render(&d);
    let a = px(&p, 5, 45);
    assert!(
        a[0].abs_diff(188) <= 1 && a[0] == a[1] && a[1] == a[2],
        "{a:?}"
    );
    let b = px(&p, 15, 45);
    assert!(b[0].abs_diff(128) <= 1 && b[0] == b[2], "{b:?}");

    // CalRGB with sRGB's primaries and white (D65): red stays red, and
    // mid-gray at gamma 2.2 is 128.
    let srgb = "/CalRGB <</WhitePoint [0.9505 1 1.089] /Gamma [2.2 2.2 2.2] \
                /Matrix [0.4124 0.2126 0.0193 0.3576 0.7152 0.1192 0.1805 0.0722 0.9505]>>";
    // D50 primaries and white: adapted to D65 (Bradford), white is white.
    let d50 = "/CalRGB <</WhitePoint [0.9642 1 0.8249] /Gamma [1.8 1.8 1.8] \
               /Matrix [0.4361 0.2225 0.0139 0.3851 0.7169 0.0971 0.1431 0.0606 0.7141]>>";
    let d = doc(
        &format!("/Resources <</ColorSpace <</A [{srgb}] /B [{d50}]>>>>"),
        "/A cs 1 0 0 sc 0 0 10 10 re f /A cs 0.5 0.5 0.5 sc 10 0 10 10 re f \
         /B cs 1 1 1 sc 20 0 10 10 re f /B cs 0.5 0.5 0.5 sc 30 0 10 10 re f \
         /B cs 1 0 0 sc 40 0 10 10 re f",
        &[],
    );
    let p = render(&d);
    assert_eq!(px(&p, 5, 45), [255, 0, 0, 255]);
    let g = px(&p, 15, 45);
    assert!(
        g[0].abs_diff(128) <= 1 && g[0] == g[1] && g[1] == g[2],
        "{g:?}"
    );
    let w = px(&p, 25, 45);
    assert!(w[0] >= 254 && w[1] >= 254 && w[2] >= 254, "{w:?}");
    let g = px(&p, 35, 45);
    assert!(g[0].abs_diff(146) <= 2 && g[0].abs_diff(g[2]) <= 1, "{g:?}");
    let r = px(&p, 45, 45);
    assert!(r[0] >= 254 && r[1] <= 1 && r[2] <= 1, "{r:?}");

    // Missing white point (required): treated as device RGB.
    let d = doc(
        "/Resources <</ColorSpace <</A [/CalRGB <</Gamma [1 1 1]>>]>>>>",
        "/A cs 0.5 0.5 0.5 sc 0 0 10 10 re f",
        &[],
    );
    assert_eq!(px(&render(&d), 5, 45), [128, 128, 128, 255]);

    // A CalRGB image goes through the same conversion.
    let d = doc(
        &format!("/Resources <</XObject <</I 5 0 R>> /ColorSpace <</A [{srgb}]>>>>"),
        "q 100 0 0 50 0 0 cm /I Do Q",
        &[stream(
            "/Type /XObject /Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 \
             /ColorSpace [/CalRGB <</WhitePoint [0.9505 1 1.089] /Gamma [1 1 1] \
             /Matrix [0.4124 0.2126 0.0193 0.3576 0.7152 0.1192 0.1805 0.0722 0.9505]>>] \
             /Filter /ASCIIHexDecode",
            "808080>",
        )],
    );
    // 0.502 linear is 188 in sRGB.
    let i = px(&render(&d), 50, 25);
    assert!(i[0].abs_diff(188) <= 2 && i[0] == i[1], "{i:?}");
}

#[test]
fn rendering_intents_choose_the_icc_table() {
    let profile = hex_stream("/N 3", &tinted_rgb_profile());
    let res = "/Resources <</ColorSpace <</P [/ICCBased 5 0 R]>> /ExtGState <</Abs <</RI /AbsoluteColorimetric>>>> \
               /XObject <</Plain 6 0 R /Abs 7 0 R>>>>";
    let img = |extra: &str| {
        stream(
            &format!(
                "/Type /XObject /Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 \
                 /ColorSpace [/ICCBased 5 0 R] /Filter /ASCIIHexDecode {extra}"
            ),
            "ffffff>",
        )
    };
    let d = doc(
        res,
        // Default (relative colorimetric): white. `ri`: the paper's tint,
        // which `gs /RI` restores to the initial state with Q.
        "/P cs 1 1 1 sc 0 0 10 10 re f \
         q /AbsoluteColorimetric ri 10 0 10 10 re f Q \
         q /Abs gs 20 0 10 10 re f Q \
         30 0 10 10 re f \
         q /Perceptual ri 40 0 10 10 re f Q \
         q 10 0 0 10 50 0 cm /Plain Do Q \
         q 10 0 0 10 60 0 cm /Abs Do Q \
         q /AbsoluteColorimetric ri 10 0 0 10 70 0 cm /Plain Do Q",
        &[profile, img(""), img("/Intent /AbsoluteColorimetric")],
    );
    let p = render(&d);
    let white = |x: u32| px(&p, x, 45);
    let tinted = |c: [u8; 4]| c[2] < 245 && c[2] + 8 < c[0] && c[3] == 255;
    for x in [5, 35, 45, 55] {
        let c = white(x);
        assert!(c[0] >= 253 && c[1] >= 253 && c[2] >= 253, "{x}: {c:?}");
    }
    for x in [15, 25, 65, 75] {
        assert!(tinted(white(x)), "{x}: {:?}", white(x));
    }
    // The tint is the media white point: XYZ (0.9, 0.95, 0.7) in sRGB.
    let c = white(15);
    assert!(
        c[0].abs_diff(247) <= 2 && c[1].abs_diff(250) <= 2 && c[2].abs_diff(235) <= 3,
        "{c:?}"
    );

    // An image drawn again under another intent isn't served from the cache.
    let again = doc(
        res,
        "q 10 0 0 10 0 0 cm /Plain Do Q q /AbsoluteColorimetric ri 10 0 0 10 10 0 cm /Plain Do Q",
        &[hex_stream("/N 3", &tinted_rgb_profile()), img(""), img("")],
    );
    let p = render(&again);
    assert!(px(&p, 5, 45)[2] >= 253);
    assert!(tinted(px(&p, 15, 45)));
}

#[test]
fn cmyk_tables_follow_the_intent_and_output_intents_apply() {
    // A2B0 (perceptual) makes any ink L* 50; A2B1 (relative) makes it L* 20.
    let profile = icc(
        b"CMYK",
        b"Lab ",
        &[(b"A2B0", cmyk_table(0x7F80)), (b"A2B1", cmyk_table(0x3300))],
    );
    let objs = vec![
        "<</Type /Catalog /Pages 2 0 R /OutputIntents [<</Type /OutputIntent /S /GTS_PDFX \
         /OutputConditionIdentifier (X) /DestOutputProfile 5 0 R>>]>>"
            .to_string(),
        "<</Type /Pages /Kids [3 0 R] /Count 1>>".to_string(),
        "<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 50] /Contents 4 0 R /Resources \
         <</ColorSpace <</D /DeviceCMYK /I [/ICCBased 5 0 R]>>>>>>"
            .to_string(),
        stream(
            "",
            // Device operators and names go through the output profile; the
            // initial intent is relative colorimetric.
            "0 0 0 1 k 0 0 10 10 re f \
             q /Perceptual ri 0 0 0 1 k 10 0 10 10 re f Q \
             /D cs 0 0 0 1 sc 20 0 10 10 re f \
             /I cs 0 0 0 1 sc 30 0 10 10 re f \
             q /Perceptual ri /I cs 0 0 0 1 sc 40 0 10 10 re f Q \
             0 0 0 0 k 50 0 10 10 re f",
        ),
        hex_stream("/N 4", &profile),
    ];
    let d = Document::open(build(&objs), OpenOptions::default()).unwrap();
    let p = render(&d);
    let level = |x: u32| px(&p, x, 45)[0];
    // L* 20 is about 49; L* 50 about 119.
    for x in [5, 25, 35] {
        assert!(level(x).abs_diff(49) <= 3, "{x}: {}", level(x));
    }
    for x in [15, 45] {
        assert!(level(x).abs_diff(119) <= 3, "{x}: {}", level(x));
    }
    assert!(level(55) >= 254);

    // Without the output intent, DeviceCMYK is pdf.js's polynomial (D71).
    let objs = vec![
        "<</Type /Catalog /Pages 2 0 R>>".to_string(),
        objs[1].clone(),
        objs[2].clone(),
        objs[3].clone(),
        objs[4].clone(),
    ];
    let d = Document::open(build(&objs), OpenOptions::default()).unwrap();
    let p = render(&d);
    assert_eq!(px(&p, 5, 45), [44, 46, 53, 255]);
}

// ---- stencil masks in patterns, Type 3 clips (#120, D185) -------------------

#[test]
fn stencil_masks_paint_through_patterns() {
    let cell = stream(
        "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 10 10] /XStep 10 /YStep 10 /Resources <<>>",
        "1 0 0 rg 0 0 10 10 re f",
    );
    let res = "/Resources <</Pattern <</P 5 0 R>> /XObject <</M 6 0 R>>>>";
    // An inline mask, left pixel painted: only that half shows the pattern.
    let d = doc(
        res,
        "/Pattern cs /P scn q 100 0 0 50 0 0 cm BI /W 2 /H 1 /IM true /F /AHx ID 40> EI Q",
        &[cell.clone(), String::new()],
    );
    let p = render(&d);
    assert_eq!(px(&p, 25, 25), [255, 0, 0, 255]);
    assert_eq!(px(&p, 75, 25), [255, 255, 255, 255]);
    // An image XObject mask, 2 × 2 with a diagonal painted (bit 0 paints).
    let mask = stream(
        "/Type /XObject /Subtype /Image /Width 2 /Height 2 /ImageMask true /BitsPerComponent 1 /Filter /ASCIIHexDecode",
        "40 80>",
    );
    let d = doc(
        res,
        "/Pattern cs /P scn q 100 0 0 50 0 0 cm /M Do Q",
        &[cell, mask],
    );
    let p = render(&d);
    assert_eq!(px(&p, 25, 12), [255, 0, 0, 255]); // top left
    assert_eq!(px(&p, 75, 12), [255, 255, 255, 255]); // top right
    assert_eq!(px(&p, 25, 37), [255, 255, 255, 255]); // bottom left
    assert_eq!(px(&p, 75, 37), [255, 0, 0, 255]); // bottom right
}

#[test]
fn type3_glyphs_add_their_shape_to_text_clips() {
    // Glyph a (`d1`, 12 × 14 pt at size 20): a rectangle; b (`d0`): red.
    // Mode 7 clips only; the blue box shows through the glyph shapes.
    let d = type3_doc("BT /T3 20 Tf 7 Tr 10 10 Td (ab) Tj ET 0 0 1 rg 0 0 100 50 re f");
    let p = render(&d);
    assert_eq!(px(&p, 15, 33), [0, 0, 255, 255]); // inside a
    assert_eq!(px(&p, 35, 33), [0, 0, 255, 255]); // inside b
    assert_eq!(px(&p, 25, 33), [255, 255, 255, 255]); // the gap
    assert_eq!(px(&p, 15, 10), [255, 255, 255, 255]); // above
    assert_eq!(px(&p, 80, 33), [255, 255, 255, 255]); // far right
    // Mode 4 fills and clips: a drawn in the fill colour, then more paint.
    let d = type3_doc("0 1 0 rg BT /T3 20 Tf 4 Tr 10 10 Td (a) Tj ET 0 0 1 rg 0 0 100 50 re f");
    let p = render(&d);
    assert_eq!(px(&p, 15, 33), [0, 0, 255, 255]);
    assert_eq!(px(&p, 50, 33), [255, 255, 255, 255]);
    // Without a clipping mode nothing clips.
    let d = type3_doc("BT /T3 20 Tf 10 10 Td (a) Tj ET 0 0 1 rg 0 0 100 50 re f");
    assert_eq!(px(&render(&d), 50, 33), [0, 0, 255, 255]);
}

#[test]
fn type3_stencil_glyphs_clip_to_their_pixels() {
    // A bitmap glyph: a 2 × 1 stencil whose left pixel is painted fills
    // the left half of the glyph square (1000 units, size 40).
    let res = "/Resources <</Font <</T3 5 0 R>>>>";
    let font = "<</Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] \
                /CharProcs <</a 6 0 R>> /Encoding <</Differences [97 /a]>> \
                /FirstChar 97 /LastChar 97 /Widths [1000]>>"
        .to_string();
    let a = stream(
        "",
        "1000 0 0 0 1000 1000 d1 q 1000 0 0 1000 0 0 cm BI /W 2 /H 1 /IM true /F /AHx ID 40> EI Q",
    );
    let d = doc(
        res,
        "BT /T3 40 Tf 7 Tr 10 5 Td (a) Tj ET 0 0 1 rg 0 0 100 50 re f",
        &[font, a],
    );
    let p = render(&d);
    assert_eq!(px(&p, 20, 25), [0, 0, 255, 255]); // painted pixel
    assert_eq!(px(&p, 40, 25), [255, 255, 255, 255]); // unpainted pixel
    assert_eq!(px(&p, 70, 25), [255, 255, 255, 255]); // beyond the glyph
}

// Group colour spaces, stage 1 (#121, D188). The CMYK values below are the
// colours DeviceCMYK's polynomial can't show nearer to the sRGB asked for,
// found by a brute-force search independent of the renderer.

/// A page with `group` as its `/Group` entry, a `content` stream, and
/// `extra` objects from 5.
fn group_doc(group: &str, content: &str, extra: &[String]) -> Document {
    doc(group, content, extra)
}

fn near(a: [u8; 4], b: [u8; 4], tol: u8) -> bool {
    a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= tol)
}

const CMYK_PAGE: &str = "/Group <</S /Transparency /CS /DeviceCMYK>>";

#[test]
fn a_cmyk_page_group_shows_rgb_as_cmyk_prints_it() {
    let green = "0 1 0 rg 0 0 100 50 re f";
    // The brightest green the polynomial prints is (22, 176, 78).
    let p = render(&group_doc(CMYK_PAGE, green, &[]));
    assert!(
        near(px(&p, 50, 25), [22, 176, 78, 255], 3),
        "{:?}",
        px(&p, 50, 25)
    );
    // The same page without the group, or with an RGB group, is unchanged.
    for g in [
        "",
        "/Group <</S /Transparency>>",
        "/Group <</S /Transparency /CS /DeviceRGB>>",
    ] {
        let p = render(&group_doc(g, green, &[]));
        assert_eq!(px(&p, 50, 25), [0, 255, 0, 255], "{g}");
    }
    // Paper, and colours CMYK can print, don't move.
    let p = render(&group_doc(CMYK_PAGE, "0.5 g 0 0 50 50 re f", &[]));
    assert_eq!(px(&p, 90, 25), [255, 255, 255, 255]);
    assert!(
        near(px(&p, 10, 25), [128, 128, 128, 255], 2),
        "{:?}",
        px(&p, 10, 25)
    );
}

#[test]
fn cmyk_fills_are_the_same_with_or_without_a_cmyk_group() {
    let content = "0.2 0.4 0.6 0.1 k 0 0 25 50 re f 1 0 0 0 k 25 0 25 50 re f \
                   0 1 1 0 k 50 0 25 50 re f 0 0 0 1 k 75 0 25 50 re f";
    let with = render(&group_doc(CMYK_PAGE, content, &[]));
    let without = render(&group_doc("", content, &[]));
    // Pure cyan sits on the gamut's edge, where the 17-point table's chord
    // is up to 3 levels off (D188).
    for x in [10, 35, 60, 90] {
        assert!(
            near(px(&with, x, 25), px(&without, x, 25), 4),
            "x {x}: {:?} vs {:?}",
            px(&with, x, 25),
            px(&without, x, 25)
        );
    }
}

#[test]
fn a_gray_page_group_turns_colours_gray() {
    let p = render(&group_doc(
        "/Group <</S /Transparency /CS /DeviceGray>>",
        "1 0 0 rg 0 0 50 50 re f 0 0 1 rg 50 0 50 50 re f",
        &[],
    ));
    // 0.3 R and 0.11 B, the luminosity a soft mask takes.
    assert_eq!(px(&p, 10, 25), [77, 77, 77, 255]);
    assert_eq!(px(&p, 80, 25), [28, 28, 28, 255]);
}

fn form_in_page(form_group: &str) -> Vec<String> {
    vec![stream(
        &format!(
            "/Type /XObject /Subtype /Form /BBox [0 0 50 50] /Group <</S /Transparency {form_group}>>"
        ),
        "0 1 0 rg 0 0 100 50 re f",
    )]
}

#[test]
fn an_isolated_form_group_is_shown_in_its_own_space_only() {
    let page = "/Resources <</XObject <</F 5 0 R>>>>";
    let content = "0 1 0 rg 60 0 40 50 re f /F Do";
    let p = render(&group_doc(
        page,
        content,
        &form_in_page("/I true /CS /DeviceCMYK"),
    ));
    // Inside the form (x < 50): what CMYK prints. Outside: the page's RGB.
    assert!(
        near(px(&p, 20, 25), [22, 176, 78, 255], 3),
        "{:?}",
        px(&p, 20, 25)
    );
    assert_eq!(px(&p, 80, 25), [0, 255, 0, 255]);
    // An isolated group in RGB changes nothing.
    let p = render(&group_doc(
        page,
        content,
        &form_in_page("/I true /CS /DeviceRGB"),
    ));
    assert_eq!(px(&p, 20, 25), [0, 255, 0, 255]);
}

#[test]
fn a_non_isolated_form_group_ignores_its_cs() {
    let page = "/Resources <</XObject <</F 5 0 R>>>>";
    let content = "0.5 0.2 0.1 rg 0 0 100 50 re f /F Do";
    let with = render(&group_doc(page, content, &form_in_page("/CS /DeviceCMYK")));
    let without = render(&group_doc(page, content, &form_in_page("")));
    assert_eq!(with.data, without.data);
    assert_eq!(px(&with, 20, 25), [0, 255, 0, 255]);
}

#[test]
fn blend_modes_in_a_cmyk_page_group_act_on_the_inks() {
    // 40 20 0 10 % ink and 0 50 60 0 %, Multiply: in CMYK the complements
    // multiply, so the inks add up to C 40, M 60, Y 60, K 10, which prints
    // as (150, 104, 94). Multiplying the two colours' sRGB gives (132, 102,
    // 86).
    let content = "0.4 0.2 0 0.1 k 0 0 60 50 re f /GS0 gs 0 0.5 0.6 0 k 40 0 60 50 re f";
    let p = render(&gs_doc("/BM /Multiply", "", content, &[]));
    assert!(
        near(px(&p, 50, 25), [132, 102, 86, 255], 3),
        "{:?}",
        px(&p, 50, 25)
    );
    let p = render(&group_doc(
        "/Resources <</ExtGState <</GS0 <</BM /Multiply>>>>>> /Group <</S /Transparency /CS /DeviceCMYK>>",
        content,
        &[],
    ));
    // The inks are worked back from the pixels, which can't tell the
    // inks of a clamped channel or a K apart, so a few levels may differ.
    assert!(
        near(px(&p, 50, 25), [150, 104, 94, 255], 3),
        "{:?}",
        px(&p, 50, 25)
    );
    // Where nothing overlaps, the fills are what they were.
    assert!(
        near(px(&p, 10, 25), [132, 176, 211, 255], 3),
        "{:?}",
        px(&p, 10, 25)
    );
    assert!(
        near(px(&p, 80, 25), [255, 148, 104, 255], 3),
        "{:?}",
        px(&p, 80, 25)
    );
}

#[test]
fn a_cmyk_group_on_a_transparent_page_leaves_clear_pixels_clear() {
    let d = group_doc(CMYK_PAGE, "0 1 0 rg 0 0 50 50 re f", &[]);
    let mut o = RenderOptions::default();
    o.transparent = true;
    let p = d.render_page(0, &o).unwrap();
    assert_eq!(px(&p, 80, 25), [0, 0, 0, 0]);
    assert!(
        near(px(&p, 10, 25), [22, 176, 78, 255], 3),
        "{:?}",
        px(&p, 10, 25)
    );
    // A half-transparent fill is projected too, keeping its alpha.
    let d = group_doc(
        "/Resources <</ExtGState <</GS0 <</ca 0.5>>>>>> /Group <</S /Transparency /CS /DeviceCMYK>>",
        "/GS0 gs 0 1 0 rg 0 0 50 50 re f",
        &[],
    );
    let p = d.render_page(0, &o).unwrap();
    let q = px(&p, 10, 25);
    assert!(
        q[3].abs_diff(128) <= 1 && q[1] > 150 && q[1] < 190 && q[0] < 40,
        "{q:?}"
    );
}

#[test]
fn a_region_of_a_cmyk_group_page_is_that_part_of_the_page() {
    let form = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 100 50] /Group <</S /Transparency /I true /CS /DeviceCMYK>> /Resources <</ExtGState <</M <</BM /Multiply>>>>>>",
        "/M gs 0 1 0 rg 10 5 50 30 re f 0.3 0.1 1 0 k 40 20 50 25 re f",
    );
    let d = group_doc(
        "/Resources <</ExtGState <</M <</BM /Screen /ca 0.8>>>> /XObject <</F 5 0 R>>>> /Group <</S /Transparency /CS /DeviceCMYK>>",
        "0 0 1 rg 0 0 60 50 re f /M gs 1 0 0 rg 30 10 60 30 re f /F Do",
        &[form],
    );
    let mut o = RenderOptions::default();
    o.scale = 2.0;
    let full = d.render_page(0, &o).unwrap();
    for r in [
        [0, 0, 200, 100],
        [33, 17, 77, 61],
        [150, 0, 50, 100],
        [90, 40, 1, 1],
    ] {
        o.region = Some(r);
        let tile = d.render_page(0, &o).unwrap();
        for y in 0..r[3] as usize {
            let at = (r[1] as usize + y) * full.stride + r[0] as usize * 4;
            assert_eq!(
                &tile.data[y * tile.stride..(y + 1) * tile.stride],
                &full.data[at..at + tile.stride],
                "region {r:?}, row {y}"
            );
        }
    }
}

// Knockout groups, transfer functions, and group blends (#121, D196). The
// pages are in tests/corpus/generated (scripts/gen-corpus.py transparency):
// a row of 100 × 100 pt panels, whose values below follow from ISO 32000-2
// §11.3.6 (compositing) and §11.4.6.2 (knockout groups).

/// The pixel at `x` in panel `panel` of a fixture page, half way up.
fn panel_px(p: &Pixmap, panel: u32, x: u32) -> [u8; 4] {
    px(p, panel * 100 + x, 50)
}

fn fixture(name: &str) -> Pixmap {
    render(&corpus(name))
}

/// Two half-transparent rectangles over a green (51, 204, 51) band: red
/// (x 10–60) then blue (x 40.5–90.5; column 40 is half covered), both at
/// opacity 0.5.
#[test]
fn knockout_groups_composite_each_object_with_the_initial_backdrop() {
    let p = fixture("transparency-knockout.pdf");
    let at = |panel, x| panel_px(&p, panel, x);
    // Outside the groups: the band.
    for panel in 0..7 {
        assert_eq!(at(panel, 5), [51, 204, 51, 255], "panel {panel}");
    }
    // A, not a knockout group: the blue is over the red. Group colour
    // 0.5 B + 0.25 R at alpha 0.75, over the band.
    assert!(near(at(0, 25), [153, 102, 26, 255], 1), "{:?}", at(0, 25));
    assert!(near(at(0, 50), [77, 51, 140, 255], 1), "{:?}", at(0, 50));
    assert!(near(at(0, 75), [25, 102, 153, 255], 1), "{:?}", at(0, 75));
    // B (isolated) and C (not): where the blue overlaps the red it replaces
    // it, so the overlap is the blue alone over the band; at the half
    // covered column the two results are mixed half and half: (153, 102,
    // 26) and (25, 102, 153) give (89, 102, 89).
    for panel in [1, 2] {
        assert!(
            near(at(panel, 25), [153, 102, 26, 255], 1),
            "{panel} {:?}",
            at(panel, 25)
        );
        assert!(
            near(at(panel, 40), [89, 102, 89, 255], 1),
            "{panel} {:?}",
            at(panel, 40)
        );
        assert!(
            near(at(panel, 50), [25, 102, 153, 255], 1),
            "{panel} {:?}",
            at(panel, 50)
        );
        assert!(
            near(at(panel, 75), [25, 102, 153, 255], 1),
            "{panel} {:?}",
            at(panel, 75)
        );
    }
    // D and E: the blue in Multiply. Its backdrop is the group's initial
    // one: the green band in the non-isolated D, which gives Multiply(green,
    // blue) = (0, 0, 51) at half opacity over the band: (26, 102, 51). The
    // isolated E has nothing to multiply with, so its blue is plain.
    assert!(near(at(3, 25), [153, 102, 26, 255], 1), "{:?}", at(3, 25));
    assert!(near(at(3, 50), [26, 102, 51, 255], 1), "{:?}", at(3, 50));
    assert!(near(at(3, 40), [89, 102, 39, 255], 1), "{:?}", at(3, 40));
    assert!(near(at(4, 50), [25, 102, 153, 255], 1), "{:?}", at(4, 50));
    assert!(near(at(4, 75), [25, 102, 153, 255], 1), "{:?}", at(4, 75));
    // F and G: the blue comes from a nested group, one element: it knocks
    // the red (opaque here) out whether its own content is opaque (F) or
    // at half opacity (G), at half opacity over the band either way. The
    // half covered column mixes the opaque red and that blue.
    for panel in [5, 6] {
        assert!(
            near(at(panel, 25), [255, 0, 0, 255], 1),
            "{panel} {:?}",
            at(panel, 25)
        );
        assert!(
            near(at(panel, 50), [25, 102, 153, 255], 1),
            "{panel} {:?}",
            at(panel, 50)
        );
        assert!(
            near(at(panel, 40), [140, 51, 77, 255], 2),
            "{panel} {:?}",
            at(panel, 40)
        );
    }
}

/// Objects of every kind are elements of a knockout group: where one
/// covers an earlier object, the result is what it alone gives.
#[test]
fn every_kind_of_object_knocks_out_in_a_knockout_group() {
    let img = stream(
        "/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /AHx",
        &hex(&[0, 0, 255]),
    );
    let shading = "<</ShadingType 2 /ColorSpace /DeviceRGB /Coords [0 0 100 0] \
                   /Function <</FunctionType 2 /Domain [0 1] /C0 [0 0 1] /C1 [0 0 1] /N 1>>>>";
    let build = |group: &str, content: &str| {
        let form = stream(
            &format!(
                "/Type /XObject /Subtype /Form /BBox [0 0 100 50] /Group <</S /Transparency /I true {group}>> \
                 /Resources <</ExtGState <</H <</ca 0.5 /CA 0.5>>>> /XObject <</Im 7 0 R>> /Shading <</Sh 8 0 R>> \
                 /Font <</T3 9 0 R>>>>"
            ),
            content,
        );
        doc(
            "/Resources <</XObject <</F 5 0 R>>>>",
            "1 0.8 0 rg 0 0 100 50 re f /F Do",
            &[
                form.clone(),
                form,
                img.clone(),
                shading.to_string(),
                "<</Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] \
                 /CharProcs <</a 10 0 R>> /Encoding <</Differences [97 /a]>> \
                 /FirstChar 97 /LastChar 97 /Widths [1000]>>"
                    .to_string(),
                stream("", "1000 0 0 0 1000 1000 d1 0 0 1000 1000 re f"),
            ],
        )
    };
    let base = "/H gs 1 0 0 rg 0 0 100 50 re f";
    for element in [
        "0 0 1 rg 20 5 60 40 re f",
        "0 0 1 RG 20 w 10 25 m 90 25 l S",
        "0 0 1 rg 0 0 1 RG 20 w 10 25 m 90 25 l B",
        "q 80 0 0 40 10 5 cm /Im Do Q",
        "q 80 0 0 40 10 5 cm BI /W 1 /H 1 /CS /RGB /BPC 8 /F /AHx ID 0000ff> EI Q",
        "/Sh sh",
        "0 0 1 rg BT /T3 60 Tf 20 5 Td (a) Tj ET",
    ] {
        let alone = render(&build("/K true", &format!("/H gs {element}")));
        let over = render(&build("/K true", &format!("{base} /H gs {element}")));
        let plain = render(&build("", &format!("{base} /H gs {element}")));
        // Under the element, the red is gone: the blue is at half opacity
        // over the page's orange.
        assert_eq!(px(&over, 50, 25), px(&alone, 50, 25), "{element}");
        assert!(
            near(px(&over, 50, 25), [128, 102, 128, 255], 1),
            "{element}: {:?}",
            px(&over, 50, 25)
        );
        // A group that isn't a knockout group has the red show through.
        assert_ne!(px(&plain, 50, 25), px(&alone, 50, 25), "{element}");
    }
}

/// An element clipped to part of the group knocks out only there, and the
/// clip's anti-aliased edge is its shape: the half covered column mixes
/// the element with what the group held.
#[test]
fn a_clipped_element_knocks_out_only_inside_its_clip() {
    let form = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 100 50] /Group <</S /Transparency /I true /K true>> \
         /Resources <</ExtGState <</A <</ca 0.5>>>>>>",
        // Red at half opacity everywhere, then blue at half opacity
        // clipped to x 40.5–60.
        "/A gs 1 0 0 rg 0 0 100 50 re f q 40.5 0 19.5 50 re W n 0 0 1 rg 0 0 100 50 re f Q",
    );
    let p = render(&doc(
        "/Resources <</XObject <</F 5 0 R>>>>",
        "/F Do",
        &[form],
    ));
    let at = |x| px(&p, x, 25);
    // Outside the clip: red at half opacity over white. Inside: the blue
    // alone, at half opacity. At column 40, half of each, so the group
    // holds (63.75, 0, 63.75) at alpha 0.5.
    assert!(near(at(10), [255, 128, 128, 255], 1), "{:?}", at(10));
    assert!(near(at(70), [255, 128, 128, 255], 1), "{:?}", at(70));
    assert!(near(at(50), [128, 128, 255, 255], 1), "{:?}", at(50));
    assert!(near(at(40), [191, 128, 191, 255], 1), "{:?}", at(40));
}

/// A soft mask's `/TR` is one function or `/Identity` (§11.6.5.2, Table
/// 144): the levels 0.25 and 0.75 over red, untouched, inverted, through
/// `/Identity` and through a threshold.
#[test]
fn soft_mask_transfer_functions() {
    let p = fixture("transparency-smask-tr.pdf");
    let at = |panel, x| panel_px(&p, panel, x);
    // Level v lets v of the red through over white: 255 − v in G and B.
    for (panel, left, right) in [
        (0, [255, 191, 191, 255], [255, 64, 64, 255]),
        (1, [255, 64, 64, 255], [255, 191, 191, 255]),
        (2, [255, 191, 191, 255], [255, 64, 64, 255]),
        (3, [255, 255, 255, 255], [255, 0, 0, 255]),
    ] {
        assert!(near(at(panel, 25), left, 1), "{panel} {:?}", at(panel, 25));
        assert!(near(at(panel, 75), right, 1), "{panel} {:?}", at(panel, 75));
    }
}

/// Four fills through soft masks that draw one group the same way and
/// differ in `/BC` or `/TR` (D207): with the group, the matrix and the area
/// the same, the group is drawn once and each mask applies its own `/TR` to
/// the levels. `groups` gives each mask's group object (5–8 are copies of
/// one group, 9 and 10 two transfer functions).
fn shared_group_doc(groups: [u32; 4]) -> Document {
    let [g0, g1, g2, g3] = groups.map(|g| format!("{g} 0 R"));
    let group = |_: u32| {
        stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 100 50] /Group <</S /Transparency /CS /DeviceGray>>",
            "0.1 g 0 0 25 50 re f 0.4 g 25 0 25 50 re f 0.7 g 50 0 25 50 re f 1 g 75 0 25 50 re f \
             0.55 g 10.3 5.2 30.7 20.1 re f 0.3 g 60.5 30.25 20.5 10.5 re f",
        )
    };
    let extra = [
        group(5),
        group(6),
        group(7),
        group(8),
        stream(
            "/FunctionType 4 /Domain [0 1] /Range [0 1]",
            "{ 0.5 gt { 1 } { 0 } ifelse }",
        ),
        "<</FunctionType 2 /Domain [0 1] /C0 [1] /C1 [0] /N 2>>".to_string(),
    ];
    let res = format!(
        "/Resources <</ExtGState <<\
         /A <</SMask <</S /Luminosity /G {g0} /TR 9 0 R>>>> \
         /B <</SMask <</S /Luminosity /G {g1} /TR 10 0 R>>>> \
         /C <</SMask <</S /Luminosity /G {g2}>>>> \
         /D <</SMask <</S /Luminosity /G {g3} /TR <</FunctionType 2 /Domain [0 1] /C0 [1] /C1 [0] /N 1>> >>>> \
         >>>>"
    );
    doc(
        &res,
        "/A gs 1 0 0 rg 0 0 100 50 re f /B gs 0 0 1 rg 0 0 100 50 re f \
         /C gs 0 0.6 0 rg 0 0 100 50 re f /D gs 0.9 0.9 0 rg 0 0 100 50 re f \
         /A gs 0.3 0.3 0.3 rg 7.3 3.1 80.2 41.9 re f /B gs 1 0 1 rg 7.3 3.1 80.2 41.9 re f",
        &extra,
    )
}

#[test]
fn soft_masks_sharing_a_group_draw_as_if_each_drew_its_own() {
    for scale in [1.0, 2.3] {
        let mut opts = RenderOptions::default();
        opts.scale = scale;
        let shared = shared_group_doc([5, 5, 5, 5])
            .render_page(0, &opts)
            .unwrap();
        let own = shared_group_doc([5, 6, 7, 8])
            .render_page(0, &opts)
            .unwrap();
        assert_eq!(shared.data, own.data, "scale {scale}");
        // Not a blank page, and the transfer functions were told apart:
        // the same four fills through one function don't look alike.
        let white = shared.data.iter().filter(|&&v| v == 255).count();
        assert!(white < shared.data.len() / 2, "scale {scale}");
        let mut seen: Vec<[u8; 4]> = (0..4)
            .map(|i| px(&shared, (i * 25 + 12) as u32 * scale as u32, 40))
            .collect();
        seen.dedup();
        assert!(seen.len() > 2, "scale {scale}: {seen:?}");
    }
}

#[test]
fn soft_masks_with_one_transfer_function_object_share_its_levels() {
    // One `/TR` object used by masks of two different groups and the
    // objects given twice: the same pixels as three separate functions.
    let build = |tr: [&str; 3]| {
        let g = stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 100 50] /Group <</S /Transparency /CS /DeviceGray>>",
            "0.2 g 0 0 50 50 re f 0.8 g 50 0 50 50 re f",
        );
        let h = stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 100 50] /Group <</S /Transparency /CS /DeviceGray>>",
            "0.6 g 0 0 50 50 re f 0.1 g 50 0 50 50 re f",
        );
        let f = || {
            stream(
                "/FunctionType 4 /Domain [0 1] /Range [0 1]",
                "{ dup 0.5 gt { pop 1 } { 2 mul } ifelse }",
            )
        };
        let extra = [g, h, f(), f(), f()];
        let res = format!(
            "/Resources <</ExtGState <</A <</SMask <</S /Luminosity /G 5 0 R /TR {}>>>> \
             /B <</SMask <</S /Luminosity /G 6 0 R /TR {}>>>> \
             /C <</SMask <</S /Luminosity /G 5 0 R /TR {}>>>>>>>>",
            tr[0], tr[1], tr[2]
        );
        render(&doc(
            &res,
            "/A gs 1 0 0 rg 0 0 100 50 re f /B gs 0 0 1 rg 0 0 100 50 re f /C gs 0 1 0 rg 0 0 100 50 re f",
            &extra,
        ))
    };
    let one = build(["7 0 R", "7 0 R", "7 0 R"]);
    let three = build(["7 0 R", "8 0 R", "9 0 R"]);
    assert_eq!(one.data, three.data);
    assert_ne!(px(&one, 25, 25), [255, 255, 255, 255]);
}

/// The graphics state's transfer functions (`/TR`, `/TR2`) are not applied
/// (D196): they are an output device's adjustment, and MuPDF ignores them.
#[test]
fn graphics_state_transfer_functions_are_not_applied() {
    let inv = "<</FunctionType 2 /Domain [0 1] /C0 [1] /C1 [0] /N 1>>";
    let content = "/GS0 gs 0.25 0.5 0.75 rg 0 0 100 50 re f 0 1 1 0 k 50 0 50 50 re f";
    let plain = render(&gs_doc("", "", content, &[]));
    for gs in [
        format!("/TR {inv}"),
        format!("/TR2 {inv}"),
        format!("/TR [{inv} {inv} {inv} {inv}]"),
        format!("/TR {inv} /TR2 /Default"),
        "/TR /Identity".to_string(),
    ] {
        let p = render(&gs_doc(&gs, "", content, &[]));
        assert_eq!(p.data, plain.data, "{gs}");
    }
}

/// A non-isolated group composited at a partial opacity mixes the backdrop
/// and the group in the page group's own space (§11.3.6, D196): half a
/// yellow page and half a magenta group is (0, 0.5, 0.5, 0) of ink, the
/// colour that fill prints. Mixing the two colours as sRGB, as the group
/// was composited before, is 13 levels off in one channel.
#[test]
fn a_non_isolated_group_mixes_in_the_group_space() {
    let form = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 100 50] /Group <</S /Transparency /CS /DeviceCMYK>>",
        "0 1 0 0 k 0 0 100 50 re f",
    );
    let res = "/Resources <</XObject <</F 5 0 R>> /ExtGState <</H <</ca 0.5>>>>>> /Group <</S /Transparency /CS /DeviceCMYK>>";
    let mixed = render(&group_doc(
        res,
        "0 0 1 0 k 0 0 100 50 re f /H gs /F Do",
        &[form],
    ));
    let direct = render(&group_doc(CMYK_PAGE, "0 0.5 0.5 0 k 0 0 100 50 re f", &[]));
    assert!(
        near(px(&mixed, 50, 25), px(&direct, 50, 25), 3),
        "{:?} against {:?}",
        px(&mixed, 50, 25),
        px(&direct, 50, 25)
    );
    // The same group in an RGB page is the plain sRGB mix.
    let rgb = render(&group_doc(
        "/Resources <</XObject <</F 5 0 R>> /ExtGState <</H <</ca 0.5>>>>>>",
        "1 1 0 rg 0 0 100 50 re f /H gs /F Do",
        &[stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 100 50] /Group <</S /Transparency>>",
            "1 0 0 rg 0 0 100 50 re f",
        )],
    ));
    assert!(near(px(&rgb, 50, 25), [255, 128, 0, 255], 1));
}

/// A region of a knockout page, and of a CMYK page with a non-isolated
/// group at partial opacity, is exactly that part of the whole page's
/// render (D196): the element layers and the ink-space mix read a window.
#[test]
fn a_region_of_a_knockout_or_mixing_page_is_that_part_of_the_page() {
    let mix = group_doc(
        "/Resources <</XObject <</F 5 0 R>> /ExtGState <</H <</ca 0.5>>>>>> /Group <</S /Transparency /CS /DeviceCMYK>>",
        "0 0 1 0 k 0 0 100 50 re f /H gs /F Do",
        &[stream(
            "/Type /XObject /Subtype /Form /BBox [10 5 90 45] /Group <</S /Transparency /CS /DeviceCMYK>>",
            "0 1 0 0 k 0 0 60 30 re f 1 0 0 0 k 40 20 60 30 re f",
        )],
    );
    for d in [corpus("transparency-knockout.pdf"), mix] {
        let mut o = RenderOptions::default();
        o.scale = 1.3;
        let full = d.render_page(0, &o).unwrap();
        let (w, h) = (full.width, full.height);
        for r in [
            [w / 5, h / 6, w / 3, h / 2],
            [0, 0, w / 2 + 1, h],
            [w - 40, 3, 40, h - 3],
        ] {
            o.region = Some(r);
            let tile = d.render_page(0, &o).unwrap();
            for y in 0..r[3] as usize {
                let at = (r[1] as usize + y) * full.stride + r[0] as usize * 4;
                assert_eq!(
                    &tile.data[y * tile.stride..(y + 1) * tile.stride],
                    &full.data[at..at + tile.stride],
                    "region {r:?}, row {y}"
                );
            }
        }
    }
}

/// D231: a `Tf` naming a font that isn't in `/Resources /Font` draws (and
/// extracts) as Helvetica instead of drawing nothing.
#[test]
fn missing_font_resource_draws_helvetica() {
    let content = "BT /F1 12 Tf 10 20 Td (Page 1) Tj ET";
    for page in [
        "/Resources <<>>",
        "/Resources <</Font <</F1 7 0 R>>>>",
        "/Resources <</Font <</F1 5 0 R>>>>",
    ] {
        let d = doc(page, content, &["<</Foo 1>>".to_string()]);
        let p = render(&d);
        // The text sits in x 10..50, y (from the top) 21..40 of 100×50.
        let mut inked = 0;
        for y in 0..50 {
            for x in 0..100 {
                if px(&p, x, y)[0] < 128 {
                    assert!(
                        (8..60).contains(&x) && (15..45).contains(&y),
                        "{page}: ink at {x},{y}"
                    );
                    inked += 1;
                }
            }
        }
        assert!(inked > 20, "{page}: only {inked} dark pixels");
        let text = d
            .page_text(0, &quire_pdf::TextOptions::default())
            .unwrap()
            .text();
        assert!(text.contains("Page 1"), "{page}: extracted {text:?}");
    }
}

// ---- CCITT size (#300) -----------------------------------------------------

/// An 8x8 image with its own fax `/Columns` and `/Rows` and no usable data,
/// so every row decodes white, which `/BlackIs1` shows black: left of a red
/// box outside it.
fn fax_page(columns: u64, rows: u64) -> Pixmap {
    let image = stream(
        &format!(
            "/Type /XObject /Subtype /Image /Width 8 /Height 8 /BitsPerComponent 1 \
             /ColorSpace /DeviceGray /Filter /CCITTFaxDecode /DecodeParms \
             <</K -1 /BlackIs1 true /Columns {columns} /Rows {rows}>>"
        ),
        "",
    );
    let d = doc(
        "/Resources <</XObject <</I 5 0 R>>>>",
        "q 40 0 0 40 5 5 cm /I Do Q 1 0 0 rg 60 10 30 30 re f",
        &[image],
    );
    render(&d)
}

#[test]
fn huge_fax_image_is_skipped() {
    // An ordinary size draws.
    let p = fax_page(8, 8);
    assert_eq!(px(&p, 25, 25), [0, 0, 0, 255]);
    assert_eq!(px(&p, 75, 25), [255, 0, 0, 255]);
    // Over the pixel cap: just over it, about 2 GB of rows, and more than
    // can be allocated (which aborted the process).
    for rows in [257, 16_000, 1 << 45] {
        let p = fax_page(1 << 20, rows);
        assert_eq!(px(&p, 25, 25), [255, 255, 255, 255], "{rows} rows");
        assert_eq!(px(&p, 75, 25), [255, 0, 0, 255], "{rows} rows");
    }
}

#[test]
fn group_4_fax_image_draws() {
    // 32x16 at twice its size: black right of a diagonal from x 8 to 23.
    let d = corpus("ccitt-g4.pdf");
    let p = render(&d);
    assert_eq!((p.width, p.height), (64, 32));
    for (x, y, v) in [
        (2, 2, 255),
        (13, 1, 255),
        (19, 1, 0),
        (61, 1, 0),
        (43, 30, 255),
        (49, 30, 0),
    ] {
        assert_eq!(px(&p, x, y), [v, v, v, 255], "at {x},{y}");
    }
}

/// D294: a CBZ opened again has the pages at their sizes in points, and
/// holds the pixels a render gives. A PNG says its resolution in whole
/// pixels per metre, so at 72 dpi a size can be off by 1 part in 6,000.
#[test]
fn cbz_opens_again_at_the_same_page_sizes() {
    let page = |extra: &str| format!("<</Type /Page /Parent 2 0 R {extra} /Contents 6 0 R>>");
    let objs = [
        "<</Type /Catalog /Pages 2 0 R>>".to_string(),
        "<</Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3>>".to_string(),
        page("/MediaBox [0 0 200 300]"),
        page("/MediaBox [0 0 250 120] /Rotate 90"),
        page("/MediaBox [0 0 150.5 99.25]"),
        stream("", "1 0 0 rg 10 10 60 40 re f"),
    ];
    let d = Document::open(build(&objs), OpenOptions::default()).unwrap();
    for (scale, dpi, format) in [
        (1.0, None, PixelFormat::Rgb),
        (2.0, None, PixelFormat::Gray),
        (1.0, Some(150.0), PixelFormat::Rgb),
        (0.75, None, PixelFormat::Rgb),
    ] {
        let mut o = RenderOptions::default();
        o.scale = scale;
        o.dpi = dpi;
        o.format = format;
        let order = [2, 0, 1];
        let cbz = d.render_cbz(&order, &o, None).unwrap();
        let back = quire_pdf::formats::open(cbz, OpenOptions::default()).unwrap();
        let pages = back.pages().unwrap();
        assert_eq!(pages.len(), 3);
        for (i, (&from, p)) in order.iter().zip(&pages).enumerate() {
            let (was, is) = (d.page_info(from).unwrap(), back.page_info(i).unwrap());
            assert!(
                (was.width - is.width).abs() < 0.05 && (was.height - is.height).abs() < 0.05,
                "scale {scale} dpi {dpi:?} page {from}: {} × {} → {} × {}",
                was.width,
                was.height,
                is.width,
                is.height
            );
            let Some(quire_pdf::Object::Dict(res)) = p.dict.get(b"Resources") else {
                panic!("resources")
            };
            let Some(quire_pdf::Object::Dict(xo)) = res.get(b"XObject") else {
                panic!("xobject")
            };
            let im = back.resolve(xo.get(b"Im0").unwrap()).unwrap();
            let quire_pdf::Object::Stream(s) = im else {
                panic!("stream")
            };
            let want = d.render_page(from, &o).unwrap();
            assert_eq!(
                back.decoded(s).unwrap(),
                want.data,
                "scale {scale} page {from}"
            );
        }
    }
}
