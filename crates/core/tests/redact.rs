//! Fonts of redacted text leave the file with it (D217). Pages are built
//! by hand with `tests/data/text-latin.ttf` embedded as `/F1` (a TrueType
//! font with a `/ToUnicode` that names the characters of the secret text),
//! Helvetica as `/F2` and a Type 3 font as `/F3`.
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects,
    clippy::float_cmp
)]

use quire_pdf::{
    Bilevel, Codecs, Document, JpxImage, JpxSpace, Object, OpenOptions, Rect, RedactOptions,
    RenderOptions, SaveOptions, TextOptions,
};

/// A PDF under construction. Object 1 is the catalog and 2 the page tree;
/// `add` numbers the rest from 3.
struct Pdf {
    objs: Vec<Vec<u8>>,
    /// Extra entries of the page tree dictionary.
    tree: String,
}

impl Pdf {
    fn new() -> Pdf {
        Pdf {
            objs: vec![b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(), Vec::new()],
            tree: String::new(),
        }
    }

    fn add(&mut self, body: impl AsRef<[u8]>) -> usize {
        self.objs.push(body.as_ref().to_vec());
        self.objs.len()
    }

    fn stream(&mut self, dict: &str, data: &[u8]) -> usize {
        let mut b = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
        b.extend_from_slice(data);
        b.extend_from_slice(b"\nendstream");
        self.add(b)
    }

    /// The fonts: returns `(F1, F2)` object numbers.
    fn fonts(&mut self) -> (usize, usize) {
        let ttf = std::fs::read(format!(
            "{}/tests/data/text-latin.ttf",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap();
        let program = self.stream(&format!("/Length1 {}", ttf.len()), &ttf);
        let mut cmap = String::from(
            "/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n\
             1 begincodespacerange <00> <FF> endcodespacerange\n",
        );
        let secret = "TOPSECRET alpha";
        cmap.push_str(&format!("{} beginbfchar\n", secret.len()));
        for c in secret.chars() {
            cmap.push_str(&format!("<{0:02X}> <{0:04X}>\n", u32::from(c)));
        }
        cmap.push_str("endbfchar\nendcmap end end\n");
        let to_unicode = self.stream("", cmap.as_bytes());
        let desc = self.add(format!(
            "<< /Type /FontDescriptor /FontName /AAAAAA+DejaVuSans /Flags 32 \
             /FontBBox [-1000 -300 2000 1000] /ItalicAngle 0 /Ascent 900 /Descent -200 \
             /CapHeight 700 /StemV 80 /FontFile2 {program} 0 R >>"
        ));
        let widths = vec!["600"; 95].join(" ");
        let f1 = self.add(format!(
            "<< /Type /Font /Subtype /TrueType /BaseFont /AAAAAA+DejaVuSans \
             /FirstChar 32 /LastChar 126 /Widths [{widths}] /FontDescriptor {desc} 0 R \
             /Encoding /WinAnsiEncoding /ToUnicode {to_unicode} 0 R >>"
        ));
        let f2 = self.add("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>");
        (f1, f2)
    }

    /// A page of 400 × 400 with `resources` and the content `body`.
    fn page(&mut self, resources: &str, body: &str) -> usize {
        let c = self.stream("", body.as_bytes());
        self.add(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Contents {c} 0 R \
             /Resources << {resources} >> >>"
        ))
    }

    fn finish(mut self, pages: &[usize]) -> Vec<u8> {
        let kids: Vec<String> = pages.iter().map(|p| format!("{p} 0 R")).collect();
        let extra = self.tree.clone();
        self.objs[1] = format!(
            "<< /Type /Pages /Kids [{}] /Count {} {extra} >>",
            kids.join(" "),
            pages.len()
        )
        .into_bytes();
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (i, body) in self.objs.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
            out.extend_from_slice(body);
            out.extend_from_slice(b"\nendobj\n");
        }
        let xref = out.len();
        out.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", self.objs.len() + 1).as_bytes(),
        );
        for o in offsets {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                self.objs.len() + 1
            )
            .as_bytes(),
        );
        out
    }
}

fn open(bytes: Vec<u8>) -> Document {
    Document::open(bytes, OpenOptions::default()).unwrap()
}

/// What a saved file still holds.
#[derive(Debug, Default)]
struct Leaks {
    /// A TrueType program (as `/FontFile2` or loose).
    font_program: bool,
    /// A `/ToUnicode` CMap.
    to_unicode: bool,
    /// A stream or the raw file with the text.
    secret: bool,
    /// Whether the given marker is anywhere, decoded or not.
    marker: bool,
}

fn leaks(saved: &[u8], marker: &[u8]) -> Leaks {
    let mut l = Leaks::default();
    let has = |hay: &[u8], needle: &[u8]| hay.windows(needle.len()).any(|w| w == needle);
    let secret = |hay: &[u8]| has(hay, b"TOPSECRET") || has(hay, b"alpha");
    l.secret |= secret(saved);
    l.marker |= has(saved, marker);
    let doc = open(saved.to_vec());
    for id in doc.object_ids() {
        if let Ok(Object::Stream(s)) = doc.get(id) {
            let data = doc.decoded(s).unwrap_or_default();
            l.font_program |= data.starts_with(&[0, 1, 0, 0]);
            l.to_unicode |= has(&data, b"begincmap");
            l.secret |= secret(&data);
            l.marker |= has(&data, marker);
        }
    }
    l
}

fn save(doc: &Document) -> Vec<u8> {
    doc.save(&SaveOptions::default()).unwrap()
}

/// A real character and its origin.
type Placed = (char, (f64, f64));

/// Every real character on a page.
fn chars(doc: &Document, page: usize) -> Vec<Placed> {
    let t = doc.page_text(page, &TextOptions::default()).unwrap();
    t.blocks
        .iter()
        .flat_map(|b| &b.lines)
        .flat_map(|l| &l.chars)
        .filter(|c| !c.synthetic)
        .map(|c| (c.c, c.origin))
        .collect()
}

fn text(doc: &Document, page: usize) -> String {
    doc.page_text(page, &TextOptions::default()).unwrap().text()
}

fn content(doc: &Document, page: usize) -> String {
    let p = &doc.pages().unwrap()[page];
    String::from_utf8_lossy(&doc.page_content(p).unwrap()).into_owned()
}

/// Pixels of the page at scale 1 in a displayed-coordinates box.
fn pixels(doc: &Document, page: usize, r: Rect) -> Vec<u8> {
    let px = doc.render_page(page, &RenderOptions::default()).unwrap();
    let mut out = Vec::new();
    for y in r.y0 as usize..r.y1 as usize {
        let at = y * px.stride + r.x0 as usize * 4;
        out.extend_from_slice(&px.data[at..at + (r.x1 - r.x0) as usize * 4]);
    }
    out
}

fn same_after(before: &[Placed], after: &[Placed], word: &str) {
    let find = |all: &[Placed]| -> Vec<(f64, f64)> {
        let s: String = all.iter().map(|c| c.0).collect();
        let at = s
            .find(word)
            .unwrap_or_else(|| panic!("{word} not in {s:?}"));
        all[at..at + word.len()].iter().map(|c| c.1).collect()
    };
    let (a, b) = (find(before), find(after));
    for (x, y) in a.iter().zip(&b) {
        assert!(
            (x.0 - y.0).abs() < 1e-6 && (x.1 - y.1).abs() < 1e-6,
            "{word} moved from {x:?} to {y:?}"
        );
    }
}

/// Two lines of F1 (`TOPSECRET` at displayed y 60, `alpha` at 100).
const TWO_LINES: &str = "BT /F1 20 Tf 50 340 Td (TOPSECRET) Tj 0 -40 Td (alpha) Tj ET";

fn two_lines() -> Vec<u8> {
    let mut p = Pdf::new();
    let (f1, _) = p.fonts();
    let page = p.page(&format!("/Font << /F1 {f1} 0 R >>"), TWO_LINES);
    p.finish(&[page])
}

/// Lines one (`TOPSECRET`) and two (`alpha`) as displayed rects.
const LINE1: Rect = Rect {
    x0: 40.0,
    y0: 30.0,
    x1: 300.0,
    y1: 75.0,
};
const ALL: Rect = Rect {
    x0: 0.0,
    y0: 0.0,
    x1: 400.0,
    y1: 400.0,
};

#[test]
fn the_fixture_has_what_the_tests_look_for() {
    let l = leaks(&two_lines(), b"nothing");
    assert!(l.font_program && l.to_unicode && l.secret, "{l:?}");
}

#[test]
fn redacting_every_line_removes_the_font() {
    let mut doc = open(two_lines());
    let r = doc.redact(0, &[ALL]).unwrap();
    assert_eq!(r.text.glyphs, 14);
    let out = save(&doc);
    let l = leaks(&out, b"nothing");
    assert!(
        !l.font_program && !l.to_unicode && !l.secret,
        "still in the file: {l:?}"
    );
    let re = open(out);
    assert_eq!(text(&re, 0).trim(), "");
    // The page names no font and no text is drawn.
    let c = content(&re, 0);
    assert!(!c.contains("Tf") && !c.contains("TJ"), "{c}");
}

#[test]
fn text_only_redaction_removes_the_font_too() {
    let mut doc = open(two_lines());
    doc.redact_page_text(0, &[Rect::new(0.0, 0.0, 400.0, 400.0)])
        .unwrap();
    let l = leaks(&save(&doc), b"nothing");
    assert!(!l.font_program && !l.to_unicode && !l.secret, "{l:?}");
}

#[test]
fn clean_and_subsetting_saves_agree() {
    let mut doc = open(two_lines());
    doc.redact(0, &[ALL]).unwrap();
    let out = doc
        .save(&SaveOptions {
            subset_fonts: true,
            ..SaveOptions::default()
        })
        .unwrap();
    let l = leaks(&out, b"nothing");
    assert!(!l.font_program && !l.to_unicode && !l.secret, "{l:?}");
}

#[test]
fn a_font_other_text_uses_stays_whole() {
    let before = open(two_lines());
    let chars_before = chars(&before, 0);
    let px_before = pixels(&before, 0, Rect::new(0.0, 80.0, 400.0, 120.0));
    let mut doc = open(two_lines());
    let r = doc.redact(0, &[LINE1]).unwrap();
    assert_eq!(r.text.glyphs, 9);
    let out = save(&doc);
    let l = leaks(&out, b"nothing");
    assert!(l.font_program && l.to_unicode, "{l:?}");
    let re = open(out);
    assert_eq!(text(&re, 0).trim(), "alpha");
    same_after(&chars_before, &chars(&re, 0), "alpha");
    assert_eq!(
        pixels(&re, 0, Rect::new(0.0, 80.0, 400.0, 120.0)),
        px_before
    );
    // The font program is not touched (re-subsetting is out of scope).
    assert!(!content(&re, 0).contains("TOPSECRET"));
}

/// A page whose one line shows `body` in F1 then F2; `rect` covers the
/// start of the line only. Returns the characters before and after.
fn same_line(body: &str, rect: Rect) -> (Vec<Placed>, Document) {
    let build = || {
        let mut p = Pdf::new();
        let (f1, f2) = p.fonts();
        let page = p.page(&format!("/Font << /F1 {f1} 0 R /F2 {f2} 0 R >>"), body);
        open(p.finish(&[page]))
    };
    let before = chars(&build(), 0);
    let mut doc = build();
    doc.redact(0, &[rect]).unwrap();
    (before, open(save(&doc)))
}

#[test]
fn text_after_an_emptied_show_keeps_its_position() {
    // SECRET is 72 wide at 20 pt (600 per glyph); `public` follows in
    // another font and size, then a new line.
    // Stops above the next line's glyphs (24 below at 20 pt).
    let rect = Rect::new(45.0, 30.0, 118.0, 65.0);
    for body in [
        "BT /F1 20 Tf 24 TL 50 340 Td (SECRET) Tj /F2 10 Tf (public) Tj T* (next) Tj ET",
        // A different horizontal scale and character spacing on the way.
        "BT /F1 20 Tf 24 TL 50 340 Td (SECRET) Tj 150 Tz 1 Tc /F2 10 Tf (public) Tj \
         100 Tz 0 Tc T* (next) Tj ET",
        // Every glyph of the line in several shows, a TJ, and one font.
        "BT /F1 20 Tf 24 TL 50 340 Td (SEC) Tj [(R) 100 (ET)] TJ (public) Tj T* (next) Tj ET",
        // Followed by a new position, a quote operator and a new object.
        "BT /F1 20 Tf 24 TL 50 340 Td (SECRET) Tj 0 -24 Td (public) Tj (next) ' ET \
         BT /F1 20 Tf 300 300 Td (later) Tj ET",
        // Text that is not on the same line does not depend on it.
        "BT /F1 20 Tf 50 340 Td (SECRET) Tj 1 0 0 1 50 300 Tm (public) Tj ET",
    ] {
        let (before, after) = same_line(body, rect);
        let after = chars(&after, 0);
        let t: String = after.iter().map(|c| c.0).collect();
        assert!(
            t.contains("public") && !t.contains("SECRET"),
            "{body}: {t:?}"
        );
        same_after(&before, &after, "public");
        if body.contains("next") {
            same_after(&before, &after, "next");
        }
        if body.contains("later") {
            same_after(&before, &after, "later");
        }
    }
}

#[test]
fn the_emptied_font_goes_while_the_next_one_stays() {
    let mut p = Pdf::new();
    let (f1, f2) = p.fonts();
    let page = p.page(
        &format!("/Font << /F1 {f1} 0 R /F2 {f2} 0 R >>"),
        "BT /F1 20 Tf 50 340 Td (TOPSECRET) Tj /F2 10 Tf ( alpha) Tj ET",
    );
    let mut doc = open(p.finish(&[page]));
    doc.redact(0, &[Rect::new(45.0, 30.0, 150.0, 75.0)])
        .unwrap();
    let out = save(&doc);
    let l = leaks(&out, b"Helvetica");
    assert!(!l.font_program && !l.to_unicode && l.marker, "{l:?}");
    let re = open(out);
    let c = content(&re, 0);
    assert!(c.contains("/F2 10 Tf") && !c.contains("/F1"), "{c}");
}

