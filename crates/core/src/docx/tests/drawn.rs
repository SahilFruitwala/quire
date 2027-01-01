//! The drawing read back from the SVG: its lines are those `render/lines.rs`
//! finds.

use super::super::drawing::{self, Kind};
use super::*;
use crate::render::vector::VectorOptions;

fn read_back(doc: &Document) -> (String, crate::tables::Ruled) {
    let svg = doc
        .render_page_svg(
            0,
            &VectorOptions {
                annotations: false,
                raster_dpi: 1.0,
                ..VectorOptions::default()
            },
        )
        .unwrap();
    (svg, doc.ruled_lines(0).unwrap())
}

fn same_lines(doc: &Document) {
    let (svg, expected) = read_back(doc);
    let found = drawing::read(&svg).ruled;
    assert!(!expected.h.is_empty() || !expected.edges_h.is_empty());
    assert_eq!(format!("{found:?}"), format!("{expected:?}"));
}

#[test]
fn strokes_and_filled_boxes() {
    same_lines(&page(|d| {
        line(d, 40.0, 100.0, 300.0, 100.0);
        line(d, 40.0, 100.0, 40.0, 200.0);
        d.line_width(3.0);
        d.rect(60.0, 120.0, 100.0, 40.0).stroke();
        d.rect(60.0, 220.0, 100.0, 0.8).fill(FillRule::NonZero);
        fill(d, 200.0, 220.0, 100.0, 40.0, (0.8, 0.8, 0.8));
        fill(d, 200.0, 300.0, 100.0, 40.0, (1.0, 1.0, 1.0));
        d.move_to(50.0, 400.0)
            .curve_to(80.0, 380.0, 120.0, 420.0, 150.0, 400.0)
            .stroke();
        d.move_to(10.0, 450.0)
            .line_to(100.0, 450.0)
            .line_to(100.0, 480.0)
            .close()
            .fill_stroke(FillRule::EvenOdd);
    }));
}

#[test]
fn transforms_clips_and_groups() {
    same_lines(&page(|d| {
        d.save();
        d.transform([2.0, 0.0, 0.0, 1.5, 10.0, 20.0]);
        line(d, 10.0, 50.0, 100.0, 50.0);
        d.rect(10.0, 60.0, 50.0, 30.0).stroke();
        d.restore();
        d.save();
        d.rect(50.0, 200.0, 100.0, 100.0).clip(FillRule::NonZero);
        line(d, 0.0, 250.0, 400.0, 250.0);
        line(d, 100.0, 0.0, 100.0, 500.0);
        fill(d, 0.0, 260.0, 400.0, 30.0, (0.5, 0.5, 0.9));
        d.restore();
        d.save();
        d.opacity(0.5, 0.5);
        line(d, 40.0, 400.0, 300.0, 400.0);
        d.restore();
        d.dash(&[4.0, 2.0], 0.0);
        line(d, 40.0, 420.0, 300.0, 420.0);
    }));
}

#[test]
fn shapes_and_images_are_placed() {
    let doc = page(|d| {
        fill(d, 20.0, 30.0, 100.0, 50.0, (1.0, 0.0, 0.0));
        d.rect(150.0, 30.0, 100.0, 50.0).stroke();
        image(d, 40.0, 200.0, 80.0, 60.0, 90);
        say(d, 40.0, 400.0, "glyphs");
    });
    let (svg, _) = read_back(&doc);
    let found = drawing::read(&svg);
    let red = found
        .shapes
        .iter()
        .find(|s| s.fill == Some(0xff0000))
        .unwrap();
    assert_eq!(red.kind, Kind::Rect);
    for (a, b) in red.bbox.iter().zip([20.0, 30.0, 120.0, 80.0]) {
        assert!((a - b).abs() < 0.01, "{:?}", red.bbox);
    }
    assert_eq!(found.images.len(), 1);
    let picture = found.images[0];
    assert!(picture.upright && picture.plain);
    for (a, b) in picture.bbox.iter().zip([40.0, 200.0, 120.0, 260.0]) {
        assert!((a - b).abs() < 0.01, "{:?}", picture.bbox);
    }
    assert_eq!(&found.png(picture.id).unwrap()[..4], b"\x89PNG");
    assert!(found.glyphs.fill_near(40.0, 400.0, 1.0).is_some());
}

