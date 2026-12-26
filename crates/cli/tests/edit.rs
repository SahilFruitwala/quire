//! `compress`, `encrypt`, `decrypt`, `fill`, `from-images` and `repair`.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

mod common;

use common::{Dir, make, open, page_count, save, texts};
use quire_pdf::{FieldKind, NewField, NewFieldKind, PixelFormat, Rect, RenderOptions};

const NOTE: &str = "quire: note: the output is not encrypted";

#[test]
fn compress_reports_and_keeps_the_text() {
    let dir = Dir::new("compress");
    let file = dir.take("classic.pdf");
    let before = dir.read(&file).len();

    let run = dir.ok(&["compress", &file, "-o", "c.pdf"]);
    let after = dir.read("c.pdf").len();
    let line = format!("quire: {file}: {before} -> {after} bytes (");
    assert!(run.stderr.starts_with(&line), "{}", run.stderr);
    assert!(run.stderr.contains("% smaller)"));
    assert_eq!(texts(&dir.open("c.pdf")), ["Page 1", "Page 2", "Page 3"]);

    let run = dir.ok(&["compress", &file, "-o", "q.pdf", "--lossy", "--gray", "-q"]);
    assert_eq!(run.stderr, "");
    dir.ok(&[
        "compress",
        &file,
        "-o",
        "l.pdf",
        "--lossy",
        "--quality",
        "40",
        "--dpi",
        "72",
    ]);
    assert_eq!(page_count(&dir.open("l.pdf")), 3);

    for args in [
        &["--quality", "50"][..],
        &["--dpi", "50"],
        &["--gray"],
        &["--max-size", "1M", "--lossy"],
        &["--max-size", "big"],
        &["--lossy", "--quality", "101"],
    ] {
        let mut all = vec!["compress", file.as_str(), "-o", "no.pdf"];
        all.extend(args);
        dir.fails(&all);
    }
    assert!(!dir.exists("no.pdf"));
}

#[test]
fn compress_to_a_size() {
    let dir = Dir::new("max-size");
    let file = dir.take("image.pdf");
    dir.ok(&[
        "compress",
        &file,
        "-o",
        "fit.pdf",
        "--max-size",
        "1M",
        "--gray",
    ]);
    assert!(dir.read("fit.pdf").len() <= 1 << 20);

    let run = dir.run(&[
        "compress",
        &file,
        "-o",
        "small.pdf",
        "--max-size",
        "100",
        "-q",
    ]);
    assert_eq!(run.code, 1, "{}", run.stderr);
    assert!(run.stderr.contains("could not get down"), "{}", run.stderr);
    assert_eq!(page_count(&dir.open("small.pdf")), 1);
}

