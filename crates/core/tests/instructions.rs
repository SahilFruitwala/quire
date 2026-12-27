//! Fonts that need their TrueType instructions (D303), drawn.
#![cfg(feature = "font-instructions")]
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use quire_pdf::instructions::Placer;
use quire_pdf::{
    Codecs, Document, DrawFont, DrawTextOptions, OpenOptions, PixelFormat, PlacedGlyphs, Rect,
    RenderCache, RenderOptions, SaveOptions,
};
use std::sync::{Arc, Mutex};

/// Made by `scripts/gen-tricky-font.py`, which says what each glyph does.
const TRICKY: &[u8] = include_bytes!("data/tricky.ttf");

/// A page with `text` at 100 points in the fixture, saved and reopened.
fn page(text: &str) -> Document {
    let mut doc = Document::empty(OpenOptions::default());
    doc.insert_blank_page(0, Some((200.0, 200.0))).unwrap();
    let font = doc.add_font(TRICKY, 0).unwrap();
    let opts = DrawTextOptions {
        font: DrawFont::Embedded(font),
        size: 100.0,
        ..DrawTextOptions::default()
    };
    doc.draw_text(0, text, Rect::new(20.0, 20.0, 180.0, 180.0), &opts)
        .unwrap();
    let data = doc.save(&SaveOptions::default()).unwrap();
    Document::open(data, OpenOptions::default()).unwrap()
}

fn options(codecs: Codecs) -> RenderOptions {
    let mut o = RenderOptions::default();
    o.format = PixelFormat::Gray;
    o.codecs = codecs;
    o
}

fn dark(doc: &Document, codecs: Codecs, cache: &mut RenderCache) -> (usize, Vec<u8>) {
    let p = doc.render_page_with(0, &options(codecs), cache).unwrap();
    (p.data.iter().filter(|v| **v < 128).count(), p.data)
}

#[test]
fn glyphs_are_drawn_where_their_instructions_put_them() {
    // Squares of 20 points: "A" is two of them side by side once its
    // instructions run, and "D" and "E" are three times as tall.
    for (text, stored, placed) in [("A", 400, 800), ("D", 400, 1200), ("E", 400, 1200)] {
        let doc = page(text);
        let mut cache = RenderCache::new();
        let with = dark(&doc, Codecs::builtin(), &mut cache);
        // The same cache doesn't keep the other's outlines.
        let without = dark(
            &doc,
            Codecs::builtin().without_font_instructions(),
            &mut cache,
        );
        assert_eq!((without.0, with.0), (stored, placed), "{text}");
        assert_eq!(dark(&doc, Codecs::builtin(), &mut cache), with, "{text}");
    }
    // A glyph without instructions, or whose program never ends, is drawn as
    // stored.
    for text in ["B", "C"] {
        let doc = page(text);
        let with = dark(&doc, Codecs::builtin(), &mut RenderCache::new());
        let without = dark(&doc, Codecs::none(), &mut RenderCache::new());
        assert!(with.0 > 0);
        assert_eq!(with, without, "{text}");
    }
}

/// What `Codecs` takes: `answer` for every glyph.
fn answers(answer: Option<Vec<u8>>) -> Codecs {
    Codecs::none().with_font_instructions(move |_| {
        let answer = answer.clone();
        Some(Arc::new(move |_| answer.clone()) as Arc<PlacedGlyphs>)
    })
}

#[test]
fn a_part_of_the_callers_is_used() {
    let doc = page("A");
    let builtin = dark(&doc, Codecs::builtin(), &mut RenderCache::new());
    let stored = dark(&doc, Codecs::none(), &mut RenderCache::new());
    assert_ne!(builtin, stored);
    let own = Codecs::none().with_font_instructions(|font| {
        let placer = Placer::new(font)?;
        Some(Arc::new(move |gid| placer.glyph(gid)) as Arc<PlacedGlyphs>)
    });
    assert!(own.has_font_instructions());
    assert!(!Codecs::none().has_font_instructions());
    assert_eq!(dark(&doc, own, &mut RenderCache::new()), builtin);
    // A font that needs none, and a glyph to draw as stored, leave the file's
    // outlines.
    let none = Codecs::none().with_font_instructions(|_| None);
    assert_eq!(dark(&doc, none, &mut RenderCache::new()), stored);
    let got = dark(&doc, answers(None), &mut RenderCache::new());
    assert_eq!(got, stored);
    // An empty entry is a glyph without an outline.
    let blank = dark(&doc, answers(Some(Vec::new())), &mut RenderCache::new());
    assert_eq!(blank.0, 0);
    // What is no glyph at all doesn't panic.
    for answer in [vec![0], vec![0, 1, 0, 0, 9], vec![0xFF, 0xFF]] {
        dark(&doc, answers(Some(answer)), &mut RenderCache::new());
    }
}

#[test]
fn only_the_glyphs_drawn_are_asked_for() {
    let doc = page("AA");
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&asked);
    let codecs = Codecs::none().with_font_instructions(move |_| {
        let log = Arc::clone(&log);
        Some(Arc::new(move |gid| {
            log.lock().unwrap().push(gid);
            None
        }) as Arc<PlacedGlyphs>)
    });
    dark(&doc, codecs, &mut RenderCache::new());
    // "A" alone, once for both: not its parts, nor the font's other glyphs.
    assert_eq!(asked.lock().unwrap().len(), 1);
}