#[test]
fn balanced_state_and_marked_content() {
    let mut p = Pdf::new();
    let (f1, f2) = p.fonts();
    let page = p.page(
        &format!("/Font << /F1 {f1} 0 R /F2 {f2} 0 R >>"),
        "/P << /MCID 0 >> BDC q BT /F1 20 Tf 50 340 Td (TOPSECRET) Tj ET Q EMC \
         q 0 0 1 rg BT /F2 12 Tf 50 100 Td (alpha) Tj ET Q",
    );
    let mut doc = open(p.finish(&[page]));
    doc.redact(0, &[LINE1]).unwrap();
    let re = open(save(&doc));
    let c = content(&re, 0);
    let count = |w: &str| c.split_whitespace().filter(|t| *t == w).count();
    assert_eq!(count("q"), count("Q"), "{c}");
    assert_eq!(count("BDC"), count("EMC"), "{c}");
    assert_eq!(count("BT"), count("ET"), "{c}");
    assert!(c.contains("/F2 12 Tf") && !c.contains("/F1"), "{c}");
    assert_eq!(text(&re, 0).trim(), "alpha");
}

#[test]
fn a_font_shared_through_the_page_tree_stays_for_other_pages() {
    let mut p = Pdf::new();
    let (f1, _) = p.fonts();
    p.tree = format!("/Resources << /Font << /F1 {f1} 0 R >> >>");
    let body = "BT /F1 20 Tf 50 340 Td (TOPSECRET) Tj ET";
    let page = |p: &mut Pdf| {
        let c = p.stream("", body.as_bytes());
        p.add(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Contents {c} 0 R >>"
        ))
    };
    let (a, b) = (page(&mut p), page(&mut p));
    let bytes = p.finish(&[a, b]);

    let before = open(bytes.clone());
    let (chars_before, px_before) = (
        chars(&before, 1),
        pixels(&before, 1, Rect::new(0.0, 30.0, 400.0, 80.0)),
    );
    let mut doc = open(bytes);
    doc.redact(0, &[ALL]).unwrap();
    let out = save(&doc);
    // The page that kept its text keeps the font, its program and its map.
    let l = leaks(&out, b"nothing");
    assert!(l.font_program && l.to_unicode, "{l:?}");
    let re = open(out);
    assert_eq!(text(&re, 0).trim(), "");
    assert_eq!(text(&re, 1).trim(), "TOPSECRET");
    same_after(&chars_before, &chars(&re, 1), "TOPSECRET");
    assert_eq!(pixels(&re, 1, Rect::new(0.0, 30.0, 400.0, 80.0)), px_before);
    // The redacted page got its own resources without the font.
    let pages = re.pages().unwrap();
    let fonts = |i: usize| {
        let res = re.get_key(&pages[i].dict, b"Resources").unwrap();
        let res = res.as_dict().unwrap();
        re.get_key(res, b"Font")
            .ok()
            .and_then(Object::as_dict)
            .map_or(0, |d| d.len())
    };
    assert_eq!((fonts(0), fonts(1)), (0, 1));
}

/// A form (BBox over the bottom of the page) drawing `(keepme)` in F1.
fn page_with_form(own_resources: bool, undecodable: bool) -> Vec<u8> {
    let mut p = Pdf::new();
    let (f1, _) = p.fonts();
    let res = if own_resources {
        format!("/Resources << /Font << /F1 {f1} 0 R >> >>")
    } else {
        String::new()
    };
    let filter = if undecodable {
        "/Filter /NoSuchDecode"
    } else {
        ""
    };
    let form = p.stream(
        &format!("/Type /XObject /Subtype /Form /BBox [0 0 400 100] {res} {filter}"),
        b"BT /F1 20 Tf 50 30 Td (keepme) Tj ET",
    );
    let page = p.page(
        &format!("/Font << /F1 {f1} 0 R >> /XObject << /Fm1 {form} 0 R >>"),
        "BT /F1 20 Tf 50 340 Td (TOPSECRET) Tj ET q /Fm1 Do Q",
    );
    p.finish(&[page])
}

#[test]
fn a_form_that_inherits_the_font_keeps_it() {
    let before = open(page_with_form(false, false));
    let chars_before = chars(&before, 0);
    let mut doc = before;
    let r = doc.redact(0, &[LINE1]).unwrap();
    assert_eq!((r.text.glyphs, r.forms_copied), (9, 0));
    let out = save(&doc);
    let l = leaks(&out, b"nothing");
    assert!(l.font_program && l.to_unicode, "{l:?}");
    let re = open(out);
    assert_eq!(text(&re, 0).trim(), "keepme");
    same_after(&chars_before, &chars(&re, 0), "keepme");
    assert!(content(&re, 0).contains("/Fm1 Do"));
}

#[test]
fn a_form_that_shows_text_in_the_font_it_is_drawn_under_keeps_it() {
    // No `Tf` of its own: it uses the page's, whose `Tf` is the one before
    // the redacted show. The page's `Tf` must stay with the font it names.
    let mut p = Pdf::new();
    let (f1, _) = p.fonts();
    let form = p.stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 400 100]",
        b"BT 50 30 Td (keepme) Tj ET",
    );
    let page = p.page(
        &format!("/Font << /F1 {f1} 0 R >> /XObject << /Fm1 {form} 0 R >>"),
        "BT /F1 20 Tf 50 340 Td (TOPSECRET) Tj ET q /Fm1 Do Q",
    );
    let mut doc = open(p.finish(&[page]));
    let chars_before = chars(&doc, 0);
    doc.redact(0, &[LINE1]).unwrap();
    let out = save(&doc);
    let l = leaks(&out, b"nothing");
    assert!(l.font_program && l.to_unicode, "{l:?}");
    let re = open(out);
    assert_eq!(text(&re, 0).trim(), "keepme");
    same_after(&chars_before, &chars(&re, 0), "keepme");
}

#[test]
fn a_form_with_its_own_font_does_not_keep_the_pages() {
    // Drawn right after the redacted text, with no `q … Q` between: the
    // form starts with its own `Tf`, so it can't see the page's.
    let mut p = Pdf::new();
    let (f1, f2) = p.fonts();
    let form = p.stream(
        &format!(
            "/Type /XObject /Subtype /Form /BBox [0 0 400 100] \
             /Resources << /Font << /F2 {f2} 0 R >> >>"
        ),
        b"BT /F2 20 Tf 50 30 Td (hello) Tj ET",
    );
    let page = p.page(
        &format!("/Font << /F1 {f1} 0 R >> /XObject << /Fm1 {form} 0 R >>"),
        &format!("{TWO_LINES} /Fm1 Do"),
    );
    let mut doc = open(p.finish(&[page]));
    doc.redact(0, &[Rect::new(0.0, 0.0, 400.0, 150.0)]).unwrap();
    let out = save(&doc);
    let l = leaks(&out, b"nothing");
    assert!(!l.font_program && !l.to_unicode && !l.secret, "{l:?}");
    assert_eq!(text(&open(out), 0).trim(), "hello");
}

#[test]
fn a_form_copy_that_inherits_resources_gets_only_the_fonts_it_uses() {
    // The form draws only a box under the rect, so it is copied with the
    // page's resources; the page's text is all redacted. The copy must not
    // carry the font on.
    let mut p = Pdf::new();
    let (f1, _) = p.fonts();
    let form = p.stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 400 400]",
        b"50 330 100 20 re f",
    );
    let page = p.page(
        &format!("/Font << /F1 {f1} 0 R >> /XObject << /Fm1 {form} 0 R >>"),
        &format!("{TWO_LINES} q /Fm1 Do Q"),
    );
    let mut doc = open(p.finish(&[page]));
    let r = doc.redact(0, &[ALL]).unwrap();
    assert_eq!((r.text.glyphs, r.forms_copied), (14, 1));
    let l = leaks(&save(&doc), b"nothing");
    assert!(!l.font_program && !l.to_unicode && !l.secret, "{l:?}");
}

#[test]
fn a_form_with_its_own_resources_keeps_the_font() {
    let mut doc = open(page_with_form(true, false));
    doc.redact(0, &[LINE1]).unwrap();
    let out = save(&doc);
    let l = leaks(&out, b"nothing");
    assert!(l.font_program && l.to_unicode, "{l:?}");
    assert_eq!(text(&open(out), 0).trim(), "keepme");
}

#[test]
fn a_form_that_cant_be_read_keeps_the_fonts_it_might_use() {
    let mut doc = open(page_with_form(false, true));
    doc.redact(0, &[LINE1]).unwrap();
    let l = leaks(&save(&doc), b"nothing");
    assert!(l.font_program && l.to_unicode, "{l:?}");
}

#[test]
fn a_pattern_without_resources_keeps_the_fonts_it_might_use() {
    let mut p = Pdf::new();
    let (f1, _) = p.fonts();
    let pat = p.stream(
        "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 20 20] /XStep 20 /YStep 20",
        b"BT /F1 8 Tf 2 2 Td (x) Tj ET",
    );
    let page = p.page(
        &format!("/Font << /F1 {f1} 0 R >> /Pattern << /P1 {pat} 0 R >>"),
        "/Pattern cs /P1 scn 0 0 400 20 re f BT /F1 20 Tf 50 340 Td (TOPSECRET) Tj ET",
    );
    let mut doc = open(p.finish(&[page]));
    doc.redact(0, &[LINE1]).unwrap();
    let l = leaks(&save(&doc), b"nothing");
    assert!(l.font_program, "{l:?}");
}

#[test]
fn text_in_a_redacted_form_that_shares_the_pages_resources() {
    let mut p = Pdf::new();
    let (f1, _) = p.fonts();
    let form = p.stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 400 400]",
        b"BT /F1 20 Tf 50 340 Td (TOPSECRET) Tj 0 -40 Td (alpha) Tj ET",
    );
    let page = p.page(
        &format!("/Font << /F1 {f1} 0 R >> /XObject << /Fm1 {form} 0 R >>"),
        "q /Fm1 Do Q",
    );
    let mut doc = open(p.finish(&[page]));
    let r = doc.redact(0, &[ALL]).unwrap();
    assert_eq!((r.text.glyphs, r.forms_copied), (14, 1));
    let l = leaks(&save(&doc), b"nothing");
    assert!(!l.font_program && !l.to_unicode && !l.secret, "{l:?}");
}

/// Page with F3 (a Type 3 font drawing a square, marker `777 777 re`) and
/// the lines `(aaa)` in F3 and `(TOPSECRET)` in F1.
fn type3_page(glyph_text: &str) -> Vec<u8> {
    let mut p = Pdf::new();
    let (f1, _) = p.fonts();
    let proc = p.stream(
        "",
        format!("1000 0 d0 0 0 777 777 re f {glyph_text}").as_bytes(),
    );
    let f3 = p.add(format!(
        "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] \
         /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << /a {proc} 0 R >> \
         /Encoding << /Type /Encoding /Differences [97 /a] >> \
         /FirstChar 97 /LastChar 97 /Widths [1000] >>"
    ));
    let page = p.page(
        &format!("/Font << /F1 {f1} 0 R /F3 {f3} 0 R >>"),
        "BT /F3 20 Tf 50 340 Td (aaa) Tj ET BT /F1 20 Tf 50 300 Td (TOPSECRET) Tj ET",
    );
    p.finish(&[page])
}

#[test]
fn a_type3_font_goes_when_its_text_does() {
    let mut doc = open(type3_page(""));
    let r = doc.redact(0, &[ALL]).unwrap();
    assert_eq!(r.text.glyphs, 12);
    let out = save(&doc);
    let l = leaks(&out, b"777 777 re");
    assert!(!l.marker && !l.font_program, "{l:?}");
    // Only the Type 3 line: the glyph procedures leave, the other font stays.
    let mut doc = open(type3_page(""));
    doc.redact(0, &[Rect::new(0.0, 30.0, 400.0, 80.0)]).unwrap();
    let l = leaks(&save(&doc), b"777 777 re");
    assert!(!l.marker && l.font_program, "{l:?}");
}

#[test]
fn a_type3_font_that_stays_keeps_the_fonts_its_glyphs_use() {
    // Its glyph procedure shows text with the page's /F1 (the font has no
    // /Resources, so it uses the page's, §9.6.5). Redact F1's own line.
    let mut doc = open(type3_page("BT /F1 100 Tf (x) Tj ET"));
    doc.redact(0, &[Rect::new(0.0, 80.0, 400.0, 120.0)])
        .unwrap();
    let out = save(&doc);
    let l = leaks(&out, b"777 777 re");
    assert!(l.marker && l.font_program && l.to_unicode, "{l:?}");
    assert_eq!(content(&open(out), 0).matches("/F3 20 Tf").count(), 1);
}

// ---- Copies of redacted content outside the page's content (D218) ----

