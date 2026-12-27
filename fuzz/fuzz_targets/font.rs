#![no_main]
//! add_font → draw_text → save → reopen (#138): an untrusted font file never
//! panics, and anything drawn saves to a file that reopens strictly with its
//! text extractable. A font the shaper takes is given shaped text too (D273).
//! The instructions of fonts that need them (D303) are run on the file, and
//! on one such font damaged by it.
use libfuzzer_sys::fuzz_target;
use quire_pdf::instructions::Placer;
use quire_pdf::{Document, DrawFont, DrawTextOptions, OpenOptions, Rect, SaveOptions, TextOptions};

/// Run the instructions of the first glyphs of `font`, if it needs them.
fn place(font: &[u8]) {
    if let Some(placer) = Placer::new(font) {
        for gid in 0..64 {
            let _ = placer.glyph(gid);
        }
    }
}

fuzz_target!(|data: &[u8]| {
    let Some((&index, font)) = data.split_first() else {
        return;
    };
    place(font);
    // Three bytes each: where in the font, and the byte to put there.
    let mut tricky = include_bytes!("../../crates/core/tests/data/tricky.ttf").to_vec();
    for &[hi, lo, v] in font.as_chunks::<3>().0 {
        let at = usize::from(u16::from_be_bytes([hi, lo])) % tricky.len();
        if let Some(b) = tricky.get_mut(at) {
            *b = v;
        }
    }
    place(&tricky);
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
        // Text that is shaped and ordered right to left (D273).
        (
            "سلام (abc 123) שָׁלוֹם क्षत्रिय किताब ที่นี่ น้ำ\u{200B}\u{200D}",
            Rect::new(90.0, 70.0, 150.0, 190.0),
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
