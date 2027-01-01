//! Steps 1 to 3, 6, 9, 10 and 11: what is read, as paragraphs, runs and
//! lists.

use super::super::model::{Align, Link, Marker, NumberFormat, Script};
use super::*;
use crate::outline::OutlineTarget;
use crate::textdraw::DrawFont;

/// Courier at 10 pt, 6 pt a letter.
fn mono(d: &mut Drawing, x: f64, y: f64, s: &str) {
    font(d, x, y, s, 10.0, "Courier");
}

/// `words` spread over `width` from `x`.
fn justified(d: &mut Drawing, x: f64, y: f64, words: &[&str], width: f64) {
    let ink: f64 = words.iter().map(|w| 6.0 * w.len() as f64).sum();
    let gap = (width - ink) / (words.len() - 1) as f64;
    let mut at = x;
    for w in words {
        mono(d, at, y, w);
        at += 6.0 * w.len() as f64 + gap;
    }
}

fn codes(warnings: &[DocxWarning]) -> Vec<&str> {
    warnings.iter().map(|w| w.code).collect()
}

fn hidden(d: &mut Drawing, x: f64, y: f64, s: &str) {
    let width = 6.0 * s.len() as f64;
    d.hidden_text(
        x,
        y,
        s,
        DrawFont::Standard("Helvetica".to_owned()),
        10.0,
        width,
    );
}

#[test]
fn hidden_text_under_drawn_text_is_left_out() {
    let doc = page(|d| {
        say(d, 50.0, 60.0, "Shown words");
        hidden(d, 50.0, 200.0, "secret words");
    });
    assert_eq!(texts(&convert(&doc)), ["Shown words"]);
}

#[test]
fn a_scan_keeps_its_text_layer_and_loses_its_picture() {
    let doc = page(|d| {
        image(d, 0.0, 0.0, W, H, 200);
        hidden(d, 50.0, 100.0, "read by the machine");
    });
    let (model, warnings) = convert_with(&doc, DocxLayout::default());
    assert_eq!(codes(&warnings), ["hidden-text"]);
    assert_eq!(texts(&model), ["read by the machine"]);
    assert!(model.pictures.is_empty());
}

#[test]
fn hidden_text_alone_is_kept() {
    let doc = page(|d| hidden(d, 50.0, 100.0, "only a text layer"));
    assert_eq!(texts(&convert(&doc)), ["only a text layer"]);
}

#[test]
fn a_page_without_text_becomes_one_picture() {
    let doc = page(|d| fill(d, 20.0, 20.0, 300.0, 300.0, (0.2, 0.3, 0.4)));
    let (model, warnings) = convert_with(&doc, DocxLayout::default());
    assert_eq!(codes(&warnings), ["page-as-picture"]);
    assert_eq!(model.pictures.len(), 1);
    assert!(model.pictures[0].data.len() > 100);
}

#[test]
fn a_blank_page_stays_blank() {
    let doc = page(|_| {});
    let (model, warnings) = convert_with(&doc, DocxLayout::default());
    assert!(warnings.is_empty() && model.pictures.is_empty());
    assert_eq!(model.sections.len(), 1);
    assert_eq!((model.sections[0].width, model.sections[0].height), (W, H));
}

#[test]
fn lines_make_paragraphs_and_hyphenated_words_join() {
    let doc = page(|d| {
        mono(d, 50.0, 60.0, "The first paragraph has a long exam-");
        mono(d, 50.0, 72.0, "ple that carries on into the next line");
        mono(d, 50.0, 84.0, "and ends here.");
        mono(d, 50.0, 112.0, "A second one stands apart from it.");
    });
    let model = convert(&doc);
    assert_eq!(
        texts(&model),
        [
            "The first paragraph has a long example that carries on into the next line and ends here.",
            "A second one stands apart from it.",
        ]
    );
    let p = paragraphs(&model)[0];
    assert_eq!(p.align, Align::Start);
    assert!((p.pitch.unwrap() - 12.0).abs() < 0.1);
}