/// Every object of a saved file: dictionaries as written, streams decoded.
fn everything(doc: &Document) -> String {
    let saved = open(save(doc));
    let mut out = Vec::new();
    for id in saved.object_ids() {
        let Ok(o) = saved.get(id) else { continue };
        if let Object::Stream(s) = o {
            quire_pdf::writer::write_object(&mut out, &Object::Dict(s.dict.clone()));
            out.extend(saved.decoded(s).unwrap_or_default());
        } else {
            quire_pdf::writer::write_object(&mut out, o);
        }
        out.push(b'\n');
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The text keys a structure element can carry, each with a marker.
fn element_text(marker: &str) -> String {
    format!(
        "/ActualText ({marker}-actual) /Alt ({marker}-alt) /E ({marker}-exp) /T ({marker}-title)"
    )
}

const TEXT_SUFFIXES: [&str; 4] = ["actual", "alt", "exp", "title"];

fn assert_gone(all: &str, marker: &str) {
    for s in TEXT_SUFFIXES {
        assert!(
            !all.contains(&format!("{marker}-{s}")),
            "{marker}-{s} stayed"
        );
    }
}

fn assert_kept(all: &str, marker: &str) {
    for s in TEXT_SUFFIXES {
        assert!(all.contains(&format!("{marker}-{s}")), "{marker}-{s} went");
    }
}

impl Pdf {
    /// Object numbers to be filled in later with [`Pdf::put`].
    fn reserve(&mut self) -> usize {
        self.add("null")
    }

    fn put(&mut self, at: usize, body: impl AsRef<[u8]>) {
        self.objs[at - 1] = body.as_ref().to_vec();
    }

    /// A page with a thumbnail holding `thumb`, and `extra` entries.
    fn page_with(&mut self, at: usize, thumb: &str, resources: &str, body: &str, extra: &str) {
        let c = self.stream("", body.as_bytes());
        let t = self.stream(
            "/Width 8 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8",
            thumb.as_bytes(),
        );
        self.put(
            at,
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Contents {c} 0 R \
                 /Thumb {t} 0 R /Resources << {resources} >> {extra} >>"
            ),
        );
    }

    fn catalog(&mut self, extra: &str) {
        self.put(1, format!("<< /Type /Catalog /Pages 2 0 R {extra} >>"));
    }
}

fn has_thumb(doc: &Document, page: usize) -> bool {
    doc.pages().unwrap()[page].dict.get(b"Thumb").is_some()
}

/// Two tagged paragraphs on page 1, one on page 2 with the same MCID.
/// `parent_tree` also lists an element `/K` doesn't reach.
fn tagged() -> Vec<u8> {
    let mut p = Pdf::new();
    let (f1, _) = p.fonts();
    let res = format!("/Font << /F1 {f1} 0 R >>");
    let body = "/P << /MCID 0 >> BDC BT /F1 20 Tf 50 340 Td (TOPSECRET) Tj ET EMC \
                /P << /MCID 1 >> BDC BT /F1 20 Tf 50 300 Td (alpha) Tj ET EMC";
    let (page1, page2) = (p.reserve(), p.reserve());
    p.page_with(page1, "THUMBONE", &res, body, "/StructParents 0");
    p.page_with(
        page2,
        "THUMBTWO",
        &res,
        "/P << /MCID 0 >> BDC BT /F1 20 Tf 50 340 Td (alpha) Tj ET EMC",
        "/StructParents 1",
    );
    let (root, doc, sect) = (p.reserve(), p.reserve(), p.reserve());
    let (p1, p2, p3, orphan) = (p.reserve(), p.reserve(), p.reserve(), p.reserve());
    p.put(
        root,
        format!(
            "<< /Type /StructTreeRoot /K {doc} 0 R /ParentTree << /Nums \
             [0 [{p1} 0 R {p2} 0 R] 1 [{p3} 0 R]] >> >>"
        ),
    );
    p.put(
        doc,
        format!(
            "<< /S /Document /P {root} 0 R /K [{sect} 0 R {p3} 0 R] {} >>",
            element_text("Whole")
        ),
    );
    p.put(
        sect,
        format!(
            "<< /S /Sect /P {doc} 0 R /K [{p1} 0 R {p2} 0 R] {} >>",
            element_text("Sect")
        ),
    );
    for (id, marker, page, mcid) in [
        (p1, "First", page1, 0),
        (p2, "Second", page1, 1),
        (p3, "Other", page2, 0),
    ] {
        p.put(
            id,
            format!(
                "<< /S /P /P {sect} 0 R /Pg {page} 0 R /K {mcid} /Lang (en) {} >>",
                element_text(marker)
            ),
        );
    }
    p.put(orphan, "<< /S /P >>");
    p.catalog(&format!(
        "/StructTreeRoot {root} 0 R /MarkInfo << /Marked true >>"
    ));
    p.finish(&[page1, page2])
}

#[test]
fn a_redacted_paragraph_loses_its_structure_text_and_the_other_keeps_it() {
    let mut doc = open(tagged());
    doc.redact(0, &[LINE1]).unwrap();
    let all = everything(&doc);
    assert_gone(&all, "First");
    // The elements above stand for the redacted paragraph too.
    assert_gone(&all, "Sect");
    assert_gone(&all, "Whole");
    assert_kept(&all, "Second");
    assert_kept(&all, "Other");
    assert!(all.contains("/Lang"));
    assert!(!all.contains("THUMBONE"), "thumbnail stayed");
    assert!(all.contains("THUMBTWO"), "another page's thumbnail went");
    assert!(!has_thumb(&doc, 0) && has_thumb(&doc, 1));
}

#[test]
fn a_redaction_that_touches_nothing_keeps_the_structure_text() {
    let mut doc = open(tagged());
    doc.redact(0, &[Rect::new(0.0, 390.0, 10.0, 400.0)])
        .unwrap();
    let all = everything(&doc);
    for marker in ["First", "Second", "Other", "Sect", "Whole"] {
        assert_kept(&all, marker);
    }
    assert!(!has_thumb(&doc, 0), "the box changed the page");
}

#[test]
fn text_only_redaction_cleans_the_structure_tree_too() {
    let mut doc = open(tagged());
    // Default user space: the first line.
    doc.redact_page_text(0, &[Rect::new(40.0, 335.0, 300.0, 360.0)])
        .unwrap();
    let all = everything(&doc);
    assert_gone(&all, "First");
    assert_kept(&all, "Second");
    assert!(!has_thumb(&doc, 0) && has_thumb(&doc, 1));
}

#[test]
fn an_element_only_the_parent_tree_names_loses_its_text() {
    let mut p = Pdf::new();
    let (f1, _) = p.fonts();
    let page = p.reserve();
    p.page_with(
        page,
        "THUMBONE",
        &format!("/Font << /F1 {f1} 0 R >>"),
        "/P << /MCID 0 >> BDC BT /F1 20 Tf 50 340 Td (TOPSECRET) Tj ET EMC",
        "/StructParents 0",
    );
    let (root, stray) = (p.reserve(), p.reserve());
    p.put(
        stray,
        format!(
            "<< /S /P /P {root} 0 R /Pg {page} 0 R {} >>",
            element_text("Stray")
        ),
    );
    p.put(
        root,
        format!("<< /Type /StructTreeRoot /ParentTree << /Nums [0 [{stray} 0 R]] >> >>"),
    );
    p.catalog(&format!("/StructTreeRoot {root} 0 R"));
    let mut doc = open(p.finish(&[page]));
    doc.redact(0, &[LINE1]).unwrap();
    assert_gone(&everything(&doc), "Stray");
}

#[test]
fn property_lists_of_redacted_content_leave_the_file() {
    let mut p = Pdf::new();
    let (f1, _) = p.fonts();
    let text_list = p.add("<< /MCID 0 /ActualText (List-text) >>");
    let art_list = p.add("<< /Alt (Shared-art) >>");
    let page = p.reserve();
    // Text under a named list in an indirect object, a figure of line art
    // with an inline list, and a named list another span still uses.
    p.page_with(
        page,
        "THUMBONE",
        &format!(
            "/Font << /F1 {f1} 0 R >> /Properties << /MC0 {text_list} 0 R /MC1 {art_list} 0 R >>"
        ),
        "/P /MC0 BDC BT /F1 20 Tf 50 340 Td (TOPSECRET) Tj ET EMC \
         /Figure << /Alt (Figure-art) >> BDC 60 340 30 10 re f EMC \
         /Span /MC1 BDC 100 340 30 10 re f EMC \
         /Span /MC1 BDC 100 100 30 10 re f EMC",
        "",
    );
    let mut doc = open(p.finish(&[page]));
    let r = doc.redact(0, &[LINE1]).unwrap();
    assert_eq!(r.text.marked_content, 3);
    let all = everything(&doc);
    assert!(!all.contains("List-text"), "{all}");
    assert!(!all.contains("Figure-art"), "{all}");
    // The untouched span keeps the list it names.
    assert!(all.contains("Shared-art"));
    assert_eq!(content(&doc, 0).matches("/MC1 BDC").count(), 1);
}

/// A figure of line art and one of pixels, each a tagged element.
fn tagged_figures() -> Vec<u8> {
    let mut p = Pdf::new();
    let image = p.stream(
        "/Type /XObject /Subtype /Image /Width 8 /Height 1 /ColorSpace /DeviceGray \
         /BitsPerComponent 8",
        b"IMGPIXEL",
    );
    let page = p.reserve();
    p.page_with(
        page,
        "THUMBONE",
        &format!("/XObject << /Im0 {image} 0 R >>"),
        "/Figure << /MCID 0 >> BDC 60 340 30 10 re f EMC \
         /Figure << /MCID 1 >> BDC q 100 0 0 30 50 100 cm /Im0 Do Q EMC",
        "/StructParents 0",
    );
    let (root, art, pic, whole) = (p.reserve(), p.reserve(), p.reserve(), p.reserve());
    p.put(
        art,
        format!(
            "<< /S /Figure /P {root} 0 R /Pg {page} 0 R /K 0 {} >>",
            element_text("Art")
        ),
    );
    // The image is content of its element by number and as an object.
    p.put(
        pic,
        format!(
            "<< /S /Figure /P {root} 0 R /Pg {page} 0 R /K 1 {} >>",
            element_text("Pic")
        ),
    );
    p.put(
        whole,
        format!(
            "<< /S /Figure /P {root} 0 R /K << /Type /OBJR /Pg {page} 0 R /Obj {image} 0 R >> {} >>",
            element_text("Whole")
        ),
    );
    p.put(
        root,
        format!(
            "<< /Type /StructTreeRoot /K [{art} 0 R {pic} 0 R {whole} 0 R] \
             /ParentTree << /Nums [0 [{art} 0 R {pic} 0 R]] >> >>"
        ),
    );
    p.catalog(&format!("/StructTreeRoot {root} 0 R"));
    p.finish(&[page])
}

#[test]
fn redacted_line_art_and_pixels_clean_their_elements() {
    let mut doc = open(tagged_figures());
    doc.redact(0, &[LINE1]).unwrap();
    let all = everything(&doc);
    assert_gone(&all, "Art");
    assert_kept(&all, "Pic");
    assert_kept(&all, "Whole");

    let mut doc = open(tagged_figures());
    // The whole image: displayed y 270..300.
    doc.redact(0, &[Rect::new(40.0, 260.0, 200.0, 310.0)])
        .unwrap();
    let all = everything(&doc);
    assert_kept(&all, "Art");
    assert_gone(&all, "Pic");
    assert_gone(&all, "Whole");
    // The object reference follows the painted copy, so the original
    // pixels don't stay in the file through it.
    assert!(!all.contains("IMGPIXEL"), "original image saved");
    assert!(all.contains("/OBJR"));
}

#[test]
fn images_and_line_art_redaction_alone_clean_the_structure_tree() {
    let page = |doc: &Document| doc.pages().unwrap()[0].clone();
    let mut doc = open(tagged_figures());
    let p = page(&doc);
    quire_pdf::redact::redact_line_art(&mut doc, &p, &[Rect::new(40.0, 335.0, 100.0, 360.0)])
        .unwrap();
    let all = everything(&doc);
    assert_gone(&all, "Art");
    assert_kept(&all, "Pic");

    let mut doc = open(tagged_figures());
    let p = page(&doc);
    quire_pdf::redact::redact_images(&mut doc, &p, &[Rect::new(40.0, 90.0, 200.0, 140.0)]).unwrap();
    let all = everything(&doc);
    assert_kept(&all, "Art");
    assert_gone(&all, "Pic");
    assert!(!has_thumb(&doc, 0));
}

/// A form drawn on a tagged page, its marked content referenced by `/MCR`
/// with `/Stm` (`own_key`) or counted as the page's (no `/StructParents`,
/// as a resized page's content is, D121); and a link with an `/OBJR`.
fn tagged_form(own_key: bool) -> Vec<u8> {
    let mut p = Pdf::new();
    let (f1, _) = p.fonts();
    let key = if own_key { "/StructParents 1" } else { "" };
    let form = p.stream(
        &format!(
            "/Type /XObject /Subtype /Form /BBox [0 0 400 400] {key} \
             /Resources << /Font << /F1 {f1} 0 R >> >>"
        ),
        b"/P << /MCID 0 >> BDC BT /F1 20 Tf 50 340 Td (TOPSECRET) Tj ET EMC \
          /P << /MCID 1 >> BDC BT /F1 20 Tf 50 100 Td (alpha) Tj ET EMC",
    );
    let page = p.reserve();
    let link = p.add(
        "<< /Type /Annot /Subtype /Link /StructParent 2 /Rect [50 335 90 355] \
         /A << /S /URI /URI (http://link.invalid/gone) >> >>",
    );
    p.page_with(
        page,
        "THUMBONE",
        &format!("/XObject << /Fm0 {form} 0 R >>"),
        "/Fm0 Do",
        &format!("/Annots [{link} 0 R] /StructParents 0"),
    );
    let (root, secret, other, a) = (p.reserve(), p.reserve(), p.reserve(), p.reserve());
    for (id, marker, mcid) in [(secret, "Formed", 0), (other, "Below", 1)] {
        let kid = if own_key {
            format!("<< /Type /MCR /Pg {page} 0 R /Stm {form} 0 R /MCID {mcid} >>")
        } else {
            format!("{mcid}")
        };
        p.put(
            id,
            format!(
                "<< /S /P /P {root} 0 R /Pg {page} 0 R /K {kid} {} >>",
                element_text(marker)
            ),
        );
    }
    p.put(
        a,
        format!(
            "<< /S /Link /P {root} 0 R /K << /Type /OBJR /Pg {page} 0 R /Obj {link} 0 R >> {} >>",
            element_text("Linked")
        ),
    );
    let (page_tree, form_tree) = if own_key {
        ("[]".to_string(), format!("1 [{secret} 0 R {other} 0 R]"))
    } else {
        (format!("[{secret} 0 R {other} 0 R]"), String::new())
    };
    p.put(
        root,
        format!(
            "<< /Type /StructTreeRoot /K [{secret} 0 R {other} 0 R {a} 0 R] \
             /ParentTree << /Nums [0 {page_tree} {form_tree} 2 {a} 0 R] >> >>"
        ),
    );
    p.catalog(&format!("/StructTreeRoot {root} 0 R"));
    p.finish(&[page])
}

#[test]
fn tagged_content_in_a_form_and_a_removed_link() {
    for own_key in [true, false] {
        let mut doc = open(tagged_form(own_key));
        let r = doc.redact(0, &[LINE1]).unwrap();
        assert_eq!((r.forms_copied, r.annotations), (1, 1));
        let all = everything(&doc);
        assert_gone(&all, "Formed");
        assert_gone(&all, "Linked");
        assert_kept(&all, "Below");
        assert!(
            !all.contains("link.invalid"),
            "{own_key}: the removed link stayed through its OBJR"
        );
        assert!(
            !all.contains("TOPSECRET"),
            "{own_key}: the original form stayed"
        );
    }
}

#[test]
fn elements_nested_past_the_walk_limit_are_still_cleaned() {
    // A chain of 600 elements around one paragraph: deeper than the walk
    // goes, so `/ParentTree` has to lead to the rest.
    let mut p = Pdf::new();
    let (f1, _) = p.fonts();
    let (page, root) = (p.reserve(), p.reserve());
    p.page_with(
        page,
        "THUMB",
        &format!("/Font << /F1 {f1} 0 R >>"),
        "/P << /MCID 0 >> BDC BT /F1 20 Tf 50 340 Td (TOPSECRET) Tj ET EMC",
        "/StructParents 0",
    );
    let elements: Vec<usize> = (0..600).map(|_| p.reserve()).collect();
    for (i, id) in elements.iter().enumerate() {
        let parent = if i == 0 { root } else { elements[i - 1] };
        let kid = match elements.get(i + 1) {
            Some(next) => format!("{next} 0 R"),
            None => "0".to_string(),
        };
        p.put(
            *id,
            format!("<< /S /Div /P {parent} 0 R /Pg {page} 0 R /K {kid} /Alt (DEEP{i}) >>"),
        );
    }
    p.put(
        root,
        format!(
            "<< /Type /StructTreeRoot /K {} 0 R /ParentTree << /Nums [0 [{} 0 R]] >> >>",
            elements[0], elements[599]
        ),
    );
    p.catalog(&format!("/StructTreeRoot {root} 0 R"));
    let mut doc = open(p.finish(&[page]));
    // Default user space, as above.
    doc.redact_page_text(0, &[Rect::new(40.0, 335.0, 300.0, 360.0)])
        .unwrap();
    assert!(!everything(&doc).contains("DEEP"), "structure text left");
}

// ---- Originals in resources other objects still use (D222) ----

/// An 8 × 1 gray image whose samples are `marker`.
fn marked_image(p: &mut Pdf, marker: &str) -> usize {
    p.stream(
        "/Type /XObject /Subtype /Image /Width 8 /Height 1 /ColorSpace /DeviceGray \
         /BitsPerComponent 8",
        marker.as_bytes(),
    )
}

/// A 400 × 400 page with `entries` (its `/Resources`, or none to inherit).
fn page_of(p: &mut Pdf, entries: &str, body: &str) -> usize {
    let c = p.stream("", body.as_bytes());
    p.add(format!(
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Contents {c} 0 R {entries} >>"
    ))
}

const DRAW_IM: &str = "q 400 0 0 400 0 0 cm /Im Do Q";

/// A page that draws the image `SECRETPX` inside a span with `SECRETALT` in
/// a named property list, both from the page tree's `/Resources`.
fn inherited_image() -> Vec<u8> {
    let mut p = Pdf::new();
    let im = marked_image(&mut p, "SECRETPX");
    p.tree = format!(
        "/Resources << /XObject << /Im {im} 0 R >> \
         /Properties << /MC0 << /ActualText (SECRETALT) >> >> >>"
    );
    let page = page_of(&mut p, "", &format!("/Span /MC0 BDC {DRAW_IM} EMC"));
    p.finish(&[page])
}

#[test]
fn inherited_originals_leave_the_file() {
    let mut doc = open(inherited_image());
    assert!(everything(&doc).contains("SECRETPX"));
    doc.redact(0, &[ALL]).unwrap();
    let all = everything(&doc);
    assert!(!all.contains("SECRETPX"), "original image saved");
    assert!(!all.contains("SECRETALT"), "property list saved");
}

#[test]
fn each_single_pass_cleans_inherited_resources_too() {
    let rect = Rect::new(0.0, 0.0, 400.0, 400.0);
    let mut doc = open(inherited_image());
    let page = doc.pages().unwrap()[0].clone();
    quire_pdf::redact::redact_images(&mut doc, &page, &[rect]).unwrap();
    let all = everything(&doc);
    assert!(
        !all.contains("SECRETPX") && !all.contains("SECRETALT"),
        "{all}"
    );

    let mut p = Pdf::new();
    let (f1, _) = p.fonts();
    let im = marked_image(&mut p, "SECRETPX");
    p.tree = format!("/Resources << /Font << /F1 {f1} 0 R >> /XObject << /Im {im} 0 R >> >>");
    let page = page_of(&mut p, "", TWO_LINES);
    let bytes = p.finish(&[page]);
    // Text alone: the font goes, and so does an image nothing draws.
    let mut doc = open(bytes.clone());
    doc.redact_page_text(0, &[rect]).unwrap();
    let l = leaks(&save(&doc), b"SECRETPX");
    assert!(!l.font_program && !l.to_unicode && !l.marker, "{l:?}");

    let mut p = Pdf::new();
    let shade = "<< /ShadingType 2 /ColorSpace /DeviceGray /Coords [0 0 1 0] \
                 /Function << /FunctionType 2 /Domain [0 1] /N 1 >> >>";
    let im = marked_image(&mut p, "SECRETPX");
    p.tree = format!("/Resources << /Shading << /Sh {shade} >> /XObject << /Im {im} 0 R >> >>");
    let page = page_of(&mut p, "", "0 0 100 100 re f");
    let mut doc = open(p.finish(&[page]));
    let page = doc.pages().unwrap()[0].clone();
    quire_pdf::redact::redact_line_art(&mut doc, &page, &[rect]).unwrap();
    assert!(!everything(&doc).contains("SECRETPX"));
}

/// A font the image pass leaves on the page goes when its text is redacted
/// afterwards, though the page no longer inherits it.
#[test]
fn a_second_redaction_removes_the_inherited_font() {
    let mut p = Pdf::new();
    let (f1, _) = p.fonts();
    let im = marked_image(&mut p, "SECRETPX");
    p.tree = format!("/Resources << /Font << /F1 {f1} 0 R >> /XObject << /Im {im} 0 R >> >>");
    let body = "q 100 0 0 100 0 0 cm /Im Do Q BT /F1 20 Tf 50 340 Td (TOPSECRET) Tj ET";
    let page = page_of(&mut p, "", body);
    let mut doc = open(p.finish(&[page]));
    doc.redact(0, &[Rect::new(0.0, 300.0, 100.0, 400.0)])
        .unwrap();
    doc.redact(0, &[LINE1]).unwrap();
    let l = leaks(&save(&doc), b"SECRETPX");
    assert!(
        !l.font_program && !l.to_unicode && !l.secret && !l.marker,
        "{l:?}"
    );
}

/// Two pages whose resources are one indirect dictionary, `shared` being
/// how each page's `/Resources` refers to it.
fn two_pages_sharing(second: &str, indirect_category: bool) -> Vec<u8> {
    let mut p = Pdf::new();
    let im = marked_image(&mut p, "SECRETPX");
    let resources = if indirect_category {
        // One `/XObject` dictionary under two `/Resources` of their own.
        let x = p.add(format!("<< /Im {im} 0 R >>"));
        format!("/Resources << /XObject {x} 0 R >>")
    } else {
        let r = p.add(format!("<< /XObject << /Im {im} 0 R >> >>"));
        format!("/Resources {r} 0 R")
    };
    let a = page_of(&mut p, &resources, DRAW_IM);
    let b = page_of(&mut p, &resources, second);
    p.finish(&[a, b])
}

#[test]
fn shared_resources_lose_what_only_the_redacted_page_drew() {
    for indirect_category in [false, true] {
        let mut doc = open(two_pages_sharing("0 0 10 10 re f", indirect_category));
        doc.redact(0, &[ALL]).unwrap();
        assert!(
            !everything(&doc).contains("SECRETPX"),
            "indirect category: {indirect_category}"
        );
    }
}

#[test]
fn shared_resources_keep_what_another_page_draws() {
    let area = Rect::new(0.0, 0.0, 400.0, 400.0);
    for indirect_category in [false, true] {
        let bytes = two_pages_sharing(DRAW_IM, indirect_category);
        let before = pixels(&open(bytes.clone()), 1, area);
        let mut doc = open(bytes);
        doc.redact(0, &[ALL]).unwrap();
        assert!(everything(&doc).contains("SECRETPX"));
        let re = open(save(&doc));
        assert_eq!(pixels(&re, 1, area), before);
        // Redacting that page too takes the last use away.
        doc.redact(1, &[ALL]).unwrap();
        assert!(!everything(&doc).contains("SECRETPX"));
    }
}

/// Page 1 draws one image per way another page can use a shared one; page 2
/// uses them in those ways, and `KEEPNONE` not at all.
#[test]
fn everything_another_page_draws_from_the_shared_resources_stays() {
    let ways = [
        "KEEPFORM", "KEEPOWNS", "KEEPANNO", "KEEPPATN", "KEEPMASK", "KEEPTYPE", "KEEPNONE",
    ];
    let mut p = Pdf::new();
    let images: Vec<usize> = ways.iter().map(|w| marked_image(&mut p, w)).collect();
    let shared = p.reserve();
    let form = "/Type /XObject /Subtype /Form /BBox [0 0 400 400]";
    let bare = p.stream(form, b"/I0 Do");
    let own = p.stream(&format!("{form} /Resources {shared} 0 R"), b"/I1 Do");
    let appearance = p.stream(form, b"/I2 Do");
    let pattern = p.stream(
        "/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 9 9] \
         /XStep 9 /YStep 9",
        b"/I3 Do",
    );
    let group = p.stream(&format!("{form} /Group << /S /Transparency >>"), b"/I4 Do");
    let glyph = p.stream("", b"1000 0 d0 /I5 Do");
    let xobjects: String = images
        .iter()
        .enumerate()
        .map(|(i, im)| format!("/I{i} {im} 0 R "))
        .collect();
    p.put(
        shared,
        format!(
            "<< /XObject << {xobjects} /Bare {bare} 0 R /Own {own} 0 R >> \
             /Pattern << /P0 {pattern} 0 R >> \
             /ExtGState << /G0 << /SMask << /S /Alpha /G {group} 0 R >> >> >> \
             /Font << /T3 << /Type /Font /Subtype /Type3 /FontBBox [0 0 1 1] \
             /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << /a {glyph} 0 R >> \
             /Encoding << /Differences [97 /a] >> /FirstChar 97 /LastChar 97 \
             /Widths [1000] >> >> >>"
        ),
    );
    let body: String = (0..ways.len()).map(|i| format!("/I{i} Do ")).collect();
    let resources = format!("/Resources {shared} 0 R");
    let a = page_of(
        &mut p,
        &resources,
        &format!("q 400 0 0 400 0 0 cm {body} Q"),
    );
    let annot = format!(
        "{resources} /Annots [<< /Type /Annot /Subtype /Stamp /Rect [0 0 9 9] \
         /AP << /N << /On {appearance} 0 R >> >> >>]"
    );
    let b = page_of(
        &mut p,
        &annot,
        "/Bare Do /Own Do /Pattern cs /P0 scn 0 0 9 9 re f /G0 gs BT /T3 9 Tf (a) Tj ET",
    );
    let mut doc = open(p.finish(&[a, b]));
    doc.redact(0, &[ALL]).unwrap();
    let all = everything(&doc);
    for way in &ways[..6] {
        assert!(all.contains(way), "{way} went");
    }
    assert!(
        !all.contains("KEEPNONE"),
        "an image nothing else draws stayed"
    );
}

/// A form's `/Resources` shared with another form that another page draws.
#[test]
fn a_forms_shared_resources_are_cleaned_too() {
    let mut p = Pdf::new();
    let gone = marked_image(&mut p, "SECRETPX");
    let kept = marked_image(&mut p, "KEEPPIXS");
    let res = p.add(format!(
        "<< /XObject << /Gone {gone} 0 R /Kept {kept} 0 R >> >>"
    ));
    let form = format!("/Type /XObject /Subtype /Form /BBox [0 0 400 400] /Resources {res} 0 R");
    let first = p.stream(&form, b"q 400 0 0 400 0 0 cm /Gone Do Q");
    let second = p.stream(&form, b"/Kept Do");
    let a = page_of(
        &mut p,
        &format!("/Resources << /XObject << /Fm {first} 0 R >> >>"),
        "/Fm Do",
    );
    let b = page_of(
        &mut p,
        &format!("/Resources << /XObject << /Fm {second} 0 R >> >>"),
        "/Fm Do",
    );
    let mut doc = open(p.finish(&[a, b]));
    doc.redact(0, &[ALL]).unwrap();
    let all = everything(&doc);
    assert!(!all.contains("SECRETPX"), "original image saved");
    assert!(all.contains("KEEPPIXS"));
}

#[test]
fn an_inherited_font_goes_only_when_no_page_shows_text_in_it() {
    let shows_f2 = "BT /F2 20 Tf 50 340 Td (other) Tj ET";
    let shows_f1 = "BT /F1 20 Tf 50 340 Td (alpha) Tj ET";
    for (second, stays) in [(shows_f2, false), (shows_f1, true)] {
        let mut p = Pdf::new();
        let (f1, f2) = p.fonts();
        p.tree = format!("/Resources << /Font << /F1 {f1} 0 R /F2 {f2} 0 R >> >>");
        let a = page_of(&mut p, "", "BT /F1 20 Tf 50 340 Td (TOPSECRET) Tj ET");
        let b = page_of(&mut p, "", second);
        let mut doc = open(p.finish(&[a, b]));
        doc.redact(0, &[ALL]).unwrap();
        let l = leaks(&save(&doc), b"nothing");
        assert_eq!((l.font_program, l.to_unicode), (stays, stays), "{second}");
        let shown = if stays { "alpha" } else { "other" };
        assert_eq!(text(&open(save(&doc)), 1).trim(), shown);
    }
}

#[test]
fn form_field_fonts_stay_in_the_shared_resources() {
    let mut p = Pdf::new();
    let (f1, _) = p.fonts();
    let res = p.add(format!("<< /Font << /F1 {f1} 0 R >> >>"));
    let a = page_of(&mut p, &format!("/Resources {res} 0 R"), TWO_LINES);
    p.catalog(&format!(
        "/AcroForm << /Fields [] /DR {res} 0 R /DA (/F1 0 Tf 0 g) >>"
    ));
    let mut doc = open(p.finish(&[a]));
    doc.redact(0, &[ALL]).unwrap();
    assert!(leaks(&save(&doc), b"nothing").font_program);
}

#[test]
fn content_that_cant_be_read_keeps_the_shared_resources() {
    // Page 2's content, then a form it draws.
    for in_form in [false, true] {
        let mut p = Pdf::new();
        let im = marked_image(&mut p, "SECRETPX");
        let bad = p.stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 9 9] /Filter /NoSuchDecode",
            b"junk",
        );
        p.tree = format!("/Resources << /XObject << /Im {im} 0 R /Bad {bad} 0 R >> >>");
        let a = page_of(&mut p, "", DRAW_IM);
        let b = if in_form {
            page_of(&mut p, "", "/Bad Do")
        } else {
            let c = p.stream("/Filter /NoSuchDecode", b"junk");
            p.add(format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Contents {c} 0 R >>"
            ))
        };
        let mut doc = open(p.finish(&[a, b]));
        doc.redact(0, &[ALL]).unwrap();
        let saved = open(save(&doc));
        let kept = saved.object_ids().into_iter().any(|id| {
            matches!(saved.get(id), Ok(Object::Stream(s))
                if saved.decoded(s).is_ok_and(|d| d == b"SECRETPX"))
        });
        assert!(kept, "in a form: {in_form}");
    }
}

