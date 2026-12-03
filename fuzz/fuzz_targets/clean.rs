#![no_main]
//! Clean on save (#141, D142), two ways:
//!
//! - **Content:** the input as page content on a blank page saves with
//!   `clean`, reopens strictly, and comes back balanced: no `Q`, `ET`, `EMC`
//!   or `EX` that closes nothing, no `BT` inside a text object, and nothing
//!   left open. Cleaning the result again changes no operation.
//! - **Document:** the input as a file saves with `clean` (alone, with
//!   compress, and with trimming), reopens without xref reconstruction, keeps
//!   its page count, and every page whose content reads is balanced.
use libfuzzer_sys::fuzz_target;
use quire_pdf::content::{Op, parse};
use quire_pdf::{Document, Limits, OpenOptions, SaveOptions};

/// Panics unless `ops` opens and closes each kind of block in order and
/// leaves none open. `q`/`Q`, marked content and `BX`/`EX` are counted
/// apart, since readers allow them to interleave.
fn assert_balanced(ops: &[Op]) {
    let (mut saves, mut marked, mut compat, mut text) = (0usize, 0usize, 0usize, false);
    for op in ops {
        let close = |n: &mut usize| {
            *n = n.checked_sub(1).unwrap_or_else(|| panic!("stray {:?}", op.operator()));
        };
        match op.operator() {
            b"q" => saves += 1,
            b"Q" => close(&mut saves),
            b"BMC" | b"BDC" => marked += 1,
            b"EMC" => close(&mut marked),
            b"BX" => compat += 1,
            b"EX" => close(&mut compat),
            b"BT" => {
                assert!(!text, "BT inside a text object");
                text = true;
            }
            b"ET" => {
                assert!(text, "ET outside a text object");
                text = false;
            }
            _ => {}
        }
    }
    assert!(saves == 0 && marked == 0 && compat == 0 && !text, "left open");
}

fn clean() -> SaveOptions {
    SaveOptions { clean: true, ..SaveOptions::default() }
}

fn content(data: &[u8]) {
    let mut doc = Document::empty(OpenOptions::default());
    if doc.insert_blank_page(0, Some((300.0, 200.0))).is_err() {
        return;
    }
    let Ok(pages) = doc.pages() else { return };
    let Some(page) = pages.first() else { return };
    if doc.set_page_ops(page.id, &parse(data)).is_err() {
        return;
    }
    let strict = OpenOptions { strict: true, ..OpenOptions::default() };
    let once = Document::open(doc.save(&clean()).expect("save"), strict.clone()).expect("reopen");
    let page = once.pages().expect("pages").into_iter().next().expect("page");
    let ops = once.page_ops(&page).expect("content");
    // Garbage inline-image data without a real `EI` isn't stable through
    // another write and parse (see the `content` target).
    if ops.iter().any(|o| matches!(o, Op::InlineImage(_))) {
        return;
    }
    assert_balanced(&ops);
    let twice = Document::open(once.save(&clean()).expect("save again"), strict).expect("reopen again");
    let page = twice.pages().expect("pages").into_iter().next().expect("page");
    assert_eq!(ops, twice.page_ops(&page).expect("content"), "clean isn't idempotent");
}

fn document(data: &[u8]) {
    let limits = Limits {
        max_stream_decoded: 1 << 20,
        max_total_decoded: 4 << 20,
        max_objects: 100_000,
        ..Limits::default()
    };
    let opts = OpenOptions { strict: false, limits, password: None, ..OpenOptions::default() };
    let Ok(doc) = Document::open(data.to_vec(), opts.clone()) else { return };
    let Ok(pages) = doc.pages() else { return };
    for save in [
        clean(),
        SaveOptions { compress: true, ..clean() },
        SaveOptions { compress: true, trim_vectors: true, ..clean() },
    ] {
        let Ok(out) = doc.save(&save) else { continue };
        let back = Document::open(out, opts.clone()).unwrap_or_else(|e| panic!("cleaned output does not reopen: {e}"));
        assert!(!back.xref().reconstructed, "cleaned output needed reconstruction");
        let back_pages = back.pages().expect("pages");
        assert_eq!(pages.len(), back_pages.len(), "page count changed");
        // Pages clean leaves alone (shared or undecodable streams) may be
        // unbalanced as written; only check those clean rewrote, which are
        // the ones whose single stream differs from the input's content.
        for (before, after) in pages.iter().zip(&back_pages).take(32) {
            let (Ok(a), Ok(b)) = (doc.page_ops(before), back.page_ops(after)) else { continue };
            if a != b && !b.iter().any(|o| matches!(o, Op::InlineImage(_))) {
                assert_balanced(&b);
            }
        }
    }
}

fuzz_target!(|data: &[u8]| {
    content(data);
    document(data);
});
