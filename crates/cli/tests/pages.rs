//! `merge`, `extract`, `split`, `delete` and `rotate`.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

mod common;

use common::{Dir, make, page_count, save, texts};
use quire_pdf::OutlineTarget;

fn numbered(n: usize) -> Vec<u8> {
    let names: Vec<String> = (1..=n).map(|i| format!("p{i}")).collect();
    let pages: Vec<&str> = names.iter().map(String::as_str).collect();
    save(&make(&pages, 1.2))
}

#[test]
fn merge_takes_ranges_and_adds_bookmarks() {
    let dir = Dir::new("merge");
    dir.write("a.pdf", numbered(3));
    dir.write("b.pdf", save(&make(&["b1", "b2"], 1.2)));

    dir.ok(&["merge", "a.pdf:3,1-2", "b.pdf", "a.pdf:last", "-o", "m.pdf"]);
    assert_eq!(
        texts(&dir.open("m.pdf")),
        ["p3", "p1", "p2", "b1", "b2", "p3"]
    );
    assert!(dir.open("m.pdf").outline().unwrap().is_empty());

    dir.ok(&["merge", "a.pdf", "b.pdf:2", "-o", "m.pdf", "--bookmarks"]);
    let outline = dir.open("m.pdf").outline().unwrap();
    let titles: Vec<&str> = outline.iter().map(|i| i.title.as_str()).collect();
    assert_eq!(titles, ["a", "b"]);
    assert!(matches!(
        outline[1].target,
        OutlineTarget::Page { page: 3, .. }
    ));

    let range = dir.fails(&["merge", "a.pdf", "b.pdf:3", "-o", "no.pdf"]);
    assert!(
        range.contains("b.pdf: page 3 is out of range 1-2"),
        "{range}"
    );
    assert!(!dir.exists("no.pdf"));
}

/// A file whose name looks like a file with ranges.
#[cfg(unix)]
#[test]
fn file_name_with_a_colon() {
    let dir = Dir::new("colon");
    dir.write("a:1", numbered(2));
    dir.ok(&["merge", "a:1", "-o", "m.pdf"]);
    assert_eq!(page_count(&dir.open("m.pdf")), 2);
}

/// Not on macOS, whose file system refuses such names.
#[cfg(target_os = "linux")]
#[test]
fn file_names_that_are_not_utf8() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let dir = Dir::new("names");
    let odd = OsString::from_vec(b"odd\xff.pdf".to_vec());
    std::fs::write(dir.path(&odd), numbered(2)).unwrap();
    let out = OsString::from("o.pdf");
    dir.ok(&["merge".into(), odd.clone(), "-o".into(), out]);
    assert_eq!(page_count(&dir.open("o.pdf")), 2);
    let out = OsString::from_vec(b"out\xfe.pdf".to_vec());
    dir.ok(&["split".into(), odd, "-o".into(), out]);
    assert!(
        dir.path(OsString::from_vec(b"out\xfe-2.pdf".to_vec()))
            .exists()
    );
}

#[test]
fn extract_keeps_the_order_given() {
    let dir = Dir::new("extract");
    dir.write("a.pdf", numbered(4));
    dir.ok(&["extract", "a.pdf", "last,2-1", "-o", "x.pdf"]);
    assert_eq!(texts(&dir.open("x.pdf")), ["p4", "p2", "p1"]);
    let zero = dir.fails(&["extract", "a.pdf", "0", "-o", "no.pdf"]);
    assert!(zero.contains("page 0 is out of range 1-4"), "{zero}");
    dir.fails(&["extract", "a.pdf", "1"]);
    assert!(!dir.exists("no.pdf"));
}

#[test]
fn split_numbers_the_files() {
    let dir = Dir::new("split");
    dir.write("a.pdf", numbered(3));
    dir.ok(&["split", "a.pdf", "--every", "2", "-o", "part.pdf"]);
    assert_eq!(texts(&dir.open("part-1.pdf")), ["p1", "p2"]);
    assert_eq!(texts(&dir.open("part-2.pdf")), ["p3"]);
    assert!(!dir.exists("part.pdf") && !dir.exists("part-3.pdf"));

    dir.write("b.pdf", numbered(10));
    dir.ok(&["split", "b.pdf", "-o", "one.pdf"]);
    assert_eq!(texts(&dir.open("one-01.pdf")), ["p1"]);
    assert_eq!(texts(&dir.open("one-10.pdf")), ["p10"]);

    dir.fails(&["split", "a.pdf", "-o", "-"]);
    dir.fails(&["split", "a.pdf", "--every", "0", "-o", "z.pdf"]);
    // A part that would land on the input: nothing is written.
    dir.write("s-2.pdf", numbered(2));
    let same = dir.fails(&["split", "s-2.pdf", "-o", "s.pdf"]);
    assert!(same.contains("one of the inputs"), "{same}");
    assert!(!dir.exists("s-1.pdf"));
}

#[test]
fn delete_and_rotate() {
    let dir = Dir::new("delete");
    dir.write("a.pdf", numbered(3));
    dir.ok(&["delete", "a.pdf", "2", "-o", "d.pdf"]);
    assert_eq!(texts(&dir.open("d.pdf")), ["p1", "p3"]);
    let all = dir.fails(&["delete", "a.pdf", "1-last", "-o", "no.pdf"]);
    assert!(all.contains("every page"), "{all}");

    dir.ok(&["rotate", "a.pdf", "-90", "-o", "r.pdf", "-p", "2"]);
    let turns = |name: &str| -> Vec<i64> {
        let doc = dir.open(name);
        (0..3).map(|i| doc.page_info(i).unwrap().rotate).collect()
    };
    assert_eq!(turns("r.pdf"), [0, 270, 0]);
    dir.ok(&["rotate", "r.pdf", "180", "-o", "r2.pdf"]);
    assert_eq!(turns("r2.pdf"), [180, 90, 180]);
    let odd = dir.fails(&["rotate", "a.pdf", "45", "-o", "no.pdf"]);
    assert!(odd.contains("multiple of 90"), "{odd}");
    assert!(!dir.exists("no.pdf"));
}
