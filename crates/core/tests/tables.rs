//! `Document::page_tables` and `page_markdown` (D296): the cases of
//! `crates/wasm/test/tables.test.mjs`, so that both give the same results.

#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::arithmetic_side_effects,
    clippy::float_cmp,
    clippy::needless_range_loop
)]
#![cfg(feature = "tables")]

use std::time::{Duration, Instant};

use quire_pdf::draw::{Color, DrawMode, Drawing, FillRule};
use quire_pdf::outline::OutlineTarget;
use quire_pdf::{
    Document, DrawFont, MarkdownOptions, OpenOptions, PageBox, Rect, Table, TableBorders,
    TableOptions,
};

/// A one-page document with what `draw` draws on it.
fn sized(size: (f64, f64), draw: impl FnOnce(&mut Drawing)) -> Document {
    let mut doc = Document::empty(OpenOptions::default());
    doc.insert_blank_page(0, Some(size)).unwrap();
    let mut d = Drawing::new();
    draw(&mut d);
    if !d.is_empty() {
        doc.draw(0, &d, DrawMode::Append).unwrap();
    }
    doc
}

fn page(draw: impl FnOnce(&mut Drawing)) -> Document {
    sized((400.0, 500.0), draw)
}

fn font(d: &mut Drawing, x: f64, y: f64, s: &str, size: f64, name: &str) {
    d.text(x, y, s, DrawFont::Standard(name.to_owned()), size);
}

fn say(d: &mut Drawing, x: f64, y: f64, s: &str) {
    font(d, x, y, s, 10.0, "Helvetica");
}

fn line(d: &mut Drawing, x0: f64, y0: f64, x1: f64, y1: f64) {
    d.move_to(x0, y0).line_to(x1, y1).stroke();
}

const XS: [f64; 4] = [40.0, 140.0, 240.0, 340.0];
const YS: [f64; 4] = [100.0, 120.0, 140.0, 160.0];
const NAMES: [[&str; 3]; 3] = [
    ["Name", "Qty", "Price"],
    ["Apple", "2", "0.50"],
    ["Pear", "3", "0.75"],
];

/// `rows` of words, one per grid square.
fn words_at<const N: usize>(d: &mut Drawing, rows: &[[&str; N]], xs: &[f64], ys: &[f64]) {
    for (r, row) in rows.iter().enumerate() {
        for (c, s) in row.iter().enumerate() {
            if !s.is_empty() {
                say(d, xs[c] + 5.0, ys[r] + 14.0, s);
            }
        }
    }
}

fn words(d: &mut Drawing) {
    words_at(d, &NAMES, &XS, &YS);
}

/// The whole grid of lines.
fn grid_at(d: &mut Drawing, xs: &[f64], ys: &[f64]) {
    for &y in ys {
        line(d, xs[0], y, xs[xs.len() - 1], y);
    }
    for &x in xs {
        line(d, x, ys[0], x, ys[ys.len() - 1]);
    }
}

fn grid(d: &mut Drawing) {
    grid_at(d, &XS, &YS);
}

const BORDERLESS: TableOptions = TableOptions {
    dedupe: true,
    ligatures: false,
    borderless: true,
};

fn tables(doc: &Document) -> Vec<Table> {
    doc.page_tables(0, &TableOptions::default()).unwrap()
}

fn rows_of(doc: &Document) -> Vec<Vec<Vec<String>>> {
    tables(doc).into_iter().map(|t| t.rows).collect()
}

fn strings<const N: usize>(rows: &[[&str; N]]) -> Vec<Vec<String>> {
    rows.iter()
        .map(|r| r.iter().map(|s| (*s).to_owned()).collect())
        .collect()
}

fn names() -> Vec<Vec<String>> {
    strings(&NAMES)
}

fn markdown(doc: &Document) -> String {
    doc.page_markdown(0, &MarkdownOptions::default()).unwrap()
}

fn borderless_markdown(doc: &Document) -> String {
    let opts = MarkdownOptions {
        borderless: true,
        ..MarkdownOptions::default()
    };
    doc.page_markdown(0, &opts).unwrap()
}

#[test]
fn a_ruled_table() {
    let doc = page(|d| {
        grid(d);
        words(d);
    });
    let found = tables(&doc);
    assert_eq!(found.len(), 1);
    let t = &found[0];
    assert_eq!(t.rows, names());
    assert_eq!(t.borders, TableBorders::Grid);
    assert_eq!(t.borders.as_str(), "grid");
    assert_eq!(t.column_count, 3);
    assert_eq!(t.bbox, [40.0, 100.0, 340.0, 160.0]);
    assert_eq!(t.cells.len(), 9);
    let c = &t.cells[4];
    assert_eq!((c.row, c.column, c.row_span, c.column_span), (1, 1, 1, 1));
    assert_eq!(c.bbox, [140.0, 120.0, 240.0, 140.0]);
    assert_eq!(c.text, "2");
}

#[test]
fn a_box_around_each_cell() {
    let doc = page(|d| {
        for r in 0..3 {
            for c in 0..3 {
                d.rect(XS[c] + 1.0, YS[r] + 1.0, 98.0, 18.0).stroke();
            }
        }
        words(d);
    });
    assert_eq!(rows_of(&doc), [names()]);
}