#[test]
fn encrypt_and_decrypt() {
    let dir = Dir::new("encrypt");
    let file = dir.take("classic.pdf");
    dir.write("u.txt", "secret\n");

    let run = dir.ok(&[
        "encrypt",
        &file,
        "-o",
        "e.pdf",
        "--user-password-file",
        "u.txt",
        "--owner-password",
        "boss",
        "--deny",
        "print,copy,annotate",
    ]);
    assert_eq!(run.stderr, "");
    let data = dir.read("e.pdf");
    assert!(quire_pdf::Document::open(data.clone(), Default::default()).is_err());
    let doc = open(data.clone(), Some("secret"));
    assert!(doc.was_encrypted());
    assert_eq!(texts(&doc), ["Page 1", "Page 2", "Page 3"]);
    open(data, Some("boss"));

    // The permissions are the signed number in `/P`.
    let p = |name: &str| {
        let text = String::from_utf8_lossy(&dir.read(name)).into_owned();
        let at = text.find("/P -").unwrap() + 3;
        let number: String = text[at..]
            .chars()
            .take_while(|c| *c == '-' || c.is_ascii_digit())
            .collect();
        number.parse::<i32>().unwrap() as u32
    };
    let allowed = quire_pdf::Permissions {
        print: false,
        print_high_quality: false,
        copy: false,
        annotate: false,
        ..Default::default()
    };
    assert_eq!(p("e.pdf"), allowed.bits());

    // Restrictions only, so it opens without a password.
    dir.ok(&[
        "encrypt",
        &file,
        "-o",
        "o.pdf",
        "--owner-password",
        "boss",
        "--aes128",
        "--deny",
        "modify,fill-forms,assemble",
    ]);
    assert!(open(dir.read("o.pdf"), None).was_encrypted());
    assert!(String::from_utf8_lossy(&dir.read("o.pdf")).contains("/AESV2"));

    let run = dir.ok(&["decrypt", "e.pdf", "-o", "d.pdf", "--password", "secret"]);
    assert_eq!(run.stderr, "");
    assert!(!dir.open("d.pdf").was_encrypted());

    // Any other command writes it unencrypted, and says so.
    let run = dir.ok(&[
        "rotate",
        "e.pdf",
        "90",
        "-o",
        "r.pdf",
        "--password",
        "secret",
    ]);
    assert!(run.stderr.contains(NOTE), "{}", run.stderr);
    assert!(!dir.open("r.pdf").was_encrypted());
    let run = dir.ok(&["merge", &file, "e.pdf", "-o", "m.pdf", "--password", "boss"]);
    assert!(run.stderr.contains(NOTE), "{}", run.stderr);
    let run = dir.ok(&[
        "rotate",
        "e.pdf",
        "90",
        "-o",
        "r.pdf",
        "--password",
        "boss",
        "-q",
    ]);
    assert_eq!(run.stderr, "");

    for args in [
        &["--user-password", "u", "--deny", "print"][..],
        &[
            "--user-password",
            "u",
            "--owner-password",
            "u",
            "--deny",
            "print",
        ],
        &["--user-password", ""],
        &["--owner-password", ""],
        &["--user-password", "u", "--user-password-file", "u.txt"],
        &[],
    ] {
        let mut all = vec!["encrypt", file.as_str(), "-o", "no.pdf"];
        all.extend(args);
        dir.fails(&all);
    }
    assert!(!dir.exists("no.pdf"));
    // A password file is an input too.
    let same = dir.fails(&[
        "encrypt",
        &file,
        "-o",
        "u.txt",
        "--user-password-file",
        "u.txt",
    ]);
    assert!(same.contains("one of the inputs"), "{same}");
    assert_eq!(dir.read("u.txt"), b"secret\n");
}

#[test]
fn fill_sets_each_kind_of_field() {
    let dir = Dir::new("fill");
    let mut doc = make(&["form"], 1.2);
    let text = NewFieldKind::Text {
        value: String::new(),
        multiline: false,
        password: false,
        max_len: None,
        comb: false,
    };
    let list = NewFieldKind::ListBox {
        options: vec!["a".into(), "b".into(), "c".into()],
        selected: Vec::new(),
        multi: true,
    };
    let fields = [
        ("name", text),
        ("agree", NewFieldKind::Checkbox { checked: false }),
        ("pick", list),
    ];
    for ((name, kind), top) in fields.into_iter().zip([60.0, 100.0, 140.0]) {
        let rect = Rect::new(20.0, top, 140.0, top + 30.0);
        doc.add_field(0, &NewField::new(name, kind, rect)).unwrap();
    }
    dir.write("form.pdf", save(&doc));

    dir.ok(&[
        "fill",
        "form.pdf",
        "-o",
        "f.pdf",
        "--set",
        "name=Ada=L",
        "--set",
        "agree=YES",
        "--set",
        "pick=a",
        "--set",
        "pick=c",
    ]);
    let values: Vec<Vec<String>> = dir
        .open("f.pdf")
        .fields()
        .unwrap()
        .into_iter()
        .map(|f| f.value)
        .collect();
    assert_eq!(values, [vec!["Ada=L"], vec!["Yes"], vec!["a", "c"]]);

    dir.ok(&["fill", "f.pdf", "-o", "g.pdf", "--set", "agree=off"]);
    let fields = dir.open("g.pdf").fields().unwrap();
    assert_eq!(fields[1].kind, FieldKind::Checkbox);
    assert!(fields[1].value.is_empty());

    dir.ok(&[
        "fill",
        "form.pdf",
        "-o",
        "flat.pdf",
        "--set",
        "name=Ada",
        "--flatten",
    ]);
    let flat = dir.open("flat.pdf");
    assert!(flat.fields().unwrap().is_empty());
    assert!(texts(&flat)[0].contains("form"));

    let unknown = dir.fails(&["fill", "form.pdf", "-o", "no.pdf", "--set", "nmae=x"]);
    assert!(unknown.contains("no field named 'nmae'"), "{unknown}");
    dir.fails(&["fill", "form.pdf", "-o", "no.pdf", "--set", "agree=maybe"]);
    dir.fails(&["fill", "form.pdf", "-o", "no.pdf", "--set", "name"]);
    dir.fails(&[
        "fill", "form.pdf", "-o", "no.pdf", "--set", "name=a", "--set", "name=b",
    ]);
    dir.fails(&["fill", "form.pdf", "-o", "no.pdf"]);
    assert!(!dir.exists("no.pdf"));
}

