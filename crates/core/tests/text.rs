//! Structured text extraction (#126).
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::arithmetic_side_effects,
    clippy::float_cmp
)]

use quire_pdf::text::Quad;
use quire_pdf::{
    CidMaps, Dict, Document, ErrorKind, Name, Object, OpenOptions, SearchOptions, TextLine,
    TextOptions, TextPage,
};

fn build(bodies: &[String]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, body) in bodies.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", bodies.len() + 1).as_bytes(),
    );
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<</Size {} /Root 1 0 R>>\nstartxref\n{xref}\n%%EOF\n",
            bodies.len() + 1
        )
        .as_bytes(),
    );
    out
}

fn stream(dict: &str, data: &str) -> String {
    format!(
        "<<{dict} /Length {}>>\nstream\n{data}\nendstream",
        data.len()
    )
}

const HELVETICA: &str = "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold>>";

/// A 300 × 200 page drawing `content`, with `/F1` Helvetica-Bold (object
/// 5), `page` extra page entries and more objects from 6.
fn doc(page: &str, content: &str, extra: &[String]) -> Document {
    let mut objs = vec![
        "<</Type /Catalog /Pages 2 0 R>>".to_string(),
        "<</Type /Pages /Kids [3 0 R] /Count 1>>".to_string(),
        format!(
            "<</Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R \
             /Resources <</Font <</F1 5 0 R>>>> {page}>>"
        ),
        stream("", content),
        HELVETICA.to_string(),
    ];
    objs.extend_from_slice(extra);
    Document::open(build(&objs), OpenOptions::default()).unwrap()
}

fn text(d: &Document) -> TextPage {
    d.page_text(0, &TextOptions::default()).unwrap()
}

fn lines(t: &TextPage) -> Vec<String> {
    t.lines().map(|l| l.text()).collect()
}

#[test]
fn characters_lines_and_spaces() {
    let d = doc(
        "",
        "BT /F1 10 Tf 0 0 1 rg 20 150 Td [(Hello) -300 (world)] TJ 0 -14 Td (Again) Tj ET",
        &[],
    );
    let t = text(&d);
    assert_eq!((t.width, t.height), (300.0, 200.0));
    assert_eq!(t.text(), "Hello world\nAgain\n\n");
    assert_eq!(t.blocks.len(), 1);
    let line = &t.blocks[0].lines[0];
    assert_eq!(line.dir, (1.0, 0.0));
    let h = &line.chars[0];
    assert_eq!(h.c, 'H');
    // Displayed coordinates: y down from the top of the page.
    assert!((h.origin.0 - 20.0).abs() < 1e-9 && (h.origin.1 - 50.0).abs() < 1e-9);
    assert!((h.size - 10.0).abs() < 1e-9);
    assert_eq!(h.colour, 0x0000FF);
    // Bottom-left first, then bottom-right, top-right, top-left.
    assert!(h.quad[0].1 > h.quad[3].1 && h.quad[1].0 > h.quad[0].0);
    // Helvetica-Bold H is 722/1000 wide.
    assert!((h.quad[1].0 - h.quad[0].0 - 7.22).abs() < 1e-9);
    let font = &t.fonts[h.font];
    assert_eq!(&*font.name, "Helvetica-Bold");
    assert!(font.style.bold && !font.style.italic);
    // The space came from the TJ gap.
    let space = &line.chars[5];
    assert!(space.c == ' ' && space.synthetic);
}

#[test]
fn page_index_out_of_range() {
    let d = doc("", "", &[]);
    let e = d.page_text(1, &TextOptions::default()).unwrap_err();
    assert_eq!(e.kind, ErrorKind::InvalidArgument);
    assert_eq!(text(&d).text(), "");
}

#[test]
fn pieces_of_a_line_drawn_out_of_order_join() {
    let d = doc(
        "",
        "BT /F1 10 Tf 1 0 0 1 47.5 150 Tm (world) Tj 1 0 0 1 20 150 Tm (Hello) Tj ET",
        &[],
    );
    assert_eq!(text(&d).text(), "Hello world\n\n");
}

#[test]
fn columns_read_left_then_right() {
    // The right column is drawn first.
    let d = doc(
        "",
        "BT /F1 10 Tf \
         1 0 0 1 160 150 Tm (Right one) Tj 0 -12 Td (Right two) Tj \
         1 0 0 1 20 150 Tm (Left one) Tj 0 -12 Td (Left two) Tj \
         1 0 0 1 20 180 Tm (Title) Tj ET",
        &[],
    );
    let t = text(&d);
    assert_eq!(
        lines(&t),
        ["Title", "Left one", "Left two", "Right one", "Right two"]
    );
    let opts = TextOptions {
        reading_order: false,
        ..TextOptions::default()
    };
    let raw = d.page_text(0, &opts).unwrap();
    assert_eq!(lines(&raw)[0], "Right one");
}

#[test]
fn table_rows_read_across() {
    // Single-line cells: rows, not columns.
    let d = doc(
        "",
        "BT /F1 10 Tf \
         1 0 0 1 20 150 Tm (Name) Tj 1 0 0 1 120 150 Tm (Value) Tj \
         1 0 0 1 20 130 Tm (Alpha) Tj 1 0 0 1 120 130 Tm (1) Tj ET",
        &[],
    );
    assert_eq!(text(&d).text(), "Name Value\nAlpha 1\n\n");
}

#[test]
fn fake_bold_is_kept_once() {
    let content = "BT /F1 10 Tf 20 150 Td (Bold) Tj ET BT /F1 10 Tf 20.3 150.2 Td (Bold) Tj ET";
    let d = doc("", content, &[]);
    assert_eq!(text(&d).text(), "Bold\n\n");
    let opts = TextOptions {
        dedupe: false,
        ..TextOptions::default()
    };
    let all: usize = d
        .page_text(0, &opts)
        .unwrap()
        .lines()
        .map(|l| l.chars.len())
        .sum();
    assert_eq!(all, 8);
}

#[test]
fn actual_text_replaces_glyphs() {
    let d = doc(
        "/Resources <</Font <</F1 5 0 R>> /Properties <</P1 <</ActualText <FEFF00460069>>>>>>>",
        "BT /F1 10 Tf 20 150 Td /Span <</ActualText (Ab)>> BDC (XY) Tj EMC ( and ) Tj \
         /Span /P1 BDC (Z) Tj EMC ET",
        &[],
    );
    let t = text(&d);
    assert_eq!(t.text(), "Ab and Fi\n\n");
    // The replacement spans the glyphs it covers, split per character.
    let l = &t.blocks[0].lines[0];
    assert!((l.chars[0].quad[0].0 - 20.0).abs() < 1e-9);
    assert!(l.chars[1].quad[1].0 > l.chars[0].quad[1].0);
}

#[test]
fn ligatures_spelled_out_unless_kept() {
    let font = "<</Type /Font /Subtype /Type1 /BaseFont /Times-Roman \
                /Encoding <</Differences [1 /fi /ffl]>>>>";
    let d = doc(
        "/Resources <</Font <</F2 6 0 R>>>>",
        "BT /F2 10 Tf 20 150 Td (\\001nd wa\\002e) Tj ET",
        &[font.to_string()],
    );
    let t = text(&d);
    assert_eq!(t.text(), "find waffle\n\n");
    // The two characters of "fi" share the ligature's box.
    let l = &t.blocks[0].lines[0];
    assert!((l.chars[0].quad[1].0 - l.chars[1].quad[0].0).abs() < 1e-9);
    let keep = TextOptions {
        ligatures: true,
        ..TextOptions::default()
    };
    assert_eq!(
        d.page_text(0, &keep).unwrap().text(),
        "\u{FB01}nd wa\u{FB04}e\n\n"
    );
}

