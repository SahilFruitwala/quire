//! Lossy image recompression (D23), end to end through save.
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects
)]

use std::sync::atomic::{AtomicUsize, Ordering};

use quire_pdf::{
    Dict, Document, ImageOptions, Object, OpenOptions, PixelFormat, RenderOptions, SaveOptions,
};

/// One page drawing `image_dict`/`data` at `w_pt`×`h_pt` points, optionally
/// through a form XObject that scales by 0.5.
fn pdf(image_dict: &str, data: &[u8], w_pt: f64, h_pt: f64, via_form: bool) -> Vec<u8> {
    pdf_with(image_dict, data, w_pt, h_pt, via_form, &[])
}

/// [`pdf`] with `more` objects, numbered from 7.
fn pdf_with(
    image_dict: &str,
    data: &[u8],
    w_pt: f64,
    h_pt: f64,
    via_form: bool,
    more: &[&str],
) -> Vec<u8> {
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
    objs.extend(more.iter().map(|o| o.as_bytes().to_vec()));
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
    save_opened(bytes, OpenOptions::default(), opts)
}

/// [`save_lossy`] of a document opened with `open`.
fn save_opened(bytes: Vec<u8>, open: OpenOptions, opts: ImageOptions) -> (usize, Document) {
    let doc = Document::open(bytes, open).unwrap();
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
                let cmyk = matches!(
                    s.dict.get(b"ColorSpace").and_then(Object::as_name),
                    Some(b"DeviceCMYK")
                );
                let opts = zune_core::options::DecoderOptions::default().jpeg_set_out_colorspace(
                    if cmyk {
                        zune_core::colorspace::ColorSpace::CMYK
                    } else {
                        zune_core::colorspace::ColorSpace::RGB
                    },
                );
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
            bilevel: None,
            min_ssim: None,
            min_quality: 30,
            min_palette_psnr: None,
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
            bilevel: None,
            min_ssim: None,
            min_quality: 30,
            min_palette_psnr: None,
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
    // A /Decode that doesn't fit the components is not touched.
    let photo_px = photo(600, 400, 1);
    let dict = "<< /Type /XObject /Subtype /Image /Width 600 /Height 400 /ColorSpace /DeviceGray /BitsPerComponent 8 /Decode [1] /Filter /FlateDecode";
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

    // So are subsampled CMYK JPEGs, decoded as the renderer draws them
    // (D270), and drawn as before. Sampled as libjpeg does it, the first
    // component finest: made from a YCCK one by clearing its Adobe
    // transform.
    let mut sub = Vec::new();
    let mut enc = jpeg_encoder::Encoder::new(&mut sub, 95);
    enc.set_sampling_factor(jpeg_encoder::SamplingFactor::R_4_2_0);
    enc.encode(&px, 600, 400, jpeg_encoder::ColorType::CmykAsYcck)
        .unwrap();
    let adobe = sub.windows(5).position(|w| w == b"Adobe").unwrap();
    assert_eq!(sub[adobe + 11], 2);
    sub[adobe + 11] = 0;
    let dict = "<< /Type /XObject /Subtype /Image /Width 600 /Height 400 /ColorSpace /DeviceCMYK /BitsPerComponent 8 /Filter /DCTDecode";
    let input = pdf(dict, &sub, 144.0, 96.0, false);
    let (_, doc) = save_lossy(input.clone(), ImageOptions::default());
    let (w, _, _, n) = image_of(&doc);
    assert_eq!((w, n), (300, 300 * 200 * 4));
    let err = drawn_diff(&input, OpenOptions::default(), &doc, (144, 96));
    assert!(err < 6.0, "mean error {err}");

    // Not where a later component is finer than the first, which the
    // decoder gets wrong: left as it is, by the gray conversion too.
    let mut sub = Vec::new();
    let mut enc = jpeg_encoder::Encoder::new(&mut sub, 95);
    enc.set_sampling_factor(jpeg_encoder::SamplingFactor::R_4_2_0);
    enc.encode(&px, 600, 400, jpeg_encoder::ColorType::Cmyk)
        .unwrap();
    for opts in [ImageOptions::default(), gray()] {
        let (_, doc) = save_lossy(pdf(dict, &sub, 144.0, 96.0, false), opts);
        assert_eq!(decode_stream(&doc).1, sub);
    }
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

// Grayscale conversion (D134).

fn gray() -> ImageOptions {
    ImageOptions {
        grayscale: true,
        ..ImageOptions::default()
    }
}

/// Rec. 601 luma, as the conversion computes it.
fn luma(r: u8, g: u8, b: u8) -> u8 {
    ((299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b) + 500) / 1000) as u8
}

/// The image's dictionary and its samples as stored (JPEGs decoded to one
/// gray channel).
fn gray_samples(doc: &Document) -> (Dict, Vec<u8>) {
    let (d, raw) = decode_stream(doc);
    let px = match d.get(b"Filter").and_then(Object::as_name) {
        Some(b"DCTDecode") => {
            let opts = zune_core::options::DecoderOptions::default()
                .jpeg_set_out_colorspace(zune_core::colorspace::ColorSpace::Luma);
            zune_jpeg::JpegDecoder::new_with_options(std::io::Cursor::new(&raw), opts)
                .decode()
                .unwrap()
        }
        _ => {
            let mut n = 1;
            loop {
                if let Ok(Object::Stream(s)) = doc.get(quire_pdf::ObjId::new(n, 0))
                    && s.dict.get(b"Subtype").and_then(Object::as_name) == Some(b"Image")
                {
                    break doc.decoded(s).unwrap();
                }
                n += 1;
            }
        }
    };
    (d, px)
}

fn is_device_gray(d: &Dict) -> bool {
    d.get(b"ColorSpace").and_then(Object::as_name) == Some(b"DeviceGray")
        && d.get(b"BitsPerComponent") == Some(&Object::Integer(8))
        && d.get(b"Decode").is_none()
}

#[test]
fn grayscale_turns_an_rgb_photo_into_a_gray_jpeg() {
    let px = photo(600, 400, 3);
    let dict = "<< /Type /XObject /Subtype /Image /Width 600 /Height 400 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode";
    let (colour, _) = save_lossy(
        pdf(dict, &flate(&px), 144.0, 96.0, false),
        ImageOptions::default(),
    );
    let (after, doc) = save_lossy(pdf(dict, &flate(&px), 144.0, 96.0, false), gray());
    let (d, got) = gray_samples(&doc);
    assert!(is_device_gray(&d), "{d:?}");
    assert_eq!(
        d.get(b"Filter").and_then(Object::as_name),
        Some(&b"DCTDecode"[..])
    );
    assert_eq!(got.len(), 300 * 200, "downsampled as before, one channel");
    assert!(after < colour, "{after} vs {colour}");
    // Each sample is the luma of the 2×2 source block it averages.
    let src = |x: usize, y: usize| {
        let i = (y * 600 + x) * 3;
        f64::from(luma(px[i], px[i + 1], px[i + 2]))
    };
    let err: f64 = got
        .iter()
        .enumerate()
        .map(|(p, v)| {
            let (x, y) = ((p % 300) * 2, (p / 300) * 2);
            let want = (src(x, y) + src(x + 1, y) + src(x, y + 1) + src(x + 1, y + 1)) / 4.0;
            (f64::from(*v) - want).abs()
        })
        .sum::<f64>()
        / got.len() as f64;
    assert!(err < 4.0, "mean error {err}");
}

#[test]
fn grayscale_converts_a_jpeg_even_without_a_saving() {
    // Already at 150 dpi and quality 90: the colour pass keeps it (no 10%
    // saving), but grayscale writes every converted image gray.
    let px = photo(400, 300, 3);
    let mut jpeg = Vec::new();
    jpeg_encoder::Encoder::new(&mut jpeg, 90)
        .encode(&px, 400, 300, jpeg_encoder::ColorType::Rgb)
        .unwrap();
    let dict = "<< /Type /XObject /Subtype /Image /Width 400 /Height 300 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode";
    let opts = ImageOptions {
        quality: 90,
        ..gray()
    };
    let (_, doc) = save_lossy(pdf(dict, &jpeg, 192.0, 144.0, false), opts);
    let (d, got) = gray_samples(&doc);
    assert!(is_device_gray(&d));
    assert_eq!(
        (d.get(b"Width"), got.len()),
        (Some(&Object::Integer(400)), 400 * 300)
    );
}

#[test]
fn grayscale_applies_cmyk_decode_and_drops_it() {
    // Adobe-style inverted CMYK JPEG: stored 255 means no ink. Left half
    // stores no ink (white), right half full black only (K).
    let (w, h) = (64usize, 32usize);
    let mut px: Vec<u8> = Vec::new();
    for _y in 0..h {
        for x in 0..w {
            px.extend_from_slice(if x < w / 2 {
                &[255, 255, 255, 255]
            } else {
                &[255, 255, 255, 0]
            });
        }
    }
    let mut jpeg = Vec::new();
    let mut enc = jpeg_encoder::Encoder::new(&mut jpeg, 95);
    enc.set_sampling_factor(jpeg_encoder::SamplingFactor::R_4_4_4);
    // The encoder stores 255 - v for CMYK; pass the inverse to store `px`.
    let inv: Vec<u8> = px.iter().map(|v| !v).collect();
    enc.encode(&inv, w as u16, h as u16, jpeg_encoder::ColorType::Cmyk)
        .unwrap();
    let dict = format!(
        "<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceCMYK /BitsPerComponent 8 /Decode [1 0 1 0 1 0 1 0] /Filter /DCTDecode"
    );
    let (_, doc) = save_lossy(pdf(&dict, &jpeg, 64.0, 32.0, false), gray());
    let (d, got) = gray_samples(&doc);
    assert!(is_device_gray(&d), "{d:?}");
    let left = got[(h / 2) * w + 4];
    let right = got[(h / 2) * w + w - 4];
    assert!(left > 245, "no ink is white: {left}");
    assert!(right < 70, "full K is near black: {right}");
}

#[test]
fn grayscale_keeps_line_art_lossless_and_unresampled() {
    // Flat colour blocks: line art, drawn at 300 dpi.
    let (w, h) = (600usize, 400usize);
    let colours = [
        [200u8, 30, 30],
        [20, 160, 40],
        [255, 255, 255],
        [10, 10, 200],
    ];
    let px: Vec<u8> = (0..w * h)
        .flat_map(|i| colours[((i % w) / 150 + (i / w) / 200) % 4])
        .collect();
    let dict = "<< /Type /XObject /Subtype /Image /Width 600 /Height 400 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode";
    // Drawn at 150 dpi, the default `max_dpi` (sharper line art is
    // resampled, D216).
    let (_, doc) = save_lossy(pdf(dict, &flate(&px), 288.0, 192.0, false), gray());
    let (d, got) = gray_samples(&doc);
    assert!(is_device_gray(&d));
    assert_eq!(
        d.get(b"Filter").and_then(Object::as_name),
        Some(&b"FlateDecode"[..])
    );
    let want: Vec<u8> = px.chunks(3).map(|p| luma(p[0], p[1], p[2])).collect();
    assert_eq!(got, want, "exact luma at full size");
}

#[test]
fn grayscale_gives_indexed_images_a_gray_palette_or_a_gray_jpeg() {
    let pal: String = (0..16)
        .map(|i| format!("{:02X}{:02X}{:02X}", i * 16, 255 - i * 16, (i * 37) % 256))
        .collect();
    let dict = format!(
        "<< /Type /XObject /Subtype /Image /Width 600 /Height 400 /ColorSpace [/Indexed /DeviceRGB 15 <{pal}>] /BitsPerComponent 4 /Filter /FlateDecode"
    );
    // Flat indices: line art, so only the palette changes.
    let flat = vec![0x12u8; 300 * 400];
    let z = flate(&flat);
    let (_, doc) = save_lossy(pdf(&dict, &z, 144.0, 96.0, false), gray());
    let (d, raw) = decode_stream(&doc);
    assert_eq!(raw, z, "indices kept byte for byte");
    let Some(Object::Array(cs)) = d.get(b"ColorSpace") else {
        panic!("{d:?}")
    };
    assert_eq!(cs[1].as_name(), Some(&b"DeviceGray"[..]));
    assert_eq!(cs[2], Object::Integer(15));
    let Object::String(lookup) = &cs[3] else {
        panic!()
    };
    let want: Vec<u8> = (0..16u32)
        .map(|i| luma((i * 16) as u8, (255 - i * 16) as u8, ((i * 37) % 256) as u8))
        .collect();
    assert_eq!(lookup.bytes, want);

    // Photo-like indices: a gray JPEG, smaller than the palette version.
    let idx = photo(600, 400, 1);
    let packed: Vec<u8> = idx
        .chunks(600)
        .flat_map(|row| {
            row.chunks(2)
                .map(|p| (p[0] >> 4) << 4 | (p[1] >> 4))
                .collect::<Vec<u8>>()
        })
        .collect();
    let (_, doc) = save_lossy(pdf(&dict, &flate(&packed), 144.0, 96.0, false), gray());
    let (d, got) = gray_samples(&doc);
    assert!(is_device_gray(&d), "{d:?}");
    assert_eq!(got.len(), 300 * 200);
}

#[test]
fn grayscale_leaves_gray_and_colour_keyed_images_as_they_were() {
    let px = photo(600, 400, 1);
    let dict = "<< /Type /XObject /Subtype /Image /Width 600 /Height 400 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /FlateDecode";
    let save = |o| decode_stream(&save_lossy(pdf(dict, &flate(&px), 144.0, 96.0, false), o).1);
    assert_eq!(save(ImageOptions::default()), save(gray()));
    // A colour-key /Mask names colours: out of scope, left in colour.
    let rgb = photo(60, 40, 3);
    let dict = "<< /Type /XObject /Subtype /Image /Width 60 /Height 40 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Mask [0 10 0 10 0 10] /Filter /FlateDecode";
    let (_, doc) = save_lossy(pdf(dict, &flate(&rgb), 14.4, 9.6, false), gray());
    let (d, _) = decode_stream(&doc);
    assert_eq!(
        d.get(b"ColorSpace").and_then(Object::as_name),
        Some(&b"DeviceRGB"[..])
    );
}