#[test]
fn centred_right_and_justified_paragraphs() {
    let doc = page(|d| {
        mono(d, 134.0, 60.0, "A centred heading line");
        mono(d, 149.0, 72.0, "and a shorter one");
        justified(
            d,
            50.0,
            120.0,
            &["the", "quick", "brown", "fox", "jumps", "over", "the"],
            300.0,
        );
        justified(
            d,
            50.0,
            132.0,
            &["lazy", "dog", "and", "runs", "off", "into", "a"],
            300.0,
        );
        mono(d, 50.0, 144.0, "wood.");
        mono(d, 272.0, 200.0, "Signed by me,");
        mono(d, 296.0, 212.0, "31 March.");
    });
    let model = convert(&doc);
    let all = paragraphs(&model);
    let found: Vec<(String, Align)> = all
        .iter()
        .filter(|p| !p.content.is_empty())
        .map(|p| (says(p), p.align))
        .collect();
    assert_eq!(found[0].1, Align::Center, "{found:?}");
    assert!(found.iter().any(|f| f.1 == Align::Justify), "{found:?}");
    assert!(found.iter().any(|f| f.1 == Align::End), "{found:?}");
}

#[test]
fn indented_first_lines() {
    let doc = page(|d| {
        mono(d, 68.0, 60.0, "Every paragraph of this book is indented");
        mono(d, 50.0, 72.0, "and goes on to the right hand edge of it so");
        mono(d, 68.0, 84.0, "The next one starts in the same way here");
        mono(d, 50.0, 96.0, "and ends.");
    });
    let model = convert(&doc);
    let all = paragraphs(&model);
    assert_eq!(all.len(), 2, "{:?}", texts(&model));
    assert!((all[0].first_line - 18.0).abs() < 1.0);
}

#[test]
fn short_lines_ended_on_purpose_keep_their_breaks() {
    let doc = page(|d| {
        mono(
            d,
            50.0,
            60.0,
            "A long line that sets the width of the page text",
        );
        mono(d, 50.0, 100.0, "Ada Lovelace");
        mono(d, 50.0, 112.0, "12 High Street");
        mono(d, 50.0, 124.0, "London");
    });
    assert_eq!(
        texts(&convert(&doc))[1],
        "Ada Lovelace\n12 High Street\nLondon"
    );
}

#[test]
fn a_line_with_room_left_keeps_its_break_whatever_its_case() {
    let doc = page(|d| {
        mono(
            d,
            50.0,
            60.0,
            "A long line that sets the width of the page text",
        );
        mono(d, 50.0, 100.0, "ada lovelace,");
        mono(d, 50.0, 112.0, "analyst and metaphysician");
    });
    assert_eq!(
        texts(&convert(&doc))[1],
        "ada lovelace,\nanalyst and metaphysician"
    );
}

#[test]
fn rows_of_short_labels_become_hanging_paragraphs() {
    let doc = page(|d| {
        mono(d, 50.0, 60.0, "W");
        mono(d, 110.0, 60.0, "whitespace is required at this place and");
        mono(d, 110.0, 72.0, "goes on to a second line of the text");
        mono(d, 50.0, 84.0, "n/a");
        mono(d, 110.0, 84.0, "not allowed");
    });
    let model = convert(&doc);
    let all = paragraphs(&model);
    assert_eq!(all.len(), 2, "{:?}", texts(&model));
    assert!(
        says(all[0]).starts_with("W\twhitespace"),
        "{:?}",
        says(all[0])
    );
    assert_eq!(says(all[1]), "n/a\tnot allowed");
    assert!((all[0].indent - 60.0).abs() < 1.0 && (all[0].first_line + 60.0).abs() < 1.0);
    assert_eq!(all[0].tabs.len(), 1);
}

#[test]
fn small_shapes_before_lines_are_bullets_of_a_list() {
    let doc = page(|d| {
        for (i, item) in ["First item", "Second item", "Third"].iter().enumerate() {
            let y = 100.0 + 16.0 * i as f64;
            fill(d, 50.0, y - 5.0, 3.0, 3.0, (0.2, 0.2, 0.2));
            mono(d, 62.0, y, item);
        }
    });
    let model = convert(&doc);
    let all = paragraphs(&model);
    assert_eq!(all.len(), 3, "{:?}", texts(&model));
    assert!(all.iter().all(|p| p.list.is_some()));
    assert_eq!(says(all[2]), "Third");
}

