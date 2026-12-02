//! Lossy image recompression (D23), end to end through save.
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects
)]

use quire_pdf::{Dict, Document, ImageOptions, Object, OpenOptions, SaveOptions};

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
                use zune_core::colorspace::ColorSpace;
                let out = match s.dict.get(b"ColorSpace").and_then(Object::as_name) {
                    Some(b"DeviceCMYK") => ColorSpace::CMYK,
                    Some(b"DeviceGray") => ColorSpace::Luma,
                    _ => ColorSpace::RGB,
                };
                let opts =
                    zune_core::options::DecoderOptions::default().jpeg_set_out_colorspace(out);
                let mut d =
                    zune_jpeg::JpegDecoder::new_with_options(std::io::Cursor::new(raw), opts);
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
            grayscale: false,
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
            grayscale: false,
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
    // /Decode arrays on gray/RGB images are not touched.
    let photo_px = photo(600, 400, 1);
    let dict = "<< /Type /XObject /Subtype /Image /Width 600 /Height 400 /ColorSpace /DeviceGray /BitsPerComponent 8 /Decode [1 0] /Filter /FlateDecode";
    let (_, doc) = save_lossy(
        pdf(dict, &flate(&photo_px), 144.0, 96.0, false),
        ImageOptions::default(),
    );
    let (w, _, filter, _) = image_of(&doc);
    assert_eq!(filter, b"FlateDecode", "{dict}");
    assert_eq!(w, 600);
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

fn decode_stream(doc: &Document) -> (Dict, Vec<u8>) {
    for n in 1..100 {
        if let Ok(Object::Stream(s)) = doc.get(quire_pdf::ObjId::new(n, 0))
            && s.dict.get(b"Subtype").and_then(Object::as_name) == Some(b"Image")
        {
            return (s.dict.clone(), doc.raw(s).unwrap().to_vec());
        }
    }
    panic!("no image")
}

#[test]
fn cmyk_flate_and_jpeg_are_recompressed_as_cmyk() {
    // Flate CMYK photo at 300 dpi -> 150 dpi CMYK JPEG storing the samples.
    let px = photo(600, 400, 4);
    let dict = "<< /Type /XObject /Subtype /Image /Width 600 /Height 400 /ColorSpace /DeviceCMYK /BitsPerComponent 8 /Filter /FlateDecode";
    let (_, doc) = save_lossy(
        pdf(dict, &flate(&px), 144.0, 96.0, false),
        ImageOptions::default(),
    );
    let (w, h, filter, n) = image_of(&doc);
    assert_eq!(
        (w, h, filter.as_slice(), n),
        (300, 200, &b"DCTDecode"[..], 300 * 200 * 4)
    );
    let (_, raw) = decode_stream(&doc);
    let opts = zune_core::options::DecoderOptions::default()
        .jpeg_set_out_colorspace(zune_core::colorspace::ColorSpace::CMYK);
    let got = zune_jpeg::JpegDecoder::new_with_options(std::io::Cursor::new(&raw), opts)
        .decode()
        .unwrap();
    // Stored samples follow the source (averaged 2x2), not their inverse.
    let src = |x: usize, y: usize, c: usize| f64::from(px[(y * 600 + x) * 4 + c]);
    let mut err = 0.0;
    for (i, v) in got.iter().enumerate() {
        let (c, p) = (i % 4, i / 4);
        let (x, y) = ((p % 300) * 2, (p / 300) * 2);
        let want =
            (src(x, y, c) + src(x + 1, y, c) + src(x, y + 1, c) + src(x + 1, y + 1, c)) / 4.0;
        err += (f64::from(*v) - want).abs();
    }
    assert!(
        err / (got.len() as f64) < 8.0,
        "mean error {}",
        err / got.len() as f64
    );

    // An Adobe-style CMYK JPEG with an inverting /Decode keeps the /Decode.
    let mut jpeg = Vec::new();
    let mut enc = jpeg_encoder::Encoder::new(&mut jpeg, 95);
    enc.set_sampling_factor(jpeg_encoder::SamplingFactor::R_4_4_4);
    enc.encode(&px, 600, 400, jpeg_encoder::ColorType::Cmyk)
        .unwrap();
    let dict = "<< /Type /XObject /Subtype /Image /Width 600 /Height 400 /ColorSpace /DeviceCMYK /BitsPerComponent 8 /Decode [1 0 1 0 1 0 1 0] /Filter /DCTDecode";
    let (_, doc) = save_lossy(
        pdf(dict, &jpeg, 144.0, 96.0, false),
        ImageOptions::default(),
    );
    let (d, _) = decode_stream(&doc);
    assert_eq!(image_of(&doc).0, 300);
    assert!(d.get(b"Decode").is_some());

    // Subsampled CMYK JPEGs are left alone.
    let mut sub = Vec::new();
    let mut enc = jpeg_encoder::Encoder::new(&mut sub, 95);
    enc.set_sampling_factor(jpeg_encoder::SamplingFactor::R_4_2_0);
    enc.encode(&px, 600, 400, jpeg_encoder::ColorType::Cmyk)
        .unwrap();
    let dict = "<< /Type /XObject /Subtype /Image /Width 600 /Height 400 /ColorSpace /DeviceCMYK /BitsPerComponent 8 /Filter /DCTDecode";
    let (_, doc) = save_lossy(pdf(dict, &sub, 144.0, 96.0, false), ImageOptions::default());
    let (d, raw) = decode_stream(&doc);
    assert_eq!(d.get(b"Width"), Some(&Object::Integer(600)));
    assert_eq!(raw, sub);
}

