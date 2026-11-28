//! Page labels (#131, D102).
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::arithmetic_side_effects
)]

use quire_pdf::{Document, ErrorKind, LabelStyle, OpenOptions, PageLabelRange, SaveOptions};

fn build(bodies: &[&str]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::new();
    for (i, b) in bodies.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{b}\nendobj\n", i + 1).as_bytes());
    }
    let x = out.len();
    out.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", bodies.len() + 1).as_bytes(),
    );
    for o in offs {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<</Size {} /Root 1 0 R>>\nstartxref\n{x}\n%%EOF\n",
            bodies.len() + 1
        )
        .as_bytes(),
    );
    out
}

/// Eight pages; `labels` is the catalog's /PageLabels value (or none).
fn doc(labels: &str) -> Document {
    let cat = format!("<</Type /Catalog /Pages 2 0 R {labels}>>");
    let kids: String = (3..11).map(|n| format!("{n} 0 R ")).collect();
    let pages = format!("<</Type /Pages /Kids [{kids}] /Count 8 /MediaBox [0 0 100 100]>>");
    let mut bodies = vec![cat.as_str(), pages.as_str()];
    let page = "<</Type /Page /Parent 2 0 R>>";
    bodies.extend(std::iter::repeat_n(page, 8));
    Document::open(build(&bodies), OpenOptions::default()).unwrap()
}

#[test]
fn reads_ranges_and_labels() {
    // Roman front matter, then a kids tree: 1, 2, …; "A-7", "A-8"; letters.
    let d = doc("/PageLabels <</Kids [<</Nums [0 <</S /r>> 3 <</S /D>>]>> \
                 <</Nums [5 <</S /D /P (A-) /St 7>> 7 <</S /A /St 27>> 99 <</S /D>>]>>]>>");
    let r = d.page_label_ranges();
    assert_eq!(r.len(), 4);
    assert_eq!(r[2].prefix, "A-");
    assert_eq!(r[2].first, 7);
    assert_eq!(r[3].style, Some(LabelStyle::UpperLetters));
    assert_eq!(
        d.page_labels().unwrap(),
        ["i", "ii", "iii", "1", "2", "A-7", "A-8", "AA"]
    );
    let each: Vec<String> = (0..8).map(|i| d.page_label(i).unwrap()).collect();
    assert_eq!(each, d.page_labels().unwrap());
    assert_eq!(
        d.page_label(8).unwrap_err().kind,
        ErrorKind::InvalidArgument
    );
}

#[test]
fn defaults() {
    // No labels: page numbers.
    assert_eq!(doc("").page_labels().unwrap()[7], "8");
    // Pages before the first range are empty; no style is the prefix only.
    let d = doc("/PageLabels <</Nums [2 <</P (Cover)>> 3 <</S /D /St 0>>]>>");
    assert_eq!(
        d.page_labels().unwrap(),
        ["", "", "Cover", "1", "2", "3", "4", "5"]
    );
}

#[test]
fn formats() {
    let mut r = PageLabelRange::new(0, Some(LabelStyle::UpperRoman));
    let roman: Vec<String> = [1, 4, 9, 14, 40, 90, 400, 1994, 3999, 4000]
        .iter()
        .map(|n| {
            r.first = *n;
            r.label(0)
        })
        .collect();
    assert_eq!(
        roman,
        [
            "I",
            "IV",
            "IX",
            "XIV",
            "XL",
            "XC",
            "CD",
            "MCMXCIV",
            "MMMCMXCIX",
            "MMMM"
        ]
    );
    r.style = Some(LabelStyle::LowerLetters);
    r.first = 1;
    assert_eq!(
        [r.label(0), r.label(25), r.label(26), r.label(52)],
        ["a", "z", "aa", "aaa"]
    );
    // A huge start is capped, not a 165-million-letter string.
    r.first = u32::MAX;
    assert_eq!(r.label(0).len(), 1000);
}

#[test]
fn writes_and_round_trips() {
    let mut d = doc("");
    let mut cover = PageLabelRange::new(0, None);
    cover.prefix = "Cover".into();
    let mut body = PageLabelRange::new(1, Some(LabelStyle::Decimal));
    body.first = 5;
    let mut app = PageLabelRange::new(6, Some(LabelStyle::UpperLetters));
    app.prefix = "Anhang ".into();
    let ranges = vec![cover, body, app];
    let bad = |d: &mut Document, r: Vec<PageLabelRange>| {
        assert_eq!(
            d.set_page_labels(&r).unwrap_err().kind,
            ErrorKind::InvalidArgument
        );
    };
    // Not from 0, out of order, past the end, numbered from 0.
    bad(&mut d, ranges[1..].to_vec());
    bad(
        &mut d,
        vec![ranges[0].clone(), ranges[2].clone(), ranges[1].clone()],
    );
    bad(
        &mut d,
        vec![ranges[0].clone(), PageLabelRange::new(8, None)],
    );
    let mut zero = ranges[0].clone();
    zero.first = 0;
    bad(&mut d, vec![zero]);

    d.set_page_labels(&ranges).unwrap();
    let mut out = Vec::new();
    d.save_to(&SaveOptions::default(), &mut out).unwrap();
    let mut d = Document::open(out, OpenOptions::default()).unwrap();
    assert_eq!(d.page_label_ranges(), ranges);
    assert_eq!(
        d.page_labels().unwrap(),
        ["Cover", "5", "6", "7", "8", "9", "Anhang A", "Anhang B"]
    );
    d.set_page_labels(&[]).unwrap();
    assert!(d.page_label_ranges().is_empty());
    assert_eq!(d.page_labels().unwrap()[0], "1");
}