// ---- Originals named by dictionaries the page never used (D223) ----

/// How many entries page `page`'s own `/Resources /XObject` has.
fn xobject_count(doc: &Document, page: usize) -> usize {
    let pages = doc.pages().unwrap();
    let res = doc.get_key(&pages[page].dict, b"Resources").unwrap();
    let res = res.as_dict().unwrap();
    doc.get_key(res, b"XObject")
        .ok()
        .and_then(Object::as_dict)
        .map_or(0, |d| d.len())
}

/// Page 1 draws an image, a form with text and F1 text, inside a span with a
/// named property list. Page 2's own resources, and the page tree's (which
/// both pages override), name them all without using any.
fn originals_named_elsewhere() -> Vec<u8> {
    let mut p = Pdf::new();
    let (f1, f2) = p.fonts();
    let im = marked_image(&mut p, "SECRETPX");
    let list = p.add("<< /ActualText (SECRETALT) >>");
    let form = p.stream(
        &format!(
            "/Type /XObject /Subtype /Form /BBox [0 0 400 400] \
             /Resources << /Font << /F1 {f1} 0 R >> >>"
        ),
        b"BT /F1 20 Tf 50 30 Td (TOPSECRET) Tj ET",
    );
    let all = format!(
        "/Resources << /XObject << /Im {im} 0 R /Fm {form} 0 R >> \
         /Properties << /MC0 {list} 0 R >> /Font << /F1 {f1} 0 R /F2 {f2} 0 R >> >>"
    );
    p.tree = all.clone();
    let a = page_of(
        &mut p,
        &all,
        &format!("/Span /MC0 BDC {DRAW_IM} /Fm Do BT /F1 20 Tf 50 340 Td (alpha) Tj ET EMC"),
    );
    let b = page_of(&mut p, &all, "BT /F2 20 Tf 50 340 Td (other) Tj ET");
    p.finish(&[a, b])
}