#[test]
fn thin_filled_borders_and_dashes() {
    let filled = page(|d| {
        for y in YS {
            d.rect(40.0, y, 300.8, 0.8).fill(FillRule::NonZero);
        }
        for x in XS {
            d.rect(x, 100.0, 0.8, 60.8).fill(FillRule::NonZero);
        }
        words(d);
    });
    assert_eq!(rows_of(&filled), [names()]);
    let dashed = page(|d| {
        d.dash(&[2.0, 2.0], 0.0);
        grid(d);
        words(d);
    });
    assert_eq!(rows_of(&dashed), [names()]);
}

#[test]
fn shading_counts_and_white_hidden_and_clipped_lines_do_not() {
    let shaded = page(|d| {
        d.fill_color(Color::Gray(0.8));
        for c in 0..3 {
            d.rect(XS[c], 100.0, 99.0, 19.0).fill(FillRule::NonZero);
        }
        d.fill_color(Color::Gray(0.93));
        for r in 1..3 {
            for c in 0..3 {
                d.rect(XS[c], YS[r], 99.0, 19.0).fill(FillRule::NonZero);
            }
        }
        d.fill_color(Color::Gray(0.0));
        words(d);
    });
    assert_eq!(rows_of(&shaded), [names()]);
    let white = page(|d| {
        d.stroke_color(Color::Gray(1.0));
        grid(d);
        words(d);
    });
    assert!(tables(&white).is_empty());
    let hidden = page(|d| {
        d.opacity(1.0, 0.0);
        grid(d);
        words(d);
    });
    assert!(tables(&hidden).is_empty());
    let clipped = page(|d| {
        d.save()
            .rect(0.0, 300.0, 400.0, 200.0)
            .clip(FillRule::NonZero);
        grid(d);
        d.restore();
        words(d);
    });
    assert!(tables(&clipped).is_empty());
}

#[test]
fn inset_shading_adds_no_lines() {
    let doc = page(|d| {
        d.fill_color(Color::Gray(0.85));
        for c in 0..3 {
            d.rect(XS[c] + 5.0, 103.0, 90.0, 14.0)
                .fill(FillRule::NonZero);
        }
        d.fill_color(Color::Gray(0.0));
        grid(d);
        words(d);
    });
    assert_eq!(rows_of(&doc), [names()]);
}

#[test]
fn a_drawing_with_a_few_labels_is_not_a_table() {
    let doc = page(|d| {
        let xs = [40.0, 90.0, 140.0, 190.0, 240.0, 290.0, 340.0];
        let ys = [100.0, 130.0, 160.0, 190.0, 220.0, 250.0];
        grid_at(d, &xs, &ys);
        say(d, 45.0, 115.0, "A");
        say(d, 195.0, 205.0, "B");
    });
    assert!(tables(&doc).is_empty());
}

#[test]
fn merged_cells() {
    let doc = page(|d| {
        // "Fruit" spans two columns, "All" spans two rows.
        for y in [100.0, 160.0] {
            line(d, 40.0, y, 340.0, y);
        }
        line(d, 40.0, 120.0, 340.0, 120.0);
        line(d, 140.0, 140.0, 340.0, 140.0);
        for x in [40.0, 340.0] {
            line(d, x, 100.0, x, 160.0);
        }
        line(d, 140.0, 100.0, 140.0, 160.0);
        line(d, 240.0, 120.0, 240.0, 160.0);
        say(d, 45.0, 114.0, "Kind");
        say(d, 145.0, 114.0, "Fruit");
        say(d, 45.0, 134.0, "All");
        say(d, 145.0, 134.0, "Apple");
        say(d, 245.0, 134.0, "2");
        say(d, 145.0, 154.0, "Pear");
        say(d, 245.0, 154.0, "3");
    });
    let t = &tables(&doc)[0];
    assert_eq!(
        t.rows,
        strings(&[
            ["Kind", "Fruit", ""],
            ["All", "Apple", "2"],
            ["", "Pear", "3"]
        ])
    );
    let at = |row, column| t.cells.iter().find(|c| c.row == row && c.column == column);
    assert_eq!(at(0, 1).unwrap().column_span, 2);
    assert_eq!(at(1, 0).unwrap().row_span, 2);
    assert!(at(2, 0).is_none());
    assert_eq!(at(1, 0).unwrap().bbox, [40.0, 120.0, 140.0, 160.0]);
}

fn covered(t: &Table) -> usize {
    t.cells.iter().map(|c| c.row_span * c.column_span).sum()
}

#[test]
fn an_l_shaped_region_is_cut_into_rectangles() {
    let doc = page(|d| {
        d.rect(40.0, 100.0, 300.0, 60.0).stroke();
        line(d, 140.0, 100.0, 140.0, 140.0);
        line(d, 140.0, 140.0, 340.0, 140.0);
        say(d, 45.0, 114.0, "one");
        say(d, 145.0, 114.0, "two");
        say(d, 145.0, 154.0, "three");
    });
    let t = &tables(&doc)[0];
    let mut text: Vec<_> = t.rows.iter().flatten().filter(|s| !s.is_empty()).collect();
    text.sort();
    assert_eq!(text, ["one", "three", "two"]);
    assert_eq!(covered(t), t.rows.len() * t.column_count);
}