// JPEGs behind other filters or with /DecodeParms, and JPEG 2000 (D147).

fn filter_of(d: &Dict) -> Vec<u8> {
    match d.get(b"Filter") {
        Some(Object::Name(n)) => n.as_bytes().to_vec(),
        Some(Object::Array(a)) => a
            .iter()
            .filter_map(Object::as_name)
            .collect::<Vec<_>>()
            .join(&b' '),
        _ => Vec::new(),
    }
}

#[test]
fn grayscale_converts_jpegs_behind_other_filters_or_with_decode_parms() {
    let px = photo(400, 300, 3);
    let jpeg = jpeg_rgb(&px, 400, 300, 90);
    let want: Vec<u8> = decode_rgb(&jpeg)
        .chunks(3)
        .map(|p| luma(p[0], p[1], p[2]))
        .collect();
    let mut hex: Vec<u8> = jpeg
        .iter()
        .flat_map(|b| format!("{b:02x}").into_bytes())
        .collect();
    hex.push(b'>');
    let base = "<< /Type /XObject /Subtype /Image /Width 400 /Height 300 /ColorSpace /DeviceRGB /BitsPerComponent 8";
    for (extra, data) in [
        (
            "/Filter [/FlateDecode /DCTDecode] /DecodeParms [null << /Quality 75 >>]",
            flate(&jpeg),
        ),
        ("/Filter [/ASCIIHexDecode /DCTDecode]", hex),
        (
            "/Filter /DCTDecode /DecodeParms << /Quality 80 >>",
            jpeg.clone(),
        ),
        ("/Filter [/DCTDecode] /DecodeParms [<< >>]", jpeg.clone()),
        // As the JPEG's markers have it (YCbCr).
        (
            "/Filter /DCTDecode /DecodeParms << /ColorTransform 1 >>",
            jpeg.clone(),
        ),
    ] {
        let file = pdf(&format!("{base} {extra}"), &data, 192.0, 144.0, false);
        let (_, doc) = save_lossy(file.clone(), gray());
        let (d, got) = gray_samples(&doc);
        assert!(is_device_gray(&d), "{extra}: {d:?}");
        assert_eq!(filter_of(&d), b"DCTDecode", "{extra}");
        assert!(d.get(b"DecodeParms").is_none(), "{extra}");
        let err = mean_diff(&got, &want);
        assert!(err < 4.0, "{extra}: mean error {err}");
        // The colour pass takes them too (D270): the same pixels as a
        // plain JPEG's, without the wrapping.
        let (_, doc) = save_lossy(file.clone(), ImageOptions::default());
        let (d, raw) = decode_stream(&doc);
        assert_eq!(filter_of(&d), b"DCTDecode", "{extra}");
        assert!(d.get(b"DecodeParms").is_none(), "{extra}");
        assert!(raw.len() * 10 <= jpeg.len() * 9, "{extra}");
        let err = drawn_diff(&file, OpenOptions::default(), &doc, (192, 144));
        assert!(err < 4.0, "{extra}: mean error {err}");
        // Workers give the same bytes.
        assert_workers_agree(&file, OpenOptions::default, ImageOptions::default());
    }
    // Judged by the JPEG, not by its wrapping: at the same quality a new
    // generation saves next to nothing, though far less than the hex.
    let file = pdf(
        &format!("{base} /Filter /DCTDecode"),
        &jpeg,
        192.0,
        144.0,
        false,
    );
    let same = decode_stream(&save_lossy(file, ImageOptions::default()).1).1;
    let mut hex: Vec<u8> = same
        .iter()
        .flat_map(|b| format!("{b:02x}").into_bytes())
        .collect();
    hex.push(b'>');
    let file = pdf(
        &format!("{base} /Filter [/ASCIIHexDecode /DCTDecode]"),
        &hex,
        192.0,
        144.0,
        false,
    );
    assert_eq!(
        decode_stream(&save_lossy(file, ImageOptions::default()).1).1,
        hex
    );
    // Left as they are: a /ColorTransform the markers contradict, which
    // readers disagree on, DCT that isn't the last filter, and damage.
    let whole = flate(&jpeg);
    let cut = whole[..whole.len() / 2].to_vec();
    for (extra, data) in [
        (
            "/Filter /DCTDecode /DecodeParms << /ColorTransform 0 >>",
            jpeg.clone(),
        ),
        ("/Filter [/DCTDecode /FlateDecode]", flate(&jpeg)),
        // Damaged data in front of the JPEG.
        ("/Filter [/FlateDecode /DCTDecode]", cut.clone()),
    ] {
        let file = pdf(&format!("{base} {extra}"), &data, 192.0, 144.0, false);
        for opts in [gray(), ImageOptions::default()] {
            let (d, raw) = decode_stream(&save_lossy(file.clone(), opts).1);
            assert_eq!(
                d.get(b"ColorSpace").and_then(Object::as_name),
                Some(&b"DeviceRGB"[..]),
                "{extra}"
            );
            assert_eq!(raw, data, "{extra}");
        }
    }
}

#[test]
fn grayscale_converts_ycck_decoded_rgb_indexed_and_unfiltered_images() {
    // Adobe YCCK (Photoshop's CMYK JPEG): white, 100% K and cyan bands,
    // gray as the renderer draws them.
    let cmyk: Vec<u8> = (0..96 * 32)
        .flat_map(|i| match (i % 96) / 32 {
            0 => [0, 0, 0, 0],
            1 => [0, 0, 0, 255],
            _ => [255, 0, 0, 0],
        })
        .collect();
    // Stored inverted, as Adobe writes CMYK, and subsampled 4:2:0.
    let inverted: Vec<u8> = cmyk.iter().map(|v| 255 - v).collect();
    let mut ycck = Vec::new();
    let mut enc = jpeg_encoder::Encoder::new(&mut ycck, 95);
    enc.set_sampling_factor(jpeg_encoder::SamplingFactor::R_4_2_0);
    enc.encode(&inverted, 96, 32, jpeg_encoder::ColorType::CmykAsYcck)
        .unwrap();
    let dict = "<< /Type /XObject /Subtype /Image /Width 96 /Height 32 /ColorSpace /DeviceCMYK /BitsPerComponent 8 /Filter /DCTDecode";
    let (_, doc) = save_lossy(pdf(dict, &ycck, 96.0, 32.0, false), gray());
    let (d, got) = gray_samples(&doc);
    assert!(is_device_gray(&d), "{d:?}");
    let at = |x: usize| i32::from(got[16 * 96 + x]);
    assert!(at(16) > 245 && at(48) < 10, "{} {}", at(16), at(48));
    assert!((at(80) - 130).abs() < 10, "{}", at(80));

    // RGB with an inverting /Decode: the gray of the inverted colours.
    let px = photo(60, 40, 3);
    let dict = "<< /Type /XObject /Subtype /Image /Width 60 /Height 40 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Decode [1 0 1 0 1 0] /Filter /FlateDecode";
    let (_, doc) = save_lossy(pdf(dict, &flate(&px), 60.0, 40.0, false), gray());
    let (d, got) = gray_samples(&doc);
    assert!(is_device_gray(&d), "{d:?}");
    let want: Vec<u8> = px
        .chunks(3)
        .map(|p| luma(255 - p[0], 255 - p[1], 255 - p[2]))
        .collect();
    assert!(mean_diff(&got, &want) < 4.0);

    // Indexed with /Decode [0 255], which maps indices as they are.
    let idx: Vec<u8> = (0..32 * 8).map(|i| (i % 2) as u8).collect();
    let dict = "<< /Type /XObject /Subtype /Image /Width 32 /Height 8 /ColorSpace [/Indexed /DeviceRGB 1 <ff000000ff00>] /BitsPerComponent 8 /Decode [0 255] /Filter /FlateDecode";
    let (_, doc) = save_lossy(pdf(dict, &flate(&idx), 32.0, 8.0, false), gray());
    let (d, _) = decode_stream(&doc);
    let cs = format!("{:?}", d.get(b"ColorSpace"));
    assert!(
        cs.contains("DeviceGray") && !cs.contains("DeviceRGB"),
        "{cs}"
    );
    // Not another /Decode: left in colour.
    let other = dict.replace("/Decode [0 255]", "/Decode [255 0]");
    let (d, _) = decode_stream(&save_lossy(pdf(&other, &flate(&idx), 32.0, 8.0, false), gray()).1);
    assert!(format!("{:?}", d.get(b"ColorSpace")).contains("DeviceRGB"));

    // Unfiltered samples and an ASCIIHex + Flate chain.
    let px = photo(60, 40, 3);
    let want: Vec<u8> = px.chunks(3).map(|p| luma(p[0], p[1], p[2])).collect();
    let mut hex: Vec<u8> = flate(&px)
        .iter()
        .flat_map(|b| format!("{b:02x}").into_bytes())
        .collect();
    hex.push(b'>');
    let base = "<< /Type /XObject /Subtype /Image /Width 60 /Height 40 /ColorSpace /DeviceRGB /BitsPerComponent 8";
    for (extra, data) in [
        ("", px.clone()),
        ("/Filter [/ASCIIHexDecode /FlateDecode]", hex),
    ] {
        let file = pdf(&format!("{base} {extra}"), &data, 60.0, 40.0, false);
        let (_, doc) = save_lossy(file.clone(), gray());
        let (d, got) = gray_samples(&doc);
        assert!(is_device_gray(&d), "{extra}: {d:?}");
        assert!(mean_diff(&got, &want) < 4.0, "{extra}");
        // The colour pass takes them too since D210: see
        // `unfiltered_and_wrapped_samples_are_recompressed`.
    }
}

/// A page drawing a 64 × 48 RGB image at 300 dpi whose soft mask has
/// `/Matte` (colours premultiplied towards it); with `shared`, a second
/// image no page draws uses the same mask.
fn matte_pdf(shared: bool) -> Vec<u8> {
    let (w, h) = (64usize, 48usize);
    let matte = [255.0f64, 230.0, 200.0];
    let alpha: Vec<u8> = (0..w * h)
        .map(|i| ((i % w) * 255 / (w - 1)) as u8)
        .collect();
    let colour = photo(w, h, 3);
    let pre: Vec<u8> = colour
        .chunks(3)
        .zip(&alpha)
        .flat_map(|(c, &a)| {
            let a = f64::from(a) / 255.0;
            (0..3)
                .map(|k| (matte[k] + a * (f64::from(c[k]) - matte[k])).round() as u8)
                .collect::<Vec<_>>()
        })
        .collect();
    let stream = |dict: String, data: &[u8]| {
        let mut o = format!("{dict} /Length {} >>\nstream\n", data.len()).into_bytes();
        o.extend_from_slice(data);
        o.extend_from_slice(b"\nendstream");
        o
    };
    let content = b"q 15.36 0 0 11.52 36 36 cm /Im0 Do Q";
    let img = format!(
        "<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceRGB /BitsPerComponent 8 /SMask 6 0 R /Filter /FlateDecode"
    );
    let mut objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R /Resources << /XObject << /Im0 5 0 R >> >> >>".to_vec(),
        stream("<<".into(), content),
        stream(img.clone(), &flate(&pre)),
        stream(
            format!("<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceGray /BitsPerComponent 8 /Matte [1 0.902 0.7843] /Filter /FlateDecode"),
            &flate(&alpha),
        ),
    ];
    if shared {
        objs.push(stream(img, &flate(&pre)));
    }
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

/// The first image's dictionary and its soft mask's `/Matte`.
fn image_and_matte(doc: &Document) -> (Dict, Option<Object>) {
    let (d, _) = decode_stream(doc);
    let Some(Object::Ref(m)) = d.get(b"SMask") else {
        panic!("no mask: {d:?}");
    };
    let Ok(Object::Stream(m)) = doc.get(*m) else {
        panic!("mask")
    };
    (d.clone(), m.dict.get(b"Matte").cloned())
}

#[test]
fn grayscale_converts_images_whose_mask_has_a_matte() {
    let gray_page = |doc: &Document| {
        let mut o = RenderOptions::default();
        o.format = PixelFormat::Gray;
        o.scale = 4.0;
        doc.render_page(0, &o).unwrap().data
    };
    let file = matte_pdf(false);
    let before = gray_page(&Document::open(file.clone(), OpenOptions::default()).unwrap());
    let (_, doc) = save_lossy(file.clone(), gray());
    let (d, matte) = image_and_matte(&doc);
    assert!(is_device_gray(&d), "{d:?}");
    // At its own size, though drawn at 300 dpi: the mask must match.
    assert_eq!(d.get(b"Width"), Some(&Object::Integer(64)));
    let Some(Object::Array(m)) = matte else {
        panic!("{matte:?}")
    };
    let y = match m.as_slice() {
        [Object::Real(v)] => *v,
        other => panic!("{other:?}"),
    };
    assert!(
        (y - (0.299 + 0.587 * 0.902 + 0.114 * 0.7843)).abs() < 1e-3,
        "{y}"
    );
    let after = gray_page(&doc);
    let diff = mean_diff(&before, &after);
    assert!(diff < 1.0, "{diff}");

    // Workers give the same bytes.
    let src = Document::open(file.clone(), OpenOptions::default()).unwrap();
    let opts = SaveOptions {
        images: Some(gray()),
        ..SaveOptions::default()
    };
    let results = src
        .image_jobs(&gray())
        .iter()
        .map(|j| (j.id, quire_pdf::run_image_job(&j.data)))
        .collect();
    assert_eq!(
        src.save_with_images(&opts, &results).unwrap(),
        src.save(&opts).unwrap()
    );

    // The colour pass leaves it, and so does gray when another image
    // uses the mask: it can't have two mattes.
    for (file, opts) in [(file, ImageOptions::default()), (matte_pdf(true), gray())] {
        let (_, doc) = save_lossy(file, opts);
        let (d, matte) = image_and_matte(&doc);
        assert_eq!(
            d.get(b"ColorSpace").and_then(Object::as_name),
            Some(&b"DeviceRGB"[..])
        );
        assert!(matches!(matte, Some(Object::Array(m)) if m.len() == 3));
    }
}

