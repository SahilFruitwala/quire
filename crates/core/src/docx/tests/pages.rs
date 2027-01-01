//! Steps 2, 7 and 9 for unusual writing, and 12 to 16: what takes the whole
//! document to decide.

use super::super::model::{Link, NumberFormat};
use super::*;
use crate::outline::{OutlineItem, OutlineTarget, View};

#[test]
fn text_that_cannot_be_read_becomes_a_picture() {
    let garbage = "\u{fffd}\u{e001}\u{e002}\u{e003}\u{e004} ".repeat(8);
    let (model, warnings) = convert_typed((W, H), &[typed((50.0, 100.0), &garbage)]);
    assert_eq!(warnings[0].code, "unreadable-text");
    assert_eq!(texts(&model), ["\u{fffc}"]);
    assert_eq!(model.pictures.len(), 1);
}

#[test]
fn one_unreadable_line_becomes_a_picture_in_its_place() {
    let (model, warnings) = convert_typed(
        (W, H),
        &[
            typed((50.0, 100.0), "A line that anyone can read well enough"),
            typed(
                (50.0, 140.0),
                "\u{e001}\u{e002}\u{e003}\u{e004}\u{e005}\u{e006}",
            ),
            typed(
                (50.0, 180.0),
                "And another one that reads just as well here",
            ),
        ],
    );
    assert_eq!(warnings[0].code, "unreadable-text");
    assert_eq!(model.pictures.len(), 1);
    assert_eq!(texts(&model).len(), 3, "{:?}", texts(&model));
}

#[test]
fn right_to_left_paragraphs() {
    let (model, _) = convert_typed(
        (W, H),
        &[typed(
            (50.0, 100.0),
            "\u{5e9}\u{5dc}\u{5d5}\u{5dd} \u{5e2}\u{5d5}\u{5dc}\u{5dd}",
        )],
    );
    assert!(paragraphs(&model)[0].rtl);
}

#[test]
fn vertical_writing_makes_a_vertical_section() {
    let lines: Vec<Typed> = (0..5)
        .map(|i| Typed {
            at: (300.0 - 14.0 * f64::from(i), 60.0),
            text: "縦書きの本文はここに続いている",
            size: 10.0,
            dir: (0.0, 1.0),
            vertical: true,
        })
        .collect();
    let (model, _) = convert_typed((W, H), &lines);
    assert!(model.sections[0].vertical);
    assert_eq!((model.sections[0].width, model.sections[0].height), (W, H));
    let all = texts(&model).concat();
    assert!(all.starts_with("縦書き"), "{all}");
}

#[test]
fn a_turned_page_is_read_upright() {
    let lines: Vec<Typed> = (0..4)
        .map(|i| Typed {
            at: (100.0 + 14.0 * f64::from(i), 450.0),
            text: "a wide table set sideways on a tall page",
            size: 10.0,
            dir: (0.0, -1.0),
            vertical: false,
        })
        .collect();
    let (model, _) = convert_typed((W, H), &lines);
    let s = &model.sections[0];
    assert_eq!((s.width, s.height), (H, W));
    assert!(texts(&model).concat().contains("sideways"));
}

#[test]
fn sideways_text_on_an_upright_page_is_a_turned_box() {
    let mut lines = vec![Typed {
        at: (30.0, 300.0),
        text: "stamp in the margin",
        size: 10.0,
        dir: (0.0, -1.0),
        vertical: false,
    }];
    for i in 0..6 {
        lines.push(typed(
            (60.0, 100.0 + 12.0 * f64::from(i)),
            "Upright body text that fills most of the page with words",
        ));
    }
    let (model, _) = convert_typed((W, H), &lines);
    let boxes: Vec<_> = paragraphs(&model)
        .into_iter()
        .flat_map(|p| &p.content)
        .filter_map(|i| match i {
            Inline::Box(b) => Some(b),
            _ => None,
        })
        .collect();
    assert_eq!(boxes.len(), 1);
    assert!((boxes[0].turn - 270.0).abs() < 1.0, "{}", boxes[0].turn);
    assert_eq!(says(&boxes[0].paragraphs[0]), "stamp in the margin");
}

