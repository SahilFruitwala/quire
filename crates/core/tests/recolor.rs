//! Grayscale content on save (#207, D146): text, vector, shading, pattern,
//! form and annotation colours turned to gray with D134's mapping.
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects
)]

use quire_pdf::object::Object;
use quire_pdf::{Document, ErrorKind, OpenOptions, RenderOptions, SaveOptions};

/// A stream object with `dict` entries and `data`.
fn st(dict: &str, data: &str) -> String {
    format!(
        "<< {dict} /Length {} >>\nstream\n{data}\nendstream",
        data.len()
    )
}

/// PDF bytes from objects numbered from 1; object 1 is the catalog.
fn bytes(objs: &[String]) -> Vec<u8> {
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
    out
}

fn open(b: Vec<u8>) -> Document {
    Document::open(b, OpenOptions::default()).unwrap()
}

fn strict(b: Vec<u8>) -> Document {
    Document::open(
        b,
        OpenOptions {
            strict: true,
            ..OpenOptions::default()
        },
    )
    .unwrap()
}

fn gray_opts() -> SaveOptions {
    SaveOptions {
        grayscale_content: true,
        ..SaveOptions::default()
    }
}

/// A page using every kind of colour #207 lists.
fn colourful() -> Vec<String> {
    let content = "1 0 0 rg 10 10 30 30 re f\n\
        0 0 0 1 k 50 10 30 30 re f\n\
        0 1 0 0 K 4 w 92 12 26 26 re S\n\
        /CS0 cs 1 sc 130 10 30 30 re f\n\
        /CS1 cs 0.8 sc 10 50 30 30 re f\n\
        /Pattern cs /P0 scn 50 50 30 30 re f\n\
        /Pattern cs /P1 scn 90 50 30 30 re f\n\
        /CS2 cs 50 60 -20 sc 130 50 30 30 re f\n\
        q 10 90 60 60 re W n /Sh sh Q\n\
        q 80 90 60 60 re W n /Mesh sh Q\n\
        /Fm Do";
    vec![
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [9 0 R] /DA (/Helv 0 Tf 0 0 1 rg) >> >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << \
         /ColorSpace << /CS0 [/Indexed /DeviceRGB 1 <ff0000 00ff00>] \
         /CS1 [/Separation /Spot /DeviceCMYK 7 0 R] \
         /CS2 [/Lab << /WhitePoint [0.9505 1 1.089] /Range [-100 100 -100 100] >>] >> \
         /XObject << /Fm 4 0 R >> /Pattern << /P0 5 0 R /P1 6 0 R >> \
         /Shading << /Sh 8 0 R /Mesh 12 0 R >> >> /Contents 10 0 R /Annots [9 0 R] >>"
            .into(),
        st(
            "/Type /XObject /Subtype /Form /BBox [0 0 200 200]",
            "0 0.5 1 rg 150 100 20 20 re f",
        ),
        st(
            "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 10 10] /XStep 10 /YStep 10 /Resources << >>",
            "1 0.5 0 rg 0 0 5 5 re f 0 0 1 rg 5 5 5 5 re f",
        ),
        "<< /PatternType 2 /Shading << /ShadingType 2 /ColorSpace /DeviceCMYK /Coords [90 0 120 0] \
         /Function << /FunctionType 2 /Domain [0 1] /C0 [1 0 0 0] /C1 [0 0 1 0] /N 1 >> >> >>"
            .into(),
        "<< /FunctionType 2 /Domain [0 1] /C0 [0 0 0 0] /C1 [0 1 1 0] /N 1 >>".into(),
        "<< /ShadingType 2 /ColorSpace /DeviceRGB /Coords [0 90 0 150] \
         /Function << /FunctionType 3 /Domain [0 1] /Functions [\
         << /FunctionType 2 /Domain [0 1] /C0 [1 0 0] /C1 [0 1 0] /N 1 >> \
         << /FunctionType 2 /Domain [0 1] /C0 [0 1 0] /C1 [0 0 1] /N 1 >>] \
         /Bounds [0.5] /Encode [0 1 0 1] >> /Extend [true true] >>"
            .into(),
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (f) /Rect [150 150 190 170] \
         /DA (/Helv 10 Tf 1 0 0 rg) /MK << /BG [1 1 0] /BC [0 0 1] >> /C [1 0 0] \
         /AP << /N 11 0 R >> /F 4 /P 3 0 R >>"
            .into(),
        st("", content),
        st(
            "/Type /XObject /Subtype /Form /BBox [0 0 40 20]",
            "0 0 1 rg 0 0 40 20 re f",
        ),
        mesh(),
    ]
}

/// A free-form triangle mesh (type 4) with RGB vertex colours, 8 bits each.
fn mesh() -> String {
    // flag, x, y, r, g, b per vertex, one byte each; Decode maps x and y
    // onto 80..140 and 90..150.
    let verts: [[u8; 6]; 3] = [
        [0, 0, 0, 255, 0, 0],
        [0, 255, 0, 0, 255, 0],
        [0, 0, 255, 0, 0, 255],
    ];
    let data: Vec<u8> = verts.iter().flatten().copied().collect();
    let hex: String = data.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "<< /ShadingType 4 /ColorSpace /DeviceRGB /BitsPerCoordinate 8 /BitsPerComponent 8 \
         /BitsPerFlag 8 /Decode [80 140 90 150 0 1 0 1 0 1] /Filter /ASCIIHexDecode /Length {} >>\n\
         stream\n{hex}>\nendstream",
        hex.len() + 1
    )
}