#[test]
fn dictionaries_the_page_never_used_lose_what_was_removed() {
    let mut doc = open(originals_named_elsewhere());
    let before = pixels(&doc, 1, ALL);
    doc.redact(0, &[ALL]).unwrap();
    let all = everything(&doc);
    assert!(!all.contains("SECRETPX"), "original image saved");
    assert!(!all.contains("SECRETALT"), "property list saved");
    let l = leaks(&save(&doc), b"SECRETPX");
    assert!(!l.font_program && !l.to_unicode && !l.secret, "{l:?}");
    let re = open(save(&doc));
    assert_eq!(pixels(&re, 1, ALL), before);
    assert_eq!(xobject_count(&re, 1), 0);
}

#[test]
fn a_single_pass_cleans_dictionaries_the_page_never_used() {
    let mut doc = open(originals_named_elsewhere());
    let page = doc.pages().unwrap()[0].clone();
    quire_pdf::redact::redact_images(&mut doc, &page, &[ALL]).unwrap();
    assert!(
        !everything(&doc).contains("SECRETPX"),
        "original image saved"
    );
}

#[test]
fn only_entries_for_removed_originals_nothing_draws_go() {
    let mut p = Pdf::new();
    let im = marked_image(&mut p, "SECRETPX");
    let other = marked_image(&mut p, "OTHERPIX");
    let own = |names: &str| format!("/Resources << /XObject << {names} >> >>");
    let a = page_of(&mut p, &own(&format!("/Im {im} 0 R")), DRAW_IM);
    let b = page_of(&mut p, &own(&format!("/Im {im} 0 R")), DRAW_IM);
    let listed = own(&format!("/Im {im} 0 R /Other {other} 0 R"));
    let c = page_of(&mut p, &listed, "0 0 10 10 re f");
    let mut doc = open(p.finish(&[a, b, c]));
    let before = pixels(&doc, 1, ALL);
    doc.redact(0, &[ALL]).unwrap();
    let re = open(save(&doc));
    // Page 2 draws the image, so it and the file keep it; page 3 only lists
    // it, and keeps the unrelated image it doesn't draw either.
    assert_eq!(pixels(&re, 1, ALL), before);
    assert_eq!((xobject_count(&re, 1), xobject_count(&re, 2)), (1, 1));
    assert!(everything(&doc).contains("OTHERPIX"));
}

#[test]
fn forms_patterns_and_appearances_that_only_name_an_original_are_cleaned() {
    let mut p = Pdf::new();
    let im = marked_image(&mut p, "SECRETPX");
    let res = format!("/Resources << /XObject << /Im {im} 0 R >> >>");
    let form = format!("/Type /XObject /Subtype /Form /BBox [0 0 400 400] {res}");
    let fm = p.stream(&form, b"0 0 9 9 re f");
    let appearance = p.stream(&form, b"0 0 9 9 re f");
    let pattern = p.stream(
        &format!(
            "/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 9 9] \
             /XStep 9 /YStep 9 {res}"
        ),
        b"0 0 3 3 re f",
    );
    let a = page_of(&mut p, &res, DRAW_IM);
    let b = page_of(
        &mut p,
        &format!(
            "/Resources << /XObject << /Fm {fm} 0 R >> /Pattern << /P0 {pattern} 0 R >> >> \
             /Annots [<< /Type /Annot /Subtype /Stamp /Rect [0 0 9 9] \
             /AP << /N {appearance} 0 R >> >>]"
        ),
        "/Fm Do /Pattern cs /P0 scn 0 0 9 9 re f",
    );
    let mut doc = open(p.finish(&[a, b]));
    doc.redact(0, &[ALL]).unwrap();
    assert!(
        !everything(&doc).contains("SECRETPX"),
        "original image saved"
    );
}

#[test]
fn unused_states_and_patterns_holding_an_original_lose_it() {
    let mut p = Pdf::new();
    let (f1, _) = p.fonts();
    let shading = p.add(
        "<< /ShadingType 2 /ColorSpace /DeviceGray /Coords [0 0 1 0] /Name (ShadeMarker) \
         /Function << /FunctionType 2 /Domain [0 1] /N 1 >> >>",
    );
    let a = page_of(
        &mut p,
        &format!("/Resources << /Font << /F1 {f1} 0 R >> /Shading << /Sh {shading} 0 R >> >>"),
        "q 0 0 50 50 re W n /Sh sh Q BT /F1 20 Tf 50 340 Td (TOPSECRET) Tj ET",
    );
    let b = page_of(
        &mut p,
        &format!(
            "/Resources << /ExtGState << /G0 << /Font [{f1} 0 R 10] >> >> \
             /Pattern << /P0 << /PatternType 2 /Shading {shading} 0 R >> >> \
             /Shading << /Other {shading} 0 R >> >>"
        ),
        "0 0 10 10 re f",
    );
    let mut doc = open(p.finish(&[a, b]));
    doc.redact(0, &[ALL]).unwrap();
    assert!(!everything(&doc).contains("ShadeMarker"), "shading saved");
    let l = leaks(&save(&doc), b"nothing");
    assert!(!l.font_program && !l.to_unicode, "{l:?}");
}

#[test]
fn a_shared_shading_goes_unless_another_page_paints_it() {
    let paint = "q 0 0 100 100 re W n /Sh sh Q";
    for (second, stays) in [("0 0 10 10 re f", false), (paint, true)] {
        let mut p = Pdf::new();
        p.tree = "/Resources << /Shading << /Sh << /ShadingType 2 /ColorSpace /DeviceGray \
                  /Coords [0 0 100 0] /Name (ShadeMarker) \
                  /Function << /FunctionType 2 /Domain [0 1] /N 1 >> >> >> >>"
            .to_string();
        let a = page_of(&mut p, "", paint);
        let b = page_of(&mut p, "", second);
        let mut doc = open(p.finish(&[a, b]));
        let before = pixels(&doc, 1, ALL);
        doc.redact(0, &[ALL]).unwrap();
        assert_eq!(everything(&doc).contains("ShadeMarker"), stays, "{second}");
        assert_eq!(pixels(&open(save(&doc)), 1, ALL), before);
    }
}

/// Template pages aren't in the page tree, but a viewer can add them to it.
#[test]
fn template_pages_count_as_users_and_are_cleaned() {
    for tree in ["Templates", "Pages"] {
        for draws in [true, false] {
            let mut p = Pdf::new();
            let im = marked_image(&mut p, "SECRETPX");
            let res = p.add(format!("<< /XObject << /Im {im} 0 R >> >>"));
            let resources = format!("/Resources {res} 0 R");
            let a = page_of(&mut p, &resources, DRAW_IM);
            let body = if draws { DRAW_IM } else { "0 0 9 9 re f" };
            // Its own dictionary when it only names the image.
            let own = if draws {
                resources.clone()
            } else {
                format!("/Resources << /XObject << /Im {im} 0 R >> >>")
            };
            let c = p.stream("", body.as_bytes());
            let template = p.add(format!(
                "<< /Type /Template /MediaBox [0 0 400 400] /Contents {c} 0 R {own} >>"
            ));
            p.catalog(&format!(
                "/Names << /{tree} << /Names [(t) {template} 0 R] >> >>"
            ));
            let mut doc = open(p.finish(&[a]));
            doc.redact(0, &[ALL]).unwrap();
            assert_eq!(
                everything(&doc).contains("SECRETPX"),
                draws,
                "{tree}, draws: {draws}"
            );
        }
    }
}

#[test]
fn widget_icons_count_as_users_and_are_cleaned() {
    let mut p = Pdf::new();
    let drawn = ["ICONDOWN", "ICONROLL", "ICONMAIN"];
    let images: Vec<usize> = drawn.iter().map(|m| marked_image(&mut p, m)).collect();
    let named = marked_image(&mut p, "SECRETPX");
    let xobjects = format!(
        "/XObject << /I0 {} 0 R /I1 {} 0 R /I2 {} 0 R /Im {named} 0 R >>",
        images[0], images[1], images[2]
    );
    p.tree = format!("/Resources << {xobjects} >>");
    let form = "/Type /XObject /Subtype /Form /BBox [0 0 400 400]";
    // Bare icons draw with the page's resources.
    let icons: Vec<usize> = (0..3)
        .map(|i| p.stream(form, format!("/I{i} Do").as_bytes()))
        .collect();
    // One with its own resources names an image without drawing it.
    let listing = p.stream(
        &format!("{form} /Resources << /XObject << /Im {named} 0 R >> >>"),
        b"0 0 9 9 re f",
    );
    let a = page_of(&mut p, "", "/I0 Do /I1 Do /I2 Do /Im Do");
    let widget =
        |mk: String| format!("<< /Type /Annot /Subtype /Widget /Rect [0 0 9 9] /MK << {mk} >> >>");
    let annots = format!(
        "/Annots [{} {}]",
        widget(format!(
            "/I {} 0 R /RI {} 0 R /IX {} 0 R",
            icons[2], icons[1], icons[0]
        )),
        widget(format!("/I {listing} 0 R"))
    );
    let b = page_of(&mut p, &annots, "0 0 9 9 re f");
    let mut doc = open(p.finish(&[a, b]));
    doc.redact(0, &[ALL]).unwrap();
    let all = everything(&doc);
    for marker in drawn {
        assert!(all.contains(marker), "{marker} went");
    }
    assert!(!all.contains("SECRETPX"), "original image saved");
}

/// `PATSECRET` and the image `SECRETPX`, as the content of a tiling pattern.
fn tiling(p: &mut Pdf) -> usize {
    let im = marked_image(p, "SECRETPX");
    let font = p.add("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>");
    p.stream(
        &format!(
            "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 100 20] /XStep 100 /YStep 20 \
             /Resources << /Font << /F {font} 0 R >> /XObject << /Im {im} 0 R >> >>"
        ),
        b"BT /F 10 Tf 2 5 Td (PATSECRET) Tj ET q 20 0 0 10 70 5 cm /Im Do Q",
    )
}

/// The bottom left 100 × 100 of a 400 × 400 page, in display space.
const CORNER: Rect = Rect {
    x0: 0.0,
    y0: 300.0,
    x1: 100.0,
    y1: 400.0,
};
const USE_P0: &str = "/Pattern cs /P0 scn";

/// Redact [`CORNER`] of a page running `body` with the tiling pattern `/P0`
/// and `more` resources; whether the pattern's text and image were saved.
/// What shows outside the corner must not change.
fn tiling_saved(more: &str, body: &str) -> bool {
    let mut p = Pdf::new();
    let pat = tiling(&mut p);
    // Something in the corner, so that the page is always rewritten.
    let body = format!("0 0 9 9 re f {body}");
    let page = p.page(&format!("/Pattern << /P0 {pat} 0 R >> {more}"), &body);
    let mut doc = open(p.finish(&[page]));
    // A path crossing the corner's edge goes whole, up to x = 200.
    let outside = Rect::new(200.0, 0.0, 400.0, 400.0);
    let before = pixels(&doc, 0, outside);
    doc.redact(0, &[CORNER]).unwrap();
    let doc = open(save(&doc));
    assert_eq!(pixels(&doc, 0, outside), before, "{body}");
    let all = everything(&doc);
    let (text, image) = (all.contains("PATSECRET"), all.contains("SECRETPX"));
    assert_eq!(text, image, "{body}");
    text
}

#[test]
fn a_tiling_pattern_painted_only_in_the_box_leaves_the_file() {
    for body in [
        format!("{USE_P0} 0 0 100 100 re f"),
        format!("{USE_P0} 0 0 200 100 re f"),
        "0 0 1 rg 0 0 50 50 re f".to_string(),
        // Selected for the other kind of painting than the one that runs.
        "/Pattern CS /P0 SCN 0 0 100 100 re f 250 150 40 40 re f".to_string(),
        format!("{USE_P0} 0 0 100 100 re f 250 150 40 40 re S"),
    ] {
        assert!(!tiling_saved("", &body), "{body}");
    }
}

#[test]
fn a_tiling_pattern_painted_outside_the_box_stays() {
    for body in [
        format!("{USE_P0} 250 150 40 40 re f"),
        format!("{USE_P0} 0 0 100 100 re f 250 150 40 40 re f"),
        format!("{USE_P0} 0 0 100 100 re f q 0 g Q 250 150 40 40 re f"),
        "/Pattern CS /P0 SCN 0 0 100 100 re f 250 150 40 40 re S".to_string(),
    ] {
        assert!(tiling_saved("", &body), "{body}");
    }
}

#[test]
fn q_restores_the_colour_a_pattern_replaced() {
    // Set inside `q … Q` and painted with only there, in the box.
    let gone = format!("q {USE_P0} 0 0 100 100 re f Q 250 150 40 40 re f");
    assert!(!tiling_saved("", &gone));
}