#[test]
fn indexed_images_become_base_colour_jpeg() {
    // 4-bit indices into a 16-entry RGB palette, photo-like noise.
    let idx = photo(600, 400, 1);
    let packed: Vec<u8> = idx
        .chunks(600)
        .flat_map(|row| {
            row.chunks(2)
                .map(|p| (p[0] >> 4) << 4 | (p.get(1).copied().unwrap_or(0) >> 4))
                .collect::<Vec<u8>>()
        })
        .collect();
    let pal: String = (0..16)
        .map(|i| format!("{:02X}{:02X}{:02X}", i * 16, 255 - i * 16, (i * 37) % 256))
        .collect();
    let dict = format!(
        "<< /Type /XObject /Subtype /Image /Width 600 /Height 400 /ColorSpace [/Indexed /DeviceRGB 15 <{pal}>] /BitsPerComponent 4 /Filter /FlateDecode"
    );
    let (_, doc) = save_lossy(
        pdf(&dict, &flate(&packed), 144.0, 96.0, false),
        ImageOptions::default(),
    );
    let (d, _) = decode_stream(&doc);
    let (w, _, filter, n) = image_of(&doc);
    assert_eq!(
        (w, filter.as_slice(), n),
        (300, &b"DCTDecode"[..], 300 * 200 * 3)
    );
    assert_eq!(
        d.get(b"ColorSpace").and_then(Object::as_name),
        Some(&b"DeviceRGB"[..])
    );
    assert_eq!(d.get(b"BitsPerComponent"), Some(&Object::Integer(8)));
}

