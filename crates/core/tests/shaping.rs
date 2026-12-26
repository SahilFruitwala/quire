//! Writing right-to-left and complex-script text (D273). Fonts are small
//! cuts of Noto from `scripts/gen-text-fonts.py`. The glyphs themselves are
//! checked in `src/shaping.rs`.
#![cfg(feature = "shaping")]
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects
)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use quire_pdf::shaping::shape;
use quire_pdf::{
    Codecs, Color, Document, DrawFont, DrawMode, DrawTextOptions, Drawing, ErrorKind, Object,
    OpenOptions, Rect, SaveOptions, SearchOptions, TextAlign, TextOptions,
};

fn font(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/data/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn arabic() -> Vec<u8> {
    font("text-arabic.ttf")
}

fn blank_with(codecs: Codecs) -> Document {
    let mut doc = Document::empty(OpenOptions {
        codecs,
        ..OpenOptions::default()
    });
    doc.insert_blank_page(0, Some((600.0, 400.0))).unwrap();
    doc
}

fn blank() -> Document {
    blank_with(Codecs::builtin())
}

fn save(doc: &Document) -> Vec<u8> {
    doc.save(&SaveOptions::default()).unwrap()
}

fn reopen(doc: &Document) -> Document {
    Document::open(
        save(doc),
        OpenOptions {
            strict: true,
            ..OpenOptions::default()
        },
    )
    .unwrap()
}

/// The page's non-empty text lines.
fn lines(doc: &Document) -> Vec<String> {
    let text = doc.page_text(0, &TextOptions::default()).unwrap().text();
    text.lines()
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect()
}

fn found(doc: &Document, query: &str) -> usize {
    doc.page_text(0, &TextOptions::default())
        .unwrap()
        .search(query, &SearchOptions::default())
        .len()
}

fn options(doc: &mut Document, data: &[u8]) -> DrawTextOptions {
    DrawTextOptions {
        font: DrawFont::Embedded(doc.add_font(data, 0).unwrap()),
        size: 24.0,
        ..DrawTextOptions::default()
    }
}

const BOX: Rect = Rect {
    x0: 20.0,
    y0: 20.0,
    x1: 580.0,
    y1: 380.0,
};

/// The width of each line the built-in shaper makes of `text`, in 1/1000 em:
/// read as [`quire_pdf::Shaper`] lays out its answer.
fn widths(font: &[u8], text: &str, max: f64) -> Vec<f64> {
    let b = shape(font, 0, text, max, 24.0).unwrap();
    let (mut at, mut out) = (0, Vec::new());
    while at < b.len() {
        let len = u32::from_le_bytes(b[at..at + 4].try_into().unwrap()) as usize;
        out.push(f64::from_le_bytes(b[at + 4..at + 12].try_into().unwrap()));
        at += 4 + len;
    }
    out
}

/// Draw each text on a line of its own, reopen and read back.
fn draw_lines(font_name: &str, texts: &[&str]) -> Document {
    let mut doc = blank();
    let opts = options(&mut doc, &font(font_name));
    for (i, t) in texts.iter().enumerate() {
        let y = 20.0 + 50.0 * i as f64;
        let r = doc
            .draw_text(0, t, Rect::new(20.0, y, 580.0, y + 45.0), &opts)
            .unwrap();
        assert_eq!((r.lines, r.fits, r.missing), (1, true, 0), "{t}");
    }
    reopen(&doc)
}

#[test]
fn shaped_text_extracts_as_written_and_is_found() {
    let cases: &[(&str, &[&str], &[&str])] = &[
        (
            "text-arabic.ttf",
            &[
                "بيت لا سلام",
                "مَرحبا",
                "مرحبا (abc 123) سلام",
                "می\u{200C}روم ١٢٣",
                "بَّيْتٌ",
            ],
            &["سلام", "مَرحبا", "abc 123", "می\u{200C}روم"],
        ),
        // The same with CFF outlines (D285).
        (
            "text-cff-arabic.otf",
            &["بيت لا سلام", "مَرحبا", "مرحبا ١٢٣ سلام"],
            &["سلام", "مَرحبا", "١٢٣"],
        ),
        (
            "text-hebrew.ttf",
            &["שָׁלוֹם עולם", "(שלום) 123"],
            &["עולם", "שָׁלוֹם"],
        ),
        (
            "text-devanagari.ttf",
            &["हिन्दी क्षत्रिय किताब", "क्\u{200D}ष"],
            &["हिन्दी", "क्षत्रिय", "किताब"],
        ),
        (
            "text-thai.ttf",
            &["น้ำ ที่นี่", "abc สวัสดี ครับ"],
            &["น้ำ", "ที่นี่", "สวัสดี"],
        ),
    ];
    for (font, texts, words) in cases {
        let doc = draw_lines(font, texts);
        assert_eq!(&lines(&doc), texts);
        for w in *words {
            assert!(found(&doc, w) > 0, "{w}");
        }
    }
}

/// The page's content after a save, as text.
fn content(doc: &Document) -> String {
    let doc = reopen(doc);
    let page = doc.pages().unwrap().remove(0);
    let contents = doc.get_key(&page.dict, b"Contents").unwrap().clone();
    let streams = match contents {
        Object::Array(a) => a,
        o => vec![o],
    };
    let mut out = String::new();
    for s in streams {
        if let Object::Stream(s) = doc.resolve(&s).unwrap() {
            out.push_str(&String::from_utf8_lossy(&doc.decoded(s).unwrap()));
        }
    }
    out
}

#[test]
fn shaped_lines_use_tj_ts_and_actual_text() {
    let mut doc = blank();
    let opts = options(&mut doc, &arabic());
    doc.draw_text(0, "بيت", BOX, &opts).unwrap();
    let ops = content(&doc);
    // Dots placed with TJ moves and a rise (-434 units at 24 pt), which is
    // reset; a dotted letter's text is marked.
    assert!(ops.contains(" TJ") && !ops.contains(" Tj"), "{ops}");
    assert!(
        ops.contains("-10.416 Ts") && ops.contains("\n0 Ts"),
        "{ops}"
    );
    // UTF-16BE with a byte-order mark: U+062A.
    assert!(ops.contains("/ActualText <FEFF062A>>> BDC"), "{ops}");
    assert_eq!(ops.matches("BDC").count(), ops.matches("EMC").count());
}

#[test]
fn lines_wrap_at_words_and_each_is_reordered() {
    for (font_name, text, want) in [
        (
            "text-arabic.ttf",
            "مرحبا بيت سلام مرحبا بيت سلام",
            ["مرحبا بيت سلام", "مرحبا بيت سلام"],
        ),
        (
            "text-hebrew.ttf",
            "שלום עולם שלום עולם שלום עולם",
            ["שלום עולם שלום", "עולם שלום עולם"],
        ),
    ] {
        let data = font(font_name);
        // Wide enough for the wider of the two lines and no more.
        let max = want.map(|w| widths(&data, w, f64::INFINITY)[0]);
        let max = max[0].max(max[1]) + 1.0;

        let mut doc = blank();
        let mut opts = options(&mut doc, &data);
        opts.align = TextAlign::Right;
        // The fonts have 1000 units per em.
        let w = max * 24.0 / 1000.0;
        let r = doc
            .draw_text(0, text, Rect::new(20.0, 20.0, 20.0 + w, 380.0), &opts)
            .unwrap();
        assert_eq!(r.lines, 2);
        assert_eq!(lines(&reopen(&doc)), want);
    }
}

#[test]
fn alignment_uses_the_shaped_width() {
    let width = widths(&arabic(), "سلام", f64::INFINITY)[0] * 24.0 / 1000.0;
    for (align, x) in [
        (TextAlign::Left, 0.0),
        (TextAlign::Center, (560.0 - width) / 2.0),
        (TextAlign::Right, 560.0 - width),
    ] {
        let mut doc = blank();
        let mut opts = options(&mut doc, &arabic());
        opts.align = align;
        doc.draw_text(0, "سلام", BOX, &opts).unwrap();
        let ops = content(&doc);
        let tm = ops.lines().find(|l| l.ends_with(" Tm")).unwrap();
        let got: f64 = tm.split(' ').nth(4).unwrap().parse().unwrap();
        assert!((got - x).abs() < 1e-3, "{align:?} {tm} {x}");
    }
}

#[test]
fn drawing_text_is_shaped_on_one_line() {
    let mut doc = blank();
    let f = doc.add_font(&arabic(), 0).unwrap();
    let mut d = Drawing::new();
    d.fill_color(Color::Gray(0.0))
        .text(50.0, 100.0, "مرحبا\nسلام", DrawFont::Embedded(f), 30.0);
    let r = doc.draw(0, &d, DrawMode::Append).unwrap();
    assert_eq!(r.missing, 0);
    assert_eq!(lines(&reopen(&doc)), ["مرحبا سلام"]);
    assert!(content(&doc).contains(" TJ"));
}

#[test]
fn draws_share_one_font_and_subset_and_latin_keeps_its_text() {
    let data = font("text-hebrew.ttf");
    let mut doc = blank();
    let opts = options(&mut doc, &data);
    let line = |y| Rect::new(20.0, y, 580.0, y + 45.0);
    // Right to left, "(" is drawn with the glyph of ")"; drawn left to
    // right afterwards, that glyph still reads as ")".
    doc.draw_text(0, "(שלום)", line(20.0), &opts).unwrap();
    doc.draw_text(0, "(abc) שלום", line(80.0), &opts).unwrap();
    doc.draw_text(0, "(abc)", line(140.0), &opts).unwrap();
    let doc = reopen(&doc);
    let got = lines(&doc);
    assert_eq!(got[0], "(שלום)");
    assert_eq!(got[2], "(abc)");
    let fonts = doc
        .object_ids()
        .into_iter()
        .filter(|id| {
            matches!(doc.get(*id), Ok(Object::Dict(d))
                if matches!(d.get(b"Subtype"), Some(Object::Name(n)) if n.as_bytes() == b"Type0"))
        })
        .count();
    assert_eq!(fonts, 1);
    let programs = doc
        .object_ids()
        .into_iter()
        .filter(
            |id| matches!(doc.get(*id), Ok(Object::Stream(s)) if s.dict.get(b"Length1").is_some()),
        )
        .count();
    assert_eq!(programs, 1);
}

#[test]
fn missing_glyphs_are_counted_and_keep_their_text() {
    let mut doc = blank();
    let opts = options(&mut doc, &font("text-hebrew.ttf"));
    let r = doc.draw_text(0, "שלום ب ", BOX, &opts).unwrap();
    assert_eq!(r.missing, 1);
    let got = lines(&reopen(&doc)).concat();
    assert!(got.contains('ب') && got.contains("שלום"), "{got}");
}

/// A line of a shaper's answer: its width and count of missing glyphs, and
/// `items` for its glyphs.
fn answer(items: &[&[u8]]) -> Vec<u8> {
    let mut line = 0f64.to_le_bytes().to_vec();
    line.extend(3u32.to_le_bytes());
    for i in items {
        line.extend((i.len() as u32).to_le_bytes());
        line.extend_from_slice(i);
    }
    let mut out = (line.len() as u32).to_le_bytes().to_vec();
    out.extend(line);
    out
}

#[test]
fn a_damaged_answer_from_a_shaper_is_an_error() {
    let data = arabic();
    let write = |bytes: Vec<u8>| {
        let codecs = Codecs::none().with_shaper(move |_, _, _, _, _| Some(bytes.clone()));
        let mut doc = blank_with(codecs);
        let opts = options(&mut doc, &data);
        doc.draw_text(0, "بيت", BOX, &opts)
            .map(|r| (r.lines, r.missing))
            .map_err(|e| e.kind)
    };
    // No lines, and a sound one.
    assert_eq!(write(Vec::new()), Ok((0, 0)));
    let good = answer(&[b"[<", b"\x01\x00a", b">] TJ", b""]);
    assert_eq!(write(good.clone()), Ok((1, 3)));
    let bad = Err(ErrorKind::InvalidArgument);
    // Cut short anywhere.
    for n in 1..good.len() {
        assert_eq!(write(good[..n].to_vec()), bad, "{n}");
    }
    // A line without its header, a glyph without its closing item, a length
    // past the end and text that isn't UTF-8.
    let mut short = 4u32.to_le_bytes().to_vec();
    short.extend([0; 4]);
    assert_eq!(write(short), bad);
    assert_eq!(write(answer(&[b"[<", b"\x01\x00a"])), bad);
    assert_eq!(write(answer(&[b"[<", b"\x01\x00\xFF", b"", b""])), bad);
    assert_eq!(write(vec![0xFF; 16]), bad);
}

/// The same pages drawn with `codecs`, as saved.
fn drawing(codecs: Codecs, texts: &[&str]) -> Vec<u8> {
    let mut doc = blank_with(codecs);
    let opts = options(&mut doc, &font("text-latin.ttf"));
    let cjk = options(&mut doc, &font("text-cjk.ttf"));
    for (i, t) in texts.iter().enumerate() {
        let y = 20.0 + 60.0 * i as f64;
        doc.draw_text(0, t, Rect::new(20.0, y, 200.0, y + 60.0), &opts)
            .unwrap();
    }
    doc.draw_text(0, "日本語。𠮟", Rect::new(220.0, 20.0, 260.0, 300.0), &cjk)
        .unwrap();
    let standard = DrawTextOptions::default();
    doc.draw_text(
        0,
        "Standard שלום",
        Rect::new(300.0, 20.0, 580.0, 60.0),
        &standard,
    )
    .unwrap();
    let mut d = Drawing::new();
    d.text(300.0, 100.0, "AV fi  \nx ", opts.font.clone(), 20.0);
    doc.draw(0, &d, DrawMode::Append).unwrap();
    save(&doc)
}

#[test]
fn text_without_these_scripts_is_written_as_before() {
    let texts = ["AV To fi ffi office ", "Ω Привет\n\twrapped words here"];
    assert!(drawing(Codecs::builtin(), &texts) == drawing(Codecs::none(), &texts));
}

#[test]
fn a_shaper_can_be_replaced_or_left_out() {
    let data = arabic();
    let write = |codecs: Codecs| {
        let mut doc = blank_with(codecs);
        let opts = options(&mut doc, &data);
        doc.draw_text(0, "Hi\nبيت سلام", BOX, &opts).unwrap();
        save(&doc)
    };
    assert!(!Codecs::builtin().without_shaper().has_shaper());
    assert!(Codecs::builtin().has_shaper() && !Codecs::none().has_shaper());
    let plain = write(Codecs::none());
    // A shaper that declines leaves the text as without one. It is asked
    // only about the paragraph that needs it.
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&calls);
    let declines = Codecs::none().with_shaper(move |_, _, text, max, size| {
        assert_eq!(text, "بيت سلام");
        assert!((max - 560.0 * 1000.0 / 24.0).abs() < 1e-6);
        assert_eq!(size, 24.0);
        seen.fetch_add(1, Ordering::Relaxed);
        None
    });
    assert!(write(declines) == plain);
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert!(write(Codecs::builtin()) != plain);

    // Without one, a glyph per character, in logical order.
    let mut doc = blank_with(Codecs::none());
    let opts = options(&mut doc, &data);
    doc.draw_text(0, "بيت", BOX, &opts).unwrap();
    let ops = content(&doc);
    assert!(ops.contains("<000100020003> Tj"), "{ops}");
}