#[test]
fn runs_have_families_and_styles() {
    let doc = page(|d| {
        font(d, 50.0, 60.0, "Plain", 11.0, "Helvetica");
        font(d, 90.0, 60.0, "bold", 11.0, "Times-BoldItalic");
        font(d, 130.0, 60.0, "code", 11.0, "Courier");
    });
    let model = convert(&doc);
    let p = paragraphs(&model)[0];
    let runs: Vec<(String, String, bool, bool, f64)> = p
        .content
        .iter()
        .filter_map(|i| match i {
            Inline::Text { text, style, .. } => Some((
                text.trim().to_owned(),
                model.fonts[style.font].name.clone(),
                style.bold,
                style.italic,
                style.size,
            )),
            _ => None,
        })
        .collect();
    let run = |t: &str, f: &str, b, i| (t.to_owned(), f.to_owned(), b, i, 11.0);
    assert_eq!(
        runs,
        [
            run("Plain", "Arial", false, false),
            run("bold", "Times New Roman", true, true),
            run("code", "Courier New", false, false),
        ]
    );
}

fn styles(p: &Paragraph) -> Vec<(String, super::super::model::RunStyle)> {
    p.content
        .iter()
        .filter_map(|i| match i {
            Inline::Text { text, style, .. } => Some((text.trim().to_owned(), *style)),
            _ => None,
        })
        .collect()
}

#[test]
fn superscripts_and_subscripts() {
    let doc = page(|d| {
        say(d, 50.0, 60.0, "Water is H");
        font(d, 97.0, 62.0, "2", 6.0, "Helvetica");
        say(d, 100.5, 60.0, "O and E is mc");
        font(d, 167.0, 56.0, "2", 6.0, "Helvetica");
    });
    let model = convert(&doc);
    let found: Vec<(String, Script, f64)> = styles(paragraphs(&model)[0])
        .into_iter()
        .filter(|(_, s)| s.script != Script::Normal)
        .map(|(t, s)| (t, s.script, s.size))
        .collect();
    assert_eq!(
        found,
        [
            ("2".to_owned(), Script::Sub, 10.0),
            ("2".to_owned(), Script::Super, 10.0)
        ]
    );
}

#[test]
fn underline_strike_and_shade() {
    let doc = page(|d| {
        mono(d, 50.0, 60.0, "plain under plain");
        line(d, 86.0, 61.5, 116.0, 61.5);
        mono(d, 50.0, 100.0, "plain struck plain");
        line(d, 86.0, 97.0, 122.0, 97.0);
        fill(d, 86.0, 131.0, 30.0, 12.0, (1.0, 1.0, 0.0));
        mono(d, 50.0, 140.0, "plain shade plain");
    });
    let model = convert(&doc);
    let marked: Vec<(String, bool, bool, Option<u32>)> = paragraphs(&model)
        .into_iter()
        .flat_map(styles)
        .filter(|(_, s)| s.underline || s.strike || s.shade.is_some())
        .map(|(t, s)| (t, s.underline, s.strike, s.shade))
        .collect();
    assert_eq!(
        marked,
        [
            ("under".to_owned(), true, false, None),
            ("struck".to_owned(), false, true, None),
            ("shade".to_owned(), false, false, Some(0xffff00)),
        ]
    );
}

#[test]
fn a_rule_between_paragraphs_goes_with_one() {
    let doc = page(|d| {
        say(d, 50.0, 60.0, "Above the rule.");
        line(d, 50.0, 80.0, 350.0, 80.0);
        say(d, 50.0, 120.0, "Below the rule.");
    });
    let model = convert(&doc);
    assert!(
        paragraphs(&model)
            .iter()
            .any(|p| p.rule_above.is_some() || p.rule_below.is_some())
    );
    assert!(model.pictures.is_empty());
}

