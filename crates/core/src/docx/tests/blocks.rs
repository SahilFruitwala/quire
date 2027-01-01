//! Steps 4, 5 and 8: tables, pictures and columns.

use super::super::model::{Align, Float, TabKind, VAlign, Wrap};
use super::*;

const XS: [f64; 4] = [40.0, 140.0, 240.0, 340.0];
const YS: [f64; 4] = [100.0, 130.0, 160.0, 190.0];
const NAMES: [[&str; 3]; 3] = [
    ["Name", "Qty", "Price"],
    ["Apple", "2", "0.50"],
    ["Pear", "3", "0.75"],
];

fn grid(d: &mut Drawing) {
    for &y in &YS {
        line(d, XS[0], y, XS[3], y);
    }
    for &x in &XS {
        line(d, x, YS[0], x, YS[3]);
    }
}

#[test]
fn a_ruled_table_with_borders_shade_and_header() {
    let doc = page(|d| {
        fill(d, 40.0, 100.0, 300.0, 30.0, (0.9, 0.9, 0.9));
        grid(d);
        for (r, row) in NAMES.iter().enumerate() {
            for (c, s) in row.iter().enumerate() {
                say(d, XS[c] + 5.0, YS[r] + 18.0, s);
            }
        }
    });
    let model = convert(&doc);
    let found = tables(&model);
    assert_eq!(found.len(), 1);
    let t = found[0];
    assert_eq!(
        cells(t),
        NAMES.map(|r| r.map(str::to_owned).to_vec()).to_vec()
    );
    assert_eq!(t.widths.len(), 3);
    assert!(
        t.widths.iter().all(|w| (w - 100.0).abs() < 1.5),
        "{:?}",
        t.widths
    );
    assert!(t.rows.iter().all(|r| (r.height - 30.0).abs() < 1.5));
    assert!(t.rows[0].header && !t.rows[1].header);
    let cell = &t.rows[0].cells[0];
    assert!(
        cell.borders.iter().all(Option::is_some),
        "{:?}",
        cell.borders
    );
    assert_eq!(cell.shade, Some(0xe6e6e6));
    assert_eq!(t.rows[1].cells[0].shade, None);
    assert_eq!(cell.valign, VAlign::Center);
    assert!(model.pictures.is_empty() && texts(&model).is_empty());
}

#[test]
fn numbers_at_the_end_of_their_cells() {
    let doc = page(|d| {
        grid(d);
        for (r, row) in [["a", "b", "1.50"], ["c", "d", "12.00"], ["e", "f", "3.25"]]
            .iter()
            .enumerate()
        {
            say(d, XS[0] + 3.0, YS[r] + 18.0, row[0]);
            say(d, XS[1] + 3.0, YS[r] + 18.0, row[1]);
            let width = 6.0 * row[2].len() as f64;
            font(
                d,
                XS[3] - 3.0 - width,
                YS[r] + 18.0,
                row[2],
                10.0,
                "Courier",
            );
        }
    });
    let model = convert(&doc);
    let cell = &tables(&model)[0].rows[1].cells[2];
    let Block::Paragraph(p) = &cell.blocks[0] else {
        panic!("a paragraph");
    };
    assert_eq!(p.align, Align::End);
}

#[test]
fn a_figure_becomes_one_picture_with_its_labels() {
    let doc = page(|d| {
        say(d, 50.0, 60.0, "A chart of the results follows this line.");
        for i in 0..5 {
            let h = 20.0 + 10.0 * f64::from(i);
            fill(
                d,
                100.0 + 30.0 * f64::from(i),
                250.0 - h,
                24.0,
                h,
                (0.2, 0.4, 0.8),
            );
        }
        line(d, 96.0, 250.0, 260.0, 250.0);
        line(d, 96.0, 150.0, 96.0, 250.0);
        d.move_to(100.0, 200.0)
            .curve_to(140.0, 150.0, 180.0, 230.0, 240.0, 160.0)
            .stroke();
        font(d, 150.0, 190.0, "up", 8.0, "Helvetica");
        say(d, 50.0, 300.0, "And the text goes on after it.");
    });
    let model = convert(&doc);
    assert_eq!(model.pictures.len(), 1);
    let said = texts(&model);
    assert!(said.iter().all(|t| !t.contains("up")), "{said:?}");
    let placed = placed(&model);
    assert_eq!(placed.len(), 1);
    assert_eq!(placed[0].float, None);
    assert!(
        placed[0].width > 150.0 && placed[0].height > 90.0,
        "{placed:?}"
    );
}