/// A font collection of `fonts`: its header, then each font as it is but for
/// the table offsets, which count from the start of the file.
fn collection(fonts: &[Vec<u8>]) -> Vec<u8> {
    let mut at = 12 + 4 * fonts.len();
    let mut out = b"ttcf\x00\x01\x00\x00".to_vec();
    out.extend((fonts.len() as u32).to_be_bytes());
    for f in fonts {
        out.extend((at as u32).to_be_bytes());
        at += f.len().next_multiple_of(4);
    }
    for f in fonts {
        let base = out.len() as u32;
        let mut member = f.clone();
        let tables = u16::from_be_bytes([f[4], f[5]]);
        for i in 0..usize::from(tables) {
            let at = 12 + 16 * i + 8;
            let offset = u32::from_be_bytes(f[at..at + 4].try_into().unwrap());
            member[at..at + 4].copy_from_slice(&(offset + base).to_be_bytes());
        }
        member.resize(f.len().next_multiple_of(4), 0);
        out.extend(member);
    }
    out
}

#[test]
fn a_member_of_a_collection_is_the_one_shaped() {
    let both = collection(&[font("text-hebrew.ttf"), arabic()]);
    let text = "مَرحبا بيت سلام";
    let want = shape(&arabic(), 0, text, 4000.0, 24.0).unwrap();
    assert_eq!(shape(&both, 1, text, 4000.0, 24.0), Some(want));
    assert_ne!(
        shape(&both, 0, text, 4000.0, 24.0),
        shape(&both, 1, text, 4000.0, 24.0)
    );

    let mut doc = blank();
    let mut opts = options(&mut doc, &arabic());
    opts.font = DrawFont::Embedded(doc.add_font(&both, 1).unwrap());
    let r = doc.draw_text(0, text, BOX, &opts).unwrap();
    assert_eq!((r.lines, r.missing), (1, 0));
    assert_eq!(lines(&reopen(&doc)), [text]);

    // A member with CFF outlines, after one without (D285).
    let both = collection(&[arabic(), font("text-cff-arabic.otf")]);
    let mut doc = blank();
    opts.font = DrawFont::Embedded(doc.add_font(&both, 1).unwrap());
    let r = doc.draw_text(0, text, BOX, &opts).unwrap();
    assert_eq!((r.lines, r.missing), (1, 0));
    let doc = reopen(&doc);
    assert_eq!(lines(&doc), [text]);
    assert!(doc.object_ids().into_iter().any(|id| matches!(
        doc.get(id),
        Ok(Object::Dict(d)) if d.get(b"FontFile3").is_some()
    )));
}
