//! Clean on save (#141): page content sanitized and combined, and resources
//! nothing draws dropped, only where every user of them is known.
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects
)]

use quire_pdf::content::parse;
use quire_pdf::object::{Dict, Object};
use quire_pdf::{Document, ErrorKind, OpenOptions, SaveOptions};

/// A stream object with `dict` entries and `data`.
fn st(dict: &str, data: &str) -> String {
    format!(
        "<< {dict} /Length {} >>\nstream\n{data}\nendstream",
        data.len()
    )
}

/// A document from objects numbered from 1; object 1 is the catalog.
fn build(objs: &[String]) -> Document {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    let size = objs.len() + 1;
    out.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for off in offsets {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
    );
    Document::open(out, OpenOptions::default()).unwrap()
}

fn font(name: &str) -> String {
    format!("<< /Type /Font /Subtype /Type1 /BaseFont /{name} >>")
}

fn save(doc: &Document, trim: bool) -> Document {
    let bytes = doc
        .save(&SaveOptions {
            clean: true,
            trim_vectors: trim,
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

fn cleaned(doc: &Document) -> Document {
    save(doc, false)
}

/// The names in category `cat` of `page`'s resources (inherited included).
fn names(doc: &Document, page: usize, cat: &str) -> Vec<String> {
    let pages = doc.pages().unwrap();
    let res = doc
        .resolve(pages[page].dict.get(b"Resources").unwrap())
        .unwrap();
    names_in(doc, res.as_dict().unwrap(), cat)
}

fn names_in(doc: &Document, res: &Dict, cat: &str) -> Vec<String> {
    let Some(c) = res.get(cat.as_bytes()) else {
        return Vec::new();
    };
    let mut out: Vec<String> = doc
        .resolve(c)
        .unwrap()
        .as_dict()
        .unwrap()
        .iter()
        .map(|(k, _)| String::from_utf8_lossy(k.as_bytes()).into_owned())
        .collect();
    out.sort();
    out
}

fn content(doc: &Document, page: usize) -> String {
    let pages = doc.pages().unwrap();
    let id = pages[page]
        .dict
        .get(b"Contents")
        .unwrap()
        .as_ref_id()
        .unwrap();
    let Object::Stream(s) = doc.get(id).unwrap() else {
        panic!("contents not a stream");
    };
    let data = doc.decoded(s).unwrap();
    String::from_utf8_lossy(&data)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn holds(doc: &Document, base_font: &str) -> bool {
    let bytes = doc
        .save(&SaveOptions {
            xref_stream: false,
            ..SaveOptions::default()
        })
        .unwrap();
    let needle = format!("/BaseFont /{base_font}");
    bytes.windows(needle.len()).any(|w| w == needle.as_bytes())
}

#[test]
fn shared_resources_keep_what_any_page_draws() {
    let doc = build(&[
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources 5 0 R /Contents 6 0 R >>"
            .into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources 5 0 R /Contents 7 0 R >>"
            .into(),
        "<< /Font << /F1 8 0 R /F2 9 0 R /F3 10 0 R >> /ProcSet [/PDF /Text] >>".into(),
        st("", "BT /F1 12 Tf (a) Tj ET"),
        st("", "BT /F2 12 Tf (b) Tj ET"),
        font("Helvetica"),
        font("Times-Roman"),
        font("Courier"),
    ]);
    let out = cleaned(&doc);
    assert_eq!(names(&out, 0, "Font"), ["F1", "F2"]);
    assert_eq!(names(&out, 1, "Font"), ["F1", "F2"]);
    assert!(holds(&out, "Helvetica") && !holds(&out, "Courier"));
    // Other keys stay.
    let pages = out.pages().unwrap();
    let res = out
        .resolve(pages[0].dict.get(b"Resources").unwrap())
        .unwrap();
    assert!(res.as_dict().unwrap().get(b"ProcSet").is_some());
}

#[test]
fn resources_referred_to_elsewhere_are_kept_whole() {
    // The AcroForm's /DR is the same dictionary: its fonts may be used by
    // fields a viewer generates appearances for.
    let doc = build(&[
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [] /DR 4 0 R >> >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources 4 0 R /Contents 5 0 R >>"
            .into(),
        "<< /Font << /F1 6 0 R /F2 7 0 R >> >>".into(),
        st("", "BT /F1 12 Tf (a) Tj ET"),
        font("Helvetica"),
        font("Courier"),
    ]);
    let out = cleaned(&doc);
    assert_eq!(names(&out, 0, "Font"), ["F1", "F2"]);
}

#[test]
fn shared_category_dictionary_pruned_in_place() {
    // Two resource dictionaries share one /Font dictionary.
    let doc = build(&[
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << /Font 5 0 R >> /Contents 6 0 R >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << /Font 5 0 R /XObject << /Im0 10 0 R >> >> /Contents 7 0 R >>".into(),
        "<< /F1 8 0 R /F2 9 0 R /F3 11 0 R >>".into(),
        st("", "BT /F1 12 Tf (a) Tj ET"),
        st("", "BT /F3 12 Tf (b) Tj ET"),
        font("Helvetica"),
        font("Courier"),
        st("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", "x"),
        font("Symbol"),
    ]);
    let out = cleaned(&doc);
    assert_eq!(names(&out, 0, "Font"), ["F1", "F3"]);
    assert_eq!(names(&out, 1, "Font"), ["F1", "F3"]);
    // The unused image goes with its direct /XObject dictionary.
    assert!(names(&out, 1, "XObject").is_empty());
}

#[test]
fn forms_without_resources_use_the_pages() {
    let doc = build(&[
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << /Font << /F1 6 0 R /F2 7 0 R /F3 8 0 R >> /XObject << /X0 5 0 R /X1 9 0 R >> >> /Contents 4 0 R >>".into(),
        st("", "/X0 Do"),
        st("/Type /XObject /Subtype /Form /BBox [0 0 10 10]", "BT /F2 9 Tf (in form) Tj ET"),
        font("Helvetica"),
        font("Courier"),
        font("Symbol"),
        st("/Type /XObject /Subtype /Form /BBox [0 0 10 10]", "BT /F3 9 Tf (unused) Tj ET"),
    ]);
    let out = cleaned(&doc);
    assert_eq!(names(&out, 0, "Font"), ["F2"]);
    assert_eq!(names(&out, 0, "XObject"), ["X0"]);
}

#[test]
fn forms_with_their_own_resources_are_pruned_too() {
    // The form shares the page's resource dictionary: it keeps the union.
    let doc = build(&[
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources 4 0 R /Contents 5 0 R >>"
            .into(),
        "<< /Font << /F1 7 0 R /F2 8 0 R /F3 9 0 R >> /XObject << /X0 6 0 R >> >>".into(),
        st("", "/X0 Do BT /F1 9 Tf (p) Tj ET"),
        st(
            "/Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources 4 0 R",
            "BT /F2 9 Tf (f) Tj ET",
        ),
        font("Helvetica"),
        font("Courier"),
        font("Symbol"),
    ]);
    let out = cleaned(&doc);
    assert_eq!(names(&out, 0, "Font"), ["F1", "F2"]);
    // A form with a direct dictionary of its own.
    let doc = build(&[
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << /XObject << /X0 5 0 R >> >> /Contents 4 0 R >>".into(),
        st("", "/X0 Do"),
        st("/Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources << /Font << /F1 6 0 R /F2 7 0 R >> >>", "BT /F2 9 Tf (f) Tj ET"),
        font("Helvetica"),
        font("Courier"),
    ]);
    let out = cleaned(&doc);
    assert!(holds(&out, "Courier") && !holds(&out, "Helvetica"));
}

#[test]
fn inherited_resources_pruned_on_the_node() {
    let doc = build(&[
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /Resources << /Font << /F1 7 0 R /F2 8 0 R /F3 9 0 R >> >> >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 5 0 R >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 6 0 R >>".into(),
        st("", "BT /F1 12 Tf (a) Tj ET"),
        st("", "BT /F3 12 Tf (b) Tj ET"),
        font("Helvetica"),
        font("Courier"),
        font("Symbol"),
    ]);
    let out = cleaned(&doc);
    assert_eq!(names(&out, 0, "Font"), ["F1", "F3"]);
    assert_eq!(names(&out, 1, "Font"), ["F1", "F3"]);
}

#[test]
fn type3_patterns_masks_and_appearances_count() {
    let doc = build(&[
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Annots [13 0 R] \
         /Resources << /Font << /T3 5 0 R /F9 12 0 R >> /XObject << /Im 7 0 R /Im2 15 0 R >> \
         /Pattern << /P0 8 0 R >> /ExtGState << /G0 9 0 R /G1 16 0 R >> /Shading << /Sh 11 0 R >> \
         /ColorSpace << /CS0 [/Indexed /DeviceRGB 0 <000000>] /CS1 /DeviceRGB /DefaultRGB /DeviceRGB >> \
         /Properties << /MC0 << >> /MC1 << >> >> >> /Contents 4 0 R >>".into(),
        st("", "/Pattern cs /P0 scn 0 0 9 9 re f /G0 gs /CS0 cs BT /T3 1 Tf (a) Tj ET /OC /MC0 BDC EMC"),
        "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1 1] /FontMatrix [1 0 0 1 0 0] /CharProcs << /a 6 0 R >> /Encoding << /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [1] >>".into(),
        st("", "1 0 0 1 0 0 d1 /Im Do"),
        st("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", "x"),
        st("/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 4 4] /XStep 4 /YStep 4", "/Sh sh"),
        "<< /SMask << /S /Luminosity /G 10 0 R >> >>".into(),
        st("/Type /XObject /Subtype /Form /BBox [0 0 1 1] /Group << /S /Transparency >>", "/Im2 Do"),
        "<< /ShadingType 2 /ColorSpace /DeviceRGB /Coords [0 0 1 0] /Function << /FunctionType 2 /Domain [0 1] /N 1 /C0 [0 0 0] /C1 [1 1 1] >> >>".into(),
        font("Courier"),
        "<< /Type /Annot /Subtype /Square /Rect [0 0 9 9] /AP << /N 14 0 R >> >>".into(),
        st("/Type /XObject /Subtype /Form /BBox [0 0 9 9] /Resources << /Font << /A 12 0 R /B 5 0 R >> >>", "BT /A 9 Tf (x) Tj ET"),
        st("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", "y"),
        "<< /CA 0.5 >>".into(),
    ]);
    let out = cleaned(&doc);
    assert_eq!(names(&out, 0, "Font"), ["T3"]);
    assert_eq!(names(&out, 0, "XObject"), ["Im", "Im2"]);
    assert_eq!(names(&out, 0, "Pattern"), ["P0"]);
    assert_eq!(names(&out, 0, "Shading"), ["Sh"]);
    assert_eq!(names(&out, 0, "ExtGState"), ["G0"]);
    assert_eq!(names(&out, 0, "ColorSpace"), ["CS0", "DefaultRGB"]);
    assert_eq!(names(&out, 0, "Properties"), ["MC0"]);
    // The appearance keeps its own font, which the page doesn't draw.
    assert!(holds(&out, "Courier"));
}

#[test]
fn unreadable_content_keeps_everything() {
    let doc = build(&[
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << /Font << /F1 5 0 R /F2 6 0 R >> /XObject << /X 7 0 R >> >> /Contents 4 0 R >>".into(),
        st("", "/X Do"),
        font("Helvetica"),
        font("Courier"),
        st("/Type /XObject /Subtype /Form /BBox [0 0 1 1] /Filter /FlateDecode", "not flate"),
    ]);
    let out = cleaned(&doc);
    assert_eq!(names(&out, 0, "Font"), ["F1", "F2"]);
}

#[test]
fn streams_combined_and_sanitized() {
    let doc = build(&[
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents [4 0 R 5 0 R 6 0 R] >>"
            .into(),
        st("", "q 1 0 0 RG 0 0"),
        st("", "9 9 re S Q Q"),
        st("", "q BT 7 Tf ET"),
    ]);
    let out = cleaned(&doc);
    assert_eq!(content(&out, 0), "q 1 0 0 RG 0 0 9 9 re S Q");
}

#[test]
fn shared_streams_stay_but_resources_still_prune() {
    let doc = build(&[
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << /Font << /F1 7 0 R /F2 8 0 R >> >> /Contents [5 0 R 6 0 R] >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 5 0 R >>".into(),
        st("", "BT /F1 9 Tf"),
        st("", "(a) Tj ET"),
        font("Helvetica"),
        font("Courier"),
    ]);
    let out = cleaned(&doc);
    let pages = out.pages().unwrap();
    assert!(matches!(pages[0].dict.get(b"Contents"), Some(Object::Array(a)) if a.len() == 2));
    assert_eq!(names(&out, 0, "Font"), ["F1"]);
}

#[test]
fn nothing_to_clean_keeps_the_content() {
    let doc = build(&[
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R >>".into(),
        st("", "0 0 9 9 re f"),
    ]);
    let plain = doc.save(&SaveOptions::default()).unwrap();
    let with = doc
        .save(&SaveOptions {
            clean: true,
            ..SaveOptions::default()
        })
        .unwrap();
    assert_eq!(plain, with);
}

#[test]
fn clean_and_trim_together() {
    let doc = build(&[
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents [4 0 R 5 0 R] >>".into(),
        st("", "q 1.234567 2.345678 m"),
        st("", "5.123456 5.987654 l f Q Q"),
    ]);
    let out = save(&doc, true);
    assert_eq!(content(&out, 0), "q 1.23 2.35 m 5.12 5.99 l f Q");
    let ops = parse(content(&out, 0).as_bytes());
    assert_eq!(ops.len(), 5);
}

#[test]
fn incremental_save_refuses_to_clean() {
    let doc = build(&[
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [] /Count 0 >>".into(),
    ]);
    let err = doc
        .save(&SaveOptions {
            incremental: true,
            clean: true,
            ..SaveOptions::default()
        })
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::InvalidArgument);
}