#[test]
fn text_painted_with_a_pattern_takes_the_pattern_with_it() {
    let filled = format!("{USE_P0} BT /F1 8 Tf 20 40 Td (TOPSECRET) Tj ET");
    assert!(!tiling_saved(
        "/Font << /F1 << /Subtype /Type1 /BaseFont /Helvetica >> >>",
        &filled
    ));
    // The pattern still paints the text that stays, filled or stroked.
    for body in [
        format!("{USE_P0} BT /F 20 Tf 250 150 Td (kept) Tj ET"),
        "/Pattern CS /P0 SCN BT 1 Tr /F 20 Tf 250 150 Td (kept) Tj ET".to_string(),
        "q /Pattern CS /P0 SCN 1 Tr BT /F 20 Tf 250 150 Td (kept) Tj ET Q".to_string(),
    ] {
        let font = "/Font << /F << /Subtype /Type1 /BaseFont /Helvetica >> >>";
        assert!(tiling_saved(font, &body), "{body}");
    }
    // Filled text does not use the stroke colour.
    let body = "/Pattern CS /P0 SCN BT /F 20 Tf 250 150 Td (kept) Tj ET";
    let font = "/Font << /F << /Subtype /Type1 /BaseFont /Helvetica >> >>";
    assert!(!tiling_saved(font, body));
}

#[test]
fn what_may_paint_with_the_pattern_keeps_it() {
    let mut p = Pdf::new();
    let pat = tiling(&mut p);
    let form = p.stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 40 40]",
        b"0 0 40 40 re f",
    );
    let mask = p.stream(
        "/Type /XObject /Subtype /Image /ImageMask true /Width 8 /Height 1 /BitsPerComponent 1",
        &[0x55],
    );
    let res = format!("/Pattern << /P0 {pat} 0 R >> /XObject << /Fm {form} 0 R /M {mask} 0 R >>");
    let place = "q 40 0 0 40 150 150 cm";
    let pages: Vec<usize> = [
        format!("{USE_P0} {place} /Fm Do Q"),
        format!("{USE_P0} {place} /M Do Q"),
        format!("{USE_P0} {place} BI /IM true /W 8 /H 1 /BPC 1 ID U EI Q"),
    ]
    .iter()
    .map(|body| {
        let body = format!("0 0 9 9 re f {body}");
        page_of(&mut p, &format!("/Resources << {res} >>"), &body)
    })
    .collect();
    let bytes = p.finish(&pages);
    for page in 0..pages.len() {
        let mut doc = open(bytes.clone());
        doc.redact(page, &[CORNER]).unwrap();
        doc.delete_pages(
            &[0, 1, 2]
                .into_iter()
                .filter(|&i| i != page)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        assert!(everything(&doc).contains("PATSECRET"), "page {page}");
    }
}

#[test]
fn shared_patterns_stay_only_while_something_paints_with_them() {
    for (other, kept) in [
        ("250 150 40 40 re f", false),
        ("/Pattern cs /P0 scn", false),
        ("/Pattern cs /P0 scn 250 150 40 40 re f", true),
    ] {
        let mut p = Pdf::new();
        let pat = tiling(&mut p);
        p.tree = format!("/Resources << /Pattern << /P0 {pat} 0 R >> >>");
        let a = page_of(&mut p, "", &format!("{USE_P0} 0 0 100 100 re f"));
        let b = page_of(&mut p, "", other);
        let mut doc = open(p.finish(&[a, b]));
        doc.redact(0, &[CORNER]).unwrap();
        let all = everything(&doc);
        assert_eq!(all.contains("PATSECRET"), kept, "{other}");
        assert_eq!(all.contains("SECRETPX"), kept, "{other}");
    }
}

#[test]
fn a_form_copy_loses_the_pattern_it_no_longer_paints_with() {
    let mut p = Pdf::new();
    let pat = tiling(&mut p);
    let form = p.stream(
        &format!(
            "/Type /XObject /Subtype /Form /BBox [0 0 400 400] \
             /Resources << /Pattern << /P0 {pat} 0 R >> >>"
        ),
        format!("{USE_P0} 0 0 100 100 re f 0 g 250 150 40 40 re f").as_bytes(),
    );
    let page = p.page(&format!("/XObject << /Fm {form} 0 R >>"), "/Fm Do");
    let mut doc = open(p.finish(&[page]));
    doc.redact(0, &[CORNER]).unwrap();
    let all = everything(&doc);
    assert!(!all.contains("PATSECRET") && !all.contains("SECRETPX"));
}

#[test]
fn a_shading_pattern_painted_only_in_the_box_leaves_the_file() {
    for (body, kept) in [
        (format!("{USE_P0} 0 0 100 100 re f"), false),
        (format!("{USE_P0} 250 150 40 40 re f"), true),
    ] {
        let mut p = Pdf::new();
        let page = p.page(
            "/Pattern << /P0 << /PatternType 2 /Marker (SECRETSHADE) /Shading << /ShadingType 2 \
             /ColorSpace /DeviceGray /Coords [0 0 400 0] /Function << /FunctionType 2 \
             /Domain [0 1] /N 1 >> >> >> >>",
            &format!("0 0 9 9 re f {body}"),
        );
        let mut doc = open(p.finish(&[page]));
        doc.redact(0, &[CORNER]).unwrap();
        assert_eq!(everything(&doc).contains("SECRETSHADE"), kept, "{body}");
    }
}

/// Redact `TOPSECRET` in `/F1`, which the page draws with from resources that
/// `/AcroForm /DR` shares (`shared`) or lists too, with `form` entries in
/// `/AcroForm`: whether the font's program and `/ToUnicode` were saved.
fn field_font_saved(shared: bool, form: &dyn Fn(&mut Pdf) -> String) -> bool {
    let mut p = Pdf::new();
    let (f1, _) = p.fonts();
    let dr = p.add(format!(
        "<< /Font << /F1 {f1} 0 R /Helv << /Type /Font /Subtype /Type1 \
         /BaseFont /Helvetica /Marker (UNRELATED) >> >> >>"
    ));
    let res = if shared {
        format!("/Resources {dr} 0 R")
    } else {
        format!("/Resources << /Font << /F1 {f1} 0 R >> >>")
    };
    let extra = form(&mut p);
    let page = page_of(&mut p, &res, "BT /F1 20 Tf 50 340 Td (TOPSECRET) Tj ET");
    p.catalog(&format!("/AcroForm << /DR {dr} 0 R {extra} >>"));
    let mut doc = open(p.finish(&[page]));
    assert_eq!(doc.redact(0, &[LINE1]).unwrap().text.glyphs, 9);
    let saved = save(&doc);
    // A font the redaction has nothing to do with stays.
    assert!(everything(&doc).contains("UNRELATED"), "shared {shared}");
    let l = leaks(&saved, b"nothing");
    assert_eq!(l.font_program, l.to_unicode, "{l:?}");
    l.font_program
}

#[test]
fn a_form_resources_font_no_field_uses_leaves_the_file() {
    for shared in [true, false] {
        for da in ["", "/DA (/Helv 0 Tf 0 g)"] {
            let form = |_: &mut Pdf| format!("/Fields [] {da}");
            assert!(!field_font_saved(shared, &form), "shared {shared} {da}");
        }
    }
}

#[test]
fn a_form_resources_font_a_default_appearance_sets_stays() {
    for shared in [true, false] {
        // The form's own, and a field's, a child's and an inline widget's.
        let form = |_: &mut Pdf| "/Fields [] /DA (/F1 0 Tf 0 g)".to_string();
        assert!(field_font_saved(shared, &form), "form {shared}");
        for place in 0..3 {
            let form = |p: &mut Pdf| {
                let da = "/DA (0 g /F1 12 Tf)";
                let field = match place {
                    0 => p.add(format!("<< /FT /Tx /T (a) {da} >>")),
                    // The child inherits its parent's.
                    1 => {
                        let parent = p.reserve();
                        let kid = p.add(format!("<< /Parent {parent} 0 R /T (k) >>"));
                        p.put(
                            parent,
                            format!("<< /FT /Tx /T (a) {da} /Kids [{kid} 0 R] >>"),
                        );
                        parent
                    }
                    _ => p.add(format!(
                        "<< /FT /Tx /T (a) /Kids [<< /Type /Annot /Subtype /Widget {da} >>] >>"
                    )),
                };
                format!("/Fields [{field} 0 R]")
            };
            assert!(field_font_saved(shared, &form), "{shared} {place}");
        }
    }
}

#[test]
fn rich_text_keeps_every_form_resources_font() {
    for style in ["/RV (<body>x</body>)", "/DS (font: 12pt F1)"] {
        let form = |p: &mut Pdf| {
            let field = p.add(format!("<< /FT /Tx /T (a) {style} >>"));
            format!("/Fields [{field} 0 R]")
        };
        assert!(field_font_saved(false, &form), "{style}");
    }
}

/// A Type 3 font whose glyph `a` runs `glyph`, with `extra` entries.
fn type3(p: &mut Pdf, glyph: &str, extra: &str) -> usize {
    let proc = p.stream("", format!("1000 0 d0 {glyph}").as_bytes());
    p.add(format!(
        "<< /Type /Font /Subtype /Type3 /Marker (TYPE3{proc}) /FontBBox [0 0 1000 1000] \
         /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << /a {proc} 0 R >> \
         /Encoding << /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [1000] {extra} >>"
    ))
}

const DRAW_UNIT: &str = "q 1000 0 0 1000 0 0 cm /Im Do Q";
/// A glyph of `/T3` inside [`CORNER`], and one outside it.
const IN_CORNER: &str = "BT /T3 20 Tf 10 20 Td (a) Tj ET";
const OUTSIDE: &str = "BT /T3 40 Tf 250 150 Td (a) Tj ET";

/// Redact [`CORNER`] of a page running `body`, whose fonts and image come
/// from resources made by `entries`, its own or inherited: whether the image
/// `SECRETPX` and the fonts were saved. What is outside must not change.
fn type3_saved(
    inherited: bool,
    body: &str,
    entries: &dyn Fn(&mut Pdf, usize) -> String,
) -> (bool, bool) {
    let mut p = Pdf::new();
    let im = marked_image(&mut p, "SECRETPX");
    let res = format!("/Resources << {} >>", entries(&mut p, im));
    if inherited {
        p.tree = res.clone();
    }
    let page = page_of(&mut p, if inherited { "" } else { &res }, body);
    let mut doc = open(p.finish(&[page]));
    let outside = Rect::new(200.0, 0.0, 400.0, 400.0);
    let before = pixels(&doc, 0, outside);
    doc.redact(0, &[CORNER]).unwrap();
    let doc = open(save(&doc));
    assert_eq!(pixels(&doc, 0, outside), before, "{body}");
    let all = everything(&doc);
    (all.contains("SECRETPX"), all.contains("TYPE3"))
}

#[test]
fn an_image_only_a_redacted_type_3_glyph_drew_leaves_the_file() {
    for own in [false, true] {
        let entries = |p: &mut Pdf, im: usize| {
            let image = format!("/XObject << /Im {im} 0 R >>");
            if own {
                let t3 = type3(p, DRAW_UNIT, &format!("/Resources << {image} >>"));
                format!("/Font << /T3 {t3} 0 R >>")
            } else {
                let t3 = type3(p, DRAW_UNIT, "");
                format!("/Font << /T3 {t3} 0 R >> {image}")
            }
        };
        for inherited in [false, true] {
            let saved = type3_saved(inherited, IN_CORNER, &entries);
            assert_eq!(saved, (false, false), "own {own}, inherited {inherited}");
            let both = format!("{IN_CORNER} {OUTSIDE}");
            let saved = type3_saved(inherited, &both, &entries);
            assert_eq!(saved, (true, true), "own {own}, inherited {inherited}");
        }
    }
}

#[test]
fn a_chain_of_type_3_fonts_goes_with_the_first() {
    let entries = |p: &mut Pdf, im: usize| {
        let inner = type3(p, DRAW_UNIT, "");
        let outer = type3(p, "BT /Inner 1000 Tf (a) Tj ET", "");
        format!("/Font << /T3 {outer} 0 R /Inner {inner} 0 R >> /XObject << /Im {im} 0 R >>")
    };
    for inherited in [false, true] {
        let saved = type3_saved(inherited, IN_CORNER, &entries);
        assert_eq!(saved, (false, false), "inherited {inherited}");
        let both = format!("{IN_CORNER} {OUTSIDE}");
        let saved = type3_saved(inherited, &both, &entries);
        assert_eq!(saved, (true, true), "inherited {inherited}");
    }
}

#[test]
fn another_dictionary_naming_a_redacted_glyphs_image_loses_it() {
    let mut p = Pdf::new();
    let im = marked_image(&mut p, "SECRETPX");
    let image = format!("/XObject << /Im {im} 0 R >>");
    let t3 = type3(&mut p, DRAW_UNIT, &format!("/Resources << {image} >>"));
    let a = page_of(
        &mut p,
        &format!("/Resources << /Font << /T3 {t3} 0 R >> >>"),
        IN_CORNER,
    );
    // Page 2 lists both and uses neither.
    let b = page_of(
        &mut p,
        &format!("/Resources << /Font << /T3 {t3} 0 R >> {image} >>"),
        "0 0 9 9 re f",
    );
    let mut doc = open(p.finish(&[a, b]));
    doc.redact(0, &[CORNER]).unwrap();
    let all = everything(&doc);
    assert!(!all.contains("SECRETPX"), "original image saved");
    assert!(!all.contains("TYPE3"), "font saved");
}

#[test]
fn a_type_3_font_set_without_a_name_in_the_content_keeps_its_image() {
    // By a graphics state.
    let entries = |p: &mut Pdf, im: usize| {
        let t3 = type3(p, DRAW_UNIT, "");
        format!("/ExtGState << /G << /Font [{t3} 0 R 40] >> >> /XObject << /Im {im} 0 R >>")
    };
    for inherited in [false, true] {
        let body = "0 0 9 9 re f /G gs BT 250 150 Td (a) Tj ET";
        assert_eq!(type3_saved(inherited, body, &entries), (true, true));
    }
    // By a field's `/DA`, after the page's text in it is redacted.
    let mut p = Pdf::new();
    let im = marked_image(&mut p, "SECRETPX");
    let image = format!("/XObject << /Im {im} 0 R >>");
    let t3 = type3(&mut p, DRAW_UNIT, &format!("/Resources << {image} >>"));
    let res = format!("/Resources << /Font << /T3 {t3} 0 R >> >>");
    let page = page_of(&mut p, &res, IN_CORNER);
    p.catalog(&format!(
        "/AcroForm << /Fields [] /DR << /Font << /T3 {t3} 0 R >> >> /DA (/T3 0 Tf) >>"
    ));
    let mut doc = open(p.finish(&[page]));
    doc.redact(0, &[CORNER]).unwrap();
    assert!(everything(&doc).contains("SECRETPX"));
}

// ---- What redaction couldn't read is reported (D234) ----