/// Pages with a running head, a title, some text and a page number.
fn book(count: usize) -> Document {
    let mut doc = Document::empty(OpenOptions::default());
    for i in 0..count {
        doc.insert_blank_page(i, Some((W, H))).unwrap();
        let mut d = Drawing::new();
        say(&mut d, 150.0, 30.0, "The Annual Report");
        font(
            &mut d,
            50.0,
            90.0,
            &format!("Chapter {}", i + 1),
            18.0,
            "Helvetica-Bold",
        );
        for k in 0..6 {
            let text = format!("Body of page {i}, line {k}, goes on and on here");
            say(&mut d, 50.0, 130.0 + 12.0 * f64::from(k), &text);
        }
        say(&mut d, 195.0, 480.0, &format!("{}", i + 1));
        doc.draw(i, &d, DrawMode::Append).unwrap();
    }
    doc
}

#[test]
fn headers_footers_and_page_numbers() {
    let model = convert(&book(5));
    for s in &model.sections {
        let head: String = s.header.usual.iter().map(block_text).collect();
        assert_eq!(head, "The Annual Report");
        let foot: String = s.footer.usual.iter().map(block_text).collect();
        assert_eq!(foot, "#");
        assert!(s.header_at > 0.0 && s.footer_at > 0.0);
    }
    let all = texts(&model);
    assert!(
        all.iter().all(|t| !t.contains("Annual") && t.len() > 2),
        "{all:?}"
    );
}

fn block_text(b: &Block) -> String {
    match b {
        Block::Paragraph(p) => says(p),
        Block::Table(_) => String::new(),
    }
}

#[test]
fn page_numbers_that_start_elsewhere_and_roman_ones() {
    let mut doc = Document::empty(OpenOptions::default());
    for (i, n) in ["iv", "v", "vi", "vii"].iter().enumerate() {
        doc.insert_blank_page(i, Some((W, H))).unwrap();
        let mut d = Drawing::new();
        say(
            &mut d,
            50.0,
            200.0,
            &format!("Preface page {n} has this to say."),
        );
        say(&mut d, 195.0, 480.0, n);
        doc.draw(i, &d, DrawMode::Append).unwrap();
    }
    let model = convert(&doc);
    let numbering = model.sections[0].numbering.unwrap();
    assert_eq!(
        (numbering.start, numbering.format),
        (4, NumberFormat::LowerRoman)
    );
}

#[test]
fn two_pages_get_no_header_and_headers_can_be_left_in_the_text() {
    for (count, headers) in [(2, true), (5, false)] {
        let layout = DocxLayout {
            headers,
            ..DocxLayout::default()
        };
        let (model, _) = convert_with(&book(count), layout);
        assert!(model.sections.iter().all(|s| s.header.usual.is_empty()));
        let all = texts(&model);
        assert_eq!(
            all.iter().filter(|t| t.contains("Annual")).count(),
            count,
            "{all:?}"
        );
    }
}

fn headings(model: &Doc) -> Vec<(String, u8)> {
    paragraphs(model)
        .into_iter()
        .filter_map(|p| Some((says(p), p.heading?)))
        .collect()
}

#[test]
fn headings_by_size_and_boldness() {
    let doc = page(|d| {
        font(d, 50.0, 50.0, "The Title", 20.0, "Helvetica");
        font(d, 50.0, 90.0, "A Part", 14.0, "Helvetica");
        for i in 0..4 {
            say(
                d,
                50.0,
                120.0 + 12.0 * f64::from(i),
                "Ordinary text of the usual size on the page",
            );
        }
        font(d, 50.0, 190.0, "A bold line", 10.0, "Helvetica-Bold");
        say(d, 50.0, 220.0, "Ordinary text of the usual size again.");
    });
    assert_eq!(
        headings(&convert(&doc)),
        [
            ("The Title".to_owned(), 1),
            ("A Part".to_owned(), 2),
            ("A bold line".to_owned(), 3),
        ]
    );
}