#[test]
fn accents_attach_to_their_letter() {
    // TeX's \tilde{a}: a raised tilde over an a.
    let font = "<</Type /Font /Subtype /Type1 /BaseFont /Times-Roman \
                /Encoding <</Differences [1 /tilde]>>>>";
    let d = doc(
        "/Resources <</Font <</F2 6 0 R>>>>",
        "BT /F2 10 Tf 1 0 0 1 21 154 Tm (\\001) Tj 1 0 0 1 20 150 Tm (a) Tj ( b) Tj ET",
        &[font.to_string()],
    );
    assert_eq!(text(&d).text(), "a\u{303} b\n\n");
}

#[test]
fn rotated_page_and_text() {
    // /Rotate 90: upright user-space text runs down the displayed page.
    let d = doc("/Rotate 90", "BT /F1 10 Tf 20 150 Td (Down) Tj ET", &[]);
    let t = text(&d);
    assert_eq!((t.width, t.height), (200.0, 300.0));
    assert_eq!(t.text(), "Down\n\n");
    let l = &t.blocks[0].lines[0];
    assert!(l.dir.0.abs() < 1e-9 && (l.dir.1 - 1.0).abs() < 1e-9);
    // Text rotated by its matrix.
    let d = doc("", "BT /F1 10 Tf 0 1 -1 0 150 20 Tm (Up) Tj ET", &[]);
    let l = &text(&d).blocks[0].lines[0];
    assert_eq!(l.text(), "Up");
    assert!(l.dir.0.abs() < 1e-9 && (l.dir.1 + 1.0).abs() < 1e-9);
}

#[test]
fn vertical_writing_reads_columns_right_to_left() {
    let cmap = stream(
        "",
        "/CIDInit /ProcSet findresource begin 12 dict begin begincmap \
         1 begincodespacerange <0000> <FFFF> endcodespacerange \
         1 beginbfrange <0001> <0004> <4E00> endbfrange endcmap end end",
    );
    let d = doc(
        "/Resources <</Font <</F2 6 0 R>>>>",
        "BT /F2 10 Tf 1 0 0 1 50 150 Tm <00030004> Tj 1 0 0 1 100 150 Tm <00010002> Tj ET",
        &[
            "<</Type /Font /Subtype /Type0 /BaseFont /Test-V /Encoding /Identity-V \
             /DescendantFonts [7 0 R] /ToUnicode 8 0 R>>"
                .to_string(),
            "<</Type /Font /Subtype /CIDFontType0 /BaseFont /Test \
             /CIDSystemInfo <</Registry (Adobe) /Ordering (Identity) /Supplement 0>> \
             /FontDescriptor 9 0 R /DW 1000>>"
                .to_string(),
            cmap,
            "<</Type /FontDescriptor /FontName /Test /Flags 4 /FontBBox [0 -120 1000 880] \
             /ItalicAngle 0 /Ascent 880 /Descent -120 /CapHeight 700 /StemV 80>>"
                .to_string(),
        ],
    );
    let t = text(&d);
    let ls = lines(&t);
    assert_eq!(ls, ["\u{4E00}\u{4E01}", "\u{4E02}\u{4E03}"]);
    let l = t.lines().next().unwrap();
    assert!(l.vertical && (l.dir.1 - 1.0).abs() < 1e-9);
}

#[test]
fn invisible_text_is_extracted_and_off_page_text_is_not() {
    let d = doc(
        "",
        "BT /F1 10 Tf 3 Tr 20 150 Td (Hidden) Tj 0 Tr 1 0 0 1 400 150 Tm (Gone) Tj ET",
        &[],
    );
    assert_eq!(text(&d).text(), "Hidden\n\n");
}

#[test]
fn unmapped_codes_fall_back_to_ascii_in_simple_fonts() {
    // Type 3 glyphs with private names: the code is the best guess.
    let font = "<</Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] \
                /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs <</g1 7 0 R>> \
                /Encoding <</Differences [65 /g1 /g1]>> /FirstChar 65 /LastChar 66 \
                /Widths [600 600]>>";
    let d = doc(
        "/Resources <</Font <</F2 6 0 R>>>>",
        "BT /F2 10 Tf 20 150 Td (AB) Tj ET",
        &[font.to_string(), stream("", "600 0 d0")],
    );
    assert_eq!(text(&d).text(), "AB\n\n");
}

#[test]
fn json_has_blocks_lines_spans_and_chars() {
    let font2 = "<</Type /Font /Subtype /Type1 /BaseFont /ABCDEF+Times-Italic>>";
    let d = doc(
        "/Resources <</Font <</F1 5 0 R /F2 6 0 R>>>>",
        "BT /F1 10 Tf 20 150 Td (A \\\"b\\\") Tj /F2 12 Tf 1 0 0 rg (c) Tj ET",
        &[font2.to_string()],
    );
    let t = text(&d);
    let j = t.to_json(false);
    assert!(
        j.starts_with("{\"width\":300,\"height\":200,\"blocks\":[{\"bbox\":["),
        "{j}"
    );
    assert!(j.contains("\"text\":\"A \\\"b\\\"c\""), "{j}");
    assert!(j.contains(
        "{\"font\":\"Helvetica-Bold\",\"bold\":true,\"italic\":false,\"mono\":false,\"serif\":false,\
         \"size\":10,\"color\":\"#000000\",\"text\":\"A \\\"b\\\"\"}"
    ), "{j}");
    assert!(j.contains(
        "{\"font\":\"Times-Italic\",\"bold\":false,\"italic\":true,\"mono\":false,\"serif\":true,\
         \"size\":12,\"color\":\"#ff0000\",\"text\":\"c\"}"
    ), "{j}");
    assert!(!j.contains("\"chars\""));
    let j = t.to_json(true);
    assert!(
        j.contains("\"chars\":[{\"c\":\"A\",\"quad\":[20,52.07,27.22,52.07"),
        "{j}"
    );
    assert!(j.contains("\"origin\":[20,50],\"synthetic\":false}"), "{j}");
}

#[test]
fn search_across_case_lines_and_hyphens() {
    let d = doc(
        "",
        "BT /F1 10 Tf 20 150 Td (The quick brown) Tj 0 -12 Td (fox jumps over an exam-) Tj \
         0 -12 Td (ple of text. Quick!) Tj ET",
        &[],
    );
    let t = text(&d);
    let opts = quire_pdf::SearchOptions::default();
    // Case-insensitive, two hits.
    let hits = t.search("quick", &opts);
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].len(), 1);
    // The first hit's quad spans "quick" on line one: after "The ".
    let q = hits[0][0];
    assert!(
        q[0].0 > 20.0 && q[1].0 > q[0].0 && (q[0].1 - 52.0).abs() < 1.0,
        "{q:?}"
    );
    // Case-sensitive: only "Quick".
    let exact = quire_pdf::SearchOptions {
        case_sensitive: true,
    };
    assert_eq!(t.search("Quick", &exact).len(), 1);
    // Across a line break: one quad per line.
    let across = t.search("brown   FOX", &opts);
    assert_eq!(across.len(), 1);
    assert_eq!(across[0].len(), 2);
    // A hyphen ending a line is optional.
    assert_eq!(t.search("example", &opts).len(), 1);
    assert_eq!(t.search("exam-ple", &opts).len(), 1);
    assert_eq!(t.search("example", &opts)[0].len(), 2);
    // Nothing for an empty query or a miss.
    assert!(t.search("  ", &opts).is_empty());
    assert!(t.search("zebra", &opts).is_empty());
}

#[test]
fn dehyphenated_text_joins_broken_words() {
    let d = doc(
        "",
        "BT /F1 10 Tf 20 150 Td (fox jumps over an exam-) Tj 0 -12 Td (ple of text. See-) Tj \
         0 -12 Td (Also 2020-) Tj 0 -12 Td (now con) Tj /Span <</ActualText <FEFF00AD>>> BDC (-) Tj EMC \
         0 -12 Td (tinue. See x.org/one-) Tj 0 -12 Td (way) Tj ET",
        &[],
    );
    let t = text(&d);
    assert_eq!(
        t.text(),
        "fox jumps over an exam-\nple of text. See-\nAlso 2020-\nnow con\u{AD}\ntinue. See x.org/one-\nway\n\n"
    );
    // Joined: "exam-" + "ple" and the soft hyphen. Kept: a hyphen before a
    // capital, one after a digit, and one in a URL.
    assert_eq!(
        t.text_dehyphenated(),
        "fox jumps over an example of text. See-\nAlso 2020-\nnow continue. See x.org/one-\nway\n\n"
    );
    // The structure is unchanged.
    assert_eq!(t.blocks[0].lines.len(), 6);
}

