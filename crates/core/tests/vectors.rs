//! Vector precision trimming (#108): numbers in page content rounded to
//! what can be seen, relative moves carrying their error, and strokes that
//! could change shape left alone.
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects
)]

use quire_pdf::content::{Op, number, parse};
use quire_pdf::{Document, ErrorKind, OpenOptions, SaveOptions};

/// A document whose pages have the given content streams: `pages[i]` lists
/// stream numbers (indexes into `streams`) for page i, in order.
fn doc_with(streams: &[&str], pages: &[&[usize]], extra: &str) -> Document {
    let n_pages = pages.len();
    let first_stream = 3 + n_pages;
    let kids: Vec<String> = (0..n_pages).map(|i| format!("{} 0 R", 3 + i)).collect();
    let mut objs = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        format!(
            "<< /Type /Pages /Kids [{}] /Count {n_pages} >>",
            kids.join(" ")
        ),
    ];
    for p in pages {
        let refs: Vec<String> = p
            .iter()
            .map(|s| format!("{} 0 R", first_stream + s))
            .collect();
        objs.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents [{}] {extra} >>",
            refs.join(" ")
        ));
    }
    for s in streams {
        objs.push(format!("<< /Length {} >>\nstream\n{s}\nendstream", s.len()));
    }
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    let size = objs.len() + 1;
    out.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for off in offsets {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
    );
    Document::open(out, OpenOptions::default()).unwrap()
}

fn one(body: &str) -> Document {
    doc_with(&[body], &[&[0]], "")
}

fn trimmed(doc: &Document) -> Document {
    let bytes = doc
        .save(&SaveOptions {
            trim_vectors: true,
            ..SaveOptions::default()
        })
        .unwrap();
    Document::open(
        bytes,
        OpenOptions {
            strict: true,
            ..OpenOptions::default()
        },
    )
    .unwrap()
}

fn ops(doc: &Document, page: usize) -> Vec<Op> {
    let pages = doc.pages().unwrap();
    doc.page_ops(&pages[page]).unwrap()
}

fn content(doc: &Document, page: usize) -> String {
    let pages = doc.pages().unwrap();
    String::from_utf8(doc.page_content(&pages[page]).unwrap()).unwrap()
}

fn nums(op: &Op) -> Vec<f64> {
    op.operands().iter().filter_map(number).collect()
}

fn find<'a>(ops: &'a [Op], operator: &str) -> Vec<&'a Op> {
    ops.iter()
        .filter(|o| o.operator() == operator.as_bytes())
        .collect()
}

#[test]
fn path_numbers_rounded_to_the_tolerance() {
    let out = trimmed(&one("100.123456 200.987654 m 300.000001 400.5 l 0 0 l f"));
    let ops = ops(&out, 0);
    assert_eq!(nums(find(&ops, "m")[0]), [100.12, 200.99]);
    assert_eq!(nums(find(&ops, "l")[0]), [300.0, 400.5]);
    assert_eq!(nums(find(&ops, "l")[1]), [0.0, 0.0]);
    // Whole numbers are written as integers.
    assert!(content(&out, 0).contains("300 400.5 l"));
}

#[test]
fn the_ctm_scale_keeps_more_decimals() {
    let out = trimmed(&one(
        "q 10 0 0 10 0 0 cm 1.234567 2.345678 m 3.333333 4.444444 l 5 5 l f Q",
    ));
    let ops = ops(&out, 0);
    // 10× scale: half of 0.01 pt is 0.0005 user units.
    assert_eq!(nums(find(&ops, "m")[0]), [1.235, 2.346]);
    assert_eq!(nums(find(&ops, "l")[0]), [3.333, 4.444]);
    // `cm` itself is left as written.
    assert_eq!(nums(find(&ops, "cm")[0]), [10.0, 0.0, 0.0, 10.0, 0.0, 0.0]);
}

#[test]
fn user_unit_keeps_more_decimals() {
    let doc = doc_with(&["1.234567 2.345678 m 5 5 l f"], &[&[0]], "/UserUnit 10");
    let ops = ops(&trimmed(&doc), 0);
    assert_eq!(nums(find(&ops, "m")[0]), [1.235, 2.346]);
}