#[test]
fn the_outline_gives_the_headings_their_levels() {
    let mut doc = page(|d| {
        say(d, 50.0, 60.0, "1. Scope");
        say(
            d,
            50.0,
            90.0,
            "Ordinary text of the usual size on the page.",
        );
        say(d, 50.0, 120.0, "Terms used");
        say(d, 50.0, 150.0, "More ordinary text of the usual size here.");
    });
    let target = OutlineTarget::Page {
        page: 0,
        view: View::Fit,
    };
    let mut top = OutlineItem::new("1. Scope", target.clone());
    top.children.push(OutlineItem::new("Terms Used", target));
    doc.set_outline(&[top]).unwrap();
    assert_eq!(
        headings(&convert(&doc)),
        [("1.\tScope".to_owned(), 1), ("Terms used".to_owned(), 2)]
    );
}

#[test]
fn sections_follow_page_sizes_and_margins() {
    let mut doc = sized(
        (W, H),
        &[&|d| say(d, 72.0, 80.0, "First page."), &|d| {
            say(d, 72.0, 80.0, "Second page.");
        }],
    );
    doc.insert_blank_page(2, Some((H, W))).unwrap();
    let mut d = Drawing::new();
    say(&mut d, 40.0, 60.0, "A wide page.");
    doc.draw(2, &d, DrawMode::Append).unwrap();
    let model = convert(&doc);
    assert_eq!(model.sections.len(), 2);
    let [a, b] = [&model.sections[0], &model.sections[1]];
    assert_eq!((a.width, a.height, b.width, b.height), (W, H, H, W));
    assert!(b.new_page);
    assert!((a.margins[0] - 72.0).abs() < 1.0, "{:?}", a.margins);
    assert!(
        a.margins[1] < 80.0 && a.margins[1] > 60.0,
        "{:?}",
        a.margins
    );
    let said = paragraphs(&model);
    assert!(
        said.iter()
            .find(|p| says(p) == "Second page.")
            .unwrap()
            .page_break
    );
}

#[test]
fn a_huge_page_is_scaled_to_fit() {
    let doc = sized(
        (3168.0, 2000.0),
        &[&|d| {
            font(d, 144.0, 200.0, "Poster", 96.0, "Helvetica");
        }],
    );
    let (model, _) = convert_with(
        &doc,
        DocxLayout {
            mode: super::super::DocxMode::Flow,
            ..DocxLayout::default()
        },
    );
    let s = &model.sections[0];
    assert_eq!((s.width, s.height), (1584.0, 1000.0));
    let Inline::Text { style, .. } = &paragraphs(&model)[0].content[0] else {
        panic!("text");
    };
    assert_eq!(style.size, 48.0);
}

fn flowing(page_breaks: bool) -> Doc {
    let doc = sized(
        (W, H),
        &[
            &|d| {
                font(
                    d,
                    50.0,
                    400.0,
                    "This sentence starts on the first page and it does",
                    10.0,
                    "Courier",
                );
                font(
                    d,
                    50.0,
                    412.0,
                    "not stop before the page does, carries the exam-",
                    10.0,
                    "Courier",
                );
            },
            &|d| say(d, 50.0, 60.0, "ple over to the second page."),
        ],
    );
    let layout = DocxLayout {
        page_breaks,
        ..DocxLayout::default()
    };
    convert_with(&doc, layout).0
}

#[test]
fn page_breaks_keep_the_pages_apart_or_join_them() {
    let kept = flowing(true);
    assert_eq!(texts(&kept).len(), 2);
    assert!(
        paragraphs(&kept)
            .iter()
            .any(|p| p.page_break || p.content.is_empty())
    );
    let joined = flowing(false);
    assert_eq!(texts(&joined).len(), 1, "{:?}", texts(&joined));
    assert!(texts(&joined)[0].contains("the example over"));
    assert!(paragraphs(&joined).iter().all(|p| !p.page_break));
}

#[test]
fn links_to_pages_get_bookmarks_and_others_are_text() {
    let mut doc = sized(
        (W, H),
        &[
            &|d| {
                say(d, 50.0, 60.0, "Turn to the end");
                say(d, 50.0, 100.0, "or to nowhere");
            },
            &|d| say(d, 50.0, 60.0, "The end."),
            &|d| say(d, 50.0, 60.0, "Not converted."),
        ],
    );
    for (y, page) in [(60.0, 1), (100.0, 2)] {
        let rect = [50.0, H - y - 2.0, 120.0, H - y + 10.0];
        let target = OutlineTarget::Page {
            page,
            view: View::Fit,
        };
        doc.add_link(0, rect, &target).unwrap();
    }
    let opts = DocxOptions {
        pages: Some(vec![0, 1]),
        ..DocxOptions::default()
    };
    let (model, _) = doc.docx_model(&opts).unwrap();
    let all = paragraphs(&model);
    let links: Vec<&Link> = all
        .iter()
        .flat_map(|p| &p.content)
        .filter_map(|i| match i {
            Inline::Text { link, .. } => link.as_ref(),
            _ => None,
        })
        .collect();
    assert_eq!(links, [&Link::Bookmark("page_2".to_owned())]);
    let marked: Vec<String> = all
        .iter()
        .filter(|p| !p.bookmarks.is_empty())
        .map(|p| says(p))
        .collect();
    assert_eq!(marked, ["The end."]);
}