#[test]
fn html_places_blocks_lines_and_styled_spans() {
    let d = doc(
        "",
        "BT /F1 10 Tf 1 0 0 rg 20 150 Td (a < b & \"c\") Tj ET",
        &[],
    );
    let h = text(&d).to_html();
    assert!(
        h.starts_with(
            "<div class=\"page\" style=\"position:relative;width:300pt;height:200pt\">\n"
        ),
        "{h}"
    );
    assert!(
        h.contains("<div class=\"block\" style=\"position:absolute;left:20pt;"),
        "{h}"
    );
    assert!(h.contains(
        "<span style=\"font-family:'Helvetica-Bold',sans-serif;font-size:10pt;font-weight:bold;color:#ff0000\">a &lt; b &amp; &quot;c&quot;</span>"
    ), "{h}");
    assert!(h.ends_with("</p>\n</div>\n</div>\n"), "{h}");
}

/// A page showing CIDs 1, 2 and 3 in an Identity-H font of collection
/// `ordering`, with `to_unicode` (a CMap body) if given.
fn cid_doc(ordering: &str, to_unicode: Option<&str>, cid_maps: CidMaps) -> Document {
    let tu = if to_unicode.is_some() {
        " /ToUnicode 9 0 R"
    } else {
        ""
    };
    let mut objs = vec![
        "<</Type /Catalog /Pages 2 0 R>>".to_string(),
        "<</Type /Pages /Kids [3 0 R] /Count 1>>".to_string(),
        "<</Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R \
         /Resources <</Font <</F1 5 0 R>>>>>>"
            .to_string(),
        stream("", "BT /F1 10 Tf 20 150 Td <000100020003> Tj ET"),
        format!(
            "<</Type /Font /Subtype /Type0 /BaseFont /Ryumin-Light /Encoding /Identity-H \
             /DescendantFonts [6 0 R]{tu}>>"
        ),
        format!(
            "<</Type /Font /Subtype /CIDFontType0 /BaseFont /Ryumin-Light \
             /CIDSystemInfo <</Registry (Adobe) /Ordering ({ordering}) /Supplement 6>> \
             /FontDescriptor 7 0 R /DW 1000>>"
        ),
        "<</Type /FontDescriptor /FontName /Ryumin-Light /Flags 4 \
         /FontBBox [0 -120 1000 880] /ItalicAngle 0 /Ascent 880 /Descent -120 \
         /CapHeight 700 /StemV 80>>"
            .to_string(),
        "null".to_string(),
    ];
    if let Some(body) = to_unicode {
        objs.push(stream("", body));
    }
    let opts = OpenOptions {
        cid_maps,
        ..OpenOptions::default()
    };
    Document::open(build(&objs), opts).unwrap()
}

const JAPAN1_UCS2: &str = "%!PS-Adobe-3.0 Resource-CMap\n/CIDInit /ProcSet findresource begin \
    12 dict begin begincmap /CIDSystemInfo 3 dict dup begin /Registry (Adobe) def \
    /Ordering (UCS2) def /Supplement 0 def end def /CMapName /Adobe-Japan1-UCS2 def \
    1 begincodespacerange <0000> <FFFF> endcodespacerange \
    1 beginbfrange <0001> <0003> <3042> endbfrange endcmap \
    CMapName currentdict /CMap defineresource pop end end";

#[test]
fn adobe_collections_map_cids_without_to_unicode() {
    let mut maps = CidMaps::new();
    assert_eq!(maps.add(JAPAN1_UCS2.as_bytes()).unwrap(), "Adobe-Japan1");
    assert_eq!(maps.collections(), ["Adobe-Japan1"]);
    // Adding the same collection again replaces it.
    maps.add(JAPAN1_UCS2.as_bytes()).unwrap();
    assert_eq!(maps.collections(), ["Adobe-Japan1"]);

    let none = cid_doc("Japan1", None, CidMaps::new());
    assert_eq!(text(&none).text(), "\u{FFFD}\u{FFFD}\u{FFFD}\n\n");
    let mapped = cid_doc("Japan1", None, maps.clone());
    assert_eq!(text(&mapped).text(), "あぃい\n\n");
    // Another collection's font isn't touched.
    let gb1 = cid_doc("GB1", None, maps.clone());
    assert_eq!(text(&gb1).text(), "\u{FFFD}\u{FFFD}\u{FFFD}\n\n");
    // `/ToUnicode` wins where it maps; the collection fills its gaps.
    let partial = cid_doc(
        "Japan1",
        Some(
            "/CIDInit /ProcSet findresource begin 12 dict begin begincmap \
             1 begincodespacerange <0000> <FFFF> endcodespacerange \
             1 beginbfchar <0002> <0058> endbfchar endcmap end end",
        ),
        maps,
    );
    assert_eq!(text(&partial).text(), "あXい\n\n");
}

#[test]
fn cid_maps_reject_other_cmaps() {
    let mut maps = CidMaps::new();
    for bad in [
        // No /CMapName.
        "begincmap 1 beginbfchar <0001> <0041> endbfchar endcmap",
        // A code → CID CMap, not CID → Unicode.
        "/CMapName /UniJIS-UCS2-H def begincmap 1 begincidrange <0000> <00ff> 1 endcidrange endcmap",
        // Maps nothing.
        "/CMapName /Adobe-Japan1-UCS2 def begincmap endcmap",
        // A name with nothing before -UCS2.
        "/CMapName /-UCS2 def 1 beginbfchar <0001> <0041> endbfchar",
    ] {
        let e = maps.add(bad.as_bytes()).unwrap_err();
        assert_eq!(e.kind, ErrorKind::InvalidArgument, "{bad}");
    }
    assert!(maps.is_empty());
}

#[cfg(feature = "bundled-cmaps")]
#[test]
fn bundled_cmaps_decode_cjk_with_default_open_options() {
    // CIDs 1, 2, 3 in Adobe-Japan1-UCS2 are ' ', '!', '"'.
    let doc = cid_doc("Japan1", None, CidMaps::default());
    assert_eq!(text(&doc).text(), " !\"\n\n");
}

// ---------------------------------------------------------------------
// /ActualText of structure elements (D182).

/// A tagged page whose marked content is `content`. `elems` are the
/// structure elements of MCIDs 0, 1, ... (object 10 on): each is the body
/// of a `/StructElem` dictionary without `/Type`, `/S` and `/P` (its
/// parent is the document element, object 8). Object 7 is a 1 × 1 image.
fn tagged(content: &str, elems: &[&str]) -> Document {
    let ids: Vec<String> = (0..elems.len())
        .map(|i| format!("{} 0 R", 10 + i))
        .collect();
    let mut objs = vec![
        "<</Type /Catalog /Pages 2 0 R /StructTreeRoot 6 0 R>>".to_string(),
        "<</Type /Pages /Kids [3 0 R] /Count 1>>".to_string(),
        "<</Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R \
         /StructParents 0 /Resources <</Font <</F1 5 0 R>> /XObject <</Im0 7 0 R>>>>>>"
            .to_string(),
        stream("", content),
        HELVETICA.to_string(),
        "<</Type /StructTreeRoot /K 8 0 R /ParentTree 9 0 R>>".to_string(),
        stream(
            "/Type /XObject /Subtype /Image /Width 1 /Height 1 \
             /ColorSpace /DeviceGray /BitsPerComponent 8",
            "x",
        ),
        format!(
            "<</Type /StructElem /S /Document /P 6 0 R /K [{}]>>",
            ids.join(" ")
        ),
        format!("<</Type /NumberTree /Nums [0 [{}]]>>", ids.join(" ")),
    ];
    for (i, e) in elems.iter().enumerate() {
        objs.push(format!(
            "<</Type /StructElem /S /Span /P 8 0 R /K {i} {e}>>"
        ));
    }
    Document::open(build(&objs), OpenOptions::default()).unwrap()
}

