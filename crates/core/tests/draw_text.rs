//! Writing text with standard and embedded fonts (#138). Fonts are from
//! `scripts/gen-text-fonts.py`.
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects
)]

use quire_pdf::{
    Dict, Document, DrawFont, DrawTextOptions, ErrorKind, Name, Object, OpenOptions, Rect,
    RenderOptions, SaveOptions, Stream, StreamData, TextAlign, TextOptions,
};

fn font(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/data/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// A document with one blank 300 × 200 page.
fn blank() -> Document {
    let mut doc = Document::empty(OpenOptions::default());
    doc.insert_blank_page(0, Some((300.0, 200.0))).unwrap();
    doc
}

fn reopen(doc: &Document, incremental: bool) -> Document {
    let bytes = doc
        .save(&SaveOptions {
            incremental,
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

fn text(doc: &Document) -> String {
    doc.page_text(0, &TextOptions::default()).unwrap().text()
}

fn with(font: DrawFont) -> DrawTextOptions {
    DrawTextOptions {
        font,
        ..DrawTextOptions::default()
    }
}

/// Every dictionary in the document with `/Subtype /<subtype>`.
fn dicts(doc: &Document, subtype: &[u8]) -> Vec<Dict> {
    doc.object_ids()
        .into_iter()
        .filter_map(|id| match doc.get(id) {
            Ok(Object::Dict(d))
                if matches!(d.get(b"Subtype"), Some(Object::Name(n)) if n.as_bytes() == subtype) =>
            {
                Some(d.clone())
            }
            _ => None,
        })
        .collect()
}

/// Decoded `/FontFile2` programs.
fn programs(doc: &Document) -> Vec<Vec<u8>> {
    doc.object_ids()
        .into_iter()
        .filter_map(|id| match doc.get(id) {
            Ok(Object::Dict(d)) => match doc.get_key(d, b"FontFile2") {
                Ok(Object::Stream(s)) => Some(doc.decoded(s).unwrap().to_vec()),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

fn name_of(d: &Dict, key: &[u8]) -> String {
    match d.get(key) {
        Some(Object::Name(n)) => String::from_utf8_lossy(n.as_bytes()).into_owned(),
        o => panic!("{o:?}"),
    }
}

/// Count of pixels darker than mid-grey in a displayed-coordinates box.
fn dark(doc: &Document, r: Rect) -> usize {
    let px = doc.render_page(0, &RenderOptions::default()).unwrap();
    let mut n = 0;
    for y in r.y0 as u32..r.y1 as u32 {
        for x in r.x0 as u32..r.x1 as u32 {
            let at = y as usize * px.stride + x as usize * 4;
            if px.data[at] < 128 {
                n += 1;
            }
        }
    }
    n
}

#[test]
fn embedded_latin_greek_cyrillic_extract_and_subset() {
    let latin = font("text-latin.ttf");
    let mut doc = blank();
    let f = doc.add_font(&latin, 0).unwrap();
    let r = doc
        .draw_text(
            0,
            "Hello, Ωμέγα Привет",
            Rect::new(10.0, 10.0, 290.0, 60.0),
            &with(DrawFont::Embedded(f)),
        )
        .unwrap();
    assert_eq!((r.lines, r.fits, r.missing), (1, true, 0));
    let doc = reopen(&doc, false);
    assert_eq!(text(&doc).trim(), "Hello, Ωμέγα Привет");

    let t0 = dicts(&doc, b"Type0");
    assert_eq!(t0.len(), 1);
    assert_eq!(name_of(&t0[0], b"Encoding"), "Identity-H");
    let base = name_of(&t0[0], b"BaseFont");
    assert_eq!(base.len(), "ABCDEF+DejaVuSans".len(), "{base}");
    assert!(base.ends_with("+DejaVuSans"), "{base}");
    let cid = dicts(&doc, b"CIDFontType2");
    assert_eq!(name_of(&cid[0], b"CIDToGIDMap"), "Identity");
    assert!(matches!(cid[0].get(b"W"), Some(Object::Array(w)) if !w.is_empty()));

    // Subset: much smaller than the font, layout tables gone.
    let p = programs(&doc);
    assert_eq!(p.len(), 1);
    assert!(
        p[0].len() < latin.len() / 2,
        "{} of {}",
        p[0].len(),
        latin.len()
    );
    assert!(!p[0].windows(4).any(|w| w == b"GSUB"));
}

#[test]
fn later_draws_extend_one_subset() {
    let mut doc = blank();
    let f = doc.add_font(&font("text-latin.ttf"), 0).unwrap();
    let o = with(DrawFont::Embedded(f));
    doc.draw_text(0, "abc", Rect::new(10.0, 10.0, 290.0, 40.0), &o)
        .unwrap();
    let first = programs(&doc)[0].len();
    doc.draw_text(0, "xyz ЖЖ", Rect::new(10.0, 50.0, 290.0, 80.0), &o)
        .unwrap();
    let doc = reopen(&doc, false);
    assert_eq!(text(&doc).trim(), "abc\n\nxyz ЖЖ");
    let p = programs(&doc);
    assert_eq!(p.len(), 1);
    assert!(p[0].len() > first);
    // One font resource, used twice.
    let res = doc.page_tree().unwrap().pages[0].dict.clone();
    let res = doc
        .get_key(&res, b"Resources")
        .unwrap()
        .as_dict()
        .unwrap()
        .clone();
    let fonts = doc
        .get_key(&res, b"Font")
        .unwrap()
        .as_dict()
        .unwrap()
        .clone();
    assert_eq!(fonts.len(), 1);
}

#[test]
fn cjk_and_supplementary_plane_text() {
    let mut doc = blank();
    let f = doc.add_font(&font("text-cjk.ttf"), 0).unwrap();
    let r = doc
        .draw_text(
            0,
            "日本語です。한국어𠮟",
            Rect::new(10.0, 10.0, 290.0, 60.0),
            &DrawTextOptions {
                size: 20.0,
                ..with(DrawFont::Embedded(f))
            },
        )
        .unwrap();
    assert_eq!((r.lines, r.fits, r.missing), (1, true, 0));
    let doc = reopen(&doc, false);
    assert_eq!(text(&doc).trim(), "日本語です。한국어𠮟");
    // Drawn where asked: glyphs are filled boxes.
    assert!(dark(&doc, Rect::new(10.0, 10.0, 230.0, 35.0)) > 1000);
    assert_eq!(dark(&doc, Rect::new(0.0, 60.0, 300.0, 200.0)), 0);
}

#[test]
fn cjk_wraps_between_characters() {
    let mut doc = blank();
    let f = doc.add_font(&font("text-cjk.ttf"), 0).unwrap();
    // 20 pt glyphs, 65 pt wide: three a line, and 。 can't start one.
    let r = doc
        .draw_text(
            0,
            "日本語中文字。",
            Rect::new(10.0, 10.0, 75.0, 190.0),
            &DrawTextOptions {
                size: 20.0,
                ..with(DrawFont::Embedded(f))
            },
        )
        .unwrap();
    assert_eq!(r.lines, 3);
    let doc = reopen(&doc, false);
    let t: Vec<String> = text(&doc)
        .lines()
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect();
    assert_eq!(t, ["日本語", "中文", "字。"]);
}

#[test]
fn standard_font_wraps_aligns_and_reports_overflow() {
    let mut doc = blank();
    let r = doc
        .draw_text(
            0,
            "Café costs €5 — the quick brown fox jumps over the lazy dog",
            Rect::new(100.0, 20.0, 200.0, 200.0),
            &DrawTextOptions {
                align: TextAlign::Right,
                ..DrawTextOptions::default()
            },
        )
        .unwrap();
    assert!(r.lines >= 4 && r.fits && r.missing == 0, "{r:?}");
    let doc2 = reopen(&reopen(&doc, false), false);
    let page = doc2.page_text(0, &TextOptions::default()).unwrap();
    let words: String = text(&doc2).split_whitespace().collect::<Vec<_>>().join(" ");
    assert_eq!(
        words,
        "Café costs €5 — the quick brown fox jumps over the lazy dog"
    );
    // Right-aligned: every line ends at the box's right edge.
    for l in page.blocks.iter().flat_map(|b| &b.lines) {
        let last = l.chars.iter().rev().find(|c| !c.synthetic).unwrap();
        let right = last.quad.iter().map(|p| p.0).fold(f64::MIN, f64::max);
        assert!((right - 200.0).abs() < 1.0, "line ends at {right}");
    }

    // A box one line high.
    let r = doc
        .draw_text(
            0,
            "one two three four five six",
            Rect::new(10.0, 10.0, 60.0, 25.0),
            &DrawTextOptions::default(),
        )
        .unwrap();
    assert_eq!((r.lines, r.fits), (1, false));
    // Characters outside WinAnsi become ?.
    let r = doc
        .draw_text(
            0,
            "Ж",
            Rect::new(10.0, 150.0, 60.0, 190.0),
            &DrawTextOptions::default(),
        )
        .unwrap();
    assert_eq!(r.missing, 1);
}

#[test]
fn rotated_page_text_is_upright_in_the_displayed_box() {
    let mut doc = blank();
    let page = doc.page_tree().unwrap().pages[0].clone();
    let mut d = page.dict.clone();
    d.insert(quire_pdf::Name::from("Rotate"), Object::Integer(90));
    doc.set(page.id, Object::Dict(d));
    // Displayed page is 200 × 300.
    doc.draw_text(
        0,
        "Upright",
        Rect::new(20.0, 250.0, 180.0, 290.0),
        &DrawTextOptions::default(),
    )
    .unwrap();
    let doc = reopen(&doc, false);
    let page = doc.page_text(0, &TextOptions::default()).unwrap();
    assert_eq!((page.width, page.height), (200.0, 300.0));
    assert_eq!(text(&doc).trim(), "Upright");
    let c = &page.blocks[0].lines[0].chars[0];
    assert!(c.origin.0 > 19.0 && c.origin.0 < 22.0, "{:?}", c.origin);
    assert!(c.origin.1 > 250.0 && c.origin.1 < 290.0, "{:?}", c.origin);
}

#[test]
fn missing_glyphs_and_collections() {
    let ttc = font("text-cjk.ttc");
    let mut doc = blank();
    let a = doc.add_font(&ttc, 0).unwrap();
    let b = doc.add_font(&ttc, 1).unwrap();
    let r = doc
        .draw_text(
            0,
            "日Ж",
            Rect::new(10.0, 10.0, 290.0, 60.0),
            &with(DrawFont::Embedded(b)),
        )
        .unwrap();
    assert_eq!(r.missing, 1);
    doc.draw_text(
        0,
        "本",
        Rect::new(10.0, 100.0, 290.0, 150.0),
        &with(DrawFont::Embedded(a)),
    )
    .unwrap();
    let doc = reopen(&doc, false);
    let mut names: Vec<String> = dicts(&doc, b"Type0")
        .iter()
        .map(|d| name_of(d, b"BaseFont")[7..].to_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["QuireTestCJK-Regular", "QuireTestCJKAlt-Regular"]);
    // Each subset is a standalone font, not the collection.
    for p in programs(&doc) {
        assert_eq!(&p[..4], &[0, 1, 0, 0]);
    }
    assert!(text(&doc).contains('日') && text(&doc).contains('本'));
}

#[test]
fn rejected_fonts_and_arguments() {
    let mut doc = blank();
    let kind = |r: quire_pdf::Result<quire_pdf::FontId>| r.unwrap_err().kind;
    // CFF outlines that aren't there, and a program that can't be read.
    let mut cff = b"OTTO".to_vec();
    cff.resize(64, 0);
    assert_eq!(kind(doc.add_font(&cff, 0)), ErrorKind::Unsupported);
    let mut cff = font("text-cff-accent.otf");
    let at = cff.windows(4).position(|w| w == b"CFF ").unwrap();
    let program = u32::from_be_bytes(cff[at + 8..at + 12].try_into().unwrap()) as usize;
    cff[program..program + 16].fill(0);
    assert_eq!(kind(doc.add_font(&cff, 0)), ErrorKind::Unsupported);
    assert_eq!(kind(doc.add_font(b"not a font", 0)), ErrorKind::Unsupported);
    assert_eq!(
        kind(doc.add_font(&font("text-cjk.ttc"), 2)),
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        kind(doc.add_font(&font("text-cjk.ttf"), 1)),
        ErrorKind::InvalidArgument
    );

    // fsType 2: restricted licence.
    let mut restricted = font("text-cjk.ttf");
    let n = u16::from_be_bytes([restricted[4], restricted[5]]) as usize;
    let rec = (0..n)
        .map(|i| 12 + i * 16)
        .find(|&r| &restricted[r..r + 4] == b"OS/2")
        .unwrap();
    let off = u32::from_be_bytes(restricted[rec + 8..rec + 12].try_into().unwrap()) as usize;
    restricted[off + 8..off + 10].copy_from_slice(&2u16.to_be_bytes());
    assert_eq!(kind(doc.add_font(&restricted, 0)), ErrorKind::Unsupported);

    let r = Rect::new(10.0, 10.0, 100.0, 100.0);
    let err = |o: DrawTextOptions, r: Rect| doc_err(&mut blank(), r, &o);
    assert_eq!(
        err(with(DrawFont::Standard("Symbol".into())), r),
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        err(with(DrawFont::Embedded(quire_pdf::FontId(3))), r),
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        err(
            DrawTextOptions {
                size: 0.0,
                ..DrawTextOptions::default()
            },
            r
        ),
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        err(
            DrawTextOptions::default(),
            Rect::new(10.0, 10.0, 10.0, 20.0)
        ),
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        doc.draw_text(5, "x", r, &DrawTextOptions::default())
            .unwrap_err()
            .kind,
        ErrorKind::InvalidArgument
    );
}

fn doc_err(doc: &mut Document, r: Rect, o: &DrawTextOptions) -> ErrorKind {
    doc.draw_text(0, "x", r, o).unwrap_err().kind
}

#[test]
fn opacity_and_colour() {
    let mut doc = blank();
    doc.draw_text(
        0,
        "Faded",
        Rect::new(10.0, 10.0, 290.0, 60.0),
        &DrawTextOptions {
            color: [1.0, 0.0, 0.0],
            opacity: 0.5,
            size: 30.0,
            ..DrawTextOptions::default()
        },
    )
    .unwrap();
    let doc = reopen(&doc, false);
    let page = doc.page_text(0, &TextOptions::default()).unwrap();
    assert_eq!(page.blocks[0].lines[0].chars[0].colour, 0xFF0000);
    let ops = String::from_utf8(
        doc.page_content(&doc.page_tree().unwrap().pages[0])
            .unwrap(),
    )
    .unwrap();
    assert!(ops.contains(" gs"), "{ops}");
}

#[test]
fn incremental_save_of_an_existing_file() {
    let path = format!(
        "{}/../../tests/corpus/generated/classic.pdf",
        env!("CARGO_MANIFEST_DIR")
    );
    let mut doc = Document::open(std::fs::read(path).unwrap(), OpenOptions::default()).unwrap();
    let before = text(&doc);
    let f = doc.add_font(&font("text-latin.ttf"), 0).unwrap();
    doc.draw_text(
        0,
        "Added Ж",
        Rect::new(20.0, 20.0, 300.0, 60.0),
        &with(DrawFont::Embedded(f)),
    )
    .unwrap();
    let doc = reopen(&doc, true);
    let after = text(&doc);
    assert!(after.contains("Added Ж"), "{after}");
    for w in before.split_whitespace() {
        assert!(after.contains(w), "{w} lost");
    }
}

/// A table of a TrueType program.
fn table<'a>(p: &'a [u8], tag: &[u8; 4]) -> &'a [u8] {
    let n = u16::from_be_bytes([p[4], p[5]]) as usize;
    let rec = (0..n)
        .map(|i| 12 + i * 16)
        .find(|&r| &p[r..r + 4] == tag)
        .unwrap();
    let at = |o: usize| u32::from_be_bytes(p[o..o + 4].try_into().unwrap()) as usize;
    &p[at(rec + 8)..at(rec + 8) + at(rec + 12)]
}

#[test]
fn composite_glyphs_bring_their_components() {
    let mut doc = blank();
    let f = doc.add_font(&font("text-latin.ttf"), 0).unwrap();
    doc.draw_text(
        0,
        "éé",
        Rect::new(10.0, 10.0, 290.0, 190.0),
        &DrawTextOptions {
            size: 120.0,
            ..with(DrawFont::Embedded(f))
        },
    )
    .unwrap();
    let doc = reopen(&doc, false);
    let p = &programs(&doc)[0];
    // .notdef, é, then the e and acute it is built from.
    let glyphs = u16::from_be_bytes(table(p, b"maxp")[4..6].try_into().unwrap());
    assert!(glyphs >= 3, "{glyphs}");
    assert_eq!(text(&doc).trim(), "éé");
    // Both parts are drawn: ink in the letter's bowl and above it.
    assert!(dark(&doc, Rect::new(10.0, 90.0, 150.0, 140.0)) > 200);
    assert!(dark(&doc, Rect::new(10.0, 25.0, 150.0, 60.0)) > 50);
}

#[test]
fn a_cm_left_open_by_the_page_does_not_move_the_text() {
    // As Google Docs and pdfkit write: a transform outside any q.
    let mut doc = blank();
    let page = doc.page_tree().unwrap().pages[0].clone();
    let ops = vec![quire_pdf::content::Op::new(
        b"cm",
        [0.5, 0.0, 0.0, 0.5, 150.0, 0.0].map(Object::Real).to_vec(),
    )];
    doc.set_page_ops(page.id, &ops).unwrap();
    let f = doc.add_font(&font("text-cjk.ttf"), 0).unwrap();
    doc.draw_text(
        0,
        "日本",
        Rect::new(10.0, 10.0, 290.0, 60.0),
        &DrawTextOptions {
            size: 40.0,
            ..with(DrawFont::Embedded(f))
        },
    )
    .unwrap();
    let doc = reopen(&doc, false);
    assert!(dark(&doc, Rect::new(10.0, 10.0, 120.0, 60.0)) > 200);
    assert_eq!(dark(&doc, Rect::new(0.0, 60.0, 300.0, 200.0)), 0);
}

#[test]
fn the_page_keeps_its_content_stream() {
    let mut doc = blank();
    let body = quire_pdf::flate::deflate_zlib(b"0 0 10 10 re f");
    let mut dict = Dict::new();
    dict.insert(
        Name::from("Filter"),
        Object::Name(Name::from("FlateDecode")),
    );
    let original = doc
        .add(Object::Stream(Box::new(Stream {
            dict,
            data: StreamData::Owned {
                bytes: body.clone(),
                encoded: true,
            },
        })))
        .unwrap();
    let page = doc.pages().unwrap()[0].clone();
    let mut pd = page.dict.clone();
    pd.insert(Name::from("Contents"), Object::Ref(original));
    doc.set(page.id, Object::Dict(pd));
    doc.draw_text(
        0,
        "Hello",
        Rect::new(10.0, 10.0, 290.0, 60.0),
        &DrawTextOptions::default(),
    )
    .unwrap();

    // The same object, and after a save the same encoded bytes.
    for (doc, same_ids) in [(&doc, true), (&reopen(&doc, false), false)] {
        let page = doc.pages().unwrap()[0].clone();
        let Some(Object::Array(contents)) = page.dict.get(b"Contents") else {
            panic!("{:?}", page.dict.get(b"Contents"));
        };
        assert_eq!(contents.len(), 3);
        if same_ids {
            assert_eq!(contents[1], Object::Ref(original));
        }
        let Ok(Object::Stream(s)) = doc.resolve(&contents[1]) else {
            panic!("not a stream");
        };
        assert_eq!(doc.raw(s).unwrap(), body);
        assert_eq!(text(doc).trim(), "Hello");
    }
}

/// CFF outlines (D285): the program is a CID-keyed `FontFile3`.
#[test]
fn cff_outlines_extract_and_subset() {
    let cjk = font("text-cff-cjk.otf");
    let mut doc = blank();
    let f = doc.add_font(&cjk, 0).unwrap();
    let o = DrawTextOptions {
        size: 20.0,
        ..with(DrawFont::Embedded(f))
    };
    for (t, y) in [("Hello, café", 10.0), ("日本語です。", 50.0)] {
        let r = doc
            .draw_text(0, t, Rect::new(10.0, y, 290.0, y + 30.0), &o)
            .unwrap();
        assert_eq!((r.lines, r.fits, r.missing), (1, true, 0), "{t}");
    }
    let doc = reopen(&doc, false);
    assert_eq!(text(&doc).trim(), "Hello, café\n\n日本語です。");
    assert!(dark(&doc, Rect::new(10.0, 10.0, 290.0, 40.0)) > 200);
    assert!(dark(&doc, Rect::new(10.0, 50.0, 290.0, 80.0)) > 400);
    assert_eq!(dark(&doc, Rect::new(0.0, 90.0, 300.0, 200.0)), 0);

    assert!(programs(&doc).is_empty());
    let cid = dicts(&doc, b"CIDFontType0");
    assert_eq!(cid.len(), 1);
    assert!(cid[0].get(b"CIDToGIDMap").is_none());
    let desc = doc.get_key(&cid[0], b"FontDescriptor").unwrap();
    let file = doc.get_key(desc.as_dict().unwrap(), b"FontFile3").unwrap();
    let Object::Stream(s) = file else {
        panic!("{file:?}")
    };
    assert_eq!(name_of(&s.dict, b"Subtype"), "CIDFontType0C");
    assert!(s.dict.get(b"Length1").is_none());
    let program = doc.decoded(s).unwrap();
    // A bare CFF program named like the font.
    assert_eq!(program[..3], [1, 0, 4]);
    let base = name_of(&cid[0], b"BaseFont");
    assert!(base.ends_with("+NotoSansJP-Regular"), "{base}");
    let t0 = dicts(&doc, b"Type0");
    assert_eq!(name_of(&t0[0], b"BaseFont"), format!("{base}-Identity-H"));
    assert!(program.windows(base.len()).any(|w| w == base.as_bytes()));
    assert!(program.len() < cjk.len() / 2, "{}", program.len());
}

/// A font whose glyphs have 2048 units to the em, one made of two others.
#[test]
fn cff_accents_and_font_matrix() {
    let mut doc = blank();
    let f = doc.add_font(&font("text-cff-accent.otf"), 0).unwrap();
    let o = DrawTextOptions {
        size: 102.4,
        ..with(DrawFont::Embedded(f))
    };
    doc.draw_text(0, "é", Rect::new(10.0, 10.0, 290.0, 190.0), &o)
        .unwrap();
    let doc = reopen(&doc, false);
    assert_eq!(text(&doc).trim(), "é");
    // 0.05 points a unit: a 50 × 50 box and a 20 × 15 one over it. The
    // renderer smooths edges, so allow a pixel around.
    let page = Rect::new(0.0, 0.0, 300.0, 200.0);
    let n = dark(&doc, page) as i32;
    assert!((n - (50 * 50 + 20 * 15)).abs() <= 170, "{n}");
}
