//! `redact`.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

mod common;

use common::{Dir, finds, make, save, texts};
use quire_pdf::{
    DrawTextOptions, ImageFit, ImageStamp, Metadata, OutlineItem, OutlineTarget, PixelFormat, Rect,
    RenderOptions,
};

/// Lines that overlap: 16 pt apart, with glyph boxes over 18 pt high.
const TIGHT: &str = "above gypsy line\nkeep SECRET keep\nbelow TALL line";
const LEADING: f64 = 0.8;

#[test]
fn neighbours_survive_tight_leading() {
    let dir = Dir::new("tight");
    dir.write("a.pdf", save(&make(&[TIGHT], LEADING)));

    let run = dir.ok(&["redact", "a.pdf", "-o", "r.pdf", "--text", "secret"]);
    assert!(
        run.stderr.contains("page 1: removed 6 characters"),
        "{}",
        run.stderr
    );
    let doc = dir.open("r.pdf");
    assert!(!finds(&doc, "secret"));
    let lines = texts(&doc);
    let lines: Vec<&str> = lines[0].lines().collect();
    assert_eq!(lines[0], "above gypsy line");
    assert_eq!(lines[2], "below TALL line");
    let words: Vec<&str> = lines[1].split_whitespace().collect();
    assert_eq!(words, ["keep", "keep"]);

    // The match's whole box, as `--area`, reaches into the other lines: the
    // trimming is what saved them.
    let area = dir.ok(&["search", "a.pdf", "secret"]).stdout;
    let area = area.split('\t').next().unwrap();
    dir.ok(&["redact", "a.pdf", "-o", "whole.pdf", "--area", area]);
    let doc = dir.open("whole.pdf");
    assert!(!finds(&doc, "secret"));
    assert!(!finds(&doc, "above gypsy line") && !finds(&doc, "below TALL line"));
}

#[test]
fn neighbours_on_the_same_line_survive() {
    let dir = Dir::new("inside");
    dir.write("a.pdf", save(&make(&["secretary of state"], 1.2)));
    dir.ok(&["redact", "a.pdf", "-o", "r.pdf", "--text", "cret"]);
    let text = texts(&dir.open("r.pdf")).join("");
    let words: Vec<&str> = text.split_whitespace().collect();
    assert_eq!(words, ["se", "ary", "of", "state"]);
}

#[test]
fn matches_on_every_chosen_page() {
    let dir = Dir::new("many");
    let pages = ["one Name here", "none", "name name\nNAME"];
    dir.write("a.pdf", save(&make(&pages, 1.2)));

    dir.ok(&["redact", "a.pdf", "-o", "all.pdf", "--text", "name"]);
    let doc = dir.open("all.pdf");
    assert!(!finds(&doc, "name"));
    assert_eq!(texts(&doc)[1], "none");

    dir.ok(&[
        "redact", "a.pdf", "-o", "p.pdf", "--text", "name", "-p", "last",
    ]);
    let doc = dir.open("p.pdf");
    assert!(finds(&doc, "one name here"));
    assert!(!finds(&doc, "name name"));

    dir.ok(&[
        "redact",
        "a.pdf",
        "-o",
        "c.pdf",
        "--text",
        "Name",
        "--case-sensitive",
        "--no-box",
    ]);
    let text = texts(&dir.open("c.pdf")).join("\n");
    assert!(!text.contains("Name") && text.contains("NAME"), "{text}");
}

#[test]
fn text_not_found_writes_nothing() {
    let dir = Dir::new("missing");
    dir.write("a.pdf", save(&make(&["here I am"], 1.2)));
    let run = dir.run(&[
        "redact", "a.pdf", "-o", "r.pdf", "--text", "here", "--text", "there",
    ]);
    assert_eq!(run.code, 1, "{}", run.stderr);
    assert!(run.stderr.contains("\"there\" not found"), "{}", run.stderr);
    assert!(!run.stderr.contains("\"here\""));
    assert!(!dir.exists("r.pdf"));

    dir.fails(&["redact", "a.pdf", "-o", "r.pdf"]);
    dir.fails(&["redact", "a.pdf", "-o", "r.pdf", "--text", ""]);
    let page = dir.fails(&["redact", "a.pdf", "-o", "r.pdf", "--area", "2:0,0,9,9"]);
    assert!(page.contains("page 2 is out of range 1-1"), "{page}");
    dir.fails(&["redact", "a.pdf", "-o", "r.pdf", "--area", "0:0,0,9,9"]);
    dir.fails(&["redact", "a.pdf", "-o", "r.pdf", "--area", "1:0,0,0,9"]);
    dir.fails(&["redact", "a.pdf", "-o", "r.pdf", "--area", "1:0,0,9"]);
    dir.fails(&[
        "redact",
        "a.pdf",
        "-o",
        "r.pdf",
        "--area",
        "1:0,0,9,9",
        "-p",
        "1",
    ]);
    dir.fails(&["redact", "a.pdf", "-o", "a.pdf", "--text", "here"]);
    assert!(!dir.exists("r.pdf"));
}