fn render(doc: &Document) -> Vec<u8> {
    doc.render_page(0, &RenderOptions::default()).unwrap().data
}

/// Pixels whose channels differ by more than 1.
fn colourful_pixels(rgba: &[u8]) -> usize {
    rgba.as_chunks::<4>()
        .0
        .iter()
        .filter(|p| {
            let (lo, hi) = (p[..3].iter().min().unwrap(), p[..3].iter().max().unwrap());
            hi - lo > 1
        })
        .count()
}

/// `y` (0–255) with black-point compensation for CMYK (D146): Quire's
/// CMYK black, 100% K drawn as 46/255, becomes 0, scaled in linear light.
fn compensated(y: f64) -> f64 {
    let dec = |v: f64| {
        if v <= 0.040_45 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    let enc = |v: f64| {
        if v <= 0.003_130_8 {
            12.92 * v
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        }
    };
    let k = dec(0.181_6);
    255.0 * enc(((dec(y / 255.0) - k) / (1.0 - k)).max(0.0))
}

/// Mean and largest difference between the luma of `before` and the gray
/// of `after`: as drawn, or compensated as CMYK colours are (D146).
fn luma_diff(before: &[u8], after: &[u8]) -> (f64, f64) {
    let mut sum = 0.0;
    let mut max: f64 = 0.0;
    let mut n = 0.0;
    for (a, b) in before
        .as_chunks::<4>()
        .0
        .iter()
        .zip(after.as_chunks::<4>().0)
    {
        let y = 0.299 * f64::from(a[0]) + 0.587 * f64::from(a[1]) + 0.114 * f64::from(a[2]);
        let g = f64::from(b[1]);
        let d = (y - g).abs().min((compensated(y) - g).abs());
        sum += d;
        max = max.max(d);
        n += 1.0;
    }
    (sum / n, max)
}

#[test]
fn every_colour_turns_gray_and_keeps_its_luma() {
    let input = bytes(&colourful());
    let before = render(&open(input.clone()));
    assert!(colourful_pixels(&before) > 5_000);
    let out = open(input).save(&gray_opts()).unwrap();
    let doc = strict(out);
    let after = render(&doc);
    assert_eq!(colourful_pixels(&after), 0);
    let (mean, max) = luma_diff(&before, &after);
    assert!(mean < 0.5, "mean luma difference {mean}");
    assert!(max < 16.0, "largest luma difference {max}");
}

#[test]
fn annotation_and_field_colours() {
    let doc = strict(open(bytes(&colourful())).save(&gray_opts()).unwrap());
    let annot = doc
        .resolve(&doc.pages().unwrap()[0].dict.get(b"Annots").unwrap().clone())
        .unwrap()
        .clone();
    let Object::Array(a) = annot else { panic!() };
    let w = doc.resolve(&a[0]).unwrap().as_dict().unwrap().clone();
    let gray = |o: Option<&Object>| match o {
        Some(Object::Array(v)) => v.len() == 1,
        _ => false,
    };
    assert!(gray(w.get(b"C")));
    let mk = w.get(b"MK").unwrap().as_dict().unwrap();
    assert!(gray(mk.get(b"BG")) && gray(mk.get(b"BC")));
    let Some(Object::String(da)) = w.get(b"DA") else {
        panic!()
    };
    assert_eq!(da.bytes, b"/Helv 10 Tf\n0.299 g");
    let root = doc
        .resolve(&doc.trailer().get(b"Root").unwrap().clone())
        .unwrap()
        .clone();
    let af = doc
        .resolve(root.as_dict().unwrap().get(b"AcroForm").unwrap())
        .unwrap()
        .as_dict()
        .unwrap()
        .clone();
    let Some(Object::String(da)) = af.get(b"DA") else {
        panic!()
    };
    assert_eq!(da.bytes, b"/Helv 0 Tf\n0.114 g");
}

#[test]
fn rgb_gradients_convert_exactly() {
    let doc = strict(open(bytes(&colourful())).save(&gray_opts()).unwrap());
    let res = doc
        .resolve(doc.pages().unwrap()[0].dict.get(b"Resources").unwrap())
        .unwrap()
        .as_dict()
        .unwrap()
        .clone();
    let sh = doc
        .resolve(res.get(b"Shading").unwrap())
        .unwrap()
        .as_dict()
        .unwrap()
        .clone();
    let sh = doc
        .resolve(sh.get(b"Sh").unwrap())
        .unwrap()
        .as_dict()
        .unwrap()
        .clone();
    assert_eq!(
        sh.get(b"ColorSpace").and_then(Object::as_name),
        Some(&b"DeviceGray"[..])
    );
    let f = sh.get(b"Function").unwrap().as_dict().unwrap();
    // Still the stitching of two exponential functions: luma is linear.
    assert_eq!(f.get(b"FunctionType").and_then(Object::as_integer), Some(3));
    let Some(Object::Array(fs)) = f.get(b"Functions") else {
        panic!()
    };
    let c0 = fs[0].as_dict().unwrap().get(b"C0").unwrap().clone();
    assert_eq!(c0, Object::Array(vec![Object::Real(0.299)]));
}

#[test]
fn a_form_drawn_with_different_colour_spaces_is_left_alone() {
    // The form has no resources; page 1 names /CS0 RGB, page 2 CMYK, so
    // its `sc` means different colours on each page.
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 50 50] /Resources << /ColorSpace << /CS0 /DeviceRGB >> /XObject << /F 5 0 R >> >> /Contents 6 0 R >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 50 50] /Resources << /ColorSpace << /CS0 [/Indexed /DeviceRGB 0 <00ff00>] >> /XObject << /F 5 0 R >> >> /Contents 6 0 R >>".into(),
        st("/Type /XObject /Subtype /Form /BBox [0 0 50 50]", "/CS0 cs 1 0 0 sc 0 0 50 50 re f"),
        st("", "/F Do"),
    ];
    let doc = strict(open(bytes(&objs)).save(&gray_opts()).unwrap());
    let page = &doc.pages().unwrap()[0];
    let res = doc
        .resolve(page.dict.get(b"Resources").unwrap())
        .unwrap()
        .as_dict()
        .unwrap();
    let xo = doc
        .resolve(res.get(b"XObject").unwrap())
        .unwrap()
        .as_dict()
        .unwrap();
    let Object::Stream(s) = doc.resolve(xo.get(b"F").unwrap()).unwrap() else {
        panic!()
    };
    assert_eq!(doc.decoded(s).unwrap(), b"/CS0 cs 1 0 0 sc 0 0 50 50 re f");
}