#[test]
fn open_sides_and_double_borders() {
    let open = page(|d| {
        for y in YS {
            line(d, 40.0, y, 340.0, y);
        }
        for x in [140.0, 240.0] {
            line(d, x, 100.0, x, 160.0);
        }
        words(d);
    });
    assert_eq!(rows_of(&open), [names()]);
    let double = page(|d| {
        grid(d);
        d.rect(36.0, 96.0, 308.0, 68.0).stroke();
        words(d);
    });
    assert_eq!(rows_of(&double), [names()]);
}

#[test]
fn multi_line_cells() {
    let ys = [100.0, 134.0, 168.0];
    let doc = page(|d| {
        grid_at(d, &XS, &ys);
        words_at(d, &[["a", "b", "c"], ["d", "e", "f"]], &XS, &ys);
        say(d, 145.0, 127.0, "second   line");
    });
    assert_eq!(tables(&doc)[0].rows[0][1], "b\nsecond line");
    assert!(markdown(&doc).contains("| b<br>second line |"));
}

#[test]
fn booktabs() {
    let doc = page(|d| {
        for y in [100.0, 134.0, 200.0] {
            line(d, 40.0, y, 340.0, y);
        }
        say(d, 180.0, 114.0, "Cost in two different years");
        say(d, 45.0, 129.0, "Item");
        say(d, 180.0, 129.0, "2024");
        say(d, 280.0, 129.0, "2025");
        for (y, row) in [(150.0, ["Apple", "2", "3"]), (164.0, ["Pear", "4", "5"])] {
            say(d, 45.0, y, row[0]);
            say(d, 180.0, y, row[1]);
            say(d, 280.0, y, row[2]);
        }
        say(d, 45.0, 178.0, "Quince");
        say(d, 180.0, 178.0, "6");
        say(d, 280.0, 178.0, "7");
        say(d, 180.0, 189.0, "(estimated)");
    });
    let t = &tables(&doc)[0];
    assert_eq!(t.borders, TableBorders::Rows);
    assert_eq!(
        t.rows,
        strings(&[
            ["", "Cost in two different years", ""],
            ["Item", "2024", "2025"],
            ["Apple", "2", "3"],
            ["Pear", "4", "5"],
            ["Quince", "6\n(estimated)", "7"],
        ])
    );
    let spanning = t.cells.iter().find(|c| c.row == 0 && c.column == 1);
    assert_eq!(spanning.unwrap().column_span, 2);
    assert_eq!(t.bbox, [40.0, 100.0, 340.0, 200.0]);
}

#[test]
fn a_rule_under_every_row() {
    let doc = page(|d| {
        let ys = [100.0, 120.0, 154.0, 174.0];
        for y in ys {
            line(d, 40.0, y, 340.0, y);
        }
        words_at(d, &NAMES[..2], &XS, &ys);
        say(d, 45.0, 165.0, "Pear");
        say(d, 145.0, 165.0, "3");
        say(d, 245.0, 165.0, "0.75");
        say(d, 45.0, 148.0, "(ripe)");
    });
    let expected = strings(&[NAMES[0], ["Apple\n(ripe)", "2", "0.50"], NAMES[2]]);
    assert_eq!(rows_of(&doc), [expected]);
}

#[test]
fn two_tables_come_top_to_bottom() {
    let doc = page(|d| {
        let low = [300.0, 320.0, 340.0, 360.0];
        grid_at(d, &XS, &low);
        words_at(d, &NAMES, &XS, &low);
        grid(d);
        words_at(
            d,
            &[["x", "y", "z"], ["1", "2", "3"], ["4", "5", "6"]],
            &XS,
            &YS,
        );
        say(d, 40.0, 230.0, "Between the two.");
    });
    let first: Vec<_> = tables(&doc).iter().map(|t| t.rows[0][0].clone()).collect();
    assert_eq!(first, ["x", "Name"]);
    let md = markdown(&doc);
    assert!(md.starts_with("| x "), "{md}");
    assert!(md.contains("\n\nBetween the two.\n\n| Name "), "{md}");
}

#[test]
fn a_rotated_page_with_an_offset_crop_box() {
    for degrees in [90, 180, 270] {
        let mut doc = Document::empty(OpenOptions::default());
        doc.insert_blank_page(0, Some((500.0, 600.0))).unwrap();
        let [x0, y0, x1, y1] = [30.0, 40.0, 480.0, 560.0];
        doc.set_page_box(&[0], PageBox::Crop, Some(Rect { x0, y0, x1, y1 }))
            .unwrap();
        doc.rotate_pages(&[0], degrees).unwrap();
        let mut d = Drawing::new();
        grid(&mut d);
        words(&mut d);
        say(&mut d, 40.0, 200.0, "See the site");
        doc.draw(0, &d, DrawMode::Append).unwrap();
        assert_eq!(rows_of(&doc), [names()], "rotate {degrees}");
        assert_eq!(tables(&doc)[0].bbox, [40.0, 100.0, 340.0, 160.0]);
        // The link's rectangle is in user space; find it from the displayed
        // one.
        let user = |x: f64, y: f64| match degrees {
            90 => (x0 + y, y0 + x),
            180 => (x1 - x, y0 + y),
            _ => (x1 - y, y1 - x),
        };
        let ((ax, ay), (bx, by)) = (user(38.0, 188.0), user(110.0, 204.0));
        let rect = [ax.min(bx), ay.min(by), ax.max(bx), ay.max(by)];
        let target = OutlineTarget::Uri("https://example.com/".to_owned());
        doc.add_link(0, rect, &target).unwrap();
        let md = markdown(&doc);
        assert!(
            md.ends_with("\n\n[See the site](https://example.com/)\n"),
            "rotate {degrees}: {md}"
        );
    }
}

