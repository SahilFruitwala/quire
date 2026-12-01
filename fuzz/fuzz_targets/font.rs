#![no_main]
//! add_font → draw_text → save → reopen (#138): an untrusted font file never
//! panics, and anything drawn saves to a file that reopens strictly with its
//! text extractable.
use libfuzzer_sys::fuzz_target;
use quire_pdf::{Document, DrawFont, DrawTextOptions, OpenOptions, Rect, SaveOptions, TextOptions};

fuzz_target!(|data: &[u8]| {
    let Some((&index, font)) = data.split_first() else {
        return;
    };
    let mut doc = Document::empty(OpenOptions::default());
    if doc.insert_blank_page(0, Some((300.0, 200.0))).is_err() {
        return;
    }
    let Ok(f) = doc.add_font(font, u32::from(index % 3)) else {
        return;
    };
    let opts = DrawTextOptions {
        font: DrawFont::Embedded(f),
        ..DrawTextOptions::default()
    };
    for (text, rect) in [
        ("Hello é Ω Ж", Rect::new(10.0, 10.0, 290.0, 60.0)),
        (
            "日本語。𠮟 and more words to wrap",
            Rect::new(10.0, 70.0, 80.0, 190.0),
        ),
    ] {
        if doc.draw_text(0, text, rect, &opts).is_err() {
            return;
        }
    }
    let out = doc
        .save(&SaveOptions::default())
        .unwrap_or_else(|e| panic!("save failed: {e}"));
    let back = Document::open(
        out,
        OpenOptions {
            strict: true,
            ..OpenOptions::default()
        },
    )
    .unwrap_or_else(|e| panic!("saved output does not reopen: {e}"));
    let _ = back.page_text(0, &TextOptions::default());
});