#[test]
fn struct_actual_text_stands_for_images() {
    // Word draws text it can't set as an image per run, with the text on
    // the structure element: the image boxes touch, yet the runs are words.
    let d = tagged(
        "/Span <</MCID 0>> BDC q 40 0 0 12 20 150 cm /Im0 Do Q EMC \
         /Span <</MCID 1>> BDC q 50 0 0 12 55 150 cm /Im0 Do Q EMC \
         /Span <</MCID 2>> BDC q 50 0 0 12 20 120 cm /Im0 Do Q EMC",
        &[
            "/ActualText (Hello)",
            "/ActualText <FEFF0077006F0072006C0064>",
            "/ActualText (next line)",
        ],
    );
    assert_eq!(text(&d).text(), "Hello world\n\nnext line\n\n");
}

#[test]
fn struct_actual_text_replaces_glyphs_and_ancestors_win() {
    // The paragraph's own text covers all three runs (the outermost element
    // with `/ActualText` wins, and its text comes out once); its
    // `/ParentTree` is a number tree with `/Kids`.
    let objs_content = "BT /F1 10 Tf 20 150 Td /Span <</MCID 0>> BDC (xx) Tj EMC \
         /Span <</MCID 1>> BDC (yy) Tj EMC /Span <</MCID 2>> BDC ( Tail) Tj EMC ET";
    let d = {
        let bytes = build(&[
            "<</Type /Catalog /Pages 2 0 R /StructTreeRoot 6 0 R>>".to_string(),
            "<</Type /Pages /Kids [3 0 R] /Count 1>>".to_string(),
            "<</Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R \
             /StructParents 0 /Resources <</Font <</F1 5 0 R>>>>>>"
                .to_string(),
            stream("", objs_content),
            HELVETICA.to_string(),
            "<</Type /StructTreeRoot /K 8 0 R /ParentTree 9 0 R>>".to_string(),
            "null".to_string(),
            "<</Type /StructElem /S /P /P 6 0 R /ActualText (Whole) /K [10 0 R 11 0 R 12 0 R]>>"
                .to_string(),
            "<</Type /NumberTree /Kids [13 0 R]>>".to_string(),
            "<</Type /StructElem /S /Span /P 8 0 R /ActualText (inner) /K 0>>".to_string(),
            "<</Type /StructElem /S /Span /P 8 0 R /K 1>>".to_string(),
            "<</Type /StructElem /S /Span /P 8 0 R /ActualText (Tail) /K 2>>".to_string(),
            "<</Limits [0 5] /Nums [0 [10 0 R 11 0 R 12 0 R]]>>".to_string(),
        ]);
        Document::open(bytes, OpenOptions::default()).unwrap()
    };
    assert_eq!(text(&d).text(), "Whole\n\n");
}

/// A page showing `content` in a font whose codes A to E map to `maps`.
fn mapped(content: &str, maps: &[u32]) -> Document {
    let body: String = maps
        .iter()
        .enumerate()
        .map(|(i, u)| format!("<{:02X}> <{u:04X}>\n", 0x41 + i))
        .collect();
    let cmap = format!(
        "/CIDInit /ProcSet findresource begin 12 dict begin begincmap \
         1 begincodespacerange <00> <FF> endcodespacerange \
         {} beginbfchar\n{body}endbfchar endcmap end end",
        maps.len()
    );
    let objs = [
        "<</Type /Catalog /Pages 2 0 R>>".to_string(),
        "<</Type /Pages /Kids [3 0 R] /Count 1>>".to_string(),
        "<</Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R \
         /Resources <</Font <</F1 5 0 R>>>>>>"
            .to_string(),
        stream("", content),
        "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica /ToUnicode 6 0 R>>".to_string(),
        stream("", &cmap),
    ];
    Document::open(build(&objs), OpenOptions::default()).unwrap()
}

#[test]
fn hebrew_in_visual_order_reads_in_logical_order() {
    // Glyphs left to right: the word's last letter first.
    let d = mapped(
        "BT /F1 10 Tf 20 150 Td (12 DCBA) Tj ET",
        &[0x5E9, 0x5DC, 0x5D5, 0x5DD],
    );
    assert_eq!(text(&d).text(), "\u{5E9}\u{5DC}\u{5D5}\u{5DD} 12\n\n");
}

#[test]
fn arabic_presentation_forms_become_letters_in_reading_order() {
    // "khadamat" as five joined forms on the page, left to right.
    let d = mapped(
        "BT /F1 10 Tf 20 150 Td (EDCBA) Tj ET",
        &[0xFEA7, 0xFEAA, 0xFEE4, 0xFE8E, 0xFE96],
    );
    // Codes A..E are initial kha, final dal, medial meem, final alef,
    // final teh; shown E D C B A they read right to left as the word.
    assert_eq!(text(&d).text(), "\u{62E}\u{62F}\u{645}\u{627}\u{62A}\n\n");
    // A lam-alef ligature is two letters, lam first.
    let d = mapped("BT /F1 10 Tf 20 150 Td (A) Tj ET", &[0xFEFB]);
    assert_eq!(text(&d).text(), "\u{644}\u{627}\n\n");
}

#[test]
fn left_to_right_text_is_not_reordered() {
    let d = mapped("BT /F1 10 Tf 20 150 Td (ABC 12) Tj ET", &[0x61, 0x62, 0x63]);
    assert_eq!(text(&d).text(), "abc 12\n\n");
}

#[test]
fn right_to_left_glyphs_drawn_in_reading_order_join_into_one_line() {
    // Some producers show a right-to-left word in logical order, moving
    // the pen left after every letter.
    let d = mapped(
        "BT /F1 10 Tf 100 150 Td (A) Tj -6.5 0 Td (B) Tj -6.5 0 Td (C) Tj ET",
        &[0x5E9, 0x5DC, 0x5D5],
    );
    assert_eq!(text(&d).text(), "\u{5E9}\u{5DC}\u{5D5}\n\n");
}

#[test]
fn a_glyph_holding_a_whole_right_to_left_word_keeps_its_order() {
    // One glyph whose `/ToUnicode` text is a whole Hebrew word, already in
    // reading order (as some producers write Arabic and Hebrew words),
    // left of a one-letter word: the line reads right to left, and the
    // glyph's letters keep their order.
    let cmap = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap \
         1 begincodespacerange <00> <FF> endcodespacerange \
         2 beginbfchar\n<41> <05E905DC05D5>\n<43> <05D0>\nendbfchar endcmap end end";
    let objs = [
        "<</Type /Catalog /Pages 2 0 R>>".to_string(),
        "<</Type /Pages /Kids [3 0 R] /Count 1>>".to_string(),
        "<</Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R \
         /Resources <</Font <</F1 5 0 R>>>>>>"
            .to_string(),
        stream("", "BT /F1 10 Tf 20 150 Td (A C) Tj ET"),
        "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica /ToUnicode 6 0 R>>".to_string(),
        stream("", cmap),
    ];
    let d = Document::open(build(&objs), OpenOptions::default()).unwrap();
    assert_eq!(text(&d).text(), "\u{5D0} \u{5E9}\u{5DC}\u{5D5}\n\n");
}

/// The quads of `query`, the same from every way of searching.
fn found(t: &TextPage, query: &str) -> Vec<Vec<Quad>> {
    let opts = SearchOptions::default();
    let hits = t.search(query, &opts);
    assert_eq!(t.search_ignoring_accents(query, &opts), hits, "{query}");
    #[cfg(feature = "pattern-search")]
    {
        let pattern = quire_pdf::TextPattern::new(query, &Default::default()).unwrap();
        assert_eq!(t.search_pattern(&pattern), hits, "{query}");
    }
    hits
}