#[test]
fn bilevel_images_become_ccitt_g4() {
    // A text-like 1-bit scan: rows of short black runs, many repeated rows.
    let (w, h) = (1700usize, 400usize);
    let stride = w.div_ceil(8);
    let mut bits = vec![0xFFu8; stride * h];
    // Glyph-like blobs: random boxes of random size on text lines.
    let mut seed = 0x9E37_79B9u32;
    let mut rnd = |n: u32| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        (seed % n) as usize
    };
    for line in 0..(h / 24) {
        let mut x = 20;
        while x < w - 40 {
            let (gw, gh, y0) = (rnd(9) + 3, rnd(10) + 6, line * 24 + 4 + rnd(4));
            for y in y0..(y0 + gh).min(h) {
                for xx in x..x + gw {
                    bits[y * stride + xx / 8] &= !(0x80 >> (xx % 8));
                }
            }
            x += gw + rnd(6) + 1;
        }
    }
    for (dict, kind) in [
        (
            format!(
                "<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceGray /BitsPerComponent 1 /Filter /FlateDecode"
            ),
            "gray",
        ),
        (
            format!(
                "<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /ImageMask true /Decode [1 0] /Filter /FlateDecode"
            ),
            "mask",
        ),
    ] {
        let z = flate(&bits);
        let (_, doc) = save_lossy(pdf(&dict, &z, 144.0, 96.0, false), ImageOptions::default());
        let (d, raw) = decode_stream(&doc);
        assert_eq!(
            d.get(b"Filter").and_then(Object::as_name),
            Some(&b"CCITTFaxDecode"[..]),
            "{kind}"
        );
        assert!(raw.len() < z.len(), "{kind}: {} vs {}", raw.len(), z.len());
        assert_eq!(
            d.get(b"Width"),
            Some(&Object::Integer(w as i64)),
            "never resampled"
        );
        if kind == "mask" {
            assert!(d.get(b"Decode").is_some());
        }
    }
}

fn gray_opts() -> ImageOptions {
    ImageOptions {
        grayscale: true,
        ..ImageOptions::default()
    }
}

fn colour_space(d: &Dict) -> Option<&[u8]> {
    d.get(b"ColorSpace").and_then(Object::as_name)
}

#[test]
fn grayscale_turns_rgb_photos_into_gray_jpeg() {
    // A Flate RGB photo at 300 dpi: 150 dpi gray JPEG whose levels are the
    // luminance of the averaged source (D134).
    let px = photo(600, 400, 3);
    let dict = "<< /Type /XObject /Subtype /Image /Width 600 /Height 400 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode";
    let (_, doc) = save_lossy(pdf(dict, &flate(&px), 144.0, 96.0, false), gray_opts());
    let (d, raw) = decode_stream(&doc);
    assert_eq!(colour_space(&d), Some(&b"DeviceGray"[..]));
    let (w, h, filter, n) = image_of(&doc);
    assert_eq!(
        (w, h, filter.as_slice(), n),
        (300, 200, &b"DCTDecode"[..], 300 * 200)
    );
    let opts = zune_core::options::DecoderOptions::default()
        .jpeg_set_out_colorspace(zune_core::colorspace::ColorSpace::Luma);
    let got = zune_jpeg::JpegDecoder::new_with_options(std::io::Cursor::new(&raw), opts)
        .decode()
        .unwrap();
    let luma = |x: usize, y: usize| {
        let p = &px[(y * 600 + x) * 3..][..3];
        0.3 * f64::from(p[0]) + 0.59 * f64::from(p[1]) + 0.11 * f64::from(p[2])
    };
    let mut err = 0.0;
    for (i, v) in got.iter().enumerate() {
        let (x, y) = ((i % 300) * 2, (i / 300) * 2);
        let want = (luma(x, y) + luma(x + 1, y) + luma(x, y + 1) + luma(x + 1, y + 1)) / 4.0;
        err += (f64::from(*v) - want).abs();
    }
    assert!(
        err / (got.len() as f64) < 4.0,
        "mean error {}",
        err / got.len() as f64
    );
}

#[test]
fn grayscale_converts_even_without_a_saving() {
    // Drawn at 150 dpi already and quality 90 -> 90: without grayscale the
    // JPEG is kept (no 10% saving); with it, it becomes gray all the same.
    let px = photo(800, 600, 3);
    let mut jpeg = Vec::new();
    jpeg_encoder::Encoder::new(&mut jpeg, 90)
        .encode(&px, 800, 600, jpeg_encoder::ColorType::Rgb)
        .unwrap();
    let dict = "<< /Type /XObject /Subtype /Image /Width 800 /Height 600 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode";
    let (_, doc) = save_lossy(
        pdf(dict, &jpeg, 384.0, 288.0, false),
        ImageOptions {
            quality: 90,
            ..gray_opts()
        },
    );
    let (d, _) = decode_stream(&doc);
    assert_eq!(colour_space(&d), Some(&b"DeviceGray"[..]));
    assert_eq!(image_of(&doc).0, 800);
}

