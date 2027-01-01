//! `to-docx`.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

mod common;

use common::{Dir, make, save};

/// A member of the .docx, unpacked.
fn member(zip: &[u8], name: &str) -> Option<String> {
    let at = zip.windows(name.len()).position(|w| w == name.as_bytes())?;
    let head = at - 30;
    let half = |i: usize| u16::from_le_bytes([zip[head + i], zip[head + i + 1]]);
    let size = u32::from_le_bytes(zip[head + 18..head + 22].try_into().unwrap());
    let from = at + name.len() + usize::from(half(28));
    let data = &zip[from..from + size as usize];
    let data = match half(8) {
        0 => data.to_vec(),
        _ => quire_pdf::flate::inflate_raw_capped(data, 1 << 22).0,
    };
    Some(String::from_utf8(data).unwrap())
}

fn body(dir: &Dir, name: &str) -> String {
    member(&dir.read(name), "word/document.xml").unwrap()
}

#[test]
fn converts_the_chosen_pages_and_mode() {
    let dir = Dir::new("docx");
    dir.write("in.pdf", save(&make(&["Apples", "Pears"], 1.2)));

    let run = dir.ok(&["to-docx", "in.pdf", "-o", "all.docx"]);
    assert_eq!(run.stderr, "");
    let all = body(&dir, "all.docx");
    assert!(all.contains("Apples") && all.contains("Pears"), "{all}");
    assert!(
        all.contains("w:br w:type=\"page\"") || all.contains("pageBreakBefore"),
        "{all}"
    );
    assert!(!all.contains("txbxContent"));

    dir.ok(&["to-docx", "in.pdf", "-o", "two.docx", "-p", "last"]);
    let two = body(&dir, "two.docx");
    assert!(!two.contains("Apples") && two.contains("Pears"), "{two}");

    dir.ok(&["to-docx", "in.pdf", "-o", "f.docx", "--mode", "fixed"]);
    assert!(body(&dir, "f.docx").contains("txbxContent"));

    dir.ok(&[
        "to-docx",
        "in.pdf",
        "-o",
        "o.docx",
        "--mode",
        "flow",
        "--no-page-breaks",
        "--no-headers",
        "--borderless",
        "--keep-fonts",
        "--dpi",
        "72",
    ]);
    let o = body(&dir, "o.docx");
    assert!(
        !o.contains("w:br w:type=\"page\"") && !o.contains("pageBreakBefore"),
        "{o}"
    );

    let run = dir.ok(&["to-docx", "in.pdf", "-o", "-"]);
    assert!(run.bytes.starts_with(b"PK"));
}

#[test]
fn says_which_page_a_warning_is_about() {
    let dir = Dir::new("docx-warn");
    // The second page is nothing but a filled square: it can only be a
    // picture. No xref: the engine rebuilds it.
    let square = "0 0 200 200 re f\n";
    let mut pdf = String::from(
        "%PDF-1.7\n1 0 obj <</Type/Catalog/Pages 2 0 R>> endobj\n\
         2 0 obj <</Type/Pages/Kids[3 0 R 4 0 R]/Count 2/MediaBox[0 0 200 200]>> endobj\n\
         3 0 obj <</Type/Page/Parent 2 0 R>> endobj\n\
         4 0 obj <</Type/Page/Parent 2 0 R/Contents 5 0 R>> endobj\n",
    );
    pdf.push_str(&format!(
        "5 0 obj <</Length {}>>\nstream\n{square}endstream endobj\n\
         trailer <</Root 1 0 R>>\n%%EOF\n",
        square.len()
    ));
    dir.write("in.pdf", pdf);

    let run = dir.ok(&["to-docx", "in.pdf", "-o", "a.docx"]);
    assert!(
        run.stderr.contains("in.pdf: page 2: warning: "),
        "{}",
        run.stderr
    );
    let quiet = dir.ok(&["to-docx", "in.pdf", "-o", "b.docx", "--quiet"]);
    assert_eq!(quiet.stderr, "");
}

#[test]
fn refusals_write_nothing() {
    let dir = Dir::new("docx-no");
    let pdf = save(&make(&["Words"], 1.2));
    dir.write("in.pdf", &pdf);
    dir.write("bad.pdf", "not a PDF");

    let stderr = dir.fails(&["to-docx", "in.pdf", "-o", "in.pdf"]);
    assert!(stderr.contains("one of the inputs"), "{stderr}");
    assert_eq!(dir.read("in.pdf"), pdf);

    dir.fails(&["to-docx", "bad.pdf", "-o", "x.docx"]);
    dir.fails(&["to-docx", "in.pdf", "-o", "x.docx", "-p", "9"]);
    dir.fails(&["to-docx", "in.pdf", "-o", "x.docx", "--dpi", "0"]);
    dir.fails(&["to-docx", "in.pdf", "-o", "x.docx", "--dpi", "5000"]);
    dir.fails(&["to-docx", "in.pdf", "-o", "x.docx", "--mode", "pictures"]);
    assert!(!dir.exists("x.docx"));
}