/// Opens with a JPEG 2000 decoder that gives `img` for data starting `J2K`
/// (one channel also as indices, without a palette).
fn jpx_stub(img: quire_pdf::JpxImage, calls: std::sync::Arc<AtomicUsize>) -> OpenOptions {
    OpenOptions {
        codecs: quire_pdf::Codecs::none().with_jpx(move |data, opts| {
            calls.fetch_add(1, Ordering::Relaxed);
            (data.starts_with(b"J2K") && (opts.palette || img.channels == 1) && opts.scale == 1)
                .then(|| img.clone())
        }),
        ..OpenOptions::default()
    }
}

fn jpx_image(
    w: usize,
    h: usize,
    channels: usize,
    alpha: bool,
    data: Vec<u8>,
) -> quire_pdf::JpxImage {
    quire_pdf::JpxImage {
        width: w,
        height: h,
        channels,
        alpha,
        space: quire_pdf::JpxSpace::Unknown,
        data,
    }
}

const JPX_DICT: &str =
    "<< /Type /XObject /Subtype /Image /Width 400 /Height 300 /Filter /JPXDecode";

#[test]
fn grayscale_converts_jpeg_2000_with_the_documents_decoder() {
    let px = photo(400, 300, 3);
    let calls = std::sync::Arc::new(AtomicUsize::new(0));
    let open = || jpx_stub(jpx_image(400, 300, 3, false, px.clone()), calls.clone());
    // As large as a JPEG 2000 photo would be, so the gray JPEG fits in it.
    let mut j2k = b"J2K".to_vec();
    j2k.resize(200_000, 0);
    // Drawn at 300 dpi: halved, as other sources are.
    for dict in [
        format!("{JPX_DICT} /ColorSpace /DeviceRGB /BitsPerComponent 8"),
        // No colour space: the data's.
        format!("{JPX_DICT} /Decode [1 0 1 0 1 0]"),
    ] {
        let file = pdf(&dict, &j2k, 96.0, 72.0, false);
        let (_, doc) = save_opened(file.clone(), open(), gray());
        let (d, got) = gray_samples(&doc);
        assert!(is_device_gray(&d), "{d:?}");
        assert!(d.get(b"SMaskInData").is_none());
        assert_eq!(d.get(b"Width"), Some(&Object::Integer(200)));
        assert_eq!(got.len(), 200 * 150);
        let src = |x: usize, y: usize| {
            let i = (y * 400 + x) * 3;
            f64::from(luma(px[i], px[i + 1], px[i + 2]))
        };
        let err: f64 = got
            .iter()
            .enumerate()
            .map(|(p, v)| {
                let (x, y) = ((p % 200) * 2, (p / 200) * 2);
                let want = (src(x, y) + src(x + 1, y) + src(x, y + 1) + src(x + 1, y + 1)) / 4.0;
                (f64::from(*v) - want).abs()
            })
            .sum::<f64>()
            / got.len() as f64;
        assert!(err < 4.0, "mean error {err}");

        // Workers give the same bytes.
        let doc = Document::open(file.clone(), open()).unwrap();
        let opts = SaveOptions {
            images: Some(gray()),
            ..SaveOptions::default()
        };
        let results = doc
            .image_jobs(&gray())
            .iter()
            .map(|j| (j.id, quire_pdf::run_image_job(&j.data)))
            .collect();
        assert_eq!(
            doc.save_with_images(&opts, &results).unwrap(),
            doc.save(&opts).unwrap()
        );
        // The colour pass needs a colour space in the dictionary (D270).
        let (d, _) = decode_stream(&save_opened(file.clone(), open(), ImageOptions::default()).1);
        let given = dict.contains("/ColorSpace");
        let want: &[u8] = if given { b"DCTDecode" } else { b"JPXDecode" };
        assert_eq!(filter_of(&d), want);
        // Left as JPEG 2000 without a decoder.
        let none = OpenOptions {
            codecs: quire_pdf::Codecs::none(),
            ..OpenOptions::default()
        };
        let (d, _) = decode_stream(&save_opened(file, none, gray()).1);
        assert_eq!(filter_of(&d), b"JPXDecode");
    }
    // A gray JPEG no larger than the JPEG 2000 data where it can be: at a
    // lower quality.
    let budget = |len: usize| {
        let mut data = b"J2K".to_vec();
        data.resize(len, 0);
        let file = pdf(
            &format!("{JPX_DICT} /ColorSpace /DeviceRGB"),
            &data,
            96.0,
            72.0,
            false,
        );
        decode_stream(&save_opened(file, open(), gray()).1).1.len()
    };
    let (full, fits) = (budget(200_000), budget(1_500));
    assert!(fits <= 1_500 && fits < full, "{fits} {full}");
    // Not even at min_quality: the smallest there is.
    assert!(budget(100) < fits);
    // A DeviceGray image whose data has three channels is left.
    let file = pdf(
        &format!("{JPX_DICT} /ColorSpace /DeviceGray"),
        &j2k,
        96.0,
        72.0,
        false,
    );
    assert_eq!(decode_stream(&save_opened(file, open(), gray()).1).1, j2k);
}

#[test]
fn grayscale_jpeg_2000_alpha_cmyk_and_gray_data() {
    let calls = std::sync::Arc::new(AtomicUsize::new(0));
    // RGBA: the alpha is dropped, unless /SMaskInData makes it the mask.
    let rgba: Vec<u8> = (0..64 * 32)
        .flat_map(|i| [200, 40, (i % 256) as u8, 128])
        .collect();
    let open = || jpx_stub(jpx_image(64, 32, 3, true, rgba.clone()), calls.clone());
    let dict = "<< /Type /XObject /Subtype /Image /Width 64 /Height 32 /Filter /JPXDecode";
    let (d, got) =
        gray_samples(&save_opened(pdf(dict, b"J2K", 64.0, 32.0, false), open(), gray()).1);
    assert!(is_device_gray(&d), "{d:?}");
    let want: Vec<u8> = rgba.chunks(4).map(|p| luma(p[0], p[1], p[2])).collect();
    assert!(mean_diff(&got, &want) < 2.0);
    let masked = format!("{dict} /SMaskInData 1");
    let (d, _) =
        decode_stream(&save_opened(pdf(&masked, b"J2K", 64.0, 32.0, false), open(), gray()).1);
    assert_eq!(filter_of(&d), b"JPXDecode");
    // CMYK data under an RGB dictionary: drawn as the data's CMYK, so
    // converted as CMYK (white, 100% K, cyan).
    let cmyk: Vec<u8> = (0..48 * 16)
        .flat_map(|i| match (i % 48) / 16 {
            0 => [0, 0, 0, 0],
            1 => [0, 0, 0, 255],
            _ => [255, 0, 0, 0],
        })
        .collect();
    let open = || jpx_stub(jpx_image(48, 16, 4, false, cmyk.clone()), calls.clone());
    let dict = "<< /Type /XObject /Subtype /Image /Width 48 /Height 16 /ColorSpace /DeviceRGB /Filter /JPXDecode";
    let (d, got) =
        gray_samples(&save_opened(pdf(dict, b"J2K", 48.0, 16.0, false), open(), gray()).1);
    assert!(is_device_gray(&d), "{d:?}");
    let at = |x: usize| i32::from(got[8 * 48 + x]);
    assert!(at(8) > 250 && at(24) < 6, "{} {}", at(8), at(24));
    assert!((at(40) - 130).abs() < 8, "{}", at(40));
    // One channel of data doesn't fit an RGB dictionary: left.
    let open = || {
        jpx_stub(
            jpx_image(48, 16, 1, false, vec![90; 48 * 16]),
            calls.clone(),
        )
    };
    let (d, _) =
        decode_stream(&save_opened(pdf(dict, b"J2K", 48.0, 16.0, false), open(), gray()).1);
    assert_eq!(filter_of(&d), b"JPXDecode");
}