fn placed(model: &Doc) -> Vec<super::super::model::Placed> {
    paragraphs(model)
        .into_iter()
        .flat_map(|p| &p.content)
        .filter_map(|i| match i {
            Inline::Picture(p) => Some(*p),
            _ => None,
        })
        .collect()
}

#[test]
fn an_image_keeps_its_own_pixels_and_one_copy_serves_twice() {
    let doc = page(|d| {
        say(
            d,
            50.0,
            60.0,
            "Before the pictures comes this line of text.",
        );
        image(d, 100.0, 100.0, 80.0, 80.0, 120);
        say(d, 50.0, 220.0, "Between the pictures comes this one here.");
        image(d, 100.0, 250.0, 80.0, 80.0, 120);
    });
    let model = convert(&doc);
    assert_eq!(model.pictures.len(), 1);
    let found = placed(&model);
    assert_eq!(found.len(), 2);
    assert!((found[0].width - 80.0).abs() < 0.5);
}

#[test]
fn a_picture_beside_text_floats() {
    let doc = page(|d| {
        for i in 0..8 {
            say(
                d,
                50.0,
                100.0 + 12.0 * f64::from(i),
                "Text that runs beside the picture",
            );
        }
        image(d, 260.0, 92.0, 90.0, 90.0, 60);
    });
    let model = convert(&doc);
    let found = placed(&model);
    assert_eq!(found.len(), 1);
    assert!(matches!(
        found[0].float,
        Some(Float {
            wrap: Wrap::Square,
            ..
        })
    ));
}

#[test]
fn a_small_picture_in_a_line_is_a_character_of_it() {
    let doc = page(|d| {
        font(d, 50.0, 100.0, "Press the", 10.0, "Courier");
        image(d, 107.0, 90.0, 11.0, 11.0, 0);
        font(d, 122.0, 100.0, "button to go on.", 10.0, "Courier");
    });
    let model = convert(&doc);
    assert_eq!(texts(&model), ["Press the \u{fffc} button to go on."]);
}

#[test]
fn prose_on_a_tint_is_not_a_figure() {
    let doc = page(|d| {
        image(d, 0.0, 0.0, W, H, 235);
        for i in 0..6 {
            say(
                d,
                50.0,
                100.0 + 12.0 * f64::from(i),
                "A line of running text on a page with a tint behind.",
            );
        }
    });
    let model = convert(&doc);
    assert_eq!(texts(&model).len(), 1);
    assert!(placed(&model).iter().all(|p| matches!(
        p.float,
        Some(Float {
            wrap: Wrap::Behind,
            ..
        })
    )));
    assert_eq!(placed(&model).len(), 1);
}

#[test]
fn a_framed_passage_is_a_table_of_one_cell() {
    let doc = page(|d| {
        d.rect(40.0, 80.0, 320.0, 60.0).stroke();
        say(
            d,
            50.0,
            100.0,
            "Take note of what this box has to say to you,",
        );
        say(
            d,
            50.0,
            112.0,
            "for it goes on over more than one whole line.",
        );
        say(d, 50.0, 200.0, "Outside.");
    });
    let model = convert(&doc);
    let found = tables(&model);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].widths.len(), 1);
    assert_eq!(cells(found[0])[0][0].split(' ').count(), 21);
    assert_eq!(texts(&model), ["Outside."]);
}

fn column(d: &mut Drawing, x: f64, y: f64, name: &str, lines: usize) {
    for i in 0..lines {
        let s = format!("{name} line {i} of the column");
        font(d, x, y + 12.0 * i as f64, &s, 9.0, "Helvetica");
    }
}

#[test]
fn two_columns_of_prose_make_a_section() {
    let doc = sized(
        (500.0, 700.0),
        &[&|d| {
            font(
                d,
                120.0,
                60.0,
                "A title over both of the columns",
                16.0,
                "Helvetica",
            );
            column(d, 50.0, 100.0, "left", 20);
            column(d, 270.0, 100.0, "right", 20);
        }],
    );
    let model = convert(&doc);
    let split: Vec<_> = model
        .sections
        .iter()
        .filter(|s| s.columns.len() == 2)
        .collect();
    assert_eq!(split.len(), 1, "{:?}", texts(&model));
    assert!(!split[0].new_page);
    let all = texts(&model);
    let joined = all.join(" ");
    assert!(joined.find("left line 19").unwrap() < joined.find("right line 0").unwrap());
    assert!(joined.contains('\u{c}'), "{joined:?}");
}

