//! `info`, `text`, `search`, `fields` and `verify`.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

mod common;

use common::{Dir, make, save};
use quire_pdf::{
    Metadata, NewField, NewFieldKind, OutlineItem, OutlineTarget, Rect, SaveOptions, View,
};
use serde_json::{Value, json};

fn parsed(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

#[test]
fn info_counts_and_groups() {
    let dir = Dir::new("info");
    let mut doc = make(&["a", "b", "c"], 1.2);
    doc.rotate_pages(&[2], 90).unwrap();
    doc.insert_blank_page(3, Some((595.276, 841.89))).unwrap();
    doc.set_metadata(&Metadata {
        title: Some("A title".into()),
        author: Some("An\nauthor".into()),
        ..Metadata::default()
    })
    .unwrap();
    let mut top = OutlineItem::new(
        "One",
        OutlineTarget::Page {
            page: 0,
            view: View::Fit,
        },
    );
    top.children
        .push(OutlineItem::new("Two", OutlineTarget::None));
    doc.set_outline(&[top]).unwrap();
    dir.write("a.pdf", save(&doc));

    let out = dir.ok(&["info", "a.pdf"]).stdout;
    assert!(out.starts_with("Pages: 4\n"), "{out}");
    assert!(out.contains("  1-3: 300 x 300 pt\n"), "{out}");
    assert!(out.contains("  4: 595.28 x 841.89 pt\n"), "{out}");
    assert!(out.contains("Encrypted: no\n"));
    assert!(out.contains("Title: A title\n"));
    assert!(out.contains("Author: An author\n"), "{out}");
    assert!(out.contains("Bookmarks: 2\n"));
    assert!(!out.contains("Subject"));

    let v = parsed(&dir.ok(&["info", "a.pdf", "--json"]).stdout);
    assert_eq!(v["pageCount"], 4);
    assert_eq!(v["pages"][3]["page"], 4);
    assert_eq!(v["pages"][3]["width"], 595.28);
    assert_eq!(v["metadata"]["title"], "A title");
    assert_eq!(v["bookmarks"], 2);
    assert_eq!(v["encrypted"], false);
}

#[test]
fn passwords_open_encrypted_files() {
    let dir = Dir::new("passwords");
    let file = dir.take("encrypted-aes128.pdf");

    let none = dir.fails(&["info", &file]);
    assert!(none.contains("needs a password"), "{none}");
    assert!(none.contains("--password-file"));
    let wrong = dir.fails(&["info", &file, "--password", "nope"]);
    assert!(wrong.contains("wrong password"), "{wrong}");

    let out = dir.ok(&["info", &file, "--password", "user"]).stdout;
    assert!(out.contains("Encrypted: yes"));
    dir.write("pw.txt", "owner\r\nmore\n");
    dir.ok(&["--password-file", "pw.txt", "info", &file]);
    let both = dir.fails(&[
        "info",
        &file,
        "--password",
        "x",
        "--password-file",
        "pw.txt",
    ]);
    assert!(both.contains("--password"), "{both}");
    let both = dir.fails(&[
        "--password",
        "x",
        "info",
        &file,
        "--password-file",
        "pw.txt",
    ]);
    assert!(both.contains("--password"), "{both}");
}

#[test]
fn text_formats() {
    let dir = Dir::new("text");
    let file = dir.take("classic.pdf");

    let plain = dir.ok(&["text", &file]).stdout;
    let pages: Vec<&str> = plain.split('\u{c}').collect();
    assert_eq!(pages.len(), 3, "{plain:?}");
    assert_eq!(pages[1].trim(), "Page 2");

    let last = dir.ok(&["text", &file, "-p", "last,1"]).stdout;
    let pages: Vec<&str> = last.split('\u{c}').map(str::trim).collect();
    assert_eq!(pages, ["Page 3", "Page 1"]);

    let v = parsed(
        &dir.ok(&["text", &file, "--format", "json", "-p", "2-3"])
            .stdout,
    );
    assert_eq!(v[0]["page"], 2);
    assert_eq!(v[1]["page"], 3);
    assert_eq!(v[0]["blocks"][0]["lines"][0]["text"], "Page 2");

    dir.ok(&["text", &file, "--format", "html", "-o", "a.html"]);
    let html = String::from_utf8(dir.read("a.html")).unwrap();
    assert!(html.starts_with("<!DOCTYPE html>"), "{html}");
    assert!(html.contains("<meta charset=\"utf-8\">"));
    assert_eq!(html.matches("class=\"page\"").count(), 3);
    assert!(html.trim_end().ends_with("</html>"));

    let range = dir.fails(&["text", &file, "-p", "4", "-o", "no.txt"]);
    assert!(range.contains("page 4 is out of range 1-3"), "{range}");
    assert!(!dir.exists("no.txt"));
    let word = dir.fails(&["text", &file, "-p", "first"]);
    assert!(word.contains("'first' is not a page number"), "{word}");
}

#[test]
fn search_answers_with_boxes() {
    let dir = Dir::new("search");
    dir.write("a.pdf", save(&make(&["nothing", "one Needle two"], 1.2)));

    let out = dir.ok(&["search", "a.pdf", "needle"]).stdout;
    let (area, line) = out.trim_end().split_once('\t').unwrap();
    assert_eq!(line, "one Needle two");
    let (page, numbers) = area.split_once(':').unwrap();
    assert_eq!(page, "2");
    let numbers: Vec<f64> = numbers.split(',').map(|n| n.parse().unwrap()).collect();
    assert_eq!(numbers.len(), 4);
    assert!(numbers[0] > 20.0 && numbers[2] > numbers[0] && numbers[3] > numbers[1]);

    let v = parsed(&dir.ok(&["search", "a.pdf", "needle", "--json"]).stdout);
    assert_eq!(v[0]["page"], 2);
    assert_eq!(v[0]["boxes"][0].as_array().unwrap().len(), 4);

    // A match over two lines has a box on each.
    dir.write("b.pdf", save(&make(&["end of\nthe line"], 1.2)));
    let out = dir.ok(&["search", "b.pdf", "of the"]).stdout;
    let (boxes, _) = out.split_once('\t').unwrap();
    assert_eq!(boxes.split(' ').count(), 2, "{out}");

    for args in [
        &["search", "a.pdf", "needle", "--case-sensitive"][..],
        &["search", "a.pdf", "needle", "-p", "1"],
        &["search", "a.pdf", "absent"],
    ] {
        let run = dir.run(args);
        assert_eq!((run.code, run.stdout.as_str()), (1, ""), "{args:?}");
    }
    dir.fails(&["search", "a.pdf", " "]);
}

#[test]
fn fields_lists_the_form() {
    let dir = Dir::new("fields");
    let mut doc = make(&["form"], 1.2);
    let kind = NewFieldKind::ListBox {
        options: vec!["a".into(), "b".into()],
        selected: vec!["b".into()],
        multi: true,
    };
    let rect = Rect::new(20.0, 100.0, 120.0, 160.0);
    doc.add_field(0, &NewField::new("pick", kind, rect))
        .unwrap();
    dir.write("a.pdf", save(&doc));

    let out = dir.ok(&["fields", "a.pdf"]).stdout;
    assert_eq!(out, "pick\tlist\tb\ta, b\n");
    let v = parsed(&dir.ok(&["fields", "a.pdf", "--json"]).stdout);
    assert_eq!(v[0]["name"], "pick");
    assert_eq!(v[0]["value"], json!(["b"]));
    assert_eq!(v[0]["options"], json!(["a", "b"]));
}

#[test]
fn verify_passes_and_fails() {
    let dir = Dir::new("verify");
    let signed = dir.take("sign/verify/rsa.pdf");
    let ca = dir.take("sign/ca.pem");
    let other = dir.take("sign/verify/root.pem");

    let out = dir.ok(&["verify", &signed]).stdout;
    assert!(out.contains("Signature: Sig1"), "{out}");
    assert!(out.contains("Integrity: intact"));
    assert!(out.contains("Later changes: none"));
    assert!(out.contains("Trust: not-checked"));
    assert!(out.contains("revocation is not checked"));

    // 2027-01-01, inside the test certificates' life.
    let at = "1798761600";
    let out = dir
        .ok(&["verify", &signed, "--roots", &ca, "--at", at])
        .stdout;
    assert!(out.contains("Trust: trusted"), "{out}");
    let run = dir.run(&["verify", &signed, "--roots", &other, "--at", at]);
    assert_eq!(run.code, 1, "{}", run.stdout);
    assert!(run.stdout.contains("Trust: untrusted"));

    let json = dir.ok(&["verify", &signed, "--json"]).stdout;
    assert_eq!(parsed(&json)[0]["integrity"]["status"], "intact");

    // A byte changed inside what was signed.
    let mut data = dir.read(&signed);
    let header = data.iter().position(|&b| b == b'\n').unwrap();
    data[header + 2] ^= 1;
    dir.write("altered.pdf", data);
    let run = dir.run(&["verify", "altered.pdf"]);
    assert_eq!(run.code, 1, "{}{}", run.stdout, run.stderr);
    assert!(run.stdout.contains("Integrity: altered"), "{}", run.stdout);
    assert!(run.stdout.contains("NOT passed"));

    // A page turned after signing: the signed bytes are intact, the page isn't.
    let mut doc = dir.open(&signed);
    doc.rotate_pages(&[0], 90).unwrap();
    let incremental = SaveOptions {
        incremental: true,
        ..SaveOptions::default()
    };
    dir.write("turned.pdf", doc.save(&incremental).unwrap());
    let run = dir.run(&["verify", "turned.pdf"]);
    assert_eq!(run.code, 1, "{}{}", run.stdout, run.stderr);
    assert!(run.stdout.contains("Integrity: intact"), "{}", run.stdout);
    assert!(run.stdout.contains("OTHER CHANGES"), "{}", run.stdout);

    let unsigned = dir.take("classic.pdf");
    let run = dir.run(&["verify", &unsigned]);
    assert_eq!((run.code, run.stdout.as_str()), (1, "No signatures.\n"));
    let run = dir.run(&["verify", &unsigned, "--json"]);
    assert_eq!((run.code, run.stdout.as_str()), (1, "[]\n"));
    dir.fails(&["verify", &unsigned, "--at", at]);
}