#[cfg(feature = "jpx")]
#[test]
fn grayscale_converts_jpeg_2000_files() {
    // Fixtures shared with the renderer's tests: 16 × 8, red then blue,
    // and a bare codestream of indices 0 then 1.
    let read =
        |n: &str| std::fs::read(format!("{}/tests/data/{n}", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let dict = "<< /Type /XObject /Subtype /Image /Width 16 /Height 8 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /JPXDecode";
    let (_, doc) = save_lossy(pdf(dict, &read("jpx-rgb.jp2"), 16.0, 8.0, false), gray());
    let (d, got) = gray_samples(&doc);
    assert!(is_device_gray(&d), "{d:?}");
    let (l, r) = (got[4 * 16 + 2], got[4 * 16 + 13]);
    assert!(
        l.abs_diff(luma(255, 0, 0)) < 6 && r.abs_diff(luma(0, 0, 255)) < 6,
        "{l} {r}"
    );
    // Indexed: a gray palette over the same JPEG 2000 data, or a gray JPEG.
    let dict = "<< /Type /XObject /Subtype /Image /Width 16 /Height 8 /ColorSpace [/Indexed /DeviceRGB 1 <00ff00ff00ff>] /BitsPerComponent 8 /Filter /JPXDecode";
    let (_, doc) = save_lossy(pdf(dict, &read("jpx-index.j2k"), 16.0, 8.0, false), gray());
    let (d, _) = decode_stream(&doc);
    let cs = format!("{:?}", d.get(b"ColorSpace"));
    assert!(
        cs.contains("DeviceGray") && !cs.contains("DeviceRGB"),
        "{cs}"
    );
    // Index 0 (green) left of index 1 (magenta), drawn as their grays.
    let page = render_gray(&doc);
    assert_eq!(page.len(), 612 * 792);
    let px = |x: usize| page[(792 - 40) * 612 + x];
    assert!(px(38).abs_diff(luma(0, 255, 0)) < 6, "{}", px(38));
    assert!(px(49).abs_diff(luma(255, 0, 255)) < 6, "{}", px(49));
}

// Black-and-white scans to 1-bit (D135).

fn bilevel(dpi: u32) -> ImageOptions {
    ImageOptions {
        bilevel: Some(dpi),
        ..ImageOptions::default()
    }
}

/// A `w×h` scan of text-like strokes: ink 25 and paper 235, one
/// anti-aliased pixel of random coverage at each stroke edge, `noise` added
/// to every sample.
/// `ink` colours the strokes (RGB) when `comps` is 3.
fn scan(w: usize, h: usize, comps: usize, noise: u32, ink: [u8; 3]) -> Vec<u8> {
    let mut seed = 0x9E37_79B9u32;
    let mut rnd = move |n: u32| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed % n
    };
    // Coverage per pixel: 0 paper, 2 ink, 1 edge.
    let mut cov = vec![0u8; w * h];
    for line in 0..h / 36 {
        let mut x = 30;
        while x + 20 < w {
            let (gw, y0) = (rnd(9) as usize + 4, line * 36 + 8);
            for y in y0..y0 + 14 {
                for xx in x - 1..=x + gw {
                    cov[y * w + xx] = if xx < x || xx == x + gw { 1 } else { 2 };
                }
            }
            x += gw + rnd(8) as usize + 4;
        }
    }
    let mut out = Vec::with_capacity(w * h * comps);
    for &c in &cov {
        // An edge pixel's coverage varies, as on slanted anti-aliased edges.
        let cover = i32::try_from(rnd(9)).unwrap() + 1;
        let inks: &[u8] = if comps == 3 { &ink } else { &[25] };
        for &inkv in inks {
            let v = match c {
                0 => 235i32,
                2 => i32::from(inkv),
                _ => 235 + (i32::from(inkv) - 235) * cover / 10,
            };
            let n = if noise > 0 {
                rnd(2 * noise + 1) as i32 - noise as i32
            } else {
                0
            };
            out.push((v + n).clamp(0, 255) as u8);
        }
    }
    out
}

fn render_gray(doc: &Document) -> Vec<u8> {
    let mut o = RenderOptions::default();
    o.format = PixelFormat::Gray;
    doc.render_page(0, &o).unwrap().data
}

fn mean_diff(a: &[u8], b: &[u8]) -> f64 {
    assert_eq!(a.len(), b.len());
    a.iter()
        .zip(b)
        .map(|(&x, &y)| f64::from(x.abs_diff(y)))
        .sum::<f64>()
        / a.len() as f64
}

/// 1-bit DeviceGray G4, with `/Decode` absent or mapping 0 to a dark ink
/// gray and 1 to a light paper gray.
fn is_g4_1bit(d: &Dict) -> bool {
    // Plain black and white, or a two-gray palette (dark ink, light paper).
    // Never `/Decode`: pdf.js reads any 1-bit gray `/Decode` as `[1 0]`.
    let levels = match d.get(b"ColorSpace") {
        Some(Object::Name(n)) => n.as_bytes() == b"DeviceGray",
        Some(Object::Array(a)) => match a.as_slice() {
            [
                Object::Name(i),
                Object::Name(g),
                Object::Integer(1),
                Object::String(s),
            ] => {
                i.as_bytes() == b"Indexed"
                    && g.as_bytes() == b"DeviceGray"
                    && matches!(s.bytes.as_slice(), [ink, paper] if *ink < 77 && *paper > 153)
            }
            _ => false,
        },
        _ => false,
    };
    d.get(b"Filter").and_then(Object::as_name) == Some(b"CCITTFaxDecode")
        && d.get(b"BitsPerComponent") == Some(&Object::Integer(1))
        && d.get(b"Decode").is_none()
        && levels
}

/// 900×1200 drawn at 216×288 pt: 300 dpi.
const SCAN_W: usize = 900;
const SCAN_H: usize = 1200;

fn scan_pdf(cs: &str, data: &[u8], filter: &str, w_pt: f64) -> Vec<u8> {
    let dict = format!(
        "<< /Type /XObject /Subtype /Image /Width {SCAN_W} /Height {SCAN_H} /ColorSpace {cs} /BitsPerComponent 8 /Filter {filter}"
    );
    pdf(&dict, data, w_pt, w_pt * 4.0 / 3.0, false)
}

#[test]
fn bilevel_turns_gray_and_rgb_scans_into_1_bit_g4() {
    let gray = scan(SCAN_W, SCAN_H, 1, 10, [0; 3]);
    let rgb = scan(SCAN_W, SCAN_H, 3, 10, [20, 25, 30]);
    let mut jpeg = Vec::new();
    jpeg_encoder::Encoder::new(&mut jpeg, 85)
        .encode(
            &rgb,
            SCAN_W as u16,
            SCAN_H as u16,
            jpeg_encoder::ColorType::Rgb,
        )
        .unwrap();
    for (name, input) in [
        (
            "gray flate",
            scan_pdf("/DeviceGray", &flate(&gray), "/FlateDecode", 216.0),
        ),
        (
            "rgb jpeg",
            scan_pdf("/DeviceRGB", &jpeg, "/DCTDecode", 216.0),
        ),
    ] {
        let before = render_gray(&Document::open(input.clone(), OpenOptions::default()).unwrap());
        let (len, doc) = save_lossy(input.clone(), bilevel(300));
        let (d, raw) = decode_stream(&doc);
        assert!(is_g4_1bit(&d), "{name}: {d:?}");
        assert!(
            matches!(d.get(b"ColorSpace"), Some(Object::Array(_))),
            "paper 235 is kept as a palette: {d:?}"
        );
        assert_eq!(
            d.get(b"Width"),
            Some(&Object::Integer(SCAN_W as i64)),
            "{name}"
        );
        // Far smaller than the colour lossy pass, and it looks the same.
        let (lossy, _) = save_lossy(input, ImageOptions::default());
        assert!(
            len * 3 < lossy,
            "{name}: {len} vs {lossy}, G4 {}",
            raw.len()
        );
        // Within D23's limit, and well within: ink and paper keep their grays.
        let diff = mean_diff(&before, &render_gray(&doc));
        assert!(diff < 2.0, "{name}: {diff}");
    }
}

#[test]
fn bilevel_resamples_to_its_resolution_and_handles_clean_line_art() {
    // Drawn at 600 dpi: 1-bit at 300 dpi has half the pixels each way.
    let gray = scan(SCAN_W, SCAN_H, 1, 10, [0; 3]);
    let (_, doc) = save_lossy(
        scan_pdf("/DeviceGray", &flate(&gray), "/FlateDecode", 108.0),
        bilevel(300),
    );
    let (d, _) = decode_stream(&doc);
    assert!(is_g4_1bit(&d));
    assert_eq!(d.get(b"Width"), Some(&Object::Integer(450)));
    assert_eq!(d.get(b"Height"), Some(&Object::Integer(600)));
    // Noise-free strokes compress well enough to count as line art, which
    // the lossy pass keeps; 1-bit still replaces them.
    let clean = flate(&scan(SCAN_W, SCAN_H, 1, 0, [0; 3]));
    let input = scan_pdf("/DeviceGray", &clean, "/FlateDecode", 216.0);
    let (_, doc) = save_lossy(input.clone(), ImageOptions::default());
    assert_eq!(decode_stream(&doc).1, clean);
    let (_, doc) = save_lossy(input, bilevel(300));
    let (d, raw) = decode_stream(&doc);
    assert!(is_g4_1bit(&d), "{} vs {}", raw.len(), clean.len());
}

#[test]
fn bilevel_leaves_photos_colour_small_and_low_resolution_images_alone() {
    let not_1bit = |input: Vec<u8>, what: &str| {
        let (_, doc) = save_lossy(input.clone(), bilevel(300));
        let (d, raw) = decode_stream(&doc);
        assert!(!is_g4_1bit(&d), "{what}");
        // The rest of the pass does what it does without bilevel.
        let (_, plain) = save_lossy(input, ImageOptions::default());
        assert_eq!((d, raw), decode_stream(&plain), "{what}");
    };
    let photo_px = photo(SCAN_W, SCAN_H, 1);
    not_1bit(
        scan_pdf("/DeviceGray", &flate(&photo_px), "/FlateDecode", 216.0),
        "photo",
    );
    let red = scan(SCAN_W, SCAN_H, 3, 10, [200, 30, 30]);
    not_1bit(
        scan_pdf("/DeviceRGB", &flate(&red), "/FlateDecode", 216.0),
        "red ink",
    );
    let gray = scan(SCAN_W, SCAN_H, 1, 10, [0; 3]);
    // 900 px over 6 in: 150 dpi.
    not_1bit(
        scan_pdf("/DeviceGray", &flate(&gray), "/FlateDecode", 432.0),
        "150 dpi",
    );
    let mut boxed = gray.clone();
    for y in 300..500 {
        for x in 200..500 {
            boxed[y * SCAN_W + x] = 150;
        }
    }
    not_1bit(
        scan_pdf("/DeviceGray", &flate(&boxed), "/FlateDecode", 216.0),
        "gray box",
    );
    // Under 250,000 pixels.
    let small = scan(400, 500, 1, 10, [0; 3]);
    let dict = "<< /Type /XObject /Subtype /Image /Width 400 /Height 500 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /FlateDecode";
    not_1bit(pdf(dict, &flate(&small), 96.0, 120.0, false), "small");
}

#[test]
fn bilevel_with_grayscale_keeps_grayscale_output_for_other_images() {
    // A colour JPEG photo: the 1-bit try decodes colour, then gives way to
    // the gray conversion, which must match grayscale alone.
    let px = photo(SCAN_W, SCAN_H, 3);
    let mut jpeg = Vec::new();
    jpeg_encoder::Encoder::new(&mut jpeg, 85)
        .encode(
            &px,
            SCAN_W as u16,
            SCAN_H as u16,
            jpeg_encoder::ColorType::Rgb,
        )
        .unwrap();
    let input = scan_pdf("/DeviceRGB", &jpeg, "/DCTDecode", 216.0);
    let both = ImageOptions {
        grayscale: true,
        ..bilevel(300)
    };
    let (_, a) = save_lossy(input.clone(), both.clone());
    let (_, b) = save_lossy(input, gray());
    assert_eq!(decode_stream(&a), decode_stream(&b));
    // A gray scan with both: 1-bit, which is gray too.
    let g = scan(SCAN_W, SCAN_H, 1, 10, [0; 3]);
    let (_, doc) = save_lossy(
        scan_pdf("/DeviceGray", &flate(&g), "/FlateDecode", 216.0),
        both,
    );
    assert!(is_g4_1bit(&decode_stream(&doc).0));
}

#[test]
fn bilevel_jobs_on_workers_give_the_same_bytes() {
    let gray = scan(SCAN_W, SCAN_H, 1, 10, [0; 3]);
    let doc = Document::open(
        scan_pdf("/DeviceGray", &flate(&gray), "/FlateDecode", 216.0),
        OpenOptions::default(),
    )
    .unwrap();
    let opts = SaveOptions {
        images: Some(bilevel(300)),
        ..SaveOptions::default()
    };
    let jobs = doc.image_jobs(&bilevel(300));
    assert_eq!(jobs.len(), 1);
    let results = jobs
        .iter()
        .map(|j| (j.id, quire_pdf::run_image_job(&j.data)))
        .collect();
    assert_eq!(
        doc.save_with_images(&opts, &results).unwrap(),
        doc.save(&opts).unwrap()
    );
}

fn ssim_target(min_ssim: u16, min_quality: u8, quality: u8) -> ImageOptions {
    ImageOptions {
        quality,
        min_quality,
        min_ssim: Some(min_ssim),
        ..ImageOptions::default()
    }
}

/// Mean SSIM over 8×8 blocks (Wang et al. 2004, K1 0.01, K2 0.03), as
/// D136 measures it, written out separately here.
fn mean_ssim(a: &[u8], b: &[u8], w: usize, h: usize) -> f64 {
    let (c1, c2) = (6.5025, 58.5225);
    let (mut total, mut n) = (0.0, 0.0);
    for by in (0..h / 8).map(|i| i * 8) {
        for bx in (0..w / 8).map(|i| i * 8) {
            let at = |p: &[u8], x: usize, y: usize| f64::from(p[(by + y) * w + bx + x]);
            let (mut sa, mut sb, mut saa, mut sbb, mut sab) = (0.0, 0.0, 0.0, 0.0, 0.0);
            for y in 0..8 {
                for x in 0..8 {
                    let (va, vb) = (at(a, x, y), at(b, x, y));
                    sa += va;
                    sb += vb;
                    saa += va * va;
                    sbb += vb * vb;
                    sab += va * vb;
                }
            }
            let (ma, mb) = (sa / 64.0, sb / 64.0);
            let (va, vb, cov) = (
                (saa - sa * ma) / 63.0,
                (sbb - sb * mb) / 63.0,
                (sab - sa * mb) / 63.0,
            );
            total += (2.0 * ma * mb + c1) * (2.0 * cov + c2)
                / ((ma * ma + mb * mb + c1) * (va + vb + c2));
            n += 1.0;
        }
    }
    total / n
}

/// The luma of the saved image's JPEG, decoded to RGB.
fn jpeg_luma(doc: &Document) -> Vec<u8> {
    let (d, enc) = raw_stream(doc);
    assert_eq!(
        d.get(b"Filter").and_then(Object::as_name),
        Some(&b"DCTDecode"[..])
    );
    let opts = zune_core::options::DecoderOptions::default()
        .jpeg_set_out_colorspace(zune_core::colorspace::ColorSpace::RGB);
    let rgb = zune_jpeg::JpegDecoder::new_with_options(std::io::Cursor::new(enc), opts)
        .decode()
        .unwrap();
    rgb.as_chunks::<3>()
        .0
        .iter()
        .map(|&[r, g, b]| luma(r, g, b))
        .collect()
}

/// The only image's dictionary and stored (still encoded) bytes.
fn raw_stream(doc: &Document) -> (Dict, Vec<u8>) {
    for n in 1..100 {
        if let Ok(Object::Stream(s)) = doc.get(quire_pdf::ObjId::new(n, 0))
            && s.dict.get(b"Subtype").and_then(Object::as_name) == Some(b"Image")
        {
            return (s.dict.clone(), doc.raw(s).unwrap().to_vec());
        }
    }
    panic!("no image");
}

/// Noise over a mid gray: detail SSIM punishes losing.
fn busy(w: usize, h: usize) -> Vec<u8> {
    let mut seed = 0x2545_f491_u32;
    (0..w * h * 3)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (64 + seed % 128) as u8
        })
        .collect()
}

#[test]
fn min_ssim_picks_the_lowest_quality_that_stays_similar() {
    // 600 px over 4 in: 150 dpi, so nothing is resampled.
    let dict = "<< /Type /XObject /Subtype /Image /Width 600 /Height 400 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode";
    let ratio = |px: &[u8]| {
        let input = pdf(dict, &flate(px), 288.0, 192.0, false);
        let fixed = ImageOptions {
            quality: 90,
            ..ImageOptions::default()
        };
        let (fixed_len, _) = save_lossy(input.clone(), fixed);
        let (len, doc) = save_lossy(input, ssim_target(955, 30, 90));
        let want: Vec<u8> = px
            .as_chunks::<3>()
            .0
            .iter()
            .map(|&[r, g, b]| luma(r, g, b))
            .collect();
        let got = mean_ssim(&want, &jpeg_luma(&doc), 600, 400);
        assert!(got >= 0.955, "mean SSIM {got}");
        len as f64 / fixed_len as f64
    };
    // A smooth photo needs far less than quality 90; noise keeps more.
    let smooth = ratio(&photo(600, 400, 3));
    let noisy = ratio(&busy(600, 400));
    assert!(smooth < 0.6, "smooth: {smooth}");
    assert!(noisy > smooth, "noisy {noisy} vs smooth {smooth}");
}

#[test]
fn min_ssim_falls_back_to_quality_and_caps_min_quality() {
    let dict = "<< /Type /XObject /Subtype /Image /Width 600 /Height 400 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode";
    let input = pdf(dict, &flate(&photo(600, 400, 3)), 288.0, 192.0, false);
    let save = |o: ImageOptions| {
        Document::open(input.clone(), OpenOptions::default())
            .unwrap()
            .save(&SaveOptions {
                images: Some(o),
                ..SaveOptions::default()
            })
            .unwrap()
    };
    let fixed = |quality| {
        save(ImageOptions {
            quality,
            ..ImageOptions::default()
        })
    };
    // A target of 1.000 is never reached by a lossy copy: `quality` it is.
    assert_eq!(save(ssim_target(1000, 30, 80)), fixed(80));
    // `min_quality` above `quality` leaves no range: `quality` again.
    assert_eq!(save(ssim_target(500, 95, 60)), fixed(60));
    // Off by default.
    assert_eq!(ImageOptions::default().min_ssim, None);
}