#[test]
fn rectangles_and_curves_are_rounded() {
    let out = trimmed(&one(
        "10.000004 20.111111 30.222222 40.333333 re f 1.11111 2.22222 m 3.33333 4.44444 5.55555 6.66666 7.77777 8.88888 c f",
    ));
    let ops = ops(&out, 0);
    assert_eq!(nums(find(&ops, "re")[0]), [10.0, 20.11, 30.22, 40.33]);
    assert_eq!(
        nums(find(&ops, "c")[0]),
        [3.33, 4.44, 5.56, 6.67, 7.78, 8.89]
    );
}

#[test]
fn line_width_is_never_rounded_to_zero() {
    let out = trimmed(&one("0.001 w 1.234567 w 0 0 m 100 100 l S"));
    let ops = ops(&out, 0);
    let w = find(&ops, "w");
    assert_eq!(nums(w[0]), [0.001]);
    assert_eq!(nums(w[1]), [1.23]);
}

#[test]
fn colours_dashes_and_text_state_are_left_alone() {
    let body = "0.123456 0.234567 0.345678 rg [3.123456 1.987654] 0.5555555 d \
                BT /F1 10.123456 Tf 0.123456 Tc 0.234567 Tw 12.345678 TL ET";
    let out = trimmed(&one(body));
    let ops = ops(&out, 0);
    assert_eq!(nums(find(&ops, "rg")[0]), [0.123456, 0.234567, 0.345678]);
    assert_eq!(nums(find(&ops, "Tf")[0]), [10.123456]);
    assert_eq!(nums(find(&ops, "Tc")[0]), [0.123456]);
    assert_eq!(nums(find(&ops, "Tw")[0]), [0.234567]);
    assert_eq!(nums(find(&ops, "TL")[0]), [12.345678]);
    assert!(content(&out, 0).contains("[3.123456 1.987654] 0.5555555 d"));
}

#[test]
fn td_carries_its_error_down_a_column() {
    // 200 lines, each moving by an amount whose rounding always errs the
    // same way. Without the carry the column would drift by 200 roundings.
    let mut body = String::from("BT /F1 10 Tf 0 700 Td");
    for _ in 0..200 {
        body.push_str(" 0.0034 -3.0034 Td (x) Tj");
    }
    body.push_str(" ET");
    let out = trimmed(&one(&body));
    let ops = ops(&out, 0);
    let tds = find(&ops, "Td");
    let (mut x, mut y) = (0.0, 0.0);
    for (i, td) in tds.iter().enumerate().skip(1) {
        let v = nums(td);
        x += v[0];
        y += v[1];
        // The written position stays within the tolerance of the true one.
        let k = i as f64;
        assert!(
            (x - 0.0034 * k).abs() <= 0.005 + 1e-9,
            "x drifted at line {i}: {x}"
        );
        assert!(
            (y + 3.0034 * k).abs() <= 0.005 + 1e-9,
            "y drifted at line {i}: {y}"
        );
    }
    // Most moves got shorter.
    assert!(content(&out, 0).len() < body.len());
}

#[test]
fn td_keeps_its_leading_exact() {
    let out = trimmed(&one(
        "BT /F1 10 Tf 1.234567 -12.345678 TD (a) Tj T* (b) Tj ET",
    ));
    let ops = ops(&out, 0);
    assert_eq!(nums(find(&ops, "TD")[0]), [1.23, -12.345678]);
}

#[test]
fn tm_rounds_its_translation_only() {
    let out = trimmed(&one(
        "BT /F1 1 Tf 9.876543 0 0 9.876543 100.123456 200.987654 Tm (a) Tj ET",
    ));
    let ops = ops(&out, 0);
    assert_eq!(
        nums(find(&ops, "Tm")[0]),
        [9.876543, 0.0, 0.0, 9.876543, 100.12, 200.99]
    );
}

#[test]
fn tj_adjustments_carry_their_error_along_a_line() {
    // Font size 10: an adjustment of 1 moves the text 0.01 pt, so each
    // -0.4 alone would round to 0 and the line would lose 0.8 pt.
    let mut body = String::from("BT /F1 10 Tf 0 700 Td [");
    for _ in 0..200 {
        body.push_str("(a) -0.4 ");
    }
    body.push_str("] TJ ET");
    let out = trimmed(&one(&body));
    let ops = ops(&out, 0);
    let tj = find(&ops, "TJ")[0];
    let mut sum = 0.0;
    let mut n = 0.0;
    let quire_pdf::Object::Array(items) = &tj.operands()[0] else {
        panic!("TJ without an array");
    };
    for item in items {
        if let Some(v) = number(item) {
            sum += v;
            n += 1.0;
            // Written minus true, in points: within half the tolerance.
            assert!(((sum - -0.4 * n) * 0.01).abs() <= 0.005 + 1e-9);
        }
    }
    assert_eq!(n, 200.0);
}