/// Where a quad starts and ends along `line`.
fn reach(line: &TextLine, q: &Quad) -> (f64, f64) {
    let along = q.map(|p| p.0 * line.dir.0 + p.1 * line.dir.1);
    (
        along.into_iter().fold(f64::INFINITY, f64::min),
        along.into_iter().fold(f64::NEG_INFINITY, f64::max),
    )
}

/// Search every substring of the page's one line, and check that each
/// match's quads run forward along it and hold the centres of its
/// characters and of no others. Returns how many matches had 1, 2 and 3.
fn check_every_match(t: &TextPage) -> [usize; 3] {
    let line = t.lines().next().unwrap();
    let chars: Vec<char> = line.chars.iter().map(|c| c.c).collect();
    let mut counts = [0; 3];
    let mut queries = std::collections::BTreeSet::new();
    for first in 0..chars.len() {
        for last in first..chars.len() {
            if chars[first] != ' ' && chars[last] != ' ' {
                queries.insert(chars[first..=last].to_vec());
            }
        }
    }
    for needle in queries {
        let query: String = needle.iter().collect();
        let hits = found(t, &query);
        let mut starts = Vec::new();
        let mut i = 0;
        while i + needle.len() <= chars.len() {
            if chars[i..i + needle.len()] == needle[..] {
                starts.push(i);
                i += needle.len();
            } else {
                i += 1;
            }
        }
        assert_eq!(hits.len(), starts.len(), "{chars:?} {query:?}");
        for (quads, first) in hits.iter().zip(starts) {
            counts[quads.len() - 1] += 1;
            for q in quads {
                let along = |i: usize| q[i].0 * line.dir.0 + q[i].1 * line.dir.1;
                assert!(along(1) > along(0) && along(2) > along(3), "{query:?}");
            }
            for (i, c) in line.chars.iter().enumerate() {
                let (lo, hi) = reach(line, &c.quad);
                let mid = (lo + hi) / 2.0;
                let inside = quads.iter().any(|q| {
                    let (lo, hi) = reach(line, q);
                    lo <= mid && mid <= hi
                });
                let matched = (first..first + needle.len()).contains(&i);
                assert_eq!(inside, matched, "{chars:?} {query:?} {i} {quads:?}");
            }
        }
    }
    counts
}

/// The one quad of the one match of `query`, as `(left, right)`.
fn across(t: &TextPage, query: &str) -> (f64, f64) {
    let hits = found(t, query);
    assert_eq!((hits.len(), hits[0].len()), (1, 1), "{query}");
    let q = hits[0][0];
    assert_eq!((q[0].0, q[1].0), (q[3].0, q[2].0));
    (q[0].0, q[1].0)
}

#[test]
fn right_to_left_search_quads_cover_the_matched_letters() {
    // Shin lamed vav final-mem, drawn last letter first.
    let d = mapped(
        "BT /F1 10 Tf 20 150 Td (DCBA) Tj ET",
        &[0x5E9, 0x5DC, 0x5D5, 0x5DD],
    );
    let t = text(&d);
    let chars = &t.blocks[0].lines[0].chars;
    let whole = across(&t, "\u{5E9}\u{5DC}\u{5D5}\u{5DD}");
    assert_eq!(whole, (20.0, chars[0].quad[1].0));
    assert!(whole.0 < whole.1);
    // The two letters in the middle.
    let middle = across(&t, "\u{5DC}\u{5D5}");
    assert_eq!(middle, (chars[2].quad[0].0, chars[1].quad[1].0));
    check_every_match(&t);

    // Two words matched together are one quad.
    let d = mapped(
        "BT /F1 10 Tf 20 150 Td (BA DC) Tj ET",
        &[0x5D0, 0x5D1, 0x5D2, 0x5D3],
    );
    let t = text(&d);
    assert_eq!(t.text(), "\u{5D2}\u{5D3} \u{5D0}\u{5D1}\n\n");
    let both = across(&t, "\u{5D2}\u{5D3} \u{5D0}\u{5D1}");
    assert_eq!(both.0, 20.0);
    check_every_match(&t);
}

#[test]
fn a_match_across_directions_has_a_quad_for_each_part() {
    // A left-to-right line: "latinword", then two Hebrew words, the second
    // in reading order drawn first.
    let d = mapped(
        "BT /F1 10 Tf 20 150 Td (latinword BA DC) Tj ET",
        &[0x5D0, 0x5D1, 0x5D2, 0x5D3],
    );
    let t = text(&d);
    assert_eq!(t.text(), "latinword \u{5D2}\u{5D3} \u{5D0}\u{5D1}\n\n");
    let hits = found(&t, "latinword \u{5D2}\u{5D3}");
    assert_eq!((hits.len(), hits[0].len()), (1, 2));
    // The Latin part first, and the other Hebrew word between the two.
    let chars = &t.blocks[0].lines[0].chars;
    assert_eq!(hits[0][0][0], chars[0].quad[0]);
    assert!(hits[0][0][1].0 <= chars[14].quad[0].0);
    assert!(hits[0][1][0].0 >= chars[13].quad[1].0);
    assert!(check_every_match(&t)[1] > 0);
}

#[test]
fn rotated_right_to_left_text_has_its_quads_along_the_line() {
    let d = mapped(
        "BT /F1 10 Tf 0 1 -1 0 100 50 Tm (DCBA) Tj ET",
        &[0x5E9, 0x5DC, 0x5D5, 0x5DD],
    );
    let t = text(&d);
    assert_eq!(t.blocks[0].lines[0].dir, (0.0, -1.0));
    let q = found(&t, "\u{5E9}\u{5DC}\u{5D5}\u{5DD}")[0][0];
    // It runs up the page.
    assert!(q[0].1 > q[1].1 && (q[0].1 - 150.0).abs() < 1e-9, "{q:?}");
    assert_eq!(check_every_match(&t)[1..], [0, 0]);
}

#[test]
fn arabic_presentation_forms_have_search_quads_on_their_letters() {
    // Teh, alef, meem, a lam-alef ligature, kha: read from the right.
    let d = mapped(
        "BT /F1 10 Tf 20 150 Td (EDCBA) Tj ET",
        &[0xFEA7, 0xFEFB, 0xFEE4, 0xFE8E, 0xFE96],
    );
    let t = text(&d);
    assert_eq!(t.text(), "\u{62E}\u{644}\u{627}\u{645}\u{627}\u{62A}\n\n");
    let chars = &t.blocks[0].lines[0].chars;
    let ligature = across(&t, "\u{644}\u{627}");
    assert_eq!(ligature, (chars[2].quad[0].0, chars[1].quad[1].0));
    // The ligature's lam is its right half, next to the letter before it.
    let lam = across(&t, "\u{62E}\u{644}");
    assert_eq!(lam, (chars[1].quad[0].0, chars[0].quad[1].0));
    assert_eq!(chars[2].quad[1], chars[1].quad[0]);
    assert_eq!(check_every_match(&t)[1..], [0, 0]);
}

#[test]
fn a_point_on_the_last_letter_does_not_split_its_quad() {
    // A qamats over the word's last letter, the leftmost: wider than the
    // letter and starting before it, so its centre is right of the letter's.
    let d = mapped(
        "BT /F1 10 Tf 160 Tz 1 0 0 1 19 150 Tm (E) Tj 100 Tz 1 0 0 1 20 150 Tm (DCBA) Tj ET",
        &[0x5E9, 0x5DC, 0x5D5, 0x5DD, 0x5B8],
    );
    let t = text(&d);
    assert_eq!(t.text(), "\u{5E9}\u{5DC}\u{5D5}\u{5DD}\u{5B8}\n\n");
    let chars = &t.blocks[0].lines[0].chars;
    assert_eq!(chars[4].c, '\u{5B8}');
    assert_eq!(chars[4].quad, chars[3].quad);
    let word = across(&t, "\u{5E9}\u{5DC}\u{5D5}\u{5DD}");
    assert_eq!(word, (20.0, chars[0].quad[1].0));
    let end = across(&t, "\u{5D5}\u{5DD}");
    assert_eq!(end, (20.0, chars[2].quad[1].0));
}