#[test]
fn min_ssim_works_with_grayscale_jpegs_and_on_workers() {
    let px = photo(800, 600, 3);
    let mut jpeg = Vec::new();
    jpeg_encoder::Encoder::new(&mut jpeg, 95)
        .encode(&px, 800, 600, jpeg_encoder::ColorType::Rgb)
        .unwrap();
    let dict = "<< /Type /XObject /Subtype /Image /Width 800 /Height 600 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode";
    // 800 px over 2 in = 400 dpi -> 150 dpi = 300 px; and at its own size.
    for (w_pt, max_dpi) in [(144.0, Some(150)), (144.0, None)] {
        let doc =
            Document::open(pdf(dict, &jpeg, w_pt, 108.0, false), OpenOptions::default()).unwrap();
        for grayscale in [false, true] {
            let io = ImageOptions {
                grayscale,
                max_dpi,
                ..ssim_target(955, 30, 90)
            };
            let opts = SaveOptions {
                images: Some(io.clone()),
                ..SaveOptions::default()
            };
            let single = doc.save(&opts).unwrap();
            let fixed = doc
                .save(&SaveOptions {
                    images: Some(ImageOptions {
                        grayscale,
                        max_dpi,
                        quality: 90,
                        ..ImageOptions::default()
                    }),
                    ..SaveOptions::default()
                })
                .unwrap();
            assert!(single.len() < fixed.len(), "{grayscale} {max_dpi:?}");
            let jobs = doc.image_jobs(&io);
            assert_eq!(jobs.len(), 1);
            let results = jobs
                .iter()
                .map(|j| (j.id, quire_pdf::run_image_job(&j.data)))
                .collect();
            assert_eq!(doc.save_with_images(&opts, &results).unwrap(), single);
        }
    }
}

fn palette(psnr_tenths: u16) -> ImageOptions {
    ImageOptions {
        min_palette_psnr: Some(psnr_tenths),
        ..ImageOptions::default()
    }
}

/// The saved image as `/Indexed` samples: bits per index, the base space
/// and each pixel's colour through the lookup table.
fn indexed_pixels(doc: &Document) -> (i64, Object, Vec<u8>) {
    for n in 1..100 {
        if let Ok(Object::Stream(s)) = doc.get(quire_pdf::ObjId::new(n, 0))
            && s.dict.get(b"Subtype").and_then(Object::as_name) == Some(b"Image")
        {
            let int = |k: &[u8]| match s.dict.get(k) {
                Some(Object::Integer(i)) => *i as usize,
                _ => panic!("no {}", String::from_utf8_lossy(k)),
            };
            let (w, h, bpc) = (int(b"Width"), int(b"Height"), int(b"BitsPerComponent"));
            let Some(Object::Array(cs)) = s.dict.get(b"ColorSpace") else {
                panic!("not Indexed: {:?}", s.dict.get(b"ColorSpace"));
            };
            assert_eq!(cs[0].as_name(), Some(&b"Indexed"[..]));
            let Object::String(lookup) = &cs[3] else {
                panic!("lookup")
            };
            let Object::Integer(hival) = cs[2] else {
                panic!("hival")
            };
            let comps = lookup.bytes.len() / (hival as usize + 1);
            assert_eq!(lookup.bytes.len(), (hival as usize + 1) * comps);
            assert!(s.dict.get(b"Decode").is_none() && s.dict.get(b"DecodeParms").is_none());
            let data = doc.decoded(s).unwrap();
            let stride = (w * bpc).div_ceil(8);
            assert_eq!(data.len(), stride * h);
            let mut px = Vec::new();
            for y in 0..h {
                for x in 0..w {
                    let bit = x * bpc;
                    let i = (data[y * stride + bit / 8] >> (8 - bpc - bit % 8)) as usize
                        & ((1 << bpc) - 1);
                    assert!(i <= hival as usize);
                    px.extend_from_slice(&lookup.bytes[i * comps..(i + 1) * comps]);
                }
            }
            return (bpc as i64, cs[1].clone(), px);
        }
    }
    panic!("no image");
}

/// A chart: white, coloured bars with dark outlines, thin grid lines and
/// rows of dashes like small text. Few colours, many sharp edges.
fn chart(w: usize, h: usize) -> Vec<u8> {
    let bars = [[220, 60, 50], [50, 110, 200], [240, 180, 30], [60, 160, 90]];
    let mut out = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        for x in 0..w {
            let bar = x / 40 % 6;
            let top = h / 8 + (bar * 53 + x / 240 * 31) % (h / 2);
            let c = if x % 40 >= 30 || bar >= 4 {
                if y % 24 < 2 && (x / 3) % 3 != 0 {
                    [30, 30, 30] // text-like dashes
                } else if y % 48 == 0 {
                    [200, 200, 200] // grid
                } else {
                    [255, 255, 255]
                }
            } else if y == top || x % 40 == 0 || x % 40 == 29 {
                [20, 20, 20]
            } else if y > top {
                bars[bar]
            } else if y % 48 == 0 {
                [200, 200, 200]
            } else {
                [255, 255, 255]
            };
            out.extend_from_slice(&c);
        }
    }
    out
}

fn psnr(a: &[u8], b: &[u8]) -> f64 {
    let mse = a
        .iter()
        .zip(b)
        .map(|(&x, &y)| f64::from(x.abs_diff(y)).powi(2))
        .sum::<f64>()
        / a.len() as f64;
    10.0 * (255.0 * 255.0 / mse).log10()
}

fn jpeg_rgb(px: &[u8], w: usize, h: usize, quality: u8) -> Vec<u8> {
    let mut jpeg = Vec::new();
    jpeg_encoder::Encoder::new(&mut jpeg, quality)
        .encode(px, w as u16, h as u16, jpeg_encoder::ColorType::Rgb)
        .unwrap();
    jpeg
}

fn decode_rgb(jpeg: &[u8]) -> Vec<u8> {
    let opts = zune_core::options::DecoderOptions::default()
        .jpeg_set_out_colorspace(zune_core::colorspace::ColorSpace::RGB);
    zune_jpeg::JpegDecoder::new_with_options(std::io::Cursor::new(jpeg), opts)
        .decode()
        .unwrap()
}

const CHART_DICT: &str = "<< /Type /XObject /Subtype /Image /Width 720 /Height 480 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode";

#[test]
fn palette_replaces_the_jpeg_of_a_chart() {
    // A chart saved as a quality-95 JPEG, drawn at 150 dpi (no resampling):
    // its ringing makes thousands of colours, which cut to 256 within
    // 36 dB, and the palette is far smaller than a re-encoded JPEG.
    let jpeg = jpeg_rgb(&chart(720, 480), 720, 480, 95);
    let input = pdf(CHART_DICT, &jpeg, 345.6, 230.4, false);
    let (jpeg_len, doc) = save_lossy(input.clone(), ImageOptions::default());
    assert_eq!(image_of(&doc).2, b"DCTDecode");
    let (len, doc) = save_lossy(input.clone(), palette(360));
    assert!(len < jpeg_len, "{len} vs {jpeg_len}");
    let (bpc, base, got) = indexed_pixels(&doc);
    assert_eq!((bpc, base.as_name()), (8, Some(&b"DeviceRGB"[..])));
    let p = psnr(&got, &decode_rgb(&jpeg));
    assert!(p >= 36.0, "PSNR {p}");
    // A target it can't reach keeps the JPEG, byte for byte.
    let (len, _) = save_lossy(input, palette(800));
    assert_eq!(len, jpeg_len);
}

#[test]
fn palette_leaves_photos_and_is_off_by_default() {
    let dict = "<< /Type /XObject /Subtype /Image /Width 600 /Height 400 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode";
    let input = pdf(dict, &flate(&photo(600, 400, 3)), 288.0, 192.0, false);
    let save = |o: ImageOptions| {
        Document::open(input.clone(), OpenOptions::default())
            .unwrap()
            .save(&SaveOptions {
                images: Some(o),
                ..SaveOptions::default()
            })
            .unwrap()
    };
    assert_eq!(save(palette(360)), save(ImageOptions::default()));
    assert_eq!(ImageOptions::default().min_palette_psnr, None);
    // Not with grayscale: the same bytes as grayscale alone.
    let input = pdf(
        CHART_DICT,
        &jpeg_rgb(&chart(720, 480), 720, 480, 95),
        345.6,
        230.4,
        false,
    );
    let save = |o: ImageOptions| {
        Document::open(input.clone(), OpenOptions::default())
            .unwrap()
            .save(&SaveOptions {
                images: Some(o),
                ..SaveOptions::default()
            })
            .unwrap()
    };
    let both = ImageOptions {
        grayscale: true,
        ..palette(400)
    };
    assert_eq!(save(both), save(gray()));
}

#[test]
fn palette_makes_line_art_indexed_exactly_and_only_when_smaller() {
    // Five flat colours in bands: line art (D23), which lossy saves keep.
    let (w, h) = (500, 300);
    let px: Vec<u8> = (0..w * h)
        .flat_map(|i| {
            let (x, y) = (i % w, i / w);
            match (x / 50 + y / 60) % 5 {
                0 => [255, 255, 255],
                1 => [200, 30, 30],
                2 => [30, 30, 200],
                3 => [0, 0, 0],
                _ => [250, 220, 0],
            }
        })
        .collect();
    let dict = "<< /Type /XObject /Subtype /Image /Width 500 /Height 300 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode";
    // 500 px over 3.33 in: drawn at 150 dpi, so not resampled (line art
    // sharper than `max_dpi` is, D216).
    let input = pdf(dict, &flate(&px), 240.0, 144.0, false);
    let (lossy_len, doc) = save_lossy(input.clone(), ImageOptions::default());
    assert_eq!(image_of(&doc).3, w * h * 3, "kept");
    let (len, doc) = save_lossy(input, palette(400));
    assert!(len < lossy_len, "{len} vs {lossy_len}");
    let (bpc, _, got) = indexed_pixels(&doc);
    assert_eq!(bpc, 4);
    assert_eq!(got, px);
    assert_eq!(image_of(&doc).0, 500);
    // Indexed line art is left as it is.
    let ix: Vec<u8> = (0..w * h).map(|i| ((i % w) / 100) as u8).collect();
    let dict = "<< /Type /XObject /Subtype /Image /Width 500 /Height 300 /ColorSpace [/Indexed /DeviceRGB 4 <ffffffc81e1e1e1ec8000000fadc00>] /BitsPerComponent 8 /Filter /FlateDecode";
    let input = pdf(dict, &flate(&ix), 240.0, 144.0, false);
    let (a, _) = save_lossy(input.clone(), palette(400));
    let (b, _) = save_lossy(input, ImageOptions::default());
    assert_eq!(a, b);
}

#[test]
fn palette_data_of_a_flat_chart_is_deflated_hard() {
    // D211: a staircase of solid bars on white and a legend of 20 swatches
    // (more than 16 colours, so 8 bits per index). Most indices are the
    // white background, which miniz level 6 deflates worse than level 9
    // with the runs written apart: the indices take 1,670 bytes at level 9
    // and 2,083 at level 6, and the band the palette is first judged on
    // (D137) is far worse at level 6, so with it the image stays RGB.
    let (w, h) = (900usize, 500usize);
    let bars = [
        [220, 60, 50],
        [50, 110, 200],
        [240, 180, 30],
        [60, 160, 90],
        [140, 80, 170],
        [30, 150, 160],
        [200, 100, 20],
        [90, 90, 90],
    ];
    let mut px = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        for x in 0..w {
            let bar = (x.saturating_sub(60)) / 100;
            let top = 440usize.saturating_sub(40 * bar + 60);
            let c = if (60..60 + 100 * bars.len()).contains(&x)
                && x % 100 < 70
                && (top..440).contains(&y)
            {
                bars[bar]
            } else if (20..40).contains(&y) && (20..420).contains(&x) {
                // A legend: 20 swatches in different shades.
                let g = 60 + 9 * ((x - 20) / 20) as u8;
                [g, 255 - g, g / 2]
            } else {
                [255, 255, 255]
            };
            px.extend_from_slice(&c);
        }
    }
    let dict = "<< /Type /XObject /Subtype /Image /Width 900 /Height 500 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode";
    let input = pdf(dict, &flate(&px), 450.0, 250.0, false);
    let (_, doc) = save_lossy(input, palette(400));
    let (bpc, _, got) = indexed_pixels(&doc);
    assert_eq!(bpc, 8, "more than 16 colours");
    assert_eq!(got, px, "exact");
    let (_, s) = raw_stream(&doc);
    assert!(s.len() < 1900, "{} bytes", s.len());
}

#[test]
fn gray_flate_of_a_flat_chart_is_deflated_hard() {
    // D214: an image the lossy pass writes as new Flate (here, converted to
    // gray) is deflated as hard as compress can. Flat bars on white take
    // 1,641 bytes at level 9 and 6,124 at level 6.
    let (w, h) = (900usize, 500usize);
    let mut px = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        for x in 0..w {
            let bar = x / 100;
            let top = 440usize.saturating_sub(40 * bar + 60);
            let c = if x % 100 < 70 && (top..440).contains(&y) {
                [(30 * bar) as u8, 200 - (20 * bar) as u8, 90]
            } else {
                [255, 255, 255]
            };
            px.extend_from_slice(&c);
        }
    }
    let dict = "<< /Type /XObject /Subtype /Image /Width 900 /Height 500 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode";
    let input = pdf(dict, &flate(&px), 450.0, 250.0, false);
    let (_, doc) = save_lossy(
        input,
        ImageOptions {
            grayscale: true,
            min_palette_psnr: None,
            ..ImageOptions::default()
        },
    );
    let (d, s) = raw_stream(&doc);
    assert_eq!(
        d.get(b"ColorSpace").and_then(Object::as_name),
        Some(&b"DeviceGray"[..])
    );
    assert_eq!(
        d.get(b"Filter").and_then(Object::as_name),
        Some(&b"FlateDecode"[..])
    );
    assert!(s.len() < 2500, "{} bytes", s.len());
}

