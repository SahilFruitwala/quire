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

use quire_pdf::{Document, Object, OpenOptions, Rect, RenderOptions, SaveOptions, TextOptions};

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