#[test]
fn borderless_only_when_asked() {
    let doc = page(words);
    assert!(tables(&doc).is_empty());
    let found = doc.page_tables(0, &BORDERLESS).unwrap();
    assert_eq!(found[0].borders, TableBorders::None);
    assert_eq!(found[0].rows, names());
    assert!(borderless_markdown(&doc).starts_with("| Name | Qty | Price |\n| --- |"));
    assert!(!markdown(&doc).contains('|'));
}

const PROSE: [&str; 6] = [
    "The quick brown fox jumps over",
    "the lazy dog and runs into the",
    "forest where nobody will find it",
    "until the morning comes again to",
    "wake every animal from its sleep",
    "and the whole story starts anew.",
];

fn none(borderless: bool, draw: impl FnOnce(&mut Drawing)) {
    let opts = TableOptions {
        borderless,
        ..TableOptions::default()
    };
    assert_eq!(page(draw).page_tables(0, &opts).unwrap(), []);
}

/// Two columns of prose.
fn columns(d: &mut Drawing) {
    for (i, s) in (0u32..).zip(PROSE) {
        let y = 120.0 + 12.0 * f64::from(i);
        say(d, 30.0, y, s);
        say(d, 210.0, y, s);
    }
}

#[test]
fn not_tables() {
    none(true, columns);
    none(false, |d| {
        columns(d);
        for y in [100.0, 200.0, 220.0] {
            line(d, 30.0, y, 370.0, y);
        }
    });
    // A page frame with a header rule and a sidebar.
    none(false, |d| {
        d.rect(10.0, 10.0, 380.0, 480.0).stroke();
        line(d, 10.0, 60.0, 390.0, 60.0);
        line(d, 100.0, 60.0, 100.0, 490.0);
        say(d, 20.0, 40.0, "Report");
        say(d, 20.0, 80.0, "Contents");
        for i in 0..30 {
            let y = 80.0 + 13.0 * f64::from(i);
            say(
                d,
                110.0,
                y,
                "A line of the body of this page, much like any other.",
            );
        }
    });
    // An underlined paragraph.
    none(true, |d| {
        for (i, s) in (0u32..).zip(PROSE) {
            let y = 14.0 * f64::from(i);
            say(d, 40.0, 120.0 + y, s);
            line(d, 40.0, 121.5 + y, 190.0, 121.5 + y);
        }
    });
    // Text in one box.
    none(true, |d| {
        d.rect(40.0, 100.0, 300.0, 100.0).stroke();
        for (i, s) in (0u32..).zip(PROSE) {
            say(d, 50.0, 120.0 + 12.0 * f64::from(i), s);
        }
    });
    // A chart: grid lines with labels outside them.
    none(false, |d| {
        for i in 0..=5 {
            let y = 30.0 * f64::from(i);
            line(d, 60.0, 100.0 + y, 360.0, 100.0 + y);
            say(d, 30.0, 103.0 + y, &format!("{}", 50 - 10 * i));
        }
        for i in 0..=6 {
            let x = 50.0 * f64::from(i);
            line(d, 60.0 + x, 100.0, 60.0 + x, 250.0);
            say(d, 55.0 + x, 265.0, &format!("{i}"));
        }
    });
    // A bulleted list and a table of contents.
    none(true, |d| {
        for (i, s) in (0u32..).zip(["one", "two", "three", "four"]) {
            let y = 100.0 + 14.0 * f64::from(i);
            say(d, 40.0, y, "•");
            say(d, 70.0, y, s);
        }
    });
    none(true, |d| {
        for (i, s) in (0u32..).zip(["Start", "Middle", "More", "End"]) {
            let y = 100.0 + 14.0 * f64::from(i);
            say(d, 40.0, y, s);
            say(d, 300.0, y, &format!("{}", 3 + 4 * i));
        }
    });
}

#[test]
fn no_text() {
    let blank = page(|_| {});
    assert!(tables(&blank).is_empty());
    assert_eq!(markdown(&blank), "");
    let lines = page(grid);
    assert!(lines.page_tables(0, &BORDERLESS).unwrap().is_empty());
    assert_eq!(markdown(&lines), "");
}

#[test]
fn a_page_out_of_range() {
    let doc = page(words);
    assert!(doc.page_tables(1, &TableOptions::default()).is_err());
    assert!(doc.page_markdown(1, &MarkdownOptions::default()).is_err());
}

fn md(draw: impl FnOnce(&mut Drawing)) -> String {
    markdown(&page(draw))
}

#[test]
fn headings_paragraphs_and_hyphens() {
    let out = md(|d| {
        font(d, 40.0, 50.0, "The title", 20.0, "Helvetica");
        font(d, 40.0, 90.0, "A section", 14.0, "Helvetica");
        font(d, 40.0, 130.0, "A bold heading", 10.0, "Helvetica-Bold");
        say(d, 40.0, 170.0, "This paragraph has a hy-");
        say(d, 40.0, 182.0, "phenated word and a self-");
        say(d, 40.0, 194.0, "Made up name, at www.example.com/one-");
        say(d, 40.0, 206.0, "way.");
        say(d, 40.0, 250.0, "Another paragraph.");
    });
    assert_eq!(
        out,
        "# The title\n\n## A section\n\n### A bold heading\n\n\
         This paragraph has a hyphenated word and a self- Made up name, at www.example.com/one- way.\n\n\
         Another paragraph.\n"
    );
}