#[test]
fn a_tinted_page_keeps_its_colour_behind_the_text() {
    let doc = page(|d| {
        fill(d, 0.0, 0.0, W, H, (0.1, 0.1, 0.4));
        d.fill_color(Color::Gray(1.0));
        say(d, 50.0, 60.0, "Light words on a dark page.");
    });
    let model = convert(&doc);
    assert_eq!(model.pictures.len(), 1);
    let behind = paragraphs(&model)
        .into_iter()
        .flat_map(|p| &p.content)
        .any(|i| matches!(i, Inline::Picture(p) if p.width >= W && p.height >= H));
    assert!(behind);
}

#[test]
fn a_numbered_list_goes_on_over_a_page() {
    let doc = sized(
        (W, H),
        &[
            &|d| {
                say(d, 50.0, 420.0, "1. the first thing");
                say(d, 50.0, 434.0, "2. the second thing");
            },
            &|d| {
                say(d, 50.0, 90.0, "3. the third thing");
                say(d, 50.0, 104.0, "4. the fourth thing");
            },
        ],
    );
    let model = convert(&doc);
    let ids: Vec<usize> = paragraphs(&model)
        .iter()
        .filter_map(|p| p.list.map(|l| l.0))
        .collect();
    assert_eq!(ids, [0, 0, 0, 0], "{:?}", texts(&model));
}

#[test]
fn facing_pages_have_their_own_headers() {
    let mut doc = Document::empty(OpenOptions::default());
    for i in 0..6 {
        doc.insert_blank_page(i, Some((W, H))).unwrap();
        let mut d = Drawing::new();
        let (x, head) = if i % 2 == 0 {
            (260.0, "Odd side head")
        } else {
            (50.0, "Even side head")
        };
        say(&mut d, x, 30.0, head);
        for k in 0..4 {
            let text = format!("Body of page {i}, line {k}, with some words");
            say(&mut d, 50.0, 130.0 + 12.0 * f64::from(k), &text);
        }
        doc.draw(i, &d, DrawMode::Append).unwrap();
    }
    let model = convert(&doc);
    let header = &model.sections[0].header;
    let usual: String = header.usual.iter().map(block_text).collect();
    let even: String = header.even.iter().flatten().map(block_text).collect();
    assert_eq!(
        (usual.as_str(), even.as_str()),
        ("Odd side head", "Even side head")
    );
}

#[test]
fn a_fixed_page_is_its_drawing_behind_boxes_of_text() {
    let doc = page(|d| {
        fill(d, 40.0, 40.0, 100.0, 50.0, (0.2, 0.4, 0.8));
        say(d, 50.0, 200.0, "Come to the fair");
        say(d, 300.0, 400.0, "Saturday at noon");
    });
    let layout = DocxLayout {
        mode: super::super::DocxMode::Fixed,
        ..DocxLayout::default()
    };
    let (model, _) = convert_with(&doc, layout);
    let all = paragraphs(&model);
    assert_eq!(all.len(), 1, "{:?}", texts(&model));
    let boxes = all[0]
        .content
        .iter()
        .filter(|i| matches!(i, Inline::Box(_)))
        .count();
    let behind = all[0]
        .content
        .iter()
        .filter(|i| matches!(i, Inline::Picture(p) if p.float.is_some()))
        .count();
    assert_eq!((boxes, behind), (2, 1));
    assert!(!model.pictures[0].data.is_empty());
}