#[test]
fn dashed_strokes_are_left_exact() {
    let body = "10 w [20 20] 0 d 1 J 100 80 m 100 180 l 500 180 l 500 79.99999 l S";
    let out = trimmed(&one(body));
    let ops = ops(&out, 0);
    assert_eq!(nums(find(&ops, "l")[2]), [500.0, 79.99999]);
}

#[test]
fn a_stroke_whose_short_segment_would_turn_is_left_exact() {
    // The last segment is 0.004 pt long; rounding turns it by 90°, which
    // moves the miter join and the cap.
    let stroke = "0 0 m 100 0 l 100.004 0.003 l S";
    let ops_s = ops(&trimmed(&one(stroke)), 0);
    assert_eq!(nums(find(&ops_s, "l")[1]), [100.004, 0.003]);
    // Filled, the same path is rounded: a fill can't show the turn.
    let fill = "0 0 m 100 0 l 100.004 0.003 l f";
    let ops_f = ops(&trimmed(&one(fill)), 0);
    assert_eq!(nums(find(&ops_f, "l")[1]), [100.0, 0.0]);
}

#[test]
fn long_stroked_segments_are_rounded() {
    let out = trimmed(&one("0.000001 0.000002 m 200.123456 300.654321 l S"));
    let ops = ops(&out, 0);
    assert_eq!(nums(find(&ops, "m")[0]), [0.0, 0.0]);
    assert_eq!(nums(find(&ops, "l")[0]), [200.12, 300.65]);
}

#[test]
fn a_stream_shared_by_two_pages_is_left_alone() {
    let doc = doc_with(
        &["1.234567 2.345678 m 5 5 l f", "7.777777 8.888888 m 9 9 l f"],
        &[&[0, 1], &[0]],
        "",
    );
    let out = trimmed(&doc);
    // Page 1: its shared stream kept, its own stream rounded.
    let p1 = ops(&out, 0);
    assert_eq!(nums(find(&p1, "m")[0]), [1.234567, 2.345678]);
    assert_eq!(nums(find(&p1, "m")[1]), [7.78, 8.89]);
    let p2 = ops(&out, 1);
    assert_eq!(nums(find(&p2, "m")[0]), [1.234567, 2.345678]);
}

#[test]
fn a_path_split_across_streams_is_not_stroked_rounded() {
    let doc = doc_with(
        &["0 0 m 100.123456 0.000001 l", "200 0.654321 l S"],
        &[&[0, 1]],
        "",
    );
    let out = trimmed(&doc);
    let ops = ops(&out, 0);
    assert_eq!(nums(find(&ops, "l")[0]), [100.123456, 0.000001]);
    assert_eq!(nums(find(&ops, "l")[1]), [200.0, 0.654321]);
}

#[test]
fn nothing_to_trim_keeps_the_stream() {
    let doc = one("10 20 m 30 40 l S");
    let plain = doc.save(&SaveOptions::default()).unwrap();
    let with = doc
        .save(&SaveOptions {
            trim_vectors: true,
            ..SaveOptions::default()
        })
        .unwrap();
    assert_eq!(plain, with);
}

#[test]
fn trimmed_content_parses_and_keeps_its_operations() {
    let body = "q 0.5 0 0 0.5 10 10 cm 1.11111 2.22222 3.33333 4.44444 re f Q \
                BT /F1 12 Tf 72.123456 700.654321 Td [(Hel) -12.3456 (lo)] TJ ET";
    let doc = one(body);
    let out = trimmed(&doc);
    let before: Vec<Vec<u8>> = parse(body.as_bytes())
        .iter()
        .map(|o| o.operator().to_vec())
        .collect();
    let after: Vec<Vec<u8>> = ops(&out, 0).iter().map(|o| o.operator().to_vec()).collect();
    assert_eq!(before, after);
}

#[test]
fn incremental_save_refuses_to_trim() {
    let doc = one("1.234567 2.345678 m 5 5 l f");
    let err = doc
        .save(&SaveOptions {
            incremental: true,
            trim_vectors: true,
            ..SaveOptions::default()
        })
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::InvalidArgument);
}