#[test]
fn pages_from_images() {
    let dir = Dir::new("images");
    let mut options = RenderOptions::default();
    options.format = PixelFormat::Rgb;
    let pixels = make(&["picture"], 1.2).render_page(0, &options).unwrap();
    dir.write("a.png", pixels.to_png());
    dir.write("b.jpg", pixels.to_jpeg(80).unwrap());

    dir.ok(&["from-images", "a.png", "b.jpg", "-o", "i.pdf"]);
    let doc = dir.open("i.pdf");
    assert_eq!(page_count(&doc), 2);
    // 300 px at 96 dpi.
    assert_eq!(doc.page_info(0).unwrap().width, 225.0);

    dir.ok(&[
        "from-images",
        "a.png",
        "-o",
        "a4.pdf",
        "--page-size",
        "a4",
        "--margin",
        "36",
    ]);
    assert_eq!(dir.open("a4.pdf").page_info(0).unwrap().height, 841.89);
    dir.ok(&[
        "from-images",
        "a.png",
        "-o",
        "l.pdf",
        "--page-size",
        "letter",
    ]);
    assert_eq!(dir.open("l.pdf").page_info(0).unwrap().width, 612.0);
    dir.ok(&["from-images", "a.png", "-o", "d.pdf", "--dpi", "300"]);
    assert_eq!(dir.open("d.pdf").page_info(0).unwrap().width, 72.0);

    dir.write("bad.png", "not an image");
    let bad = dir.fails(&["from-images", "a.png", "bad.png", "-o", "no.pdf"]);
    assert!(bad.starts_with("quire: bad.png: "), "{bad}");
    dir.fails(&["from-images", "a.png", "-o", "no.pdf", "--margin", "-1"]);
    dir.fails(&["from-images", "a.png", "-o", "a.png"]);
    assert!(!dir.exists("no.pdf"));
}

#[test]
fn repair_says_what_was_wrong() {
    let dir = Dir::new("repair");
    let file = dir.take("no-xref.pdf");
    let run = dir.ok(&["repair", &file, "-o", "r.pdf"]);
    assert!(
        run.stderr.contains(&format!("quire: {file}: warning: ")),
        "{}",
        run.stderr
    );
    assert!(run.stderr.contains("repaired 1 problem"), "{}", run.stderr);
    let doc = dir.open("r.pdf");
    assert_eq!(page_count(&doc), 3);
    assert!(doc.warnings().is_empty(), "{:?}", doc.warnings());

    let run = dir.ok(&["repair", "r.pdf", "-o", "r2.pdf"]);
    assert!(
        run.stderr.contains("nothing needed repair"),
        "{}",
        run.stderr
    );
    let run = dir.ok(&["repair", &file, "-o", "r3.pdf", "-q"]);
    assert_eq!(run.stderr, "");

    dir.write("junk.pdf", "not a PDF at all");
    let junk = dir.fails(&["repair", "junk.pdf", "-o", "no.pdf"]);
    assert!(junk.starts_with("quire: junk.pdf: "), "{junk}");
    assert!(!dir.exists("no.pdf"));
}