#[test]
fn broken_svg_is_read_as_far_as_it_goes() {
    let doc = page(|d| {
        line(d, 40.0, 100.0, 300.0, 100.0);
        image(d, 40.0, 200.0, 80.0, 60.0, 90);
        say(d, 40.0, 400.0, "glyphs");
    });
    let (svg, _) = read_back(&doc);
    for end in (0..svg.len()).step_by(7) {
        if let Some(cut) = svg.get(..end) {
            drawing::read(cut);
        }
    }
    for bad in [
        "",
        "<svg",
        "<svg viewBox=\"0 0 NaN inf\"><path d=\"M 1e999 0 L nan 5\"/></svg>",
        "<svg viewBox=\"0 0 10 10\"><g><g><g></g></g></g></g></g><path d=\"Z C Q\" stroke=\"#zzz\"/>",
        "<svg viewBox=\"0 0 10 10\"><use xlink:href=\"#i9\" transform=\"matrix(0 0 0 0 0 0)\"/><path",
        "<svg viewBox=\"0 0 10 10\"><image id=\"i1\" width=\"-1\" xlink:href=\"data:image/png;base64,!!!\"/>",
    ] {
        drawing::read(bad);
    }
    let deep = format!("<svg viewBox=\"0 0 10 10\">{}", "<g>".repeat(100_000));
    drawing::read(&deep);
}

#[test]
fn a_scan_laid_over_its_text_layer_shows_the_text_once() {
    let doc = page(|d| {
        say(d, 40.0, 100.0, "Words under the scan.");
        image(d, 0.0, 0.0, W, H, 200);
    });
    // Flowing or asked for as it is, its picture is left out.
    for mode in [super::super::DocxMode::Auto, super::super::DocxMode::Fixed] {
        let layout = DocxLayout {
            mode,
            ..DocxLayout::default()
        };
        let (model, warnings) = convert_with(&doc, layout);
        assert!(warnings.iter().any(|w| w.code == "hidden-text"));
        let said: Vec<String> = paragraphs(&model)
            .iter()
            .flat_map(|p| &p.content)
            .flat_map(|i| match i {
                Inline::Box(b) => b.paragraphs.iter().map(says).collect(),
                Inline::Text { text, .. } => vec![text.clone()],
                _ => Vec::new(),
            })
            .collect();
        assert_eq!(said, ["Words under the scan."], "{mode:?}");
        assert!(model.pictures.is_empty());
    }
}

#[test]
fn letters_drawn_as_paths_keep_their_text_and_take_the_glyphs_colour() {
    // One line set with glyphs, painted red, and one of filled paths, as a
    // font made of drawings is.
    let mut svg = String::from("<svg viewBox=\"0 0 400 500\">");
    for i in 0..5 {
        let x = 40.0 + 5.0 * f64::from(i);
        svg.push_str(&format!(
            "<use xlink:href=\"#g1\" transform=\"matrix(.01 0 0 -.01 {x} 100)\" fill=\"#ff0000\"/>"
        ));
        svg.push_str(&format!(
            "<path d=\"M{x} 193L{} 193L{} 200Z\" fill=\"#000000\"/>",
            x + 4.0,
            x + 2.0
        ));
    }
    svg.push_str("</svg>");
    let (model, _) = convert_svg(
        (W, H),
        &[typed((40.0, 100.0), "glyph"), typed((40.0, 200.0), "paths")],
        &svg,
    );
    let runs: Vec<(String, u32)> = paragraphs(&model)
        .iter()
        .flat_map(|p| &p.content)
        .filter_map(|i| match i {
            Inline::Text { text, style, .. } => Some((text.clone(), style.colour)),
            _ => None,
        })
        .collect();
    assert_eq!(
        runs,
        [("glyph".to_owned(), 0xff0000), ("paths".to_owned(), 0)]
    );
}

#[test]
fn a_rounded_border_drawn_as_a_ring_is_no_filled_box() {
    let ring = |x: f64, y: f64, w: f64, h: f64| {
        format!(
            "M{x} {y}L{r} {y}C{r} {y} {r} {y} {r} {y}L{r} {b}L{x} {b}Z",
            r = x + w,
            b = y + h
        )
    };
    let curved = |d: String| d.replacen('L', "C0 0 0 0 ", 0);
    let one = format!(
        "<svg viewBox=\"0 0 400 500\"><path d=\"{}\" fill=\"#000000\"/></svg>",
        curved(ring(40.0, 40.0, 300.0, 100.0))
    );
    let two = format!(
        "<svg viewBox=\"0 0 400 500\"><path d=\"{}{}\" fill=\"#000000\"/></svg>",
        ring(40.0, 40.0, 300.0, 100.0),
        ring(42.0, 42.0, 296.0, 96.0)
    );
    let rects = |svg: &str| {
        drawing::read(svg)
            .shapes
            .iter()
            .filter(|s| s.kind == Kind::Rect)
            .count()
    };
    assert_eq!((rects(&one), rects(&two)), (1, 0));
}