#[test]
fn a_short_line_ends_its_paragraph() {
    let out = md(|d| {
        say(
            d,
            40.0,
            100.0,
            "A line of text that runs to the right edge of its block,",
        );
        say(d, 40.0, 112.0, "then goes on, and");
        say(d, 40.0, 124.0, "Ends Here");
        say(d, 40.0, 136.0, "Signed By Someone");
        say(d, 40.0, 170.0, "東京都千代田区");
    });
    let parts: Vec<_> = out.split("\n\n").take(3).collect();
    assert_eq!(
        parts.join("|"),
        "A line of text that runs to the right edge of its block, then goes on, and|Ends Here|Signed By Someone"
    );
}

/// Text in several fonts along one line, each with its width.
fn line_of(spans: &[(&str, &str, f64)]) -> String {
    md(|d| {
        let mut x = 40.0;
        for &(s, name, width) in spans {
            font(d, x, 100.0, s, 10.0, name);
            x += width;
        }
    })
}

#[test]
fn styles() {
    let out = md(|d| {
        let mut x = 40.0;
        for (s, name, width) in [
            ("Some ", "Helvetica", 27.8),
            ("bold", "Helvetica-Bold", 21.7),
            (" and ", "Helvetica", 22.3),
            ("italic", "Helvetica-Oblique", 24.5),
            (" and ", "Helvetica", 22.3),
            ("both", "Helvetica-BoldOblique", 21.7),
            (" and ", "Helvetica", 22.3),
            ("x = `1`", "Courier", 42.0),
            (" here ", "Helvetica", 25.0),
            ("then", "Helvetica-Bold", 22.0),
        ] {
            font(d, x, 100.0, s, 10.0, name);
            x += width;
        }
        font(d, 40.0, 112.0, "more bold", 10.0, "Helvetica-Bold");
        say(d, 95.0, 112.0, "text.");
    });
    assert_eq!(
        out,
        "Some **bold** and *italic* and ***both*** and `` x = `1` `` here **then more bold** text.\n"
    );
}

#[test]
fn styles_that_markdown_reads_with_care() {
    let out = line_of(&[
        ("Detected", "Helvetica-BoldOblique", 42.23),
        (". The test", "Helvetica-Oblique", 45.0),
    ]);
    assert_eq!(out, "***Detected**. The test*\n");
    let out = line_of(&[
        ("Name *", "Helvetica-Bold", 31.0),
        (" done", "Helvetica", 22.0),
    ]);
    assert_eq!(out, "**Name \\*** done\n");
}

#[test]
fn lists() {
    let out = md(|d| {
        say(d, 40.0, 60.0, "Things to buy:");
        say(d, 40.0, 90.0, "• Fruit, which goes on and on and");
        say(d, 50.0, 102.0, "wraps to a second line");
        say(d, 55.0, 114.0, "- apples");
        say(d, 55.0, 126.0, "- pears");
        say(d, 40.0, 138.0, "• Bread");
        say(d, 40.0, 170.0, "1. first");
        say(d, 40.0, 182.0, "2) second");
        say(d, 55.0, 194.0, "a) lettered");
        say(
            d,
            40.0,
            230.0,
            "The year in which all of this happened was surely",
        );
        say(d, 40.0, 242.0, "1. That is not an item.");
    });
    assert_eq!(
        out,
        "Things to buy:\n\n\
         - Fruit, which goes on and on and wraps to a second line\n  - apples\n  - pears\n- Bread\n\
         1. first\n2) second\n   - a) lettered\n\n\
         The year in which all of this happened was surely 1. That is not an item.\n"
    );
    let out = md(|d| {
        say(d, 40.0, 100.0, "• Steps");
        say(d, 55.0, 112.0, "3. third");
        say(d, 55.0, 124.0, "4. fourth");
    });
    assert_eq!(out, "- Steps\n\n  3. third\n  4. fourth\n");
}

#[test]
fn code_blocks() {
    let out = md(|d| {
        say(d, 40.0, 60.0, "Run this:");
        font(d, 40.0, 100.0, "def f(x):", 10.0, "Courier");
        font(d, 64.0, 112.0, "return ```x```  # <b>", 10.0, "Courier");
        font(d, 40.0, 136.0, "f(1)", 10.0, "Courier");
    });
    assert_eq!(
        out,
        "Run this:\n\n````\ndef f(x):\n    return ```x```  # <b>\n\nf(1)\n````\n"
    );
}

fn link(doc: &mut Document, rect: [f64; 4], uri: &str) {
    doc.add_link(0, rect, &OutlineTarget::Uri(uri.to_owned()))
        .unwrap();
}

