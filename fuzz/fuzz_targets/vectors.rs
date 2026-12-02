#![no_main]
//! Vector precision trimming (#108): any page content saves with
//! `trim_vectors`, reopens strictly, and keeps every operation: the same
//! operators, and the same operands apart from numbers, which stay numbers.
//! Content with inline images only has to save and reopen.
use libfuzzer_sys::fuzz_target;
use quire_pdf::content::{Op, number, parse};
use quire_pdf::{Document, Object, OpenOptions, SaveOptions};

fn same_shape(a: &Object, b: &Object) -> bool {
    match (a, b) {
        (Object::Integer(_) | Object::Real(_), Object::Integer(_) | Object::Real(_)) => {
            number(a).is_some() == number(b).is_some()
        }
        (Object::Array(x), Object::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same_shape(p, q))
        }
        _ => a == b,
    }
}

fuzz_target!(|data: &[u8]| {
    let mut doc = Document::empty(OpenOptions::default());
    if doc.insert_blank_page(0, Some((300.0, 200.0))).is_err() {
        return;
    }
    let Ok(pages) = doc.pages() else { return };
    let Some(page) = pages.first() else { return };
    if doc.set_page_ops(page.id, &parse(data)).is_err() {
        return;
    }
    let read = |opts: &SaveOptions| -> Vec<Op> {
        let bytes = doc.save(opts).expect("save");
        let strict = OpenOptions {
            strict: true,
            ..OpenOptions::default()
        };
        let back = Document::open(bytes, strict).expect("reopen");
        let pages = back.pages().expect("pages");
        back.page_ops(pages.first().expect("page")).expect("content")
    };
    let plain = read(&SaveOptions::default());
    let trimmed = read(&SaveOptions {
        trim_vectors: true,
        ..SaveOptions::default()
    });
    // Garbage inline-image data without a real `EI` isn't stable through
    // another write and parse (see the `content` target).
    if plain.iter().any(|o| matches!(o, Op::InlineImage(_))) {
        return;
    }
    assert_eq!(plain.len(), trimmed.len());
    for (a, b) in plain.iter().zip(&trimmed) {
        assert_eq!(a.operator(), b.operator());
        match (a, b) {
            (Op::Op { operands: x, .. }, Op::Op { operands: y, .. }) => {
                assert_eq!(x.len(), y.len());
                assert!(x.iter().zip(y).all(|(p, q)| same_shape(p, q)), "{a:?} vs {b:?}");
            }
            _ => assert_eq!(a, b),
        }
    }
});