/// Content drawing `code` at `x`.
fn at(code: char, x: f64) -> String {
    format!("1 0 0 1 {x} 150 Tm ({code}) Tj")
}

/// Content drawing `code` at `x` with next to no width, as Word draws a
/// point. (Text shown at `0 Tz` isn't extracted.)
fn flat(code: char, x: f64) -> String {
    format!(".001 Tz {} 100 Tz", at(code, x))
}

/// The text of a page drawing `parts`, in the font of [`mapped`].
fn drawn(parts: &[String], maps: &[u32]) -> TextPage {
    let content = format!("BT /F1 10 Tf {} ET", parts.join(" "));
    text(&mapped(&content, maps))
}

/// How wide the box of `t`'s first `c` is.
fn width(t: &TextPage, c: char) -> f64 {
    let q = t.lines().flat_map(|l| &l.chars).find(|x| x.c == c);
    let q = q.unwrap().quad;
    q[1].0 - q[0].0
}

#[test]
fn points_drawn_over_letters_join_them() {
    // Mem, lamed, final kaf, drawn last letter first, each letter after a
    // zero-width point at its middle.
    let maps = [0x5DE, 0x5DC, 0x5DA, 0x5B6, 0x5B0];
    let t = drawn(
        &[
            flat('E', 23.6),
            at('C', 20.0),
            flat('D', 30.5),
            at('B', 27.22),
            flat('D', 37.2),
            at('A', 33.89),
        ],
        &maps,
    );
    let word = "\u{5DE}\u{5B6}\u{5DC}\u{5B6}\u{5DA}\u{5B0}";
    assert_eq!(t.text(), format!("{word}\n\n"));
    let chars = &t.blocks[0].lines[0].chars;
    assert_eq!(across(&t, word), (20.0, chars[0].quad[1].0));
    let opts = SearchOptions::default();
    assert_eq!(
        t.search_ignoring_accents("\u{5DE}\u{5DC}\u{5DA}", &opts),
        t.search(word, &opts)
    );
    // Over no letter, a point stays by itself, with no width.
    let t = drawn(&[at('A', 20.0), flat('D', 100.0)], &maps);
    assert!(width(&t, '\u{5B6}') < 0.001);
}

#[test]
fn points_on_one_letter_drawn_before_it_come_out_last_first() {
    // Qamats, then dagesh, then their bet.
    let t = drawn(
        &[flat('B', 23.3), flat('C', 23.3), at('A', 20.0)],
        &[0x5D1, 0x5B8, 0x5BC],
    );
    assert_eq!(t.text(), "\u{5D1}\u{5BC}\u{5B8}\n\n");
}

#[test]
fn a_point_between_two_letters_is_the_next_ones() {
    // Lamed, a qamats at the edge, shin: the shin's, on the right.
    let t = drawn(
        &[at('B', 20.0), flat('C', 26.67), at('A', 26.67)],
        &[0x5E9, 0x5DC, 0x5B8],
    );
    assert_eq!(t.text(), "\u{5E9}\u{5B8}\u{5DC}\n\n");
}

#[test]
fn a_point_drawn_after_its_letter_joins_it() {
    let t = drawn(
        &[at('B', 20.0), at('A', 26.67), flat('C', 30.0)],
        &[0x5E9, 0x5DC, 0x5B8],
    );
    assert_eq!(t.text(), "\u{5E9}\u{5B8}\u{5DC}\n\n");
}

#[test]
fn arabic_vowel_marks_drawn_over_letters_join_them() {
    // Meem with a fatha, dal with a shadda and a fatha.
    let t = drawn(
        &[
            flat('C', 23.3),
            flat('D', 23.3),
            at('B', 20.0),
            flat('C', 30.0),
            at('A', 26.67),
        ],
        &[0x645, 0x62F, 0x64E, 0x651],
    );
    let word = "\u{645}\u{64E}\u{62F}\u{651}\u{64E}";
    assert_eq!(t.text(), format!("{word}\n\n"));
    let chars = &t.blocks[0].lines[0].chars;
    assert_eq!(across(&t, word), (20.0, chars[0].quad[1].0));
    let opts = SearchOptions::default();
    assert_eq!(
        t.search_ignoring_accents("\u{645}\u{62F}", &opts),
        t.search(word, &opts)
    );
}

#[test]
fn a_space_without_width_inside_a_letter_is_dropped() {
    // Code D is a space. Without width, one is in the middle of the b and
    // one at the edge of b and c; the last has a width, though the a after
    // it starts inside its box.
    let t = drawn(
        &[
            at('A', 20.0),
            flat('D', 30.0),
            at('B', 26.67),
            flat('D', 33.34),
            at('C', 33.34),
            at('D', 40.56),
            at('A', 42.0),
        ],
        &[0x61, 0x62, 0x63, 0x20],
    );
    assert_eq!(t.text(), "ab c a\n\n");
    let spaces: Vec<_> = t.blocks[0].lines[0]
        .chars
        .iter()
        .filter(|c| c.c == ' ')
        .map(|c| (c.synthetic, c.quad[1].0 - c.quad[0].0 > 0.001))
        .collect();
    assert_eq!(spaces, [(false, false), (false, true)]);
}

#[test]
fn search_quads_on_random_mixed_lines_cover_only_the_match() {
    // Hebrew and Latin letters and spaces; no digits.
    let mut seed = 1u64;
    let mut pick = |n: usize| {
        seed = seed * 48271 % 2_147_483_647;
        (seed % n as u64) as usize
    };
    let mut counts = [0; 3];
    for _ in 0..150 {
        let mut line = String::new();
        for _ in 0..2 + pick(5) {
            let letters = [['A', 'B', 'C', 'D', 'E'], ['a', 'b', 'c', 'd', 'e']][pick(2)];
            if !line.is_empty() && pick(3) > 0 {
                line.push(' ');
            }
            line.extend((0..1 + pick(3)).map(|_| letters[pick(5)]));
        }
        let d = mapped(
            &format!("BT /F1 10 Tf 20 150 Td ({line}) Tj ET"),
            &[0x5D0, 0x5D1, 0x5D2, 0x5D3, 0x5D4],
        );
        for (sum, n) in counts.iter_mut().zip(check_every_match(&text(&d))) {
            *sum += n;
        }
    }
    assert!(counts.iter().all(|&n| n > 20), "{counts:?}");
}

#[test]
fn struct_actual_text_survives_a_resize() {
    // Resizing moves the page's content into a form XObject without
    // `/StructParents`; its MCIDs still belong to the page.
    let mut d = tagged(
        "/Span <</MCID 0>> BDC q 40 0 0 12 20 150 cm /Im0 Do Q EMC \
         /Span <</MCID 1>> BDC q 50 0 0 12 55 150 cm /Im0 Do Q EMC",
        &["/ActualText (Hello)", "/ActualText (world)"],
    );
    assert_eq!(text(&d).text(), "Hello world\n\n");
    d.resize_pages(&[0], quire_pdf::Resize::Scale(0.5)).unwrap();
    let saved = d.save(&quire_pdf::SaveOptions::default()).unwrap();
    let d = Document::open(saved, OpenOptions::default()).unwrap();
    assert_eq!(text(&d).text(), "Hello world\n\n");
}