#[test]
fn links() {
    let mut doc = page(|d| {
        say(d, 40.0, 100.0, "site");
        say(d, 40.0, 140.0, "mail");
        say(d, 40.0, 180.0, "script");
    });
    let rect = |y: f64| [38.0, 500.0 - y - 3.0, 80.0, 500.0 - y + 10.0];
    link(
        &mut doc,
        rect(100.0),
        "https://example.com/a (b)?q=<x>&copy;",
    );
    link(&mut doc, rect(140.0), "mailto:a@example.com");
    link(&mut doc, rect(180.0), "javascript:alert(1)");
    assert_eq!(
        markdown(&doc),
        "[site](https://example.com/a%20%28b%29?q=%3Cx%3E\\&copy;)\n\n[mail](mailto:a@example.com)\n\nscript\n"
    );
}

#[test]
fn escaping() {
    let out = |s: &str| md(|d| say(d, 20.0, 100.0, s)).trim_end().to_owned();
    assert_eq!(
        out("<script>alert(1)</script> & &amp; a < b"),
        "\\<script>alert(1)\\</script> & \\&amp; a < b"
    );
    assert_eq!(
        out("[x](javascript:y) ![i](u) [1]"),
        "\\[x\\](javascript:y) ![i\\](u) [1]"
    );
    assert_eq!(
        out("a `b` *c* _d_ e_f 2 * 3 \\n | p"),
        "a \\`b\\` \\*c\\* \\_d\\_ e_f 2 * 3 \\\\n | p"
    );
    assert_eq!(out("# not a heading"), "\\# not a heading");
    assert_eq!(out("> not a quote"), "\\> not a quote");
    assert_eq!(out("--- no rule"), "\\--- no rule");
    assert_eq!(out("+ 1"), "- 1");
    assert_eq!(
        out("~~kept~~ <me@example.com>"),
        "\\~\\~kept\\~\\~ \\<me@example.com>"
    );
    assert_eq!(out("1984. A year"), "1984\\. A year");
}

#[test]
fn table_cells_are_escaped() {
    let mut doc = page(|d| {
        grid(d);
        words_at(
            d,
            &[["a|b", "<i>", "`"], ["site", "", "x](y"], ["", "", ""]],
            &XS,
            &YS,
        );
        font(d, 145.0, 134.0, "bold", 10.0, "Helvetica-Bold");
        font(d, 45.0, 154.0, "c|d", 10.0, "Courier");
    });
    link(&mut doc, [42.0, 365.0, 80.0, 378.0], "https://example.com/");
    assert_eq!(
        markdown(&doc),
        "| a\\|b | \\<i> | \\` |\n| --- | --- | --- |\n| [site](https://example.com/) | **bold** | x\\](y |\n| c\\|d |  |  |\n"
    );
}

#[test]
fn tables_off_leaves_paragraphs() {
    let doc = page(|d| {
        grid(d);
        words(d);
    });
    let opts = MarkdownOptions {
        tables: false,
        ..MarkdownOptions::default()
    };
    let out = doc.page_markdown(0, &opts).unwrap();
    assert!(!out.contains('|'));
    for word in NAMES.iter().flatten() {
        assert!(out.contains(word), "{word}");
    }
}

/// Both calls with tables without lines end in good time (the JavaScript
/// test allows 4 s of a release build).
fn quick(draw: impl FnOnce(&mut Drawing)) {
    let doc = page(draw);
    let start = Instant::now();
    doc.page_tables(0, &BORDERLESS).unwrap();
    borderless_markdown(&doc);
    let limit = if cfg!(debug_assertions) { 40 } else { 4 };
    let took = start.elapsed();
    assert!(took < Duration::from_secs(limit), "{took:?}");
}

#[test]
fn hostile_drawings_finish_quickly() {
    // 100,000 separate lines.
    quick(|d| {
        say(d, 40.0, 100.0, "text");
        for i in 0..100_000u32 {
            let (x, y) = (f64::from(i % 100) * 4.0, f64::from(i / 100) * 0.5);
            d.move_to(x, y).line_to(x + 3.0, y);
        }
        d.stroke();
    });
    // Thousands of lines that all cross.
    quick(|d| {
        for i in 0..40 {
            let i = f64::from(i);
            say(d, 10.0 + i * 9.0, 20.0 + i * 11.0, "t");
        }
        for i in 0..3000 {
            let at = f64::from(i) * 3.0;
            d.move_to(0.0, at)
                .line_to(9000.0, at)
                .move_to(at, 0.0)
                .line_to(at, 9000.0);
        }
        d.stroke();
    });
    // Many small grids, and a great many aligned words.
    quick(|d| {
        for r in 0..40 {
            for c in 0..10 {
                let (x, y) = (f64::from(c) * 40.0, f64::from(r) * 12.0);
                d.rect(x, y, 30.0, 10.0)
                    .move_to(x + 15.0, y)
                    .line_to(x + 15.0, y + 10.0)
                    .move_to(x, y + 5.0)
                    .line_to(x + 30.0, y + 5.0)
                    .stroke();
                font(d, x + 2.0, y + 4.0, "a b c d", 4.0, "Helvetica");
            }
        }
    });
}