#[test]
fn a_form_that_cant_be_read_is_reported_with_the_fonts_it_keeps() {
    for broken in [false, true] {
        // Drawn before the text, so the page's `Tf` goes either way.
        let mut p = Pdf::new();
        let (f1, f2) = p.fonts();
        let filter = if broken { "/Filter /NoSuchDecode" } else { "" };
        let form = p.stream(
            &format!("/Type /XObject /Subtype /Form /BBox [0 0 400 100] {filter}"),
            b"BT /F2 20 Tf 50 30 Td (keepme) Tj ET",
        );
        let page = p.page(
            &format!("/Font << /F1 {f1} 0 R /F2 {f2} 0 R >> /XObject << /Fm1 {form} 0 R >>"),
            "q /Fm1 Do Q BT /F1 20 Tf 50 340 Td (TOPSECRET) Tj ET",
        );
        let mut doc = open(p.finish(&[page]));
        let r = doc.redact(0, &[LINE1]).unwrap();
        let l = leaks(&save(&doc), b"nothing");
        assert_eq!(l.font_program, broken, "{l:?}");
        // The form, and `/F1` and `/F2`, which only it might still use.
        let want = if broken { (1, 2) } else { (0, 0) };
        assert_eq!((r.unreadable, r.kept_unreadable), want, "{r:?}");
    }
}

#[test]
fn another_page_that_cant_be_read_is_reported_with_the_original_it_keeps() {
    for broken in [false, true] {
        let mut p = Pdf::new();
        let im = marked_image(&mut p, "SECRETPX");
        p.tree = format!("/Resources << /XObject << /Im {im} 0 R >> >>");
        let a = page_of(&mut p, "", DRAW_IM);
        let filter = if broken { "/Filter /NoSuchDecode" } else { "" };
        let c = p.stream(filter, b"0 0 9 9 re f");
        let b = p.add(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Contents {c} 0 R >>"
        ));
        let mut doc = open(p.finish(&[a, b]));
        let r = doc.redact(0, &[Rect::new(0.0, 0.0, 400.0, 400.0)]).unwrap();
        let saved = everything(&doc).contains("SECRETPX");
        // Page 2 might draw `/Im`: the original stays, and that is said.
        assert_eq!(saved, broken);
        let want = if broken { (1, 1) } else { (0, 0) };
        assert_eq!((r.unreadable, r.kept_unreadable), want, "{r:?}");
    }
}

#[test]
fn a_type_3_glyph_that_cant_be_read_keeps_the_fonts_it_might_set() {
    // Without resources of its own it uses the page's: it might set `/F1`.
    let mut p = Pdf::new();
    let (f1, _) = p.fonts();
    let proc = p.stream("/Filter /NoSuchDecode", b"1000 0 d0 BT /F1 1 Tf (a) Tj ET");
    let t3 = p.add(format!(
        "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] \
         /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << /a {proc} 0 R >> \
         /Encoding << /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [1000] >>"
    ));
    let page = p.page(
        &format!("/Font << /F1 {f1} 0 R /T3 {t3} 0 R >>"),
        "BT /F1 20 Tf 50 340 Td (TOPSECRET) Tj ET BT /T3 20 Tf 50 50 Td (a) Tj ET",
    );
    let mut doc = open(p.finish(&[page]));
    let r = doc.redact(0, &[LINE1]).unwrap();
    let l = leaks(&save(&doc), b"nothing");
    assert!(l.font_program, "{l:?}");
    assert!(r.unreadable >= 1 && r.kept_unreadable >= 1, "{r:?}");
}

// ---- Direct copies: shared font programs, inline lists (D235) ----

/// A second font object with `/F1`'s descriptor and `/ToUnicode` (see
/// [`Pdf::fonts`]: program, `/ToUnicode`, descriptor, font).
fn sibling_font(f1: usize, marker: &str) -> String {
    let widths = vec!["600"; 95].join(" ");
    format!(
        "<< /Type /Font /Subtype /TrueType /BaseFont /AAAAAA+DejaVuSans /Marker ({marker}) \
         /FirstChar 32 /LastChar 126 /Widths [{widths}] /FontDescriptor {} 0 R \
         /Encoding /WinAnsiEncoding /ToUnicode {} 0 R >>",
        f1 - 1,
        f1 - 2
    )
}

#[test]
fn another_font_sharing_a_redacted_fonts_program_goes_unless_used() {
    for (by_ref, used) in [(true, false), (false, false), (true, true), (false, true)] {
        let mut p = Pdf::new();
        let (f1, _) = p.fonts();
        let sibling = sibling_font(f1, "SIBLING");
        let sibling = if by_ref {
            format!("{} 0 R", p.add(sibling))
        } else {
            sibling
        };
        let a = p.page(
            &format!("/Font << /F1 {f1} 0 R >>"),
            "BT /F1 20 Tf 50 340 Td (TOPSECRET) Tj ET",
        );
        let body = if used {
            "BT /F9 20 Tf 50 340 Td (alpha) Tj ET"
        } else {
            "0 0 9 9 re f"
        };
        let b = p.page(&format!("/Font << /F9 {sibling} >>"), body);
        let mut doc = open(p.finish(&[a, b]));
        doc.redact(0, &[LINE1]).unwrap();
        let l = leaks(&save(&doc), b"SIBLING");
        let case = format!("by ref {by_ref}, used {used}: {l:?}");
        assert_eq!(
            (l.font_program, l.to_unicode, l.marker),
            (used, used, used),
            "{case}"
        );
        if used {
            assert_eq!(text(&open(save(&doc)), 1).trim(), "alpha");
        }
    }
}

#[test]
fn a_form_resources_font_sharing_a_redacted_program_goes_unless_set() {
    for (inline, da) in [(true, ""), (false, ""), (true, "/DA (/Fx 0 Tf 0 g)")] {
        let mut p = Pdf::new();
        let (f1, _) = p.fonts();
        let fx = sibling_font(f1, "SIBLING");
        let fx = if inline {
            fx
        } else {
            format!("{} 0 R", p.add(fx))
        };
        let page = p.page(
            &format!("/Font << /F1 {f1} 0 R >>"),
            "BT /F1 20 Tf 50 340 Td (TOPSECRET) Tj ET",
        );
        p.catalog(&format!(
            "/AcroForm << /Fields [] /DR << /Font << /Fx {fx} /Helv << /Type /Font \
             /Subtype /Type1 /BaseFont /Helvetica /Marker (UNRELATED) >> >> >> {da} >>"
        ));
        let mut doc = open(p.finish(&[page]));
        doc.redact(0, &[LINE1]).unwrap();
        let saved = save(&doc);
        let l = leaks(&saved, b"SIBLING");
        let kept = !da.is_empty();
        assert_eq!(
            (l.font_program, l.marker),
            (kept, kept),
            "{inline} {da}: {l:?}"
        );
        assert!(everything(&doc).contains("UNRELATED"));
    }
}

#[test]
fn an_inline_copy_of_a_redacted_property_list_goes_unless_named() {
    for named in [false, true] {
        let mut p = Pdf::new();
        let (f1, _) = p.fonts();
        let list = "<< /ActualText (SECRETALT) >>";
        let a = p.page(
            &format!("/Font << /F1 {f1} 0 R >> /Properties << /P1 {list} >>"),
            "/Span /P1 BDC BT /F1 20 Tf 50 340 Td (TOPSECRET) Tj ET EMC",
        );
        let body = if named {
            "/Span /P1 BDC 0 0 9 9 re f EMC"
        } else {
            "0 0 9 9 re f"
        };
        // Another page holds a copy, and the page tree one more.
        p.tree = format!("/Resources << /Properties << /Q {list} >> >>");
        let b = page_of(
            &mut p,
            &format!("/Resources << /Properties << /P1 {list} >> >>"),
            body,
        );
        let mut doc = open(p.finish(&[a, b]));
        doc.redact(0, &[LINE1]).unwrap();
        let all = everything(&doc);
        assert_eq!(all.contains("SECRETALT"), named, "named {named}");
        // The page tree's copy goes either way.
        assert!(!all.contains("/Q <<"), "named {named}");
    }
}

// ---- Leftover conservative keeps (D236) ----

#[test]
fn a_bare_pattern_no_longer_painted_does_not_keep_the_pages_fonts() {
    for painted_outside in [false, true] {
        let mut p = Pdf::new();
        let (f1, _) = p.fonts();
        let pat = p.stream(
            "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 20 20] /XStep 20 /YStep 20",
            b"BT /F1 4 Tf 2 2 Td (x) Tj ET",
        );
        // Painted only under the redacted line, unless also outside.
        let outside = if painted_outside {
            "0 0 400 20 re f"
        } else {
            ""
        };
        let page = p.page(
            &format!(
                "/Font << /F1 {f1} 0 R >> /Pattern << /P1 {pat} 0 R >> \
                 /Properties << /L1 << /ActualText (SECRETALT) >> >>"
            ),
            &format!(
                "/Pattern cs /P1 scn 50 330 100 30 re f {outside} \
                 /Span /L1 BDC BT /F1 20 Tf 50 340 Td (TOPSECRET) Tj ET EMC"
            ),
        );
        // Another page's resources can't be read: nothing is pruned outside
        // the page's own copy.
        let broken = p.reserve();
        p.put(broken, format!("{broken} 0 R"));
        let other = page_of(&mut p, &format!("/Resources {broken} 0 R"), "0 0 9 9 re f");
        let mut doc = open(p.finish(&[page, other]));
        doc.redact(0, &[LINE1]).unwrap();
        let saved = save(&doc);
        let l = leaks(&saved, b"SECRETALT");
        // A pattern still painted with uses the page's font.
        assert_eq!(l.font_program, painted_outside, "{l:?}");
        assert!(!l.marker, "{l:?}");
    }
}

#[test]
fn a_form_a_type_3_glyph_draws_keeps_the_fonts_it_uses() {
    // Neither the glyph nor the form has resources: both use the page's.
    let mut p = Pdf::new();
    let (f1, _) = p.fonts();
    let form = p.stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 1000 1000]",
        b"BT /F1 500 Tf 0 0 Td (alpha) Tj ET",
    );
    let proc = p.stream("", b"1000 0 d0 /Fm Do");
    let t3 = p.add(format!(
        "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] \
         /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << /a {proc} 0 R >> \
         /Encoding << /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [1000] >>"
    ));
    let page = p.page(
        &format!("/Font << /F1 {f1} 0 R /T3 {t3} 0 R >> /XObject << /Fm {form} 0 R >>"),
        "BT /F1 20 Tf 50 340 Td (TOPSECRET) Tj ET BT /T3 20 Tf 50 50 Td (a) Tj ET",
    );
    let mut doc = open(p.finish(&[page]));
    let below = Rect::new(0.0, 300.0, 400.0, 400.0);
    let before = pixels(&doc, 0, below);
    doc.redact(0, &[LINE1]).unwrap();
    let re = open(save(&doc));
    let l = leaks(&save(&doc), b"nothing");
    assert!(l.font_program && l.to_unicode, "{l:?}");
    assert_eq!(pixels(&re, 0, below), before);
}

#[test]
fn a_soft_mask_painting_with_the_pattern_current_at_gs_keeps_it() {
    for mask in [true, false] {
        let mut p = Pdf::new();
        let pat = tiling(&mut p);
        let group = p.stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 400 400] \
             /Group << /S /Transparency /CS /DeviceGray >>",
            b"0 0 400 400 re f",
        );
        let smask = if mask {
            format!("<< /S /Luminosity /G {group} 0 R >>")
        } else {
            "/None".to_string()
        };
        let page = p.page(
            &format!("/Pattern << /P0 {pat} 0 R >> /ExtGState << /GS0 << /SMask {smask} >> >>"),
            "0 0 9 9 re f /Pattern cs /P0 scn /GS0 gs 0 g 250 150 40 40 re f",
        );
        let mut doc = open(p.finish(&[page]));
        doc.redact(0, &[CORNER]).unwrap();
        let after = content(&doc, 0);
        assert_eq!(after.contains("/P0 scn"), mask, "{after}");
        assert_eq!(everything(&doc).contains("PATSECRET"), mask);
    }
}

// ---- JBIG2 and JPEG 2000 images decoded with the document's codecs (D241) ----

/// An 8 × 2 JBIG2 page, MMR coded, black at x 0–3 (both rows `0F`).
const JBIG2: &[u8] = &[
    0, 0, 0, 0, 48, 0, 1, 0, 0, 0, 19, 0, 0, 0, 8, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 1, 38, 0, 1, 0, 0, 0, 21, 0, 0, 0, 8, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0x26,
    0xAF, 0xC0, 0, 0, 0, 2, 49, 0, 1, 0, 0, 0, 0,
];

const TOP: Rect = Rect {
    x0: 0.0,
    y0: 0.0,
    x1: 400.0,
    y1: 200.0,
};
const BOTTOM: Rect = Rect {
    x0: 0.0,
    y0: 200.0,
    x1: 400.0,
    y1: 400.0,
};

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/data/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// A page covered by one JBIG2 or JPEG 2000 `case`, its resources its own
/// or the page tree's; and the image data redaction must leave out.
fn codec_page(case: &str, inherit: bool) -> (Vec<u8>, Vec<Vec<u8>>) {
    let mut p = Pdf::new();
    let mut originals: Vec<Vec<u8>> = Vec::new();
    let mut image = |p: &mut Pdf, dict: String, data: &[u8]| {
        originals.push(data.to_vec());
        p.stream(&format!("/Type /XObject /Subtype /Image {dict}"), data)
    };
    let jpx = "/Width 16 /Height 8 /Filter /JPXDecode";
    let jbig2 = "/Width 8 /Height 2 /Filter /JBIG2Decode";
    let gray = "/ColorSpace /DeviceGray /BitsPerComponent";
    let rgb = fixture("jpx-rgb.jp2");
    let index = fixture("jpx-index.j2k");
    let base = |m: String| format!("/Width 8 /Height 1 {gray} 8 {m}");
    let mut body = DRAW_IM.to_string();
    let im = match case {
        "jpx" => Some(image(&mut p, jpx.into(), &rgb)),
        "jbig2" => Some(image(&mut p, format!("{jbig2} {gray} 1"), JBIG2)),
        "jpx smask" => {
            let m = image(&mut p, format!("{jpx} {gray} 8"), &index);
            let d = base(format!("/SMask {m} 0 R"));
            Some(image(&mut p, d, b"SECRETPX"))
        }
        "jbig2 smask" => {
            let m = image(&mut p, format!("{jbig2} {gray} 1"), JBIG2);
            let d = base(format!("/SMask {m} 0 R"));
            Some(image(&mut p, d, b"SECRETPX"))
        }
        "jpx mask" => {
            let m = image(&mut p, format!("{jpx} /ImageMask true"), &rgb);
            let d = base(format!("/Mask {m} 0 R"));
            Some(image(&mut p, d, b"SECRETPX"))
        }
        "jbig2 mask" => {
            let m = image(&mut p, format!("{jbig2} /ImageMask true"), JBIG2);
            let d = base(format!("/Mask {m} 0 R"));
            Some(image(&mut p, d, b"SECRETPX"))
        }
        "jpx stencil" => Some(image(&mut p, format!("{jpx} /ImageMask true"), &rgb)),
        "inline jbig2" => {
            let hex: String = JBIG2.iter().map(|b| format!("{b:02X}")).collect();
            body = format!(
                "q 400 0 0 400 0 0 cm BI /W 8 /H 2 /CS /G /BPC 1 \
                 /F [/AHx /JBIG2Decode] ID {hex}> EI Q"
            );
            originals.push(hex.into_bytes());
            originals.push(JBIG2.to_vec());
            None
        }
        _ => panic!("no case {case}"),
    };
    let res = im.map_or(String::new(), |im| {
        format!("/Resources << /XObject << /Im {im} 0 R >> >>")
    });
    let page = if inherit {
        p.tree = res;
        page_of(&mut p, "", &body)
    } else {
        page_of(&mut p, &res, &body)
    };
    (p.finish(&[page]), originals)
}