#[test]
fn palette_works_for_cmyk_and_on_workers() {
    // CMYK line art becomes Indexed over DeviceCMYK, exactly; the chart
    // JPEG over DeviceRGB. Workers give the same bytes.
    let (w, h) = (500, 300);
    let cmyk: Vec<u8> = (0..w * h)
        .flat_map(|i| match ((i % w) / 50 + (i / w) / 60) % 3 {
            0 => [0, 0, 0, 0],
            1 => [0, 200, 180, 10],
            _ => [255, 0, 40, 90],
        })
        .collect();
    let dict = "<< /Type /XObject /Subtype /Image /Width 500 /Height 300 /ColorSpace /DeviceCMYK /BitsPerComponent 8 /Filter /FlateDecode";
    let cases = [
        (
            pdf(dict, &flate(&cmyk), 240.0, 144.0, false),
            &b"DeviceCMYK"[..],
            2,
        ),
        (
            pdf(
                CHART_DICT,
                &jpeg_rgb(&chart(720, 480), 720, 480, 95),
                345.6,
                230.4,
                false,
            ),
            &b"DeviceRGB"[..],
            8,
        ),
    ];
    for (input, base, want_bpc) in cases {
        let doc = Document::open(input, OpenOptions::default()).unwrap();
        let io = palette(360);
        let opts = SaveOptions {
            images: Some(io.clone()),
            ..SaveOptions::default()
        };
        let single = doc.save(&opts).unwrap();
        let back = Document::open(single.clone(), OpenOptions::default()).unwrap();
        let (bpc, b, got) = indexed_pixels(&back);
        assert_eq!((bpc, b.as_name()), (want_bpc, Some(base)));
        if base == b"DeviceCMYK" {
            assert_eq!(got, cmyk);
        }
        let jobs = doc.image_jobs(&io);
        assert_eq!(jobs.len(), 1);
        let results = jobs
            .iter()
            .map(|j| (j.id, quire_pdf::run_image_job(&j.data)))
            .collect();
        assert_eq!(doc.save_with_images(&opts, &results).unwrap(), single);
    }
}

#[test]
fn ccitt_is_kept_only_when_the_whole_object_is_smaller() {
    // Small image masks, where G4 saves a few bytes of data but adds
    // /DecodeParms: the original stays (tier-C 0000347.pdf grew by 345
    // bytes over its masks before).
    let (w, h) = (24usize, 18usize);
    let stride = w.div_ceil(8);
    for stripes in [false, true] {
        let mut bits = vec![0xFFu8; stride * h];
        for y in 0..h {
            for x in 0..w {
                let ink = if stripes {
                    (x + y) % 11 < 3
                } else {
                    x > w / 3 && x < w / 2
                };
                if ink {
                    bits[y * stride + x / 8] &= !(0x80 >> (x % 8));
                }
            }
        }
        let dict = format!(
            "<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /ImageMask true /Filter /FlateDecode"
        );
        let doc = Document::open(
            pdf(&dict, &flate(&bits), 72.0, 72.0, false),
            OpenOptions::default(),
        )
        .unwrap();
        let save = |images| {
            doc.save(&SaveOptions {
                compress: true,
                images,
                ..SaveOptions::default()
            })
            .unwrap()
        };
        let (lossless, lossy) = (save(None), save(Some(ImageOptions::default())));
        assert!(
            lossy.len() <= lossless.len(),
            "{} > {}",
            lossy.len(),
            lossless.len()
        );
        let (d, _) = decode_stream(&Document::open(lossy, OpenOptions::default()).unwrap());
        assert_eq!(
            d.get(b"Filter").and_then(Object::as_name),
            Some(&b"FlateDecode"[..])
        );
    }
}

#[test]
fn repeated_saves_of_one_document_give_the_same_output() {
    // Each save gets the whole decode budget (D140, #209): with room for
    // one decode of the image, the second save used to keep it as it was.
    let px = photo(600, 400, 3);
    let dict = "<< /Type /XObject /Subtype /Image /Width 600 /Height 400 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode";
    let doc = Document::open(
        pdf(dict, &flate(&px), 144.0, 96.0, false),
        OpenOptions {
            limits: quire_pdf::Limits {
                max_total_decoded: (px.len() + px.len() / 2) as u64,
                ..quire_pdf::Limits::default()
            },
            ..OpenOptions::default()
        },
    )
    .unwrap();
    let opts = SaveOptions {
        compress: true,
        images: Some(ImageOptions::default()),
        ..SaveOptions::default()
    };
    let first = doc.save(&opts).unwrap();
    doc.render_page(0, &RenderOptions::default()).unwrap();
    let second = doc.save(&opts).unwrap();
    assert!(
        first == second,
        "{} then {} bytes",
        first.len(),
        second.len()
    );
    assert!(first.len() < px.len() / 4, "{}", first.len());
}

#[test]
fn save_to_target_keeps_the_gentlest_step_that_fits() {
    use quire_pdf::{TargetOptions, TargetResult};
    let px = photo(1200, 800, 3);
    let dict = "<< /Type /XObject /Subtype /Image /Width 1200 /Height 800 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode";
    let doc = Document::open(
        pdf(dict, &flate(&px), 144.0, 96.0, false),
        OpenOptions::default(),
    )
    .unwrap();
    let lossless = doc
        .save(&SaveOptions {
            compress: true,
            ..SaveOptions::default()
        })
        .unwrap()
        .len() as u64;
    let to = |target: u64, grayscale: bool| -> TargetResult {
        let r = doc
            .save_to_target(&TargetOptions {
                target,
                grayscale,
                ..TargetOptions::default()
            })
            .unwrap();
        let strict = OpenOptions {
            strict: true,
            ..OpenOptions::default()
        };
        assert_eq!(
            Document::open(r.bytes.clone(), strict)
                .unwrap()
                .pages()
                .unwrap()
                .len(),
            1
        );
        assert!(r.tries <= 4);
        r
    };
    let r = to(lossless, false);
    assert_eq!(
        (r.step, r.fit, r.tries, r.bytes.len() as u64),
        (0, true, 1, lossless)
    );
    // Half the lossless size: some lossy step fits, and the step before it
    // (if lossy) does not.
    let r = to(lossless / 2, false);
    assert!(
        r.fit && r.step >= 1 && r.bytes.len() as u64 <= lossless / 2,
        "{r:?}"
    );
    // Too small for anything: the smallest output, not fitting.
    let r = to(100, false);
    assert!(!r.fit && r.step == 5, "{}", r.step);
    // Grayscale: every try is gray, so the image ends up DeviceGray.
    let r = to(lossless, true);
    assert!(r.fit && r.step == 1, "{}", r.step);
    let (d, _) = decode_stream(&Document::open(r.bytes, OpenOptions::default()).unwrap());
    assert!(is_device_gray(&d));
    // Incremental is refused.
    assert!(
        doc.save_to_target(&TargetOptions {
            target: lossless,
            save: SaveOptions {
                incremental: true,
                ..SaveOptions::default()
            },
            ..TargetOptions::default()
        })
        .is_err()
    );
}

/// Hex digits of `data`, with the end-of-data marker.
fn ascii_hex(data: &[u8]) -> Vec<u8> {
    let mut hex: Vec<u8> = data
        .iter()
        .flat_map(|b| format!("{b:02x}").into_bytes())
        .collect();
    hex.push(b'>');
    hex
}

/// Samples stored unfiltered or behind general filters other than plain
/// Flate go through the colour pass like Flate samples (D210).
#[test]
fn unfiltered_and_wrapped_samples_are_recompressed() {
    let px = photo(600, 400, 3);
    let base = "<< /Type /XObject /Subtype /Image /Width 600 /Height 400 /ColorSpace /DeviceRGB /BitsPerComponent 8";
    for (extra, data) in [
        ("", px.clone()),
        ("/Filter /ASCIIHexDecode", ascii_hex(&px)),
        (
            "/Filter [/ASCIIHexDecode /FlateDecode]",
            ascii_hex(&flate(&px)),
        ),
    ] {
        // 600 px over 2 in: 300 dpi, so 150 dpi halves it.
        let input = pdf(&format!("{base} {extra}"), &data, 144.0, 96.0, false);
        let before = render_gray(&Document::open(input.clone(), OpenOptions::default()).unwrap());
        let (len, doc) = save_lossy(input, ImageOptions::default());
        let (w, h, filter, _) = image_of(&doc);
        assert_eq!(
            (w, h, filter.as_slice()),
            (300, 200, &b"DCTDecode"[..]),
            "{extra}"
        );
        assert!(len * 4 < flate(&px).len(), "{extra}: {len}");
        let diff = mean_diff(&before, &render_gray(&doc));
        assert!(diff < 6.0, "{extra}: {diff}");
    }
}

/// Unfiltered line art stays exact: its stored size says nothing, so it is
/// judged by how well it deflates (D210).
#[test]
fn unfiltered_line_art_is_not_turned_into_jpeg() {
    // Flat bars, as in a chart.
    let px: Vec<u8> = (0..600 * 400 * 3)
        .map(|i| match ((i / 3) % 600) / 75 {
            0 | 4 => 255,
            k => (k * 60 + (i % 3) * 20) as u8,
        })
        .collect();
    let dict = "<< /Type /XObject /Subtype /Image /Width 600 /Height 400 /ColorSpace /DeviceRGB /BitsPerComponent 8";
    // Drawn at 150 dpi, the default `max_dpi`: not resampled (D216).
    let (_, doc) = save_lossy(pdf(dict, &px, 288.0, 192.0, false), ImageOptions::default());
    let (w, _, filter, _) = image_of(&doc);
    assert_ne!(filter, b"DCTDecode");
    assert_eq!(w, 600);
    assert_eq!(decode_stream(&doc).1, px);
}

/// An unfiltered gray scan becomes 1-bit G4, as a Flate one does (D210).
#[test]
fn bilevel_takes_unfiltered_and_wrapped_scans() {
    let gray = scan(SCAN_W, SCAN_H, 1, 10, [0; 3]);
    for (filter, data) in [
        ("null", gray.clone()),
        ("/ASCIIHexDecode", ascii_hex(&gray)),
    ] {
        let input = scan_pdf("/DeviceGray", &data, filter, 216.0);
        let before = render_gray(&Document::open(input.clone(), OpenOptions::default()).unwrap());
        let (len, doc) = save_lossy(input, bilevel(300));
        let (d, _) = decode_stream(&doc);
        assert!(is_g4_1bit(&d), "{filter}: {d:?}");
        assert!(len * 10 < gray.len(), "{filter}: {len}");
        let diff = mean_diff(&before, &render_gray(&doc));
        assert!(diff < 2.0, "{filter}: {diff}");
    }
}

/// Bytes of a save with the lossy pass `opts`.
fn save_bytes(bytes: Vec<u8>, opts: ImageOptions) -> Vec<u8> {
    Document::open(bytes, OpenOptions::default())
        .unwrap()
        .save(&SaveOptions {
            images: Some(opts),
            ..SaveOptions::default()
        })
        .unwrap()
}

/// A gray page scan: paper, soft dark strokes like lines of text, and
/// sensor noise on `1 / sparse` of the samples.
fn gray_page(w: usize, h: usize, sparse: usize) -> Vec<u8> {
    let ink = |x: usize, y: usize| -> f64 {
        // Lines of "text" every 24 rows, strokes 3 to 5 columns wide.
        if y % 24 < 12 && y >= 36 && (x / 4 + y / 24) % 3 != 2 && x >= 36 && x < w - 36 {
            1.0
        } else {
            0.0
        }
    };
    let mut seed = 0x2545_F491u32;
    (0..w * h)
        .map(|i| {
            let (x, y) = (i % w, i / w);
            // A 3-column blur makes the stroke edges soft.
            let c = (ink(x.saturating_sub(1), y) + ink(x, y) + ink(x + 1, y)) / 3.0;
            let mut v = 244.0 - c * 219.0;
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let r = (seed >> 8) as usize;
            if r.is_multiple_of(sparse) {
                v += if (r / sparse).is_multiple_of(2) {
                    2.0
                } else {
                    -2.0
                };
            }
            v.round() as u8
        })
        .collect()
}

const LIGHT: ImageOptions = ImageOptions {
    quality: 92,
    max_dpi: Some(200),
    grayscale: false,
    bilevel: None,
    min_ssim: Some(975),
    min_quality: 60,
    min_palette_psnr: Some(450),
};

/// D216: whether an image counts as line art (D23's guard) no longer decides
/// what happens to its resolution. A gray scan stored as tight Flate, 14%
/// of its samples here, was kept at full size as an exact palette, while the
/// same pixels stored with weak Flate (stored blocks, 100%) became a JPEG at
/// `max_dpi`.
#[test]
fn line_art_above_max_dpi_is_resampled_whatever_its_flate_level() {
    let (w, h) = (900usize, 600usize);
    let px = gray_page(w, h, 8);
    let tight = miniz_oxide::deflate::compress_to_vec_zlib(&px, 9);
    let loose = miniz_oxide::deflate::compress_to_vec_zlib(&px, 0);
    assert!(
        tight.len() * 100 < px.len() * 15,
        "line art: {}",
        tight.len()
    );
    assert!(loose.len() * 100 > px.len() * 15, "not: {}", loose.len());
    let dict = "<< /Type /XObject /Subtype /Image /Width 900 /Height 600 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /FlateDecode";
    // 900 px over 3 in: 300 dpi, `max_dpi` 200.
    let (mut lens, mut docs) = (Vec::new(), Vec::new());
    for data in [&tight, &loose] {
        let (len, doc) = save_lossy(pdf(dict, data, 216.0, 144.0, false), LIGHT);
        let (iw, ih, filter, _) = image_of(&doc);
        assert_eq!((iw, ih, filter.as_slice()), (600, 400, &b"DCTDecode"[..]));
        lens.push(len);
        docs.push(doc);
    }
    // The same pixels at the same size, whatever the input's Flate level.
    assert!(lens[0].abs_diff(lens[1]) * 20 < lens[1], "{lens:?}");
    assert!(lens[0] * 4 < tight.len(), "{lens:?} vs {}", tight.len());
    let before = render_gray(
        &Document::open(
            pdf(dict, &tight, 216.0, 144.0, false),
            OpenOptions::default(),
        )
        .unwrap(),
    );
    let diff = mean_diff(&before, &render_gray(&docs[0]));
    assert!(diff < 6.0, "{diff}");
}