#[test]
fn grayscale_line_art_stays_lossless() {
    // Flat red: line art, so gray Flate at full size, exactly 0.3 × 255.
    let px = [255u8, 0, 0].repeat(600 * 400);
    let dict = "<< /Type /XObject /Subtype /Image /Width 600 /Height 400 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode";
    let (_, doc) = save_lossy(pdf(dict, &flate(&px), 144.0, 96.0, false), gray_opts());
    let (d, _) = decode_stream(&doc);
    assert_eq!(colour_space(&d), Some(&b"DeviceGray"[..]));
    let (w, _, filter, _) = image_of(&doc);
    assert_eq!((w, filter.as_slice()), (600, &b"FlateDecode"[..]));
    let s = (1..100)
        .find_map(|n| match doc.get(quire_pdf::ObjId::new(n, 0)) {
            Ok(Object::Stream(s))
                if s.dict.get(b"Subtype").and_then(Object::as_name) == Some(b"Image") =>
            {
                Some(s)
            }
            _ => None,
        })
        .unwrap();
    assert!(doc.decoded(s).unwrap().iter().all(|v| *v == 77));
}

#[test]
fn grayscale_applies_and_drops_a_cmyk_decode() {
    // Flat CMYK with an inverting /Decode: stored 255s are no ink, so
    // white; the output has no /Decode.
    let px = vec![255u8; 600 * 400 * 4];
    let dict = "<< /Type /XObject /Subtype /Image /Width 600 /Height 400 /ColorSpace /DeviceCMYK /BitsPerComponent 8 /Decode [1 0 1 0 1 0 1 0] /Filter /FlateDecode";
    let (_, doc) = save_lossy(pdf(dict, &flate(&px), 144.0, 96.0, false), gray_opts());
    let (d, _) = decode_stream(&doc);
    assert_eq!(colour_space(&d), Some(&b"DeviceGray"[..]));
    assert!(d.get(b"Decode").is_none());
    let s = (1..100)
        .find_map(|n| match doc.get(quire_pdf::ObjId::new(n, 0)) {
            Ok(Object::Stream(s))
                if s.dict.get(b"Subtype").and_then(Object::as_name) == Some(b"Image") =>
            {
                Some(s)
            }
            _ => None,
        })
        .unwrap();
    assert!(doc.decoded(s).unwrap().iter().all(|v| *v == 255));
}

#[test]
fn grayscale_indexed_line_art_changes_only_the_palette() {
    // Two-colour 1-bit Indexed (red, white): the samples stay, the palette
    // becomes gray over DeviceGray.
    let (w, h) = (600usize, 400usize);
    let packed = vec![0b1100_1100u8; w.div_ceil(8) * h];
    let z = flate(&packed);
    let dict = format!(
        "<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace [/Indexed /DeviceRGB 1 <FF0000FFFFFF>] /BitsPerComponent 1 /Filter /FlateDecode"
    );
    let (_, doc) = save_lossy(pdf(&dict, &z, 144.0, 96.0, false), gray_opts());
    let (d, raw) = decode_stream(&doc);
    let Some(Object::Array(cs)) = d.get(b"ColorSpace") else {
        panic!("{d:?}");
    };
    assert_eq!(cs[0].as_name(), Some(&b"Indexed"[..]));
    assert_eq!(cs[1].as_name(), Some(&b"DeviceGray"[..]));
    assert_eq!(cs[2], Object::Integer(1));
    let Object::String(table) = &cs[3] else {
        panic!("{cs:?}");
    };
    assert_eq!(table.bytes, vec![77, 255]);
    assert_eq!(d.get(b"BitsPerComponent"), Some(&Object::Integer(1)));
    assert_eq!(raw, z);
}