fn with_codecs(bytes: Vec<u8>, codecs: Codecs) -> Document {
    let opts = OpenOptions {
        codecs,
        ..OpenOptions::default()
    };
    Document::open(bytes, opts).unwrap()
}

/// Neither a plain nor a compressed save holds any of `originals`, or
/// anything still filtered with JBIG2 or JPEG 2000.
fn assert_originals_gone(doc: &Document, originals: &[Vec<u8>], what: &str) {
    for compress in [false, true] {
        let opts = SaveOptions {
            compress,
            ..SaveOptions::default()
        };
        let saved = doc.save(&opts).unwrap();
        let re = open(saved.clone());
        let mut held = vec![saved];
        for id in re.object_ids() {
            if let Ok(Object::Stream(s)) = re.get(id) {
                held.push(re.raw(s).unwrap().to_vec());
                held.push(re.decoded(s).unwrap_or_default());
            }
        }
        let names = [&b"JPXDecode"[..], b"JBIG2Decode"];
        for needle in originals.iter().map(Vec::as_slice).chain(names) {
            assert!(
                !held
                    .iter()
                    .any(|h| h.windows(needle.len()).any(|w| w == needle)),
                "{what}, compress {compress}: {} still saved",
                String::from_utf8_lossy(&needle[..needle.len().min(12)])
            );
        }
    }
}

/// The samples of the painted copy, `/QRedact1`.
fn painted_copy(doc: &Document) -> Vec<u8> {
    let pages = doc.pages().unwrap();
    let res = doc.get_key(&pages[0].dict, b"Resources").unwrap();
    let xobjects = doc.get_key(res.as_dict().unwrap(), b"XObject").unwrap();
    let Object::Stream(s) = doc
        .get_key(xobjects.as_dict().unwrap(), b"QRedact1")
        .unwrap()
    else {
        panic!("no painted copy");
    };
    doc.decoded(s).unwrap()
}

#[cfg(all(feature = "jbig2", feature = "jpx"))]
#[test]
fn every_codec_image_is_painted_with_codecs_and_removed_without() {
    let cases = [
        "jpx",
        "jbig2",
        "jpx smask",
        "jbig2 smask",
        "jpx mask",
        "jbig2 mask",
        "jpx stencil",
        "inline jbig2",
    ];
    for case in cases {
        for inherit in [false, true] {
            for (codecs, want) in [(Codecs::builtin(), (1, 0)), (Codecs::none(), (0, 1))] {
                let what = format!("{case}, inherited {inherit}, painted {}", want.0);
                let (bytes, originals) = codec_page(case, inherit);
                for o in &originals {
                    // The inline case is stored as hex only.
                    let stored = bytes.windows(o.len()).any(|w| w == o);
                    assert!(stored || case == "inline jbig2", "{what}");
                }
                let mut doc = with_codecs(bytes, codecs);
                let r = doc.redact(0, &[BOTTOM]).unwrap().images;
                assert_eq!((r.painted, r.removed), want, "{what}");
                let c = content(&doc, 0);
                let drawn = c.contains(" Do") || c.contains("BI");
                assert_eq!(drawn, want.0 == 1, "{what}: {c}");
                assert_originals_gone(&doc, &originals, &what);
            }
        }
    }
}

#[test]
fn redaction_decodes_with_the_documents_codecs() {
    // Samples the built-in decoders wouldn't give for this data.
    let jpx = Codecs::none().with_jpx(|_, _| {
        Some(JpxImage {
            width: 4,
            height: 1,
            channels: 1,
            alpha: false,
            space: JpxSpace::Gray,
            data: vec![11, 22, 33, 44],
        })
    });
    let jbig2 = Codecs::none().with_jbig2(|_, _| {
        Some(Bilevel {
            width: 8,
            height: 2,
            data: vec![0xAA, 0x55],
        })
    });
    let left = Rect::new(0.0, 0.0, 200.0, 400.0);
    for (case, codecs, want) in [
        ("jpx", jpx, vec![0, 0, 33, 44]),
        ("jbig2", jbig2, vec![0x0A, 0x05]),
    ] {
        let (bytes, originals) = codec_page(case, false);
        let mut doc = with_codecs(bytes, codecs);
        let r = doc.redact(0, &[left]).unwrap().images;
        assert_eq!((r.painted, r.removed), (1, 0), "{case}");
        assert_eq!(painted_copy(&doc), want, "{case}");
        assert_originals_gone(&doc, &originals, case);
    }
}

#[cfg(all(feature = "jbig2", feature = "jpx"))]
#[test]
fn builtin_codecs_paint_only_under_the_rect() {
    for case in ["jpx", "jbig2"] {
        let (bytes, originals) = codec_page(case, false);
        let mut doc = with_codecs(bytes, Codecs::builtin());
        let before = pixels(&doc, 0, TOP);
        assert!(
            before.as_chunks::<4>().0.iter().any(|p| *p != [255; 4]),
            "{case}"
        );
        let no_box = RedactOptions { fill: None };
        let r = doc.redact_with(0, &[BOTTOM], &no_box).unwrap().images;
        assert_eq!((r.painted, r.removed), (1, 0), "{case}");
        assert_originals_gone(&doc, &originals, case);
        let re = with_codecs(save(&doc), Codecs::none());
        assert_eq!(pixels(&re, 0, TOP), before, "{case}");
        let below = pixels(&re, 0, BOTTOM);
        assert!(
            below
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| *p == [0, 0, 0, 255]),
            "{case}"
        );
    }
}

#[test]
fn an_image_the_codecs_cant_decode_is_removed_whole() {
    let fails = Codecs::none().with_jpx(|_, _| None).with_jbig2(|_, _| None);
    let jpx = |width: usize, len: usize| {
        Codecs::none().with_jpx(move |_, _| {
            Some(JpxImage {
                width,
                height: 1,
                channels: 1,
                alpha: false,
                space: JpxSpace::Gray,
                data: vec![0; len],
            })
        })
    };
    let jbig2 = |width: usize, len: usize| {
        Codecs::none().with_jbig2(move |_, _| {
            Some(Bilevel {
                width,
                height: 2,
                data: vec![0; len],
            })
        })
    };
    // Data too short or long for the size, no pixels, and sizes that
    // overflow.
    let bad = [
        ("jpx", fails.clone()),
        ("jbig2", fails),
        ("jpx", jpx(4, 3)),
        ("jpx", jpx(4, 5)),
        ("jpx", jpx(0, 0)),
        ("jpx", jpx(usize::MAX, 4)),
        ("jbig2", jbig2(9, 3)),
        ("jbig2", jbig2(0, 0)),
        ("jbig2", jbig2(usize::MAX, 4)),
    ];
    for (i, (case, codecs)) in bad.into_iter().enumerate() {
        let (bytes, originals) = codec_page(case, false);
        let mut doc = with_codecs(bytes, codecs);
        let r = doc.redact(0, &[BOTTOM]).unwrap().images;
        assert_eq!((r.painted, r.removed), (0, 1), "{i}: {case}");
        assert!(!content(&doc, 0).contains(" Do"), "{i}: {case}");
        assert_originals_gone(&doc, &originals, case);
    }
}

// ---- Soft masks the gray painting can't take (D241) ----

/// A page covered by an 8 × 1 gray image with the soft mask `dict` and
/// `data` (added to `p`), its left half redacted: the document and the
/// images painted and removed.
fn redact_soft_masked(
    mut p: Pdf,
    dict: &str,
    data: &[u8],
    codecs: Codecs,
) -> (Document, (usize, usize)) {
    let m = p.stream(&format!("/Type /XObject /Subtype /Image {dict}"), data);
    let im = p.stream(
        &format!(
            "/Type /XObject /Subtype /Image /Width 8 /Height 1 /ColorSpace /DeviceGray \
             /BitsPerComponent 8 /SMask {m} 0 R"
        ),
        b"SECRETPX",
    );
    let res = format!("/Resources << /XObject << /Im {im} 0 R >> >>");
    let page = page_of(&mut p, &res, DRAW_IM);
    let mut doc = with_codecs(p.finish(&[page]), codecs);
    let left = Rect::new(0.0, 0.0, 200.0, 400.0);
    let r = doc.redact(0, &[left]).unwrap().images;
    (doc, (r.painted, r.removed))
}

/// A JPEG 2000 decoder giving 8 × 1 pixels of `channels` with a profile.
fn jpx_with_profile(channels: usize) -> Codecs {
    Codecs::none().with_jpx(move |_, _| {
        Some(JpxImage {
            width: 8,
            height: 1,
            channels,
            alpha: false,
            space: JpxSpace::Icc(b"profile".to_vec()),
            data: b"abcdefghijklmnopqrstuvwx"[..8 * channels].to_vec(),
        })
    })
}

#[test]
fn a_soft_mask_of_more_than_one_component_removes_the_image() {
    // Every 4 bytes of the mask's samples, and of the image's.
    let samples = b"abcdefghijklmnopqrstuvwx";
    let mut originals: Vec<Vec<u8>> = samples.chunks(4).map(<[u8]>::to_vec).collect();
    originals.push(b"SECR".to_vec());
    let rgb = "/Width 8 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8";
    let (doc, r) = redact_soft_masked(Pdf::new(), rgb, samples, Codecs::builtin());
    assert_eq!(r, (0, 1), "unfiltered RGB");
    assert_originals_gone(&doc, &originals, "unfiltered RGB");
}

/// A JPEG 2000 profile of three components leaves no /ColorSpace in the
/// decoded mask's dictionary.
#[test]
fn a_soft_mask_with_a_three_component_profile_removes_the_image() {
    let originals = [b"abcd".to_vec(), b"SECR".to_vec()];
    let jpx = "/Width 8 /Height 1 /Filter /JPXDecode";
    let (doc, r) = redact_soft_masked(Pdf::new(), jpx, b"encoded", jpx_with_profile(3));
    assert_eq!(r, (0, 1), "RGB profile");
    assert_originals_gone(&doc, &originals, "RGB profile");
}

#[cfg(feature = "jpx")]
#[test]
fn an_rgb_jpeg_2000_soft_mask_removes_the_image() {
    let rgb = fixture("jpx-rgb.jp2");
    // The data, and runs of its decoded red and blue samples.
    let originals = vec![
        rgb.clone(),
        [255, 0, 0].repeat(4),
        [0, 0, 255].repeat(4),
        b"SECR".to_vec(),
    ];
    for cs in ["/ColorSpace /DeviceGray /BitsPerComponent 8", ""] {
        let dict = format!("/Width 16 /Height 8 /Filter /JPXDecode {cs}");
        let (doc, r) = redact_soft_masked(Pdf::new(), &dict, &rgb, Codecs::builtin());
        assert_eq!(r, (0, 1), "{cs}");
        assert_originals_gone(&doc, &originals, cs);
    }
}

#[test]
fn a_one_component_soft_mask_is_still_painted() {
    let size = "/Width 8 /Height 1 /BitsPerComponent 8";
    let mut p = Pdf::new();
    let profile = p.stream("/N 1", b"profile");
    let icc = format!("{size} /ColorSpace [/ICCBased {profile} 0 R]");
    let cal = format!("{size} /ColorSpace [/CalGray << /WhitePoint [0.95 1 1.09] >>]");
    for (p, dict, codecs) in [
        (p, icc, Codecs::none()),
        (Pdf::new(), cal, Codecs::none()),
        (Pdf::new(), size.to_string(), Codecs::none()),
        (
            Pdf::new(),
            "/Width 8 /Height 1 /Filter /JPXDecode".to_string(),
            jpx_with_profile(1),
        ),
    ] {
        let (_, r) = redact_soft_masked(p, &dict, b"abcdefgh", codecs);
        assert_eq!(r, (1, 0), "{dict}");
    }
}

/// A red frame on the page, and one drawn by a form through its `/Matrix`
/// (page user space 110..290, width 4).
fn framed(in_form: bool) -> Vec<u8> {
    let mut p = Pdf::new();
    if !in_form {
        let page = p.page("", "1 0 0 RG 4 w 110 110 180 180 re S");
        return p.finish(&[page]);
    }
    let form = p.stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 100 100] /Matrix [2 0 0 2 100 100]",
        b"1 0 0 RG 2 w 5 5 90 90 re S",
    );
    let page = p.page(&format!("/XObject << /Fm {form} 0 R >>"), "/Fm Do");
    p.finish(&[page])
}

#[test]
fn a_stroked_frame_is_removed_only_where_a_line_is_under_the_box() {
    // A pixel on the frame's right side.
    let side = Rect::new(290.0, 200.0, 291.0, 201.0);
    let red = [255, 0, 0, 255];
    for in_form in [false, true] {
        let mut doc = open(framed(in_form));
        assert_eq!(pixels(&doc, 0, side), red, "{in_form}");
        let r = doc
            .redact(0, &[Rect::new(150.0, 180.0, 250.0, 220.0)])
            .unwrap();
        assert_eq!(r.line_art.paths, 0, "{in_form}");
        let doc = open(save(&doc));
        assert_eq!(pixels(&doc, 0, side), red, "{in_form}");

        // Across the left side: the frame goes whole, from the file too.
        let mut doc = open(framed(in_form));
        let r = doc
            .redact(0, &[Rect::new(100.0, 180.0, 130.0, 220.0)])
            .unwrap();
        assert_eq!(r.line_art.paths, 1, "{in_form}");
        let doc = open(save(&doc));
        assert_eq!(pixels(&doc, 0, side), [255; 4], "{in_form}");
        let all = everything(&doc);
        assert!(!all.contains("180 180 re") && !all.contains("90 90 re"));
    }
}