/// A one-page hand-written PDF: `content` draws with /F1 (Helvetica) and
/// /F2, a font flagged as fixed pitch whose codes are Unicode code points.
fn hand_made(content: &str, height: u64) -> Document {
    use std::fmt::Write;
    let cmap = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapName /U def \
        1 begincodespacerange <0000> <ffff> endcodespacerange 1 beginbfrange <0000> <ffff> <0000> endbfrange \
        endcmap CMapName currentdict /CMap defineresource pop end end";
    let stream = |s: &str| format!("<</Length {}>>\nstream\n{s}\nendstream", s.len());
    let objects = [
        "<</Type/Catalog/Pages 2 0 R>>".to_owned(),
        "<</Type/Pages/Kids[3 0 R]/Count 1>>".to_owned(),
        format!(
            "<</Type/Page/Parent 2 0 R/MediaBox[0 0 400 {height}]/Resources<</Font<</F1 5 0 R/F2 6 0 R>>>>/Contents 4 0 R>>"
        ),
        stream(content),
        "<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>".to_owned(),
        "<</Type/Font/Subtype/Type0/BaseFont/Fixed/Encoding/Identity-H/DescendantFonts[7 0 R]/ToUnicode 9 0 R>>".to_owned(),
        "<</Type/Font/Subtype/CIDFontType2/BaseFont/Fixed/CIDSystemInfo<</Registry(Adobe)/Ordering(Identity)/Supplement 0>>/DW 1000/FontDescriptor 8 0 R>>".to_owned(),
        "<</Type/FontDescriptor/FontName/Fixed/Flags 5/FontBBox[0 -200 1000 800]/ItalicAngle 0/Ascent 800/Descent -200/StemV 80>>".to_owned(),
        stream(cmap),
    ];
    let mut file = String::from("%PDF-1.7\n");
    let mut offsets = Vec::new();
    for (i, o) in objects.iter().enumerate() {
        offsets.push(file.len());
        write!(file, "{} 0 obj\n{o}\nendobj\n", i + 1).unwrap();
    }
    let xref = file.len();
    write!(file, "xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).unwrap();
    for at in offsets {
        writeln!(file, "{at:010} 00000 n ").unwrap();
    }
    write!(
        file,
        "trailer\n<</Size {}/Root 1 0 R>>\nstartxref\n{xref}\n%%EOF\n",
        objects.len() + 1
    )
    .unwrap();
    Document::open(file.into_bytes(), OpenOptions::default()).unwrap()
}

/// Content for `s` in the fixed-pitch font at `x`, `y` from the top.
fn wide(x: f64, y: f64, s: &str) -> String {
    let codes: String = s.chars().map(|c| format!("{:04x}", u32::from(c))).collect();
    format!("BT /F2 10 Tf {x} {} Td <{codes}> Tj ET\n", 500.0 - y)
}

#[test]
fn a_cjk_font_flagged_as_fixed_pitch_is_not_code() {
    let doc = hand_made(
        &(wide(40.0, 100.0, "電話禮貌測試") + &wide(40.0, 140.0, "plain")),
        500,
    );
    assert_eq!(markdown(&doc), "電話禮貌測試\n\nplain\n");
    let latin = hand_made(&wide(40.0, 100.0, "x = 1"), 500);
    assert_eq!(markdown(&latin), "```\nx = 1\n```\n");
}

#[test]
fn prose_between_rules_is_not_a_table() {
    // Labels on the left, a long run of prose on the right.
    let labelled = page(|d| {
        for y in [100.0, 114.0, 260.0] {
            line(d, 30.0, y, 370.0, y);
        }
        say(d, 35.0, 110.0, "Item");
        say(d, 110.0, 110.0, "Notes");
        for i in 0..11 {
            let y = 126.0 + 12.0 * f64::from(i);
            say(
                d,
                110.0,
                y,
                "the lazy dog and runs into the deep green forest today",
            );
            if i % 4 == 0 {
                say(d, 35.0, y, "Point");
            }
        }
    });
    assert!(tables(&labelled).is_empty());
    let mut content: String = [100.0, 200.0, 210.0]
        .iter()
        .map(|y| format!("30 {0} m 370 {0} l S\n", 500.0 - y))
        .collect();
    for i in 0..6 {
        let y = 120.0 + 12.0 * f64::from(i);
        content += &wide(35.0, y, "這是一段很長的中文內容文字敘述");
        content += &wide(215.0, y, "這是另一段很長的中文內容文字敘述");
    }
    assert!(tables(&hand_made(&content, 500)).is_empty());
}

#[test]
fn overlapping_grids_do_not_both_take_the_words() {
    let doc = page(|d| {
        // An L of lines, and a second grid in the corner it leaves.
        for y in [100.0, 120.0] {
            line(d, 40.0, y, 340.0, y);
        }
        for y in [160.0, 200.0] {
            line(d, 40.0, y, 140.0, y);
        }
        for x in [40.0, 140.0] {
            line(d, x, 100.0, x, 200.0);
        }
        line(d, 340.0, 100.0, 340.0, 120.0);
        say(d, 45.0, 114.0, "one");
        say(d, 145.0, 114.0, "two");
        say(d, 45.0, 144.0, "three");
        let (xs, ys) = ([180.0, 250.0, 320.0], [170.0, 190.0, 230.0]);
        grid_at(d, &xs, &ys);
        words_at(d, &[["in", "the"], ["other", "grid"]], &xs, &ys);
    });
    let found = tables(&doc);
    let mut seen: Vec<&str> = found
        .iter()
        .flat_map(|t| &t.cells)
        .flat_map(|c| c.text.split_whitespace())
        .collect();
    let all = seen.len();
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(seen.len(), all);
    let out = markdown(&doc);
    let out_words: Vec<&str> = out.split(|c: char| !c.is_alphanumeric()).collect();
    for w in ["one", "two", "three", "in", "the", "other", "grid"] {
        assert_eq!(
            out_words.iter().filter(|x| **x == w).count(),
            1,
            "{w}: {out}"
        );
    }
}

#[test]
fn striped_tables() {
    let ys = [100.0, 120.0, 140.0, 160.0, 180.0, 200.0];
    let doc = page(|d| {
        for y in ys {
            line(d, 40.0, y, 340.0, y);
        }
        for x in [40.0, 340.0] {
            line(d, x, 100.0, x, 200.0);
        }
        // Separators in every other row only.
        for x in [140.0, 240.0] {
            for y in [100.0, 140.0] {
                line(d, x, y, x, y + 20.0);
            }
        }
        words_at(
            d,
            &[NAMES[0], NAMES[1], NAMES[2], ["", "", ""], ["Plum", "", ""]],
            &XS,
            &ys,
        );
        // One run across both boundaries stays merged.
        say(
            d,
            80.0,
            174.0,
            "A note that runs across all of the columns here",
        );
    });
    let t = &tables(&doc)[0];
    assert_eq!(t.rows[..3], names());
    assert_eq!(
        t.rows[3..],
        strings(&[
            ["A note that runs across all of the columns here", "", ""],
            ["Plum", "", ""]
        ])
    );
    let spans: Vec<_> = t
        .cells
        .iter()
        .filter(|c| c.row >= 3)
        .map(|c| c.column_span)
        .collect();
    assert_eq!(spans, [3, 3]);
    assert_eq!(covered(t), t.rows.len() * t.column_count);
}

#[test]
fn rows_ruled_only_between_columns() {
    let statement = |body: [[&str; 3]; 4]| {
        page(|d| {
            for y in [100.0, 120.0, 200.0] {
                line(d, 40.0, y, 340.0, y);
            }
            for x in XS {
                line(d, x, 100.0, x, 200.0);
            }
            words_at(d, &NAMES[..1], &XS, &YS);
            for (r, row) in (0u32..).zip(body) {
                for (c, s) in row.iter().enumerate() {
                    say(d, XS[c] + 5.0, 134.0 + 14.0 * f64::from(r), s);
                }
            }
        })
    };
    let figures = [
        ["Sales", "10", "12"],
        ["Costs", "-", "4"],
        ["Tax", "1", "2"],
        ["Net", "9", "6"],
    ];
    let mut expected = strings(&[NAMES[0]]);
    expected.extend(strings(&figures));
    assert_eq!(rows_of(&statement(figures)), [expected]);
    // Wrapped text side by side is one row.
    let wrapped = statement([
        ["The first", "and the", "as well as"],
        ["column of", "second one", "the third"],
        ["wraps over", "wraps over", "one, which"],
        ["four lines", "them too", "does too"],
    ]);
    assert_eq!(rows_of(&wrapped)[0].len(), 2);
}

#[test]
fn a_bracket_that_starts_a_line_makes_no_reference_definition() {
    let mut doc = page(|d| {
        say(d, 40.0, 100.0, "[");
        font(d, 42.8, 100.0, "x]:", 10.0, "Courier");
        font(d, 40.0, 140.0, "a]:", 10.0, "Courier");
        say(d, 80.0, 140.0, "b");
    });
    link(&mut doc, [38.0, 357.0, 62.0, 370.0], "https://example.com/");
    assert_eq!(
        markdown(&doc),
        "\\[`x]:`\n\n[a\\]:](https://example.com/) b\n"
    );
}

#[test]
fn lines_of_a_table_of_contents_do_not_join() {
    let out = md(|d| {
        say(
            d,
            40.0,
            100.0,
            "Introduction and the scope of it .......... 4",
        );
        say(
            d,
            40.0,
            112.0,
            "Architecture of the whole thing . . . . . 15",
        );
        say(
            d,
            40.0,
            124.0,
            "Appendix, numbered apart ................. iv",
        );
    });
    assert_eq!(
        out,
        "Introduction and the scope of it .......... 4\n\nArchitecture of the whole thing . . . . . 15\n\nAppendix, numbered apart ................. iv\n"
    );
}

#[test]
fn a_bold_heading_keeps_its_hash_and_tildes_are_counted_by_cell() {
    let out = md(|d| font(d, 40.0, 100.0, "Issue #", 10.0, "Helvetica-Bold"));
    assert_eq!(out, "## Issue \\#\n");
    let ys = [100.0, 134.0, 168.0];
    let out = md(|d| {
        grid_at(d, &XS, &ys);
        words_at(d, &[["a", "b", "c"], ["~one", "d", "e~f"]], &XS, &ys);
        say(d, 45.0, 162.0, "two~");
    });
    assert!(out.contains("| \\~one<br>two\\~ | d | e~f |"), "{out}");
}

#[test]
fn a_link_over_a_very_tall_page() {
    let mut doc = hand_made("BT /F1 10 Tf 20 199999900 Td (tall) Tj ET", 200_000_000);
    link(
        &mut doc,
        [0.0, 0.0, 400.0, 200_000_000.0],
        "https://example.com/",
    );
    let start = Instant::now();
    assert_eq!(markdown(&doc), "[tall](https://example.com/)\n");
    assert!(start.elapsed() < Duration::from_secs(1));
}
