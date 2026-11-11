//! Lossy image recompression (D23), end to end through save.
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects
)]

use quire_pdf::{Document, ImageOptions, Object, OpenOptions, SaveOptions};

/// One page drawing `image_dict`/`data` at `w_pt`×`h_pt` points, optionally
/// through a form XObject that scales by 0.5.
fn pdf(image_dict: &str, data: &[u8], w_pt: f64, h_pt: f64, via_form: bool) -> Vec<u8> {
    let (content, xobjects) = if via_form {
        (
            format!("q {} 0 0 {} 0 0 cm /Fm0 Do Q", w_pt * 2.0, h_pt * 2.0),
            "/XObject << /Fm0 6 0 R >>",
        )
    } else {
        (
            format!("q {w_pt} 0 0 {h_pt} 36 36 cm /Im0 Do Q"),
            "/XObject << /Im0 5 0 R >>",
        )
    };
    let form_body = "q 0.5 0 0 0.5 0 0 cm /Im0 Do Q";
    let mut objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << {xobjects} >> >>").into_bytes(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()).into_bytes(),
    ];
    let mut img = format!("{image_dict} /Length {} >>\nstream\n", data.len()).into_bytes();
    img.extend_from_slice(data);
    img.extend_from_slice(b"\nendstream");
    objs.push(img);
    objs.push(
        format!(
            "<< /Type /XObject /Subtype /Form /BBox [0 0 1 1] /Resources << /XObject << /Im0 5 0 R >> >> /Length {} >>\nstream\n{form_body}\nendstream",
            form_body.len()
        )
        .into_bytes(),
    );
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(o);
        out.extend_from_slice(b"\nendobj\n");
    }
    let x = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offs {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n",
            objs.len() + 1
        )
        .as_bytes(),
    );
    out
}

fn photo(w: usize, h: usize, comps: usize) -> Vec<u8> {
    (0..w * h * comps)
        .map(|i| {
            let (x, y) = ((i / comps) % w, (i / comps) / w);
            let v = 128.0
                + 60.0 * ((x as f64) * 0.05).sin()
                + 40.0 * ((y as f64) * 0.07 + (i % comps) as f64).cos();
            (v as i64 + ((i * 7919) % 13) as i64 - 6).clamp(0, 255) as u8
        })
        .collect()
}

fn save_lossy(bytes: Vec<u8>, opts: ImageOptions) -> (usize, Document) {
    let doc = Document::open(bytes, OpenOptions::default()).unwrap();
    let out = doc
        .save(&SaveOptions {
            images: Some(opts),
            ..SaveOptions::default()
        })
        .unwrap();
    let len = out.len();
    (
        len,
        Document::open(
            out,
            OpenOptions {
                strict: true,
                ..OpenOptions::default()
            },
        )
        .unwrap(),
    )
}

/// The only image in a saved document: (width, height, filter, decoded len).
fn image_of(doc: &Document) -> (i64, i64, Vec<u8>, usize) {
    for n in 1..100 {
        if let Ok(Object::Stream(s)) = doc.get(quire_pdf::ObjId::new(n, 0))
            && s.dict.get(b"Subtype").and_then(Object::as_name) == Some(b"Image")
        {
            let int = |k: &[u8]| match s.dict.get(k) {
                Some(Object::Integer(i)) => *i,
                _ => -1,
            };
            let filter = s
                .dict
                .get(b"Filter")
                .and_then(Object::as_name)
                .unwrap_or_default()
                .to_vec();
            let raw = doc.raw(s).unwrap();
            let decoded = if filter == b"DCTDecode" {
                let mut d = zune_jpeg::JpegDecoder::new(raw);
                d.decode().unwrap().len()
            } else {
                doc.decoded(s).unwrap().len()
            };
            return (int(b"Width"), int(b"Height"), filter, decoded);
        }
    }
    panic!("no image");
}

fn flate(data: &[u8]) -> Vec<u8> {
    miniz_oxide::deflate::compress_to_vec_zlib(data, 6)
}