#[test]
fn embedded_cmap_stream_encoding_without_tounicode() {
    // Type 0 font whose /Encoding is an embedded CMap stream mapping
    // 1-byte and 2-byte codes to Adobe-Japan1 CIDs, with no /ToUnicode.
    // In Adobe-Japan1: CID 34 = 'A', CID 66 = 'a', CID 843 = 'あ' (U+3042).
    let cmap = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap \
        /CMapName /Custom-JP-H def \
        2 begincodespacerange <00> <7F> <8140> <9FFC> endcodespacerange \
        2 begincidchar <41> 34 <82A0> 843 endcidchar \
        1 begincidrange <61> <63> 66 endcidrange \
        endcmap end end";
    let objs = [
        "<</Type /Catalog /Pages 2 0 R>>".to_string(),
        "<</Type /Pages /Kids [3 0 R] /Count 1>>".to_string(),
        "<</Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R \
         /Resources <</Font <</F1 5 0 R>>>>>>"
            .to_string(),
        stream("", "BT /F1 12 Tf 20 150 Td <41616282A0> Tj ET"),
        "<</Type /Font /Subtype /Type0 /BaseFont /KozMinPr6N-Regular \
         /Encoding 6 0 R /DescendantFonts [7 0 R]>>"
            .to_string(),
        stream("", cmap),
        "<</Type /Font /Subtype /CIDFontType0 /BaseFont /KozMinPr6N-Regular \
         /CIDSystemInfo <</Registry (Adobe) /Ordering (Japan1) /Supplement 6>>>>"
            .to_string(),
    ];
    let d = Document::open(build(&objs), OpenOptions::default()).unwrap();
    assert_eq!(text(&d).text(), "Aab\u{3042}\n\n");
}

#[test]
fn predefined_non_ucs2_cjk_cmaps_via_cid_maps() {
    // Register code -> CID CMaps for 90ms-RKSJ-H, GBK-EUC-H, and KSCms-UHC-H
    // through CidMaps::add and extract text from Type 0 fonts without /ToUnicode.
    let mut cmaps = quire_pdf::CidMaps::default();
    let sjis_name = cmaps
        .add_encoding(
            b"/CMapName /90ms-RKSJ-H def \
              2 begincodespacerange <00> <80> <8140> <9FFC> endcodespacerange \
              2 begincidchar <41> 34 <82A0> 843 endcidchar",
        )
        .unwrap();
    assert_eq!(sjis_name, "90ms-RKSJ-H");
    let gbk_name = cmaps
        .add_encoding(
            b"/CMapName /GBK-EUC-H def \
              2 begincodespacerange <00> <80> <8140> <FEFE> endcodespacerange \
              1 begincidchar <D6D0> 4612 endcidchar",
        )
        .unwrap();
    assert_eq!(gbk_name, "GBK-EUC-H");
    let uhc_name = cmaps
        .add_encoding(
            b"/CMapName /KSCms-UHC-H def \
              2 begincodespacerange <00> <80> <8141> <FEFE> endcodespacerange \
              1 begincidchar <B0A1> 1543 endcidchar",
        )
        .unwrap();
    assert_eq!(uhc_name, "KSCms-UHC-H");

    let run = |enc: &str, ordering: &str, hex: &str| {
        let objs = [
            "<</Type /Catalog /Pages 2 0 R>>".to_string(),
            "<</Type /Pages /Kids [3 0 R] /Count 1>>".to_string(),
            "<</Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R \
             /Resources <</Font <</F1 5 0 R>>>>>>"
                .to_string(),
            stream("", &format!("BT /F1 12 Tf 20 150 Td <{hex}> Tj ET")),
            format!(
                "<</Type /Font /Subtype /Type0 /BaseFont /CJK \
                 /Encoding /{enc} /DescendantFonts [6 0 R]>>"
            ),
            format!(
                "<</Type /Font /Subtype /CIDFontType0 /BaseFont /CJK \
                 /CIDSystemInfo <</Registry (Adobe) /Ordering ({ordering}) /Supplement 0>>>>"
            ),
        ];
        let opts = OpenOptions {
            cid_maps: cmaps.clone(),
            ..OpenOptions::default()
        };
        let d = Document::open(build(&objs), opts).unwrap();
        text(&d).text()
    };

    assert_eq!(run("90ms-RKSJ-H", "Japan1", "4182A0"), "A\u{3042}\n\n");
    assert_eq!(run("GBK-EUC-H", "GB1", "D6D0"), "\u{62FD}\n\n");
    assert_eq!(run("KSCms-UHC-H", "Korea1", "B0A1"), "댔\n\n");
}

/// A page showing `<hex>` in a Type 0 font that names the predefined CMap
/// `enc` and has no `/ToUnicode`, opened with the default options.
#[cfg(feature = "bundled-cmaps")]
fn predefined_text(enc: &str, ordering: &str, hex: &str) -> String {
    let objs = [
        "<</Type /Catalog /Pages 2 0 R>>".to_string(),
        "<</Type /Pages /Kids [3 0 R] /Count 1>>".to_string(),
        "<</Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R \
         /Resources <</Font <</F1 5 0 R>>>>>>"
            .to_string(),
        stream("", &format!("BT /F1 12 Tf 20 150 Td <{hex}> Tj ET")),
        format!(
            "<</Type /Font /Subtype /Type0 /BaseFont /CJK \
             /Encoding /{enc} /DescendantFonts [6 0 R]>>"
        ),
        format!(
            "<</Type /Font /Subtype /CIDFontType0 /BaseFont /CJK \
             /CIDSystemInfo <</Registry (Adobe) /Ordering ({ordering}) /Supplement 0>>>>"
        ),
    ];
    let d = Document::open(build(&objs), OpenOptions::default()).unwrap();
    lines(&text(&d)).concat()
}

#[cfg(feature = "bundled-cmaps")]
#[test]
fn bundled_predefined_cmaps_decode_each_encoding_family() {
    // The codes are the text in the legacy encoding (Python's cp932, euc_jp,
    // gbk, gb18030, big5, cp949 and euc_kr codecs, unless noted).
    for (enc, ordering, hex, want) in [
        ("90ms-RKSJ-H", "Japan1", "93FA967B8CEA41B1", "日本語Aｱ"),
        ("90msp-RKSJ-H", "Japan1", "93FA967B8CEA41", "日本語A"),
        ("83pv-RKSJ-H", "Japan1", "93FA967B", "日本"),
        ("90pv-RKSJ-H", "Japan1", "93FA967B", "日本"),
        ("Add-RKSJ-H", "Japan1", "93FA967B", "日本"),
        ("Ext-RKSJ-H", "Japan1", "93FA967B", "日本"),
        ("EUC-H", "Japan1", "C6FCCBDCB8EC41", "日本語A"),
        // JIS X 0208 row and cell bytes: EUC without the high bits.
        ("H", "Japan1", "34413B7A", "漢字"),
        ("GB-EUC-H", "GB1", "BABAD7D6", "汉字"),
        ("GBpc-EUC-H", "GB1", "BABAD7D6", "汉字"),
        ("GBK-EUC-H", "GB1", "D6D0CEC441", "中文A"),
        ("GBKp-EUC-H", "GB1", "E94641", "镕A"),
        // With one of GB 18030's four-byte codes.
        ("GBK2K-H", "GB1", "D6D08139EE3941", "中㐀A"),
        ("B5pc-H", "CNS1", "A4A4A4E541", "中文A"),
        ("ETen-B5-H", "CNS1", "A4A4A4E541", "中文A"),
        ("ETenms-B5-H", "CNS1", "A4A4A4E541", "中文A"),
        ("HKscs-B5-H", "CNS1", "A4A49DF5", "中嗰"),
        // EUC-TW (CNS 11643 plane 1), from the `iconv` command.
        ("CNS-EUC-H", "CNS1", "C4E3C5C641", "中文A"),
        ("KSC-EUC-H", "Korea1", "C7D1B1DB41", "한글A"),
        ("KSCpc-EUC-H", "Korea1", "C7D1B1DB41", "한글A"),
        // Unified Hangul Code adds syllables such as 똠 to EUC-KR.
        ("KSCms-UHC-H", "Korea1", "C7D1B1DB8C6341", "한글똠A"),
        ("KSCms-UHC-HW-H", "Korea1", "C7D1B1DB8C6341", "한글똠A"),
        // Vertical CMaps take most codes from their horizontal parent
        // (`usecmap`); 「 and 」 have vertical glyphs of their own.
        ("90ms-RKSJ-V", "Japan1", "817593FA8176", "「日」"),
    ] {
        assert_eq!(predefined_text(enc, ordering, hex), want, "{enc}");
    }
    // Spaces are U+0020, where Adobe's map has U+2002 for the half-width
    // space. Control codes are notdef (§9.7.6.3): they all take one CID,
    // that space, rather than counting up from it into letters.
    for (enc, ordering) in [
        ("90ms-RKSJ-H", "Japan1"),
        ("GBKp-EUC-H", "GB1"),
        ("CNS-EUC-H", "CNS1"),
        ("KSCms-UHC-H", "Korea1"),
    ] {
        assert_eq!(
            predefined_text(enc, ordering, "4120420D43"),
            "A B C",
            "{enc}"
        );
    }
}