#[test]
fn a_border_of_stars_shares_no_box_with_the_words_in_it() {
    let doc = page(|d| {
        for i in 0..8 {
            say(d, 20.0, 100.0 + 11.0 * f64::from(i), "* * *");
        }
        say(d, 40.0, 106.0, "Open every day");
        say(d, 40.0, 130.0, "of the year");
    });
    let layout = DocxLayout {
        mode: super::super::DocxMode::Fixed,
        ..DocxLayout::default()
    };
    let (model, _) = convert_with(&doc, layout);
    let inside = paragraphs(&model)
        .into_iter()
        .flat_map(|p| &p.content)
        .filter_map(|i| match i {
            Inline::Box(b) => Some(b),
            _ => None,
        })
        .flat_map(|b| &b.paragraphs)
        .map(says);
    for said in inside {
        let stars = said.contains('*');
        assert!(
            !(stars && said.chars().any(char::is_alphabetic)),
            "{said:?}"
        );
    }
}

/// The letters and digits of `text`, sorted.
fn letters(text: &str) -> Vec<char> {
    let mut all: Vec<char> = text.chars().filter(|c| c.is_alphanumeric()).collect();
    all.sort_unstable();
    all
}

/// The letters of the text elements of the written body, headers and footers.
fn written(doc: &Document, mode: super::super::DocxMode) -> Vec<char> {
    let opts = DocxOptions {
        layout: DocxLayout {
            mode,
            ..DocxLayout::default()
        },
        ..DocxOptions::default()
    };
    let mut text = String::new();
    for e in crate::formats::zip::entries(&doc.to_docx(&opts).unwrap().data).unwrap() {
        let name = String::from_utf8_lossy(&e.name).into_owned();
        if !(name.starts_with("word/") && name.ends_with(".xml")) || name.contains("numbering") {
            continue;
        }
        let xml = String::from_utf8(e.data(u64::MAX).unwrap()).unwrap();
        for part in xml.split("<w:t").skip(1) {
            // Not `<w:tbl>` and its like.
            if part.starts_with([' ', '>']) {
                let inside = part.split_once('>').map_or("", |p| p.1);
                text.push_str(inside.split('<').next().unwrap_or(""));
            }
        }
    }
    letters(&text)
}

#[test]
fn every_letter_of_the_pages_is_in_the_written_parts() {
    let drawn = [
        "Quarterly figures",
        "Region",
        "North",
        "Sales",
        "Forty",
        "A line in a shaded box",
        "Closing words of the report",
    ];
    let doc = page(|d| {
        say(d, 40.0, 40.0, drawn[0]);
        for y in [80.0, 100.0, 120.0] {
            line(d, 40.0, y, 240.0, y);
        }
        for x in [40.0, 140.0, 240.0] {
            line(d, x, 80.0, x, 120.0);
        }
        say(d, 46.0, 94.0, drawn[1]);
        say(d, 146.0, 94.0, drawn[2]);
        say(d, 46.0, 114.0, drawn[3]);
        say(d, 146.0, 114.0, drawn[4]);
        fill(d, 36.0, 160.0, 220.0, 30.0, (0.9, 0.9, 0.6));
        say(d, 46.0, 178.0, drawn[5]);
        say(d, 40.0, 300.0, drawn[6]);
    });
    let expected = letters(&drawn.concat());
    for mode in [super::super::DocxMode::Flow, super::super::DocxMode::Fixed] {
        assert_eq!(written(&doc, mode), expected, "{mode:?}");
    }
}

#[test]
fn a_fixed_page_is_one_small_paragraph_whatever_it_holds() {
    let doc = page(|d| {
        for i in 0..40 {
            say(d, 40.0, 20.0 + 11.0 * f64::from(i), "A page full of text");
        }
        image(d, 40.0, 470.0, 300.0, 20.0, 90);
    });
    let layout = DocxLayout {
        mode: super::super::DocxMode::Fixed,
        ..DocxLayout::default()
    };
    let (model, _) = convert_with(&doc, layout);
    let all = paragraphs(&model);
    assert_eq!(all.len(), 1);
    assert_eq!(blocks(&model).count(), 1);
    assert_eq!(all[0].pitch, Some(1.0));
    assert!(all[0].content.iter().all(|i| matches!(
        i,
        Inline::Box(_) | Inline::Picture(super::super::model::Placed { float: Some(_), .. })
    )));
}