#[test]
fn whole_boxes_over_images() {
    let dir = Dir::new("scan");
    let mut options = RenderOptions::default();
    options.format = PixelFormat::Rgb;
    let picture = make(&["pixels"], 1.2).render_page(0, &options).unwrap();
    let mut doc = make(&[TIGHT], LEADING);
    let stamp = ImageStamp {
        fit: ImageFit::Fill,
        ..ImageStamp::default()
    };
    let all = Rect::new(0.0, 0.0, 300.0, 300.0);
    doc.place_image(0, &picture.to_png(), all, &stamp).unwrap();
    dir.write("a.pdf", save(&doc));

    let run = dir.ok(&["redact", "a.pdf", "-o", "r.pdf", "--text", "secret"]);
    assert!(run.stderr.contains("painted-over image"), "{}", run.stderr);
    let doc = dir.open("r.pdf");
    assert!(!finds(&doc, "secret"));
    // A trimmed box would leave the picture's pixels at its edges, so the
    // whole box is used and the neighbours under it go.
    assert!(!finds(&doc, "above gypsy line"));
}

#[test]
fn encrypted_input_is_noted() {
    let dir = Dir::new("redact-encrypted");
    let file = dir.take("encrypted-aes128.pdf");
    let run = dir.ok(&[
        "redact",
        &file,
        "-o",
        "r.pdf",
        "--text",
        "Page 2",
        "--password",
        "user",
    ]);
    assert!(run.stderr.contains("not encrypted"), "{}", run.stderr);
    let doc = dir.open("r.pdf");
    assert!(!doc.was_encrypted() && !finds(&doc, "Page 2"));
}

#[test]
fn rotated_pages_and_matches_over_lines() {
    let dir = Dir::new("rotated");
    for degrees in [90, 180, 270] {
        // Turned before the text is drawn, so it shows upright.
        let mut doc = make(&[""], LEADING);
        doc.rotate_pages(&[0], degrees).unwrap();
        let options = DrawTextOptions {
            size: 20.0,
            line_height: LEADING,
            ..DrawTextOptions::default()
        };
        let rect = Rect::new(20.0, 20.0, 290.0, 290.0);
        doc.draw_text(0, TIGHT, rect, &options).unwrap();
        dir.write("a.pdf", save(&doc));

        dir.ok(&["redact", "a.pdf", "-o", "r.pdf", "--text", "secret"]);
        let out = dir.open("r.pdf");
        assert!(!finds(&out, "secret"), "{degrees}");
        assert!(finds(&out, "above gypsy line"), "{degrees}");
        assert!(finds(&out, "below TALL line"), "{degrees}");
    }

    dir.write("b.pdf", save(&make(&[TIGHT], LEADING)));
    dir.ok(&[
        "redact",
        "b.pdf",
        "-o",
        "r.pdf",
        "--text",
        "secret keep below",
    ]);
    let text = texts(&dir.open("r.pdf")).join("");
    let words: Vec<&str> = text.split_whitespace().collect();
    assert_eq!(words, ["above", "gypsy", "line", "keep", "TALL", "line"]);
}

#[test]
fn warns_about_text_outside_page_content() {
    let dir = Dir::new("elsewhere");
    let mut doc = make(&["a Secret here"], 1.2);
    doc.set_metadata(&Metadata {
        title: Some("The Secret".to_owned()),
        ..Metadata::default()
    })
    .unwrap();
    let mut top = OutlineItem::new("Top", OutlineTarget::None);
    top.children = vec![OutlineItem::new("On secrets", OutlineTarget::None)];
    doc.set_outline(&[top]).unwrap();
    dir.write("a.pdf", save(&doc));

    // `--quiet` does not hide it.
    let args = ["redact", "a.pdf", "-q", "-o", "r.pdf", "--text", "secret"];
    let err = dir.ok(&args).stderr;
    assert!(err.contains("also in the metadata"), "{err}");
    assert!(err.contains("also in the bookmarks"), "{err}");
    assert!(!err.contains("form fields"), "{err}");

    // The lower-case bookmark is not a match any more.
    let args = [&args[..6], &["Secret", "--case-sensitive"]].concat();
    let err = dir.ok(&args).stderr;
    assert!(err.contains("also in the metadata"), "{err}");
    assert!(!err.contains("bookmarks"), "{err}");
}
