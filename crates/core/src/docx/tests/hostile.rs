//! Pages made to break things.

use std::time::{Duration, Instant};

use super::super::layout::store::Store;
use super::super::layout::{Input, analyse};
use super::*;

/// Generous in debug builds, which this is run in.
fn quickly(start: Instant) {
    let limit = if cfg!(debug_assertions) { 30 } else { 2 };
    assert!(
        start.elapsed() < Duration::from_secs(limit),
        "{:?}",
        start.elapsed()
    );
}

#[test]
fn empty_documents_and_pages() {
    let doc = Document::empty(OpenOptions::default());
    let (model, warnings) = convert_with(&doc, DocxLayout::default());
    assert!(model.sections.is_empty() || model.sections[0].blocks.is_empty());
    assert!(warnings.is_empty());
    let writer = DocxWriter::new(DocxLayout::default()).unwrap();
    writer.finish(&Metadata::default(), &[]).unwrap();
}

#[test]
fn bad_options_and_calls_are_refused() {
    for dpi in [0.0, 35.0, 601.0, f64::NAN, f64::INFINITY] {
        let layout = DocxLayout {
            picture_dpi: dpi,
            ..DocxLayout::default()
        };
        assert!(DocxWriter::new(layout).is_err(), "{dpi}");
    }
    let mut writer = DocxWriter::new(DocxLayout::default()).unwrap();
    assert!(writer.add_picture(Vec::new(), false).is_err());
    let opts = DocxOptions {
        pages: Some(vec![7]),
        ..DocxOptions::default()
    };
    assert!(page(|_| {}).docx_model(&opts).is_err());
}

#[test]
fn pictures_must_come_before_the_next_page() {
    let svg = "<svg viewBox=\"0 0 100 100\"><path d=\"M 0 0 L 50 0 L 50 50 L 0 50 Z\" fill=\"#123456\"/></svg>";
    let mut writer = DocxWriter::new(DocxLayout::default()).unwrap();
    let page = |svg| DocxPage {
        text: TextPage {
            width: 100.0,
            height: 100.0,
            ..TextPage::default()
        },
        svg,
        links: Vec::new(),
    };
    assert_eq!(writer.add_page(page(svg)).unwrap().len(), 1);
    assert!(writer.add_page(page(svg)).is_err());
    writer.skip_page(100.0, 100.0, "broken");
    assert!(writer.finish(&Metadata::default(), &[]).is_err());
}

#[test]
fn pages_of_no_size_and_numbers_that_are_not() {
    for (w, h) in [
        (0.0, 0.0),
        (-5.0, 10.0),
        (f64::NAN, f64::NAN),
        (f64::INFINITY, 1e300),
    ] {
        let (model, _) = convert_typed((w, h), &[typed((1.0, 1.0), "x marks")]);
        for s in &model.sections {
            assert!(s.width.is_finite() && s.width <= 1584.0, "{}", s.width);
            assert!(s.margins.iter().all(|m| m.is_finite()), "{:?}", s.margins);
        }
        let mut writer = DocxWriter::new(DocxLayout::default()).unwrap();
        writer.skip_page(w, h, "gone");
        writer.build(&Metadata::default(), &[]).unwrap();
    }
    for at in [
        (f64::NAN, 1.0),
        (1e308, -1e308),
        (-900.0, 9e9),
        (f64::INFINITY, 0.0),
    ] {
        let mut lines = vec![typed(at, "far away"), typed((20.0, 50.0), "near by")];
        lines[0].size = f64::NAN;
        convert_typed((W, H), &lines);
    }
}

#[test]
fn a_hundred_thousand_characters() {
    let text = "word ".repeat(20);
    let lines: Vec<Typed> = (0..1000)
        .map(|i| {
            typed(
                (10.0 + f64::from(i % 3) * 600.0, 12.0 * f64::from(i / 3)),
                &text,
            )
        })
        .collect();
    let page = text_page((1800.0, 4100.0), &lines);
    let svg = "<svg viewBox=\"0 0 1800 4100\"></svg>";
    let start = Instant::now();
    let analysed = analyse(
        Input {
            text: page,
            svg,
            links: Vec::new(),
            mode: Default::default(),
            borderless: true,
            headers: true,
        },
        &mut Store::default(),
    );
    assert!(analysed.lost.is_none(), "{:?}", analysed.lost);
    quickly(start);
}

#[test]
fn fifty_thousand_shapes() {
    let mut svg = String::from("<svg viewBox=\"0 0 1000 1000\">");
    for i in 0..50_000 {
        let (x, y) = (f64::from(i % 200) * 5.0, f64::from(i / 200) * 4.0);
        svg.push_str(&format!(
            "<path d=\"M {x} {y} L {} {y} L {} {} Z\" fill=\"#000000\"/>",
            x + 3.0,
            x + 3.0,
            y + 2.0
        ));
    }
    svg.push_str("</svg>");
    let text = text_page((1000.0, 1000.0), &[typed((10.0, 500.0), "among the dots")]);
    let start = Instant::now();
    let analysed = analyse(
        Input {
            text,
            svg: &svg,
            links: Vec::new(),
            mode: Default::default(),
            borderless: false,
            headers: true,
        },
        &mut Store::default(),
    );
    assert!(analysed.lost.is_none(), "{:?}", analysed.lost);
    quickly(start);
}

#[test]
fn text_off_the_page() {
    let lines = [
        typed((-500.0, -500.0), "above and left"),
        typed((50.0, 100.0), "on the page"),
        typed((900.0, 900.0), "below and right"),
    ];
    let (model, _) = convert_typed((W, H), &lines);
    let all = texts(&model).join(" ");
    assert!(all.contains("above") && all.contains("below"), "{all}");
}