#[test]
fn function_based_shading_sampled_in_place() {
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 50 50] /Resources << /Shading << /S 5 0 R >> >> /Contents 4 0 R >>".into(),
        st("", "q 50 0 0 50 0 0 cm /S sh Q"),
        "<< /ShadingType 1 /ColorSpace /DeviceCMYK /Domain [0 1 0 1] /Matrix [50 0 0 50 0 0] /Function 6 0 R >>".into(),
        st("/FunctionType 4 /Domain [0 1 0 1] /Range [0 1 0 1 0 1 0 1]", "{ 0 0 }"),
    ];
    let input = bytes(&objs);
    let before = render(&open(input.clone()));
    let doc = strict(open(input).save(&gray_opts()).unwrap());
    let after = render(&doc);
    assert!(colourful_pixels(&before) > 1_000);
    assert_eq!(colourful_pixels(&after), 0);
    let (mean, _) = luma_diff(&before, &after);
    assert!(mean < 1.5, "mean luma difference {mean}");
}

#[test]
fn with_clean_and_trimming() {
    let input = bytes(&colourful());
    let before = render(&open(input.clone()));
    let out = open(input)
        .save(&SaveOptions {
            grayscale_content: true,
            clean: true,
            trim_vectors: true,
            compress: true,
            ..SaveOptions::default()
        })
        .unwrap();
    let after = render(&strict(out));
    assert_eq!(colourful_pixels(&after), 0);
    let (mean, _) = luma_diff(&before, &after);
    assert!(mean < 0.5, "mean luma difference {mean}");
}

#[test]
fn gray_documents_are_unchanged() {
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 50 50] /Contents 4 0 R >>".into(),
        st(
            "",
            "0.5 g 0 0 10 10 re f /DeviceGray cs 0.2 sc 10 10 10 10 re f",
        ),
    ];
    let doc = open(bytes(&objs));
    assert_eq!(
        doc.save(&gray_opts()).unwrap(),
        doc.save(&SaveOptions::default()).unwrap()
    );
}

#[test]
fn incremental_is_refused() {
    let doc = open(bytes(&colourful()));
    let e = doc
        .save(&SaveOptions {
            grayscale_content: true,
            incremental: true,
            ..SaveOptions::default()
        })
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::InvalidArgument);
}

#[test]
fn streams_split_inside_an_operation_are_combined() {
    // The first stream ends inside `rg`'s operands.
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 50 50] /Contents [4 0 R 5 0 R] >>".into(),
        st("", "1 0"),
        st("", "0 rg 0 0 50 50 re f"),
    ];
    let input = bytes(&objs);
    let before = render(&open(input.clone()));
    assert!(colourful_pixels(&before) > 1_000);
    let doc = strict(open(input).save(&gray_opts()).unwrap());
    assert_eq!(colourful_pixels(&render(&doc)), 0);
    let page = &doc.pages().unwrap()[0];
    let Some(Object::Ref(c)) = page.dict.get(b"Contents") else {
        panic!("one stream")
    };
    let Object::Stream(s) = doc.get(*c).unwrap() else {
        panic!()
    };
    assert_eq!(doc.decoded(s).unwrap(), b"0.299 g\n0 0 50 50 re\nf\n");
}