/// `max_dpi` 100 and the rest of the "strong" setting of a PDF compressor.
fn strong() -> ImageOptions {
    ImageOptions {
        quality: 75,
        max_dpi: Some(100),
        grayscale: false,
        bilevel: None,
        min_ssim: Some(930),
        min_quality: 35,
        min_palette_psnr: Some(360),
    }
}

/// Flat colour blocks with soft (anti-aliased) edges, `w × h`: more than
/// 256 colours, so no exact palette.
fn blocks(w: usize, h: usize) -> Vec<u8> {
    let colours: [[u8; 3]; 5] = [
        [255, 255, 255],
        [200, 30, 30],
        [30, 30, 200],
        [0, 0, 0],
        [250, 220, 0],
    ];
    (0..w * h)
        .flat_map(|i| {
            let (x, y) = (i % w, i / w);
            let a = colours[(x / 50 + y / 60) % 5];
            let b = colours[(x / 50 + y / 60 + 1) % 5];
            // The last 6 columns of each block fade towards the next.
            let t = (x % 50).saturating_sub(44) as u32 * 40 + (y % 60) as u32 / 4;
            let mix = |i: usize| ((u32::from(a[i]) * (255 - t) + u32::from(b[i]) * t) / 255) as u8;
            [mix(0), mix(1), mix(2)]
        })
        .collect()
}

/// D216: flat-colour line art drawn at 226 dpi with `max_dpi` 100 shrinks
/// to 100 dpi when that is smaller than its exact palette (D227).
#[test]
fn flat_colour_line_art_above_max_dpi_is_resampled() {
    let px = blocks(720, 480);
    let data = flate(&px);
    assert!(data.len() * 100 < px.len() * 15, "line art: {}", data.len());
    // 720 px over 229.4 pt: 226 dpi.
    let input = pdf(CHART_FLATE, &data, 229.4, 152.9, false);
    let (len, doc) = save_lossy(input.clone(), strong());
    let (len_full, full) = save_lossy(
        input.clone(),
        ImageOptions {
            max_dpi: None,
            ..strong()
        },
    );
    // 100 dpi over 229.4 pt is 318.6 px, 212.4 high.
    assert_eq!((image_of(&doc).0, image_of(&doc).1), (319, 212));
    assert_eq!((image_of(&full).0, image_of(&full).1), (720, 480));
    assert!(len < len_full, "{len} vs {len_full}");
    let before = render_gray(&Document::open(input, OpenOptions::default()).unwrap());
    let diff = mean_diff(&before, &render_gray(&doc));
    assert!(diff < 6.0, "{diff}");
}

/// D227: a chart of thin dashes resampled gains colours at blended edges
/// and comes out larger than its exact full-size palette; that is kept.
#[test]
fn resampled_line_art_is_never_larger_than_its_exact_palette() {
    let px = chart(720, 480);
    let input = pdf(CHART_FLATE, &flate(&px), 229.4, 152.9, false);
    let (len, doc) = save_lossy(input.clone(), strong());
    let (len_full, _) = save_lossy(
        input,
        ImageOptions {
            max_dpi: None,
            ..strong()
        },
    );
    assert!(len <= len_full, "{len} vs {len_full}");
    assert_eq!((image_of(&doc).0, image_of(&doc).1), (720, 480));
    assert_eq!(indexed_pixels(&doc).2, px, "exact");
}

const CHART_FLATE: &str = "<< /Type /XObject /Subtype /Image /Width 720 /Height 480 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode";

/// D216: line art at or below `max_dpi` (up to the 1.25 that resampling
/// waits for) is as it was: an exact palette or kept, and byte for byte what
/// a save without `max_dpi` writes.
#[test]
fn line_art_at_or_below_max_dpi_is_unchanged() {
    let (w, h) = (500usize, 300usize);
    let px: Vec<u8> = (0..w * h)
        .flat_map(|i| {
            let (x, y) = (i % w, i / w);
            match (x / 50 + y / 60) % 5 {
                0 => [255, 255, 255],
                1 => [200, 30, 30],
                2 => [30, 30, 200],
                3 => [0, 0, 0],
                _ => [250, 220, 0],
            }
        })
        .collect();
    let dict = "<< /Type /XObject /Subtype /Image /Width 500 /Height 300 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode";
    // 500 px over 240 pt is 150 dpi; over 200 pt, 180 dpi (1.2 times
    // `max_dpi`, under the 1.25 resampling waits for); over 300 pt, 120.
    for width in [240.0, 200.0, 300.0] {
        let input = pdf(dict, &flate(&px), width, width * 0.6, false);
        for psnr in [None, Some(400)] {
            let opts = ImageOptions {
                min_palette_psnr: psnr,
                ..ImageOptions::default()
            };
            let at_max = save_bytes(input.clone(), opts.clone());
            let any = save_bytes(
                input.clone(),
                ImageOptions {
                    max_dpi: None,
                    ..opts
                },
            );
            assert!(at_max == any, "{width} pt, {psnr:?}");
            let doc = Document::open(at_max, OpenOptions::default()).unwrap();
            assert_eq!(image_of(&doc).0, 500);
        }
    }
}

/// D216 with `grayscale`: colour line art sharper than `max_dpi` is
/// resampled as gray like any image, where D134 kept it exact at full size.
#[test]
fn grayscale_resamples_line_art_above_max_dpi() {
    let (w, h) = (600usize, 400usize);
    let colours = [
        [200u8, 30, 30],
        [20, 160, 40],
        [255, 255, 255],
        [10, 10, 200],
    ];
    let px: Vec<u8> = (0..w * h)
        .flat_map(|i| colours[((i % w) / 150 + (i / w) / 200) % 4])
        .collect();
    let dict = "<< /Type /XObject /Subtype /Image /Width 600 /Height 400 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode";
    // 600 px over 2 in: 300 dpi, `max_dpi` 150.
    let input = pdf(dict, &flate(&px), 144.0, 96.0, false);
    let (len, doc) = save_lossy(input.clone(), gray());
    let (d, got) = gray_samples(&doc);
    assert!(is_device_gray(&d));
    assert_eq!(got.len(), 300 * 200, "resampled");
    let (len_full, _) = save_lossy(
        input.clone(),
        ImageOptions {
            max_dpi: None,
            ..gray()
        },
    );
    assert!(len < len_full, "{len} vs {len_full}");
    let before = render_gray(&Document::open(input, OpenOptions::default()).unwrap());
    let diff = mean_diff(&before, &render_gray(&doc));
    assert!(diff < 6.0, "{diff}");
}

// The colour pass on JPEG 2000, /Decode arrays and YCCK (D270).

/// The part of the page [`pdf`] draws its image on (`w×h` points), as RGB
/// at `scale`, with `open`'s codecs.
fn drawn(doc: &Document, open: OpenOptions, (w, h): (usize, usize), scale: usize) -> Vec<u8> {
    let mut o = RenderOptions::default();
    o.codecs = open.codecs;
    o.format = PixelFormat::Rgb;
    o.scale = scale as f64;
    let page = doc.render_page(0, &o).unwrap().data;
    let row = 612 * scale * 3;
    assert_eq!(page.len(), row * 792 * scale);
    page.chunks(row)
        .skip((792 - 36 - h) * scale)
        .take(h * scale)
        .flat_map(|r| r[36 * scale * 3..(36 + w) * scale * 3].to_vec())
        .collect()
}

/// How far the saved document's image is drawn from the input's.
fn drawn_diff(input: &[u8], open: OpenOptions, saved: &Document, size: (usize, usize)) -> f64 {
    let before = Document::open(input.to_vec(), OpenOptions::default()).unwrap();
    let want = drawn(&before, open, size, 2);
    // Not a blank square, which would match anything left undrawn.
    assert!(want.iter().any(|&v| v != 255));
    mean_diff(&drawn(saved, OpenOptions::default(), size, 2), &want)
}

fn assert_workers_agree(input: &[u8], open: impl Fn() -> OpenOptions, images: ImageOptions) {
    let doc = Document::open(input.to_vec(), open()).unwrap();
    let results: std::collections::HashMap<_, _> = doc
        .image_jobs(&images)
        .iter()
        .map(|j| (j.id, quire_pdf::run_image_job(&j.data)))
        .collect();
    assert!(!results.is_empty());
    let opts = SaveOptions {
        images: Some(images),
        ..SaveOptions::default()
    };
    assert_eq!(
        doc.save_with_images(&opts, &results).unwrap(),
        doc.save(&opts).unwrap()
    );
}

#[test]
fn decode_arrays_on_gray_and_rgb_survive_recompression() {
    for (cs, comps, decode) in [
        ("/DeviceRGB", 3, "[1 0 1 0 1 0]"),
        ("/DeviceRGB", 3, "[0 1 0 1 0 1]"),
        ("/DeviceRGB", 3, "[0.2 0.9 1 0 0 0.5]"),
        ("/DeviceGray", 1, "[1 0]"),
        ("/DeviceGray", 1, "[0 1]"),
    ] {
        let px = photo(400, 300, comps);
        let dict = format!(
            "<< /Type /XObject /Subtype /Image /Width 400 /Height 300 /ColorSpace {cs} /BitsPerComponent 8 /Decode {decode} /Filter /FlateDecode"
        );
        // Drawn at 300 dpi: averaged to half.
        let input = pdf(&dict, &flate(&px), 96.0, 72.0, false);
        let (_, doc) = save_lossy(input.clone(), ImageOptions::default());
        let (d, _) = decode_stream(&doc);
        assert_eq!(filter_of(&d), b"DCTDecode", "{cs} {decode}");
        assert_eq!(d.get(b"Width"), Some(&Object::Integer(200)));
        assert!(d.get(b"Decode").is_some(), "{cs} {decode}");
        let err = drawn_diff(&input, OpenOptions::default(), &doc, (96, 72));
        assert!(err < 5.0, "{cs} {decode}: mean error {err}");
    }
}

#[test]
fn only_an_identity_decode_allows_palettes_and_1_bit() {
    // A palette of a chart JPEG (at its own size).
    let jpeg = jpeg_rgb(&chart(720, 480), 720, 480, 95);
    for (decode, indexed) in [("[0 1 0 1 0 1]", true), ("[1 0 1 0 1 0]", false)] {
        let dict = format!("{CHART_DICT} /Decode {decode}");
        let input = pdf(&dict, &jpeg, 345.6, 230.4, false);
        let (_, doc) = save_lossy(input, palette(360));
        let (d, _) = decode_stream(&doc);
        assert_eq!(
            matches!(d.get(b"ColorSpace"), Some(Object::Array(_))),
            indexed,
            "{decode}"
        );
        assert_eq!(d.get(b"Decode").is_none(), indexed, "{decode}");
    }
    // 1-bit for a gray scan.
    let px = scan(SCAN_W, SCAN_H, 1, 4, [0; 3]);
    for (decode, one_bit) in [("[0 1]", true), ("[1 0]", false)] {
        let file = scan_pdf(
            &format!("/DeviceGray /Decode {decode}"),
            &flate(&px),
            "/FlateDecode",
            216.0,
        );
        let (_, doc) = save_lossy(file, bilevel(300));
        assert_eq!(is_g4_1bit(&decode_stream(&doc).0), one_bit, "{decode}");
    }
}

#[test]
fn indexed_with_an_identity_decode_becomes_a_jpeg_without_it() {
    let idx: Vec<u8> = photo(400, 300, 1);
    let pal: String = (0..=255)
        .map(|i| format!("{i:02X}{:02X}40", 255 - i))
        .collect();
    let dict = format!(
        "<< /Type /XObject /Subtype /Image /Width 400 /Height 300 /ColorSpace [/Indexed /DeviceRGB 255 <{pal}>] /BitsPerComponent 8 /Decode [0 255] /Filter /FlateDecode"
    );
    let input = pdf(&dict, &flate(&idx), 96.0, 72.0, false);
    let (_, doc) = save_lossy(input.clone(), ImageOptions::default());
    let (d, _) = decode_stream(&doc);
    assert_eq!(filter_of(&d), b"DCTDecode");
    assert!(d.get(b"Decode").is_none(), "{d:?}");
    let err = drawn_diff(&input, OpenOptions::default(), &doc, (96, 72));
    assert!(err < 5.0, "mean error {err}");
    // Another /Decode maps the indices: left as it is.
    let input = pdf(
        &dict.replace("[0 255]", "[255 0]"),
        &flate(&idx),
        96.0,
        72.0,
        false,
    );
    let (_, doc) = save_lossy(input, ImageOptions::default());
    assert_eq!(decode_stream(&doc).1, flate(&idx));
}

/// `J2K` padded to `len` bytes, for [`jpx_stub`].
fn j2k(len: usize) -> Vec<u8> {
    let mut data = b"J2K".to_vec();
    data.resize(len, 0);
    data
}

/// What every image written from JPEG 2000 data must say.
fn assert_no_jpx_keys(d: &Dict) {
    for key in [&b"Decode"[..], b"DecodeParms", b"SMaskInData"] {
        assert!(d.get(key).is_none(), "{d:?}");
    }
}