#[test]
fn labels_and_values_make_a_borderless_table() {
    let doc = page(|d| {
        for (i, (label, value)) in [("Name", "Ada"), ("Born", "1815"), ("Died", "1852")]
            .iter()
            .enumerate()
        {
            say(d, 50.0, 100.0 + 14.0 * i as f64, label);
            say(d, 50.0, 200.0 + 14.0 * i as f64, "An address");
            say(d, 250.0, 100.0 + 14.0 * i as f64, value);
        }
    });
    let model = convert(&doc);
    let all: String = texts(&model).join(" ")
        + &tables(&model)
            .iter()
            .flat_map(|t| cells(t).concat())
            .collect::<String>();
    for word in ["Name", "Ada", "Born", "1815"] {
        assert!(all.contains(word), "{all}");
    }
}

#[test]
fn a_table_of_contents_gets_tab_stops_with_dots() {
    let doc = page(|d| {
        for (i, (title, number)) in [
            ("Introduction", "1"),
            ("The rules", "12"),
            ("Appendix", "130"),
        ]
        .iter()
        .enumerate()
        {
            let y = 100.0 + 14.0 * i as f64;
            let dots = ".".repeat(46 - title.len() - number.len());
            font(
                d,
                50.0,
                y,
                &format!("{title} {dots} {number}"),
                10.0,
                "Courier",
            );
        }
    });
    let model = convert(&doc);
    assert_eq!(
        texts(&model),
        ["Introduction\t1", "The rules\t12", "Appendix\t130"]
    );
    let p = paragraphs(&model)[0];
    assert_eq!(p.tabs.len(), 1);
    assert!(p.tabs[0].dots && p.tabs[0].kind == TabKind::End);
}

#[test]
fn a_signature_row_is_one_paragraph_with_a_tab() {
    let doc = page(|d| {
        say(
            d,
            50.0,
            60.0,
            "Signed by both of the parties to this agreement today.",
        );
        say(d, 50.0, 200.0, "For the seller");
        say(d, 260.0, 200.0, "For the buyer");
    });
    let model = convert(&doc);
    assert_eq!(texts(&model)[1], "For the seller\tFor the buyer");
}

#[test]
fn a_row_in_three_parts_has_a_centred_stop() {
    let doc = page(|d| {
        say(
            d,
            50.0,
            60.0,
            "A line of text that runs the whole width of this page of ours.",
        );
        font(d, 50.0, 200.0, "Left", 10.0, "Courier");
        font(d, 182.0, 200.0, "Middle", 10.0, "Courier");
        font(d, 320.0, 200.0, "Right", 10.0, "Courier");
    });
    let model = convert(&doc);
    let p = paragraphs(&model)
        .into_iter()
        .find(|p| says(p) == "Left\tMiddle\tRight")
        .unwrap();
    let kinds: Vec<TabKind> = p.tabs.iter().map(|t| t.kind).collect();
    assert_eq!(kinds, [TabKind::Center, TabKind::End], "{:?}", p.tabs);
}

#[test]
fn a_display_equation_becomes_one_picture() {
    let lines = [
        typed((40.0, 100.0), "The field of the beam is then given by"),
        typed((150.0, 130.0), "a=b+g"),
        typed((40.0, 160.0), "where the signs have their usual meaning."),
    ];
    let mut text = text_page((W, H), &lines);
    text.fonts.push(TextFont {
        name: "ABCDEF+CMMI10".into(),
        style: FontStyle::default(),
    });
    for c in &mut text.blocks[1].lines[0].chars {
        c.font = 1;
    }
    let (model, _) = convert_text(text, "<svg viewBox=\"0 0 400 500\"></svg>");
    assert_eq!(model.pictures.len(), 1, "{:?}", texts(&model));
    assert!(
        !texts(&model).iter().any(|t| t.contains('+')),
        "{:?}",
        texts(&model)
    );
}
