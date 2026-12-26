//! `render`.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

mod common;

use common::Dir;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF];

/// Width, height and colour type from a PNG's header.
fn png(data: &[u8]) -> (u32, u32, u8) {
    assert!(data.starts_with(PNG));
    let word = |at: usize| u32::from_be_bytes(data[at..at + 4].try_into().unwrap());
    (word(16), word(20), data[25])
}

#[test]
fn names_and_formats() {
    let dir = Dir::new("render");
    let file = dir.take("classic.pdf");

    dir.ok(&["render", &file, "-o", "all.png", "--width", "61"]);
    for name in ["all-1.png", "all-2.png", "all-3.png"] {
        assert_eq!(png(&dir.read(name)), (61, 79, 2), "{name}");
    }
    assert!(!dir.exists("all.png"));

    dir.ok(&["render", &file, "-o", "one.png", "-p", "2"]);
    // 612 pt at 150 dpi.
    assert_eq!(png(&dir.read("one.png")).0, 1275);

    dir.ok(&[
        "render", &file, "-o", "g.png", "-p", "1", "--height", "99", "--gray",
    ]);
    assert_eq!(png(&dir.read("g.png")).1, 99);
    assert_eq!(png(&dir.read("g.png")).2, 0);
    dir.ok(&[
        "render",
        &file,
        "-o",
        "t.png",
        "-p",
        "1",
        "--dpi",
        "36",
        "--transparent",
    ]);
    assert_eq!(png(&dir.read("t.png")), (306, 396, 6));

    dir.ok(&["render", &file, "-o", "j.JPG", "-p", "1", "--quality", "50"]);
    assert!(dir.read("j.JPG").starts_with(JPEG));
    dir.ok(&["render", &file, "-o", "v.svg", "-p", "3"]);
    let svg = String::from_utf8(dir.read("v.svg")).unwrap();
    assert!(svg.contains("<svg"), "{svg}");

    let run = dir.ok(&["render", &file, "-o", "-", "--format", "jpg", "-p", "1"]);
    assert!(run.bytes.starts_with(JPEG));
    // `--format` wins over the extension.
    dir.ok(&[
        "render", &file, "-o", "x.png", "--format", "jpeg", "-p", "1",
    ]);
    assert!(dir.read("x.png").starts_with(JPEG));
}

#[test]
fn refusals() {
    let dir = Dir::new("render-no");
    let file = dir.take("classic.pdf");
    for args in [
        &["-o", "-", "--format", "png"][..],
        &["-o", "-", "-p", "1"],
        &["-o", "a.gif", "-p", "1"],
        &["-o", "a.svg", "--dpi", "72"],
        &["-o", "a.svg", "--width", "72"],
        &["-o", "a.svg", "--gray"],
        &["-o", "a.svg", "--transparent"],
        &["-o", "a.svg", "--quality", "50"],
        &["-o", "a.jpg", "--transparent"],
        &["-o", "a.png", "--quality", "50"],
        &["-o", "a.png", "--dpi", "72", "--width", "10"],
        &["-o", "a.png", "--dpi", "0"],
        &["-o", "a.png", "-p", "9"],
    ] {
        let mut all = vec!["render", file.as_str()];
        all.extend(args);
        dir.fails(&all);
    }
    assert!(!dir.exists("a.svg") && !dir.exists("a.png") && !dir.exists("a.jpg"));

    // The second page's name is the input's.
    std::fs::copy(dir.path(&file), dir.path("in-2.png")).unwrap();
    let before = dir.read("in-2.png");
    let same = dir.fails(&["render", "in-2.png", "-o", "in.png"]);
    assert!(same.contains("one of the inputs"), "{same}");
    assert_eq!(dir.read("in-2.png"), before);
    assert!(!dir.exists("in-1.png"));
}
