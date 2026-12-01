//! Page boxes, resizing and N-up (#134, D121).
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]

use quire_pdf::{
    AnnotKind, Annotation, Document, ErrorKind, ImposeOptions, OpenOptions, OutlineItem,
    OutlineTarget, PageBox, PixelFormat, Rect, RenderOptions, Resize, SaveOptions, TextOptions,
    View, impose,
};

fn open(name: &str) -> Document {
    let path = format!(
        "{}/../../tests/corpus/generated/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    Document::open(std::fs::read(&path).unwrap(), OpenOptions::default()).unwrap()
}

fn reopen(doc: &Document) -> Document {
    let bytes = doc.save(&SaveOptions::default()).unwrap();
    Document::open(
        bytes,
        OpenOptions {
            strict: true,
            ..OpenOptions::default()
        },
    )
    .unwrap()
}

fn size(doc: &Document, i: usize) -> (f64, f64) {
    let p = doc.page_info(i).unwrap();
    (p.width, p.height)
}

fn close(a: (f64, f64), b: (f64, f64)) -> bool {
    (a.0 - b.0).abs() < 0.01 && (a.1 - b.1).abs() < 0.01
}

fn gray(doc: &Document, i: usize, scale: f64) -> (u32, u32, Vec<u8>) {
    let mut o = RenderOptions::default();
    o.scale = scale;
    o.format = PixelFormat::Gray;
    let p = doc.render_page(i, &o).unwrap();
    let mut rows = Vec::new();
    for y in 0..p.height as usize {
        rows.extend_from_slice(&p.data[y * p.stride..y * p.stride + p.width as usize]);
    }
    (p.width, p.height, rows)
}

/// Share of pixels that differ by more than a little (edge anti-aliasing).
fn diff(a: &[u8], b: &[u8]) -> f64 {
    assert_eq!(a.len(), b.len());
    let n = a
        .iter()
        .zip(b)
        .filter(|(x, y)| x.abs_diff(**y) > 48)
        .count();
    n as f64 / a.len() as f64
}

fn ink(px: &[u8]) -> usize {
    px.iter().filter(|v| **v < 200).count()
}

fn text(doc: &Document, i: usize) -> String {
    doc.page_text(i, &TextOptions::default()).unwrap().text()
}

#[test]
fn set_and_remove_boxes() {
    let mut doc = open("classic.pdf");
    let crop = Rect::new(10.0, 20.0, 300.0, 400.0);
    doc.set_page_box(&[0, 1], PageBox::Crop, Some(crop))
        .unwrap();
    doc.set_page_box(
        &[0],
        PageBox::Trim,
        Some(Rect::new(15.0, 25.0, 290.0, 390.0)),
    )
    .unwrap();
    let back = reopen(&doc);
    let info = back.page_info(0).unwrap();
    assert_eq!(info.crop_box, Rect::new(10.0, 20.0, 300.0, 400.0));
    assert_eq!(info.trim_box, Rect::new(15.0, 25.0, 290.0, 390.0));
    assert!(close(size(&back, 1), (290.0, 380.0)));
    doc.set_page_box(&[0], PageBox::Crop, None).unwrap();
    let info = doc.page_info(0).unwrap();
    assert_eq!(info.crop_box, info.media_box);
    for (kind, rect) in [
        (PageBox::Media, None),
        (
            PageBox::Crop,
            Some(Rect {
                x0: 5.0,
                y0: 0.0,
                x1: 5.0,
                y1: 10.0,
            }),
        ),
        (
            PageBox::Art,
            Some(Rect {
                x0: 0.0,
                y0: f64::NAN,
                x1: 5.0,
                y1: 10.0,
            }),
        ),
    ] {
        assert_eq!(
            doc.set_page_box(&[0], kind, rect).unwrap_err().kind,
            ErrorKind::InvalidArgument
        );
    }
}

#[test]
fn resize_scales_content_annotations_and_boxes() {
    let mut doc = open("fonts-truetype-simple.pdf");
    let before = text(&doc, 0);
    let (w, h) = size(&doc, 0);
    let note = Annotation::new(AnnotKind::Square([100.0, 100.0, 200.0, 150.0]));
    let id = doc.add_annotation(0, &note).unwrap();
    let (_, _, want) = gray(&doc, 0, 0.5);
    doc.resize_pages(&[0], Resize::Scale(0.5)).unwrap();
    let back = reopen(&doc);
    assert!(close(size(&back, 0), (w / 2.0, h / 2.0)));
    assert_eq!(text(&back, 0), before);
    let (_, _, got) = gray(&back, 0, 1.0);
    assert!(ink(&want) > 100, "the page draws something");
    assert!(diff(&want, &got) < 0.01, "{}", diff(&want, &got));
    // The annotation moved with the content: origin at 0, half the size.
    let r = Rect::from_array(doc.get(id).unwrap().as_dict().unwrap().get(b"Rect")).unwrap();
    assert!(
        (r.x0 - 50.0).abs() < 0.01 && (r.x1 - 100.0).abs() < 0.01,
        "{r:?}"
    );
}

#[test]
fn resize_to_a_size_fits_and_centres_rotated_pages_as_shown() {
    let mut doc = open("fonts-truetype-simple.pdf");
    doc.rotate_pages(&[0], 90).unwrap();
    let (w, h) = size(&doc, 0);
    doc.resize_pages(&[0], Resize::To(w * 2.0, h * 3.0))
        .unwrap();
    let back = reopen(&doc);
    assert!(close(size(&back, 0), (w * 2.0, h * 3.0)));
    // Scaled by 2 to fit the width, centred in the height.
    let (_, _, small) = gray(&open_rotated(), 0, 2.0);
    let (pw, ph, big) = gray(&back, 0, 1.0);
    let rows = (ph as usize - small.len() / pw as usize) / 2;
    let mid = &big[rows * pw as usize..rows * pw as usize + small.len()];
    assert!(diff(&small, mid) < 0.01, "{}", diff(&small, mid));
}

fn open_rotated() -> Document {
    let mut d = open("fonts-truetype-simple.pdf");
    d.rotate_pages(&[0], 90).unwrap();
    d
}

#[test]
fn resize_errors() {
    let mut doc = open("classic.pdf");
    for size in [
        Resize::Scale(0.0),
        Resize::Scale(f64::INFINITY),
        Resize::To(1.0, 100.0),
        Resize::Scale(1000.0),
    ] {
        assert_eq!(
            doc.resize_pages(&[0], size).unwrap_err().kind,
            ErrorKind::InvalidArgument,
            "{size:?}"
        );
    }
}

#[test]
fn two_up_puts_pages_side_by_side() {
    let src = open("fonts-truetype-simple.pdf");
    let n = src.page_tree().unwrap().pages.len();
    let (w, h) = size(&src, 0);
    let out = impose(&src, None, &ImposeOptions::default()).unwrap();
    let back = reopen(&out);
    assert_eq!(back.page_tree().unwrap().pages.len(), n.div_ceil(2));
    assert!(close(size(&back, 0), (2.0 * w, h)));
    // Each half of the sheet is its page, at the same scale.
    let (sw, sh, sheet) = gray(&back, 0, 1.0);
    for i in 0..n.min(2) {
        let (pw, ph, page) = gray(&src, i, 1.0);
        assert_eq!(ph, sh);
        let half: Vec<u8> = (0..sh as usize)
            .flat_map(|y| {
                let at = y * sw as usize + i * pw as usize;
                sheet[at..at + pw as usize].to_vec()
            })
            .collect();
        assert!(ink(&page) > 100);
        assert!(
            diff(&page, &half) < 0.01,
            "page {i}: {}",
            diff(&page, &half)
        );
    }
    let t = text(&back, 0);
    assert!(t.contains(text(&src, 0).trim()), "{t:?}");
}

#[test]
fn impose_counts_the_annotations_it_leaves_out() {
    let mut src = open("fonts-truetype-simple.pdf");
    src.add_annotation(
        0,
        &Annotation::new(AnnotKind::Square([10.0, 10.0, 50.0, 50.0])),
    )
    .unwrap();
    let out = impose(&src, None, &ImposeOptions::default()).unwrap();
    assert!(
        out.warnings()
            .iter()
            .any(|w| w.code == quire_pdf::WarningCode::DroppedAnnotations)
    );
    let annots = out.page_tree().unwrap().pages[0]
        .dict
        .get(b"Annots")
        .cloned();
    assert!(annots.is_none(), "{annots:?}");
}

#[test]
fn n_up_with_a_sheet_size_margins_and_destinations() {
    let mut src = open("classic.pdf");
    let n = src.page_tree().unwrap().pages.len();
    let item = |page| {
        OutlineItem::new(
            format!("to {page}"),
            OutlineTarget::Page {
                page,
                view: View::Fit,
            },
        )
    };
    src.set_outline(&[item(0), item(n - 1)]).unwrap();
    let opts = ImposeOptions {
        cols: 2,
        rows: 2,
        sheet: Some((842.0, 595.0)),
        margin: 20.0,
        gap: 10.0,
    };
    let out = impose(&src, Some(&(0..n).collect::<Vec<_>>()), &opts).unwrap();
    let back = reopen(&out);
    assert_eq!(back.page_tree().unwrap().pages.len(), n.div_ceil(4));
    assert!(close(size(&back, 0), (842.0, 595.0)));
    // Every outline entry leads to the sheet that holds its page.
    for it in back.outline().unwrap() {
        match it.target {
            OutlineTarget::Page { page, .. } => assert_eq!(page, 0),
            other => panic!("{other:?}"),
        }
    }
    for bad in [
        ImposeOptions {
            cols: 0,
            ..ImposeOptions::default()
        },
        ImposeOptions {
            rows: 17,
            ..ImposeOptions::default()
        },
        ImposeOptions {
            margin: -1.0,
            ..ImposeOptions::default()
        },
        ImposeOptions {
            sheet: Some((100.0, 100.0)),
            margin: 60.0,
            ..ImposeOptions::default()
        },
    ] {
        assert_eq!(
            impose(&src, None, &bad).unwrap_err().kind,
            ErrorKind::InvalidArgument
        );
    }
}
