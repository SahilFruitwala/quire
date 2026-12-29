#![no_main]
//! Drawing (#139): any command sequence either is refused, leaving the
//! document unchanged, or draws content that saves, reopens strictly and
//! renders. Each 9-byte chunk is a command byte and four 16-bit numbers;
//! the first byte picks the page's rotation and the draw mode. An image
//! command uses the rest of the input as its data.
use libfuzzer_sys::fuzz_target;
use quire_pdf::{
    Color, Document, DrawFont, DrawMode, Drawing, FillRule, ImageFit, OpenOptions, Rect,
    RenderOptions, SaveOptions,
};

fuzz_target!(|data: &[u8]| {
    let Some((&first, rest)) = data.split_first() else {
        return;
    };
    let mut doc = Document::empty(OpenOptions::default());
    if doc.insert_blank_page(0, Some((300.0, 200.0))).is_err() {
        return;
    }
    if first & 3 != 0 && doc.rotate_pages(&[0], i64::from(first & 3) * 90).is_err() {
        return;
    }
    let mode = match (first >> 2) % 3 {
        0 => DrawMode::Append,
        1 => DrawMode::Behind,
        _ => DrawMode::Replace,
    };
    let mut d = Drawing::new();
    for (i, c) in rest.chunks_exact(9).enumerate() {
        let n = |k: usize| f64::from(i16::from_le_bytes([c[1 + 2 * k], c[2 + 2 * k]])) / 64.0;
        let u = |k: usize| f64::from(c[1 + 2 * k]) / 200.0;
        let rule = if c[8] & 1 == 0 {
            FillRule::NonZero
        } else {
            FillRule::EvenOdd
        };
        match c[0] % 25 {
            0 => d.move_to(n(0), n(1)),
            1 => d.line_to(n(0), n(1)),
            2 => d.curve_to(n(0), n(1), n(2), n(3), n(1), n(0)),
            3 => d.close(),
            4 => d.rect(n(0), n(1), n(2), n(3)),
            5 => d.fill(rule),
            6 => d.stroke(),
            7 => d.fill_stroke(rule),
            8 => d.clip(rule),
            9 => d.save(),
            10 => d.restore(),
            11 => d.transform([
                n(0) / 64.0,
                n(1) / 64.0,
                n(2) / 64.0,
                n(3) / 64.0,
                n(1),
                n(2),
            ]),
            12 => d.fill_color(Color::Rgb(u(0), u(1), u(2))),
            13 => d.stroke_color(Color::Cmyk(u(0), u(1), u(2), u(3))),
            14 => d.line_width(n(0)),
            15 => d.line_cap(c[1] % 4),
            16 => d.line_join(c[1] % 4),
            17 => d.miter_limit(n(0)),
            18 => d.dash(&[n(0), n(1)], n(2)),
            19 => d.opacity(u(0), u(1)),
            20 => d.blend_mode(["Multiply", "Screen", "Plus", "Luminosity"][usize::from(c[1] % 4)]),
            21 => d.image(
                rest.get(i.saturating_add(1).saturating_mul(9)..)
                    .unwrap_or(&[]),
                Rect::new(n(0), n(1), n(2), n(3)),
                if c[8] & 1 == 0 {
                    ImageFit::Contain
                } else {
                    ImageFit::Fill
                },
            ),
            22 => d.text(n(0), n(1), "Hé→Ω", DrawFont::default(), n(2)),
            23 => d.hidden_text(n(0), n(1), "Hé→Ω", DrawFont::default(), n(2), n(3)),
            _ => d.fill_color(Color::Gray(u(0))),
        };
    }
    let before = doc
        .save(&SaveOptions::default())
        .unwrap_or_else(|e| panic!("save failed: {e}"));
    if doc.draw(0, &d, mode).is_err() {
        let after = doc
            .save(&SaveOptions::default())
            .unwrap_or_else(|e| panic!("save failed: {e}"));
        assert!(after == before, "a refused drawing changed the document");
        return;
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
    let mut opts = RenderOptions::default();
    opts.scale = 0.25;
    let _ = back.render_page(0, &opts);
});