#[test]
fn grayscale_indexed_photos_become_gray_jpeg() {
    let idx = photo(600, 400, 1);
    let pal: String = (0..256)
        .map(|i| format!("{:02X}{:02X}{:02X}", i, 255 - i, (i * 37) % 256))
        .collect();
    let dict = format!(
        "<< /Type /XObject /Subtype /Image /Width 600 /Height 400 /ColorSpace [/Indexed /DeviceRGB 255 <{pal}>] /BitsPerComponent 8 /Filter /FlateDecode"
    );
    let (_, doc) = save_lossy(pdf(&dict, &flate(&idx), 144.0, 96.0, false), gray_opts());
    let (d, _) = decode_stream(&doc);
    assert_eq!(colour_space(&d), Some(&b"DeviceGray"[..]));
    let (w, _, filter, n) = image_of(&doc);
    assert_eq!(
        (w, filter.as_slice(), n),
        (300, &b"DCTDecode"[..], 300 * 200)
    );
}

#[test]
fn grayscale_leaves_gray_bilevel_and_unreadable_images_alone() {
    // Gray stays the ordinary lossy path; a Lab image stays in colour.
    let px = photo(600, 400, 1);
    let gray = "<< /Type /XObject /Subtype /Image /Width 600 /Height 400 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /FlateDecode";
    let (_, a) = save_lossy(pdf(gray, &flate(&px), 144.0, 96.0, false), gray_opts());
    let (_, b) = save_lossy(
        pdf(gray, &flate(&px), 144.0, 96.0, false),
        ImageOptions::default(),
    );
    assert_eq!(decode_stream(&a), decode_stream(&b));
    let px3 = photo(600, 400, 3);
    let lab = "<< /Type /XObject /Subtype /Image /Width 600 /Height 400 /ColorSpace [/Lab << /WhitePoint [0.95 1 1.09] >>] /BitsPerComponent 8 /Filter /FlateDecode";
    let z = flate(&px3);
    let (_, doc) = save_lossy(pdf(lab, &z, 144.0, 96.0, false), gray_opts());
    assert_eq!(decode_stream(&doc).1, z);
}

fn a85(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for chunk in data.chunks(4) {
        let mut b = [0u8; 4];
        b[..chunk.len()].copy_from_slice(chunk);
        let mut v = u32::from_be_bytes(b);
        if chunk.len() == 4 && v == 0 {
            out.push(b'z');
            continue;
        }
        let mut c = [0u8; 5];
        for k in (0..5).rev() {
            c[k] = (v % 85) as u8 + b'!';
            v /= 85;
        }
        out.extend_from_slice(&c[..chunk.len() + 1]);
    }
    out.extend_from_slice(b"~>");
    out
}

#[test]
fn grayscale_reads_unfiltered_chained_and_low_depth_images() {
    // D23 skips these; grayscale converts them (D134).
    let px = photo(600, 400, 3);
    let base = "/Type /XObject /Subtype /Image /Width 600 /Height 400 /ColorSpace /DeviceRGB";
    for (dict, data) in [
        (format!("<< {base} /BitsPerComponent 8"), px.clone()),
        (
            format!("<< {base} /BitsPerComponent 8 /Filter [/ASCII85Decode /FlateDecode]"),
            a85(&flate(&px)),
        ),
        (
            format!("<< {base} /BitsPerComponent 8 /Decode [0 1 0 1 0 1] /Filter /FlateDecode"),
            flate(&px),
        ),
        (
            // 4 bits per component, two samples a byte.
            format!("<< {base} /BitsPerComponent 4 /Filter /FlateDecode"),
            flate(
                &px.chunks(2)
                    .map(|p| (p[0] & 0xF0) | (p[1] >> 4))
                    .collect::<Vec<u8>>(),
            ),
        ),
    ] {
        let (_, doc) = save_lossy(pdf(&dict, &data, 144.0, 96.0, false), gray_opts());
        let (d, _) = decode_stream(&doc);
        assert_eq!(colour_space(&d), Some(&b"DeviceGray"[..]), "{dict}");
        assert!(d.get(b"Decode").is_none(), "{dict}");
        let (w, h, filter, n) = image_of(&doc);
        assert_eq!(
            (w, h, filter.as_slice(), n),
            (300, 200, &b"DCTDecode"[..], 300 * 200),
            "{dict}"
        );
        // Without grayscale, D23's rules leave all of them alone.
        let (_, doc) = save_lossy(
            pdf(&dict, &data, 144.0, 96.0, false),
            ImageOptions::default(),
        );
        assert_eq!(image_of(&doc).0, 600, "{dict}");
    }
}