#[test]
fn jpeg_2000_is_recompressed_in_its_colour_space() {
    let (w, h) = (128, 96);
    let table: String = (0..=255)
        .map(|i| format!("{i:02X}{:02X}40", 255 - i))
        .collect();
    let indexed = format!("[/Indexed /DeviceRGB 255 <{table}>]");
    let data = j2k(30_000);
    for (cs, comps, channels) in [
        ("/DeviceRGB", 3, 3),
        ("/DeviceGray", 1, 1),
        ("/DeviceCMYK", 4, 4),
        (indexed.as_str(), 1, 3),
    ] {
        let px = photo(w, h, comps);
        let open = || {
            jpx_stub(
                jpx_image(w, h, comps, false, px.clone()),
                Default::default(),
            )
        };
        // The /Decode and missing depth are JPEG 2000's alone.
        let n = 2 * if cs.starts_with('[') { 1 } else { comps };
        let decode: String = ["1 ", "0 "].iter().cycle().take(n).copied().collect();
        let dict = format!(
            "<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace {cs} /Decode [{decode}] /SMaskInData 0 /Filter /JPXDecode"
        );
        // Drawn at 144 dpi (own size) and at 288 dpi (resized to 150); also
        // with grayscale, which leaves a gray image to the colour pass.
        for (w_pt, width, opts) in [
            (64, 128, ImageOptions::default()),
            (32, 67, ImageOptions::default()),
            (32, 67, gray()),
        ] {
            if opts.grayscale && channels != 1 {
                continue;
            }
            let h_pt = w_pt * 3 / 4;
            let input = pdf(&dict, &data, w_pt as f64, h_pt as f64, false);
            let (_, doc) = save_opened(input.clone(), open(), opts.clone());
            let (d, _) = decode_stream(&doc);
            assert_eq!(filter_of(&d), b"DCTDecode", "{cs}");
            assert_eq!(d.get(b"Width"), Some(&Object::Integer(width)), "{cs}");
            assert_eq!(d.get(b"BitsPerComponent"), Some(&Object::Integer(8)));
            assert_no_jpx_keys(&d);
            if cs.starts_with('[') {
                let base = d.get(b"ColorSpace").and_then(Object::as_name);
                assert_eq!(base, Some(&b"DeviceRGB"[..]));
            }
            // At scale 5 the renderer takes the data at full size.
            let size = (w_pt, h_pt);
            let before = Document::open(input.clone(), OpenOptions::default()).unwrap();
            let want = drawn(&before, open(), size, 5);
            assert!(want.iter().any(|&v| v != 255), "{cs}");
            let err = mean_diff(&drawn(&doc, OpenOptions::default(), size, 5), &want);
            assert!(err < 6.0, "{cs} at {width}: mean error {err}");
            assert_workers_agree(&input, open, opts);
        }
    }
}

#[test]
fn jpeg_2000_left_as_it_is_by_the_colour_pass() {
    let (w, h) = (128, 96);
    let data = j2k(30_000);
    let rgb = || jpx_image(w, h, 3, false, photo(w, h, 3));
    let base =
        format!("<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /Filter /JPXDecode");
    let open = |img: quire_pdf::JpxImage| jpx_stub(img, Default::default());
    let kept = |extra: &str, data: &[u8], open: OpenOptions| {
        let file = pdf(&format!("{base} {extra}"), data, 64.0, 48.0, false);
        let (_, doc) = save_opened(file, open, ImageOptions::default());
        let (d, raw) = decode_stream(&doc);
        filter_of(&d) == b"JPXDecode" && raw == data
    };
    let cs = "/ColorSpace /DeviceRGB";
    // The control: this one is recompressed.
    assert!(!kept(cs, &data, open(rgb())));
    // No colour space, or one that doesn't fit the channels.
    assert!(kept("", &data, open(rgb())));
    assert!(kept("/ColorSpace /DeviceCMYK", &data, open(rgb())));
    assert!(kept("/ColorSpace /DeviceGray", &data, open(rgb())));
    assert!(kept(
        "/ColorSpace [/Separation /A /DeviceGray null]",
        &data,
        open(rgb())
    ));
    // Alpha that is the soft mask.
    let rgba = || jpx_image(w, h, 3, true, photo(w, h, 4));
    assert!(kept(&format!("{cs} /SMaskInData 1"), &data, open(rgba())));
    assert!(!kept(cs, &data, open(rgba())));
    // No decoder.
    let none = OpenOptions {
        codecs: quire_pdf::Codecs::none(),
        ..OpenOptions::default()
    };
    assert!(kept(cs, &data, none));
    // A JPEG no smaller than the data, or less than 10% smaller.
    assert!(kept(cs, &j2k(100), open(rgb())));
    let jpeg_len = {
        let file = pdf(&format!("{base} {cs}"), &data, 64.0, 48.0, false);
        let (_, doc) = save_opened(file, open(rgb()), ImageOptions::default());
        decode_stream(&doc).1.len()
    };
    assert!(kept(cs, &j2k(jpeg_len * 21 / 20), open(rgb())));
    assert!(!kept(cs, &j2k(jpeg_len * 6 / 5), open(rgb())));
    // Indexed line art: little data for its indices, at its own size.
    let idx = || jpx_image(w, h, 1, false, photo(w, h, 1));
    let table = "00".repeat(768);
    let cs = format!("/ColorSpace [/Indexed /DeviceRGB 255 <{table}>]");
    assert!(kept(&cs, &j2k(w * h / 10), open(idx())));
    assert!(!kept(&cs, &j2k(w * h / 2), open(idx())));
}

#[test]
fn jpeg_2000_becomes_a_palette_or_1_bit() {
    let chart_px = chart(720, 480);
    let open = || {
        jpx_stub(
            jpx_image(720, 480, 3, false, chart_px.clone()),
            Default::default(),
        )
    };
    let dict = "<< /Type /XObject /Subtype /Image /Width 720 /Height 480 /ColorSpace /DeviceRGB /Decode [1 0 1 0 1 0] /SMaskInData 0 /Filter /JPXDecode";
    let file = pdf(dict, &j2k(100_000), 345.6, 230.4, false);
    let (_, doc) = save_opened(file, open(), palette(360));
    let (d, _) = decode_stream(&doc);
    assert!(
        matches!(d.get(b"ColorSpace"), Some(Object::Array(_))),
        "{d:?}"
    );
    assert_eq!(filter_of(&d), b"FlateDecode");
    assert_no_jpx_keys(&d);

    let px = scan(SCAN_W, SCAN_H, 3, 4, [25; 3]);
    let open = || {
        jpx_stub(
            jpx_image(SCAN_W, SCAN_H, 3, false, px.clone()),
            Default::default(),
        )
    };
    let dict = format!(
        "<< /Type /XObject /Subtype /Image /Width {SCAN_W} /Height {SCAN_H} /ColorSpace /DeviceRGB /Decode [1 0 1 0 1 0] /SMaskInData 0 /Filter /JPXDecode"
    );
    let file = pdf(&dict, &j2k(100_000), 216.0, 288.0, false);
    let (_, doc) = save_opened(file, open(), bilevel(300));
    let (d, _) = decode_stream(&doc);
    assert!(is_g4_1bit(&d), "{d:?}");
    assert!(d.get(b"SMaskInData").is_none());
}

#[test]
fn ycck_jpegs_are_recompressed_and_drawn_as_before() {
    // Adobe YCCK 4:2:0, stored inverted as Adobe writes CMYK, with the
    // /Decode that undoes it.
    let px = photo(400, 300, 4);
    let mut ycck = Vec::new();
    let mut enc = jpeg_encoder::Encoder::new(&mut ycck, 95);
    enc.set_sampling_factor(jpeg_encoder::SamplingFactor::R_4_2_0);
    enc.encode(&px, 400, 300, jpeg_encoder::ColorType::CmykAsYcck)
        .unwrap();
    for decode in ["", "/Decode [1 0 1 0 1 0 1 0]"] {
        let dict = format!(
            "<< /Type /XObject /Subtype /Image /Width 400 /Height 300 /ColorSpace /DeviceCMYK /BitsPerComponent 8 {decode} /Filter /DCTDecode"
        );
        let input = pdf(&dict, &ycck, 96.0, 72.0, false);
        let (_, doc) = save_lossy(input.clone(), ImageOptions::default());
        let (d, _) = decode_stream(&doc);
        assert_eq!(d.get(b"Width"), Some(&Object::Integer(200)), "{decode}");
        let err = drawn_diff(&input, OpenOptions::default(), &doc, (96, 72));
        assert!(err < 4.0, "{decode}: mean error {err}");
        assert_workers_agree(&input, OpenOptions::default, ImageOptions::default());
    }
}

#[test]
fn redaction_paints_ycck_jpegs() {
    // Decoded as Compress does (D270); before, removed whole.
    let px = vec![40u8; 400 * 300 * 4];
    let mut ycck = Vec::new();
    jpeg_encoder::Encoder::new(&mut ycck, 95)
        .encode(&px, 400, 300, jpeg_encoder::ColorType::CmykAsYcck)
        .unwrap();
    let dict = "<< /Type /XObject /Subtype /Image /Width 400 /Height 300 /ColorSpace /DeviceCMYK /BitsPerComponent 8 /Decode [1 0 1 0 1 0 1 0] /Filter /DCTDecode";
    let input = pdf(dict, &ycck, 400.0, 300.0, false);
    let mut doc = Document::open(input.clone(), OpenOptions::default()).unwrap();
    let before = render_gray(&doc);
    // The image's right half.
    doc.redact(0, &[quire_pdf::Rect::new(236.0, 0.0, 612.0, 792.0)])
        .unwrap();
    let saved = doc.save(&SaveOptions::default()).unwrap();
    let doc = Document::open(saved, OpenOptions::default()).unwrap();
    let after = render_gray(&doc);
    let at = |page: &[u8], x: usize| page[(792 - 150) * 612 + x];
    assert!(at(&before, 120).abs_diff(255) > 20, "{}", at(&before, 120));
    assert!(at(&before, 120).abs_diff(at(&after, 120)) < 3);
    assert_ne!(at(&before, 350), at(&after, 350));
    let (d, _) = decode_stream(&doc);
    assert_eq!(filter_of(&d), b"DCTDecode");
}

#[test]
fn bilevel_leaves_a_faint_picture_behind_text() {
    // A page of text over a tint that changes along the page, all of it
    // within an eighth of the ink-paper distance of the paper (D270).
    let (w, h) = (1700usize, 600usize);
    let page = |tint: bool| -> Vec<u8> {
        (0..w * h)
            .flat_map(|i| {
                let (x, y) = (i % w, i / w);
                if y % 40 < 8 && x % 30 < 12 {
                    [0, 0, 0]
                } else if tint && (x / 100 + y / 100) % 2 == 0 {
                    [240, 235, 222]
                } else {
                    [235, 235, 235]
                }
            })
            .collect()
    };
    let dict = format!(
        "<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode"
    );
    for tint in [false, true] {
        let jpeg = jpeg_rgb(&page(tint), w, h, 95);
        let file = pdf(&dict, &jpeg, 612.0, 216.0, false);
        let (d, _) = decode_stream(&save_lossy(file, bilevel(300)).1);
        assert_eq!(filter_of(&d) == b"CCITTFaxDecode", !tint, "tint {tint}");
    }
}

#[test]
fn low_bitrate_jpeg_2000_is_kept_without_decoding() {
    // At its own size, under 1 bit a gray pixel or half a bit a colour one:
    // no JPEG is smaller, and decoding is slow (D270).
    let calls = std::sync::Arc::new(AtomicUsize::new(0));
    let px = photo(400, 300, 3);
    for (space, bytes, decoded) in [
        ("/DeviceRGB", 7_499, 0),
        ("/DeviceRGB", 7_500, 1),
        ("/DeviceGray", 14_999, 0),
        ("/DeviceGray", 15_000, 1),
    ] {
        calls.store(0, Ordering::Relaxed);
        let open = jpx_stub(jpx_image(400, 300, 3, false, px.clone()), calls.clone());
        let mut j2k = b"J2K".to_vec();
        j2k.resize(bytes, 0);
        let dict = format!("{JPX_DICT} /ColorSpace {space}");
        let file = pdf(&dict, &j2k, 400.0, 300.0, false);
        save_opened(file, open, ImageOptions::default());
        assert_eq!(calls.load(Ordering::Relaxed), decoded, "{space} {bytes}");
    }
}

/// A 600×400 RGB photo whose PNG predictor parameters are object 7, and its
/// samples.
fn indirect_parms_photo() -> (Vec<u8>, Vec<u8>) {
    let px = photo(600, 400, 3);
    let mut rows = Vec::new();
    for line in px.chunks(1800) {
        rows.push(1); // Sub
        for (i, &v) in line.iter().enumerate() {
            let left = if i < 3 { 0 } else { line[i - 3] };
            rows.push(v.wrapping_sub(left));
        }
    }
    let dict = "<< /Type /XObject /Subtype /Image /Width 600 /Height 400 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode /DecodeParms 7 0 R";
    let parms = "<< /Predictor 15 /Colors 3 /Columns 600 /BitsPerComponent 8 >>";
    // Fastest level, so that compression has something to redo.
    let data = miniz_oxide::deflate::compress_to_vec_zlib(&rows, 1);
    (pdf_with(dict, &data, 144.0, 96.0, false, &[parms]), px)
}

#[test]
fn indirect_decode_parms_survive_compression() {
    let (file, px) = indirect_parms_photo();
    let doc = Document::open(file, OpenOptions::default()).unwrap();
    let out = doc
        .save(&SaveOptions {
            compress: true,
            ..SaveOptions::default()
        })
        .unwrap();
    let saved = Document::open(out, OpenOptions::default()).unwrap();
    let Some(Object::Stream(s)) = (1..100)
        .filter_map(|n| saved.get(quire_pdf::ObjId::new(n, 0)).ok())
        .find(|o| matches!(o, Object::Stream(s) if s.dict.get(b"Width").is_some()))
    else {
        panic!("no image");
    };
    assert_eq!(saved.decoded(s).unwrap(), px);
}

#[test]
fn lossy_pass_undoes_an_indirect_predictor() {
    let (file, _) = indirect_parms_photo();
    let (_, doc) = save_lossy(file.clone(), ImageOptions::default());
    let (d, _) = decode_stream(&doc);
    assert_eq!(filter_of(&d), b"DCTDecode");
    assert_eq!(image_of(&doc).0, 300);
    let err = drawn_diff(&file, OpenOptions::default(), &doc, (144, 96));
    assert!(err < 4.0, "mean error {err}");
}