#[test]
fn flate_photo_is_downsampled_to_max_dpi_and_jpeg_encoded() {
    let px = photo(600, 400, 3);
    let dict = "<< /Type /XObject /Subtype /Image /Width 600 /Height 400 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode";
    let input = pdf(dict, &flate(&px), 144.0, 96.0, false); // 2 x 1.33 in => 300 dpi
    let before = input.len();
    let (after, doc) = save_lossy(
        input,
        ImageOptions {
            quality: 75,
            max_dpi: Some(150),
        },
    );
    let (w, h, filter, n) = image_of(&doc);
    assert_eq!((w, h), (300, 200));
    assert_eq!(filter, b"DCTDecode");
    assert_eq!(n, 300 * 200 * 3);
    assert!(after < before / 4, "{after} vs {before}");
}

#[test]
fn placement_through_a_scaled_form_counts() {
    // Drawn through a form that halves it: 144x96 pt on the page.
    let px = photo(600, 400, 1);
    let dict = "<< /Type /XObject /Subtype /Image /Width 600 /Height 400 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /FlateDecode";
    let (_, doc) = save_lossy(
        pdf(dict, &flate(&px), 144.0, 96.0, true),
        ImageOptions::default(),
    );
    let (w, h, filter, _) = image_of(&doc);
    assert_eq!((w, h, filter.as_slice()), (300, 200, &b"DCTDecode"[..]));
}

#[test]
fn jpeg_is_downsampled_and_kept_when_already_small_enough() {
    let px = photo(800, 600, 3);
    let mut jpeg = Vec::new();
    jpeg_encoder::Encoder::new(&mut jpeg, 90)
        .encode(&px, 800, 600, jpeg_encoder::ColorType::Rgb)
        .unwrap();
    let dict = "<< /Type /XObject /Subtype /Image /Width 800 /Height 600 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode";
    // 800 px over 2 in = 400 dpi -> 150 dpi = 300 px.
    let (_, doc) = save_lossy(
        pdf(dict, &jpeg, 144.0, 108.0, false),
        ImageOptions::default(),
    );
    assert_eq!(image_of(&doc).0, 300);
    // Drawn at 150 dpi already, quality 90 -> 90: no 10% saving, kept as is.
    let (_, doc) = save_lossy(
        pdf(dict, &jpeg, 384.0, 288.0, false),
        ImageOptions {
            quality: 90,
            max_dpi: Some(150),
        },
    );
    let (w, _, _, _) = image_of(&doc);
    assert_eq!(w, 800);
}

#[test]
fn line_art_and_unsupported_images_are_left_alone() {
    // Flat colour compresses very well with Flate: JPEG would add artefacts.
    let px = vec![255u8; 600 * 400];
    let gray = "<< /Type /XObject /Subtype /Image /Width 600 /Height 400 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /FlateDecode";
    let (_, doc) = save_lossy(
        pdf(gray, &flate(&px), 144.0, 96.0, false),
        ImageOptions::default(),
    );
    assert_eq!(image_of(&doc).2, b"FlateDecode");
    // /Decode arrays, CMYK and 1-bit images are not touched.
    let photo_px = photo(600, 400, 1);
    for dict in [
        "<< /Type /XObject /Subtype /Image /Width 600 /Height 400 /ColorSpace /DeviceGray /BitsPerComponent 8 /Decode [1 0] /Filter /FlateDecode",
        "<< /Type /XObject /Subtype /Image /Width 300 /Height 200 /ColorSpace /DeviceCMYK /BitsPerComponent 8 /Filter /FlateDecode",
        "<< /Type /XObject /Subtype /Image /Width 600 /Height 400 /ColorSpace /DeviceGray /BitsPerComponent 1 /Filter /FlateDecode",
    ] {
        let (_, doc) = save_lossy(
            pdf(dict, &flate(&photo_px), 144.0, 96.0, false),
            ImageOptions::default(),
        );
        let (w, _, filter, _) = image_of(&doc);
        assert_eq!(filter, b"FlateDecode", "{dict}");
        assert!(w == 600 || w == 300);
    }
}

#[test]
fn default_save_never_touches_images() {
    let px = photo(600, 400, 3);
    let dict = "<< /Type /XObject /Subtype /Image /Width 600 /Height 400 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode";
    let doc = Document::open(
        pdf(dict, &flate(&px), 144.0, 96.0, false),
        OpenOptions::default(),
    )
    .unwrap();
    for opts in [
        SaveOptions::default(),
        SaveOptions {
            compress: true,
            ..SaveOptions::default()
        },
    ] {
        let out = Document::open(doc.save(&opts).unwrap(), OpenOptions::default()).unwrap();
        assert_eq!(image_of(&out).0, 600);
    }
}