#[test]
fn grayscale_reads_a_jpeg_behind_other_filters() {
    let px = photo(600, 400, 3);
    let mut jpeg = Vec::new();
    jpeg_encoder::Encoder::new(&mut jpeg, 85)
        .encode(&px, 600, 400, jpeg_encoder::ColorType::Rgb)
        .unwrap();
    let dict = "<< /Type /XObject /Subtype /Image /Width 600 /Height 400 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter [/FlateDecode /DCTDecode] /DecodeParms [null null]";
    let (_, doc) = save_lossy(pdf(dict, &flate(&jpeg), 144.0, 96.0, false), gray_opts());
    let (d, _) = decode_stream(&doc);
    assert_eq!(colour_space(&d), Some(&b"DeviceGray"[..]));
    assert_eq!(image_of(&doc).2, b"DCTDecode");
    // A ColorTransform on the JPEG keeps it out of reach.
    let dict = "<< /Type /XObject /Subtype /Image /Width 600 /Height 400 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter [/FlateDecode /DCTDecode] /DecodeParms [null << /ColorTransform 0 >>]";
    let (_, doc) = save_lossy(pdf(dict, &flate(&jpeg), 144.0, 96.0, false), gray_opts());
    assert_eq!(
        colour_space(&decode_stream(&doc).0),
        Some(&b"DeviceRGB"[..])
    );
}

#[test]
fn grayscale_keeps_a_deflated_blank_scan_small() {
    // A nearly blank RGB scan stored as a deflated JPEG (a few KB for a
    // full page): gray JPEG and gray Flate are both larger, so the gray
    // JPEG is deflated too and stays under the original (D134).
    let (w, h) = (1275, 1650);
    let mut px = vec![255u8; w * h * 3];
    for y in (200..1400).step_by(40) {
        for x in (150..1100).step_by(9) {
            if (x * 7 + y * 3) % 5 != 0 {
                for dy in 0..6 {
                    let i = ((y + dy) * w + x) * 3;
                    px[i..i + 15].fill(40);
                }
            }
        }
    }
    let mut jpeg = Vec::new();
    jpeg_encoder::Encoder::new(&mut jpeg, 75)
        .encode(&px, w as u16, h as u16, jpeg_encoder::ColorType::Rgb)
        .unwrap();
    let wrapped = flate(&jpeg);
    let dict = format!(
        "<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter [/FlateDecode /DCTDecode]"
    );
    let (_, doc) = save_lossy(pdf(&dict, &wrapped, 612.0, 792.0, false), gray_opts());
    let (d, raw) = decode_stream(&doc);
    assert_eq!(colour_space(&d), Some(&b"DeviceGray"[..]));
    let filters = match d.get(b"Filter") {
        Some(Object::Array(a)) => a.iter().filter_map(Object::as_name).collect::<Vec<_>>(),
        _ => Vec::new(),
    };
    assert_eq!(filters, [&b"FlateDecode"[..], b"DCTDecode"]);
    assert!(
        raw.len() < wrapped.len(),
        "{} vs {}",
        raw.len(),
        wrapped.len()
    );
}