#[test]
fn web_and_mail_links_only() {
    let mut doc = page(|d| {
        mono(d, 50.0, 60.0, "see the site today");
        mono(d, 50.0, 100.0, "or a script");
    });
    // User space: y up.
    let mut link = |x0: f64, y: f64, x1: f64, uri: &str| {
        let rect = [x0, H - y - 2.0, x1, H - y + 10.0];
        doc.add_link(0, rect, &OutlineTarget::Uri(uri.to_owned()))
            .unwrap();
    };
    link(98.0, 60.0, 122.0, "https://example.com/");
    link(50.0, 100.0, 116.0, "javascript:alert(1)");
    let model = convert(&doc);
    let linked: Vec<(String, Link)> = paragraphs(&model)
        .into_iter()
        .flat_map(|p| &p.content)
        .filter_map(|i| match i {
            Inline::Text {
                text,
                link: Some(l),
                ..
            } => Some((text.trim().to_owned(), l.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        linked,
        [(
            "site".to_owned(),
            Link::Web("https://example.com/".to_owned())
        )]
    );
}

#[test]
fn numbered_and_bulleted_lists() {
    let doc = page(|d| {
        say(d, 50.0, 60.0, "Things to take:");
        say(d, 60.0, 90.0, "3. a map of the area");
        say(d, 60.0, 104.0, "4. some water");
        say(d, 80.0, 118.0, "- still");
        say(d, 80.0, 132.0, "- sparkling");
        say(d, 60.0, 146.0, "5. a hat");
    });
    let model = convert(&doc);
    let items: Vec<(String, Option<(usize, u8)>)> = paragraphs(&model)
        .iter()
        .skip(1)
        .map(|p| (says(p), p.list))
        .collect();
    let levels: Vec<u8> = items.iter().filter_map(|i| i.1.map(|l| l.1)).collect();
    assert_eq!(levels, [0, 0, 1, 1, 0], "{items:?}");
    assert_eq!(items[0].0, "a map of the area");
    let list = &model.lists[items[0].1.unwrap().0];
    assert_eq!(
        list.levels[0].marker,
        Marker::Number {
            format: NumberFormat::Decimal,
            start: 3,
            before: String::new(),
            after: ".".to_owned(),
        }
    );
    assert!(matches!(list.levels[1].marker, Marker::Bullet(_)));
}

#[test]
fn numbers_that_skip_stay_as_text() {
    let doc = page(|d| {
        say(d, 50.0, 60.0, "7. seventh clause");
        say(d, 50.0, 90.0, "12. twelfth clause");
    });
    let model = convert(&doc);
    let all = paragraphs(&model);
    assert!(all.iter().all(|p| p.list.is_none()));
    assert_eq!(texts(&model), ["7.\tseventh clause", "12.\ttwelfth clause"]);
}

#[test]
fn a_dropped_capital_starts_its_paragraph() {
    let doc = page(|d| {
        font(d, 50.0, 72.0, "I", 34.0, "Courier");
        mono(d, 72.0, 60.0, "lse was born in a town by the");
        mono(d, 72.0, 72.0, "river and went to school there");
        mono(d, 50.0, 84.0, "until the age of eleven years.");
    });
    let first = texts(&convert(&doc)).into_iter().next().unwrap_or_default();
    assert!(first.starts_with("Ilse was born"), "{first}");
}

#[test]
fn running_text_is_not_broken_after_a_fairly_full_line() {
    let words = |n: usize| "nnnn ".repeat(n).trim_end().to_owned();
    let doc = page(|d| {
        for (i, n) in [14, 14, 11, 14, 14, 6].into_iter().enumerate() {
            say(d, 20.0, 100.0 + 12.0 * i as f64, &words(n));
        }
    });
    let model = convert(&doc);
    let said: Vec<_> = paragraphs(&model).into_iter().map(says).collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(!said[0].contains('\n'), "{said:?}");
}

#[test]
fn a_number_whose_lines_go_back_out_is_a_first_line_indent() {
    let doc = page(|d| {
        say(
            d,
            80.0,
            100.0,
            "c.  Of the money set aside for each fiscal year in",
        );
        say(
            d,
            40.0,
            112.0,
            "this subsection an amount not above five percent may be",
        );
        say(
            d,
            40.0,
            124.0,
            "used by the department for what running it costs.",
        );
    });
    let model = convert(&doc);
    let all = paragraphs(&model);
    assert_eq!(all.len(), 1, "{:?}", texts(&model));
    assert!(says(all[0]).starts_with("c."), "{}", says(all[0]));
    assert!(all[0].first_line > 30.0, "{}", all[0].first_line);
    assert!(model.lists.is_empty());
}