#[test]
fn predefined_utf8_and_single_byte_rksj_without_external_cmaps() {
    let build_type0 = |enc: &str, hex: &str| {
        let objs = [
            "<</Type /Catalog /Pages 2 0 R>>".to_string(),
            "<</Type /Pages /Kids [3 0 R] /Count 1>>".to_string(),
            "<</Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R \
             /Resources <</Font <</F1 5 0 R>>>>>>"
                .to_string(),
            stream("", &format!("BT /F1 12 Tf 20 150 Td <{hex}> Tj ET")),
            format!(
                "<</Type /Font /Subtype /Type0 /BaseFont /CJK \
                 /Encoding /{enc} /DescendantFonts [6 0 R]>>"
            ),
            "<</Type /Font /Subtype /CIDFontType0 /BaseFont /CJK \
             /CIDSystemInfo <</Registry (Adobe) /Ordering (Japan1) /Supplement 6>>>>"
                .to_string(),
        ];
        let opts = OpenOptions {
            cid_maps: quire_pdf::CidMaps::new(),
            ..OpenOptions::default()
        };
        let d = Document::open(build(&objs), opts).unwrap();
        text(&d).text()
    };

    // UniJIS-UTF8-H: "Hi" + "あ" (E3 81 82)
    assert_eq!(build_type0("UniJIS-UTF8-H", "4869E38182"), "Hi\u{3042}\n\n");
    // 90ms-RKSJ-H without external CMap: ASCII + half-width katakana 0xB1 ('ｱ' U+FF71)
    assert_eq!(build_type0("90ms-RKSJ-H", "41B1"), "A\u{FF71}\n\n");
}

/// Two pages that show text with the same font object, and a direct font
/// dictionary on a third (D202).
fn shared_font_doc() -> Document {
    let objs = [
        "<</Type /Catalog /Pages 2 0 R>>".to_string(),
        "<</Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3>>".to_string(),
        "<</Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 6 0 R \
         /Resources <</Font <</F1 9 0 R>>>>>>"
            .to_string(),
        "<</Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 7 0 R \
         /Resources <</Font <</F1 9 0 R>>>>>>"
            .to_string(),
        "<</Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 8 0 R \
         /Resources <</Font <</F1 <</Type /Font /Subtype /Type1 /BaseFont /Helvetica>> \
         /F2 <</Type /Font /Subtype /Type1 /BaseFont /Helvetica \
         /Encoding <</Differences [65 /B]>>>>>>>>>>"
            .to_string(),
        stream("", "BT /F1 10 Tf 20 150 Td (ABA) Tj ET"),
        stream(
            "",
            "BT /F1 10 Tf 20 150 Td [(A) -300 (B)] TJ 0 -14 Td (AA) Tj ET",
        ),
        stream(
            "",
            "BT /F1 10 Tf 20 150 Td (AB) Tj /F2 10 Tf 0 -14 Td (AB) Tj /F1 10 Tf (AB) Tj ET",
        ),
        "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding <</Differences [65 /C]>>>>"
            .to_string(),
    ];
    Document::open(build(&objs), OpenOptions::default()).unwrap()
}

#[test]
fn a_font_is_read_once_for_every_page_and_string_that_uses_it() {
    let d = shared_font_doc();
    let o = TextOptions::default();
    let page = |i| d.page_text(i, &o).unwrap().text();
    // Page 0 loads font 9; page 1 takes it from the document.
    assert_eq!(page(0), "CBC\n\n");
    assert_eq!(page(1), "C B\nCC\n\n");
    assert_eq!(page(0), "CBC\n\n");
    // Direct dictionaries, one per name, loaded once for the page and each
    // used by several strings: F1 (plain) and F2 (A drawn as B).
    assert_eq!(page(2), "AB\nBBAB\n\n");
}

#[test]
fn an_edited_font_is_read_again() {
    let mut d = shared_font_doc();
    let o = TextOptions::default();
    assert_eq!(d.page_text(0, &o).unwrap().text(), "CBC\n\n");
    let id = quire_pdf::ObjId {
        num: 9,
        generation: 0,
    };
    let name = |n: &str| Object::Name(Name::from(n));
    let mut diff = Dict::new();
    diff.insert(
        Name::from("Differences"),
        Object::Array(vec![Object::Integer(65), name("D")]),
    );
    let mut font = Dict::new();
    font.insert(Name::from("Type"), name("Font"));
    font.insert(Name::from("Subtype"), name("Type1"));
    font.insert(Name::from("BaseFont"), name("Helvetica"));
    font.insert(Name::from("Encoding"), Object::Dict(diff));
    d.set(id, Object::Dict(font));
    assert_eq!(d.page_text(0, &o).unwrap().text(), "DBD\n\n");
    assert_eq!(d.page_text(1, &o).unwrap().text(), "D B\nDD\n\n");
}

#[test]
fn content_in_an_unknown_filter_ends_the_page_with_a_warning() {
    // Content that can't be decoded is no reason to fail a read: what comes
    // before it is the page's text, and the page says what happened (D204).
    let objs = vec![
        "<</Type /Catalog /Pages 2 0 R>>".to_string(),
        "<</Type /Pages /Kids [3 0 R] /Count 1>>".to_string(),
        "<</Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents [4 0 R 6 0 R 7 0 R] \
         /Resources <</Font <</F1 5 0 R>>>>>>"
            .to_string(),
        stream("", "BT /F1 10 Tf 20 150 Td (Before) Tj ET"),
        HELVETICA.to_string(),
        stream("/Filter /XXXDecode", "BT /F1 10 Tf 20 100 Td (Lost) Tj ET"),
        stream("", "BT /F1 10 Tf 20 50 Td (After) Tj ET"),
    ];
    let d = Document::open(build(&objs), OpenOptions::default()).unwrap();
    let t = text(&d);
    assert_eq!(lines(&t), ["Before"]);
    assert!(
        d.warnings()
            .iter()
            .any(|w| w.code.as_str() == "unreadable-object" && w.obj.is_some_and(|o| o.num == 6))
    );
    assert!(!t.search("Before", &SearchOptions::default()).is_empty());
    // Only content that is the whole page's: nothing to read, still no error.
    let only = vec![
        objs[0].clone(),
        objs[1].clone(),
        "<</Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R>>".to_string(),
        stream("/Filter /XXXDecode", "abc"),
    ];
    let d = Document::open(build(&only), OpenOptions::default()).unwrap();
    assert!(text(&d).lines().next().is_none());
}

#[test]
fn text_with_a_negative_font_size_is_not_taken_for_a_copy() {
    // Negative size runs the string backwards over what came before; a
    // letter of it that lands on the same letter is not drawn twice.
    let d = doc(
        "",
        "BT /F1 10 Tf 20 100 Td (oooooooo) Tj /F1 -10 Tf (oooooooo) Tj ET",
        &[],
    );
    let t = text(&d);
    let all: String = lines(&t).concat();
    assert_eq!(all.matches('o').count(), 16, "{:?}", lines(&t));
}