#[test]
fn grayscale_reads_ycck_jpegs_as_the_renderer_does() {
    // Photoshop's usual CMYK output: Adobe YCCK, 4:2:0, inverted through
    // /Decode. The colour pass can't decode it; gray mode decodes it as the
    // renderer does, and the gray page renders as the colour page's
    // luminance.
    let px = photo(600, 400, 4);
    let mut jpeg = Vec::new();
    let mut enc = jpeg_encoder::Encoder::new(&mut jpeg, 90);
    enc.set_sampling_factor(jpeg_encoder::SamplingFactor::R_4_2_0);
    enc.encode(&px, 600, 400, jpeg_encoder::ColorType::CmykAsYcck)
        .unwrap();
    let dict = "<< /Type /XObject /Subtype /Image /Width 600 /Height 400 /ColorSpace /DeviceCMYK /BitsPerComponent 8 /Decode [1 0 1 0 1 0 1 0] /Filter /DCTDecode";
    let src = pdf(dict, &jpeg, 144.0, 96.0, false);
    let (_, colour) = save_lossy(src.clone(), ImageOptions::default());
    assert_eq!(
        colour_space(&decode_stream(&colour).0),
        Some(&b"DeviceCMYK"[..])
    );
    let (_, gray) = save_lossy(src.clone(), gray_opts());
    let (d, _) = decode_stream(&gray);
    assert_eq!(colour_space(&d), Some(&b"DeviceGray"[..]));
    assert!(d.get(b"Decode").is_none());
    let mut opts = quire_pdf::RenderOptions::default();
    opts.format = quire_pdf::PixelFormat::Gray;
    let before = Document::open(src, OpenOptions::default())
        .unwrap()
        .render_page(0, &opts)
        .unwrap();
    let after = gray.render_page(0, &opts).unwrap();
    assert_eq!(before.data.len(), after.data.len());
    let diff: u64 = before
        .data
        .iter()
        .zip(&after.data)
        .map(|(a, b)| u64::from(a.abs_diff(*b)))
        .sum();
    let mean = diff as f64 / before.data.len() as f64;
    assert!(mean < 4.0, "mean difference {mean}");
}

#[test]
fn grayscale_keeps_a_low_quality_jpeg_from_growing() {
    // A quality-30 JPEG drawn at its size: gray at quality 75 would be
    // larger; the source's own quality caps it.
    let px = photo(800, 600, 3);
    let mut jpeg = Vec::new();
    jpeg_encoder::Encoder::new(&mut jpeg, 30)
        .encode(&px, 800, 600, jpeg_encoder::ColorType::Rgb)
        .unwrap();
    let dict = "<< /Type /XObject /Subtype /Image /Width 800 /Height 600 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode";
    let (_, doc) = save_lossy(pdf(dict, &jpeg, 384.0, 288.0, false), gray_opts());
    let (d, raw) = decode_stream(&doc);
    assert_eq!(colour_space(&d), Some(&b"DeviceGray"[..]));
    assert!(raw.len() < jpeg.len(), "{} vs {}", raw.len(), jpeg.len());
}

#[test]
fn grayscale_indexed_with_an_identity_decode() {
    let idx = photo(600, 400, 1);
    let pal: String = (0..256)
        .map(|i| format!("{:02X}{:02X}{:02X}", i, 255 - i, (i * 37) % 256))
        .collect();
    let dict = format!(
        "<< /Type /XObject /Subtype /Image /Width 600 /Height 400 /ColorSpace [/Indexed /DeviceRGB 255 <{pal}>] /BitsPerComponent 8 /Decode [0 255] /Filter /FlateDecode"
    );
    let (_, doc) = save_lossy(pdf(&dict, &flate(&idx), 144.0, 96.0, false), gray_opts());
    let (d, _) = decode_stream(&doc);
    assert_eq!(colour_space(&d), Some(&b"DeviceGray"[..]));
    assert!(d.get(b"Decode").is_none());
}
