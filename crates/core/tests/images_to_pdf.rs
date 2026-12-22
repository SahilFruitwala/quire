//! Images → PDF (D27).
#![allow(
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

use quire_pdf::{
    Dict, Document, ErrorKind, ImagesOptions, Object, OpenOptions, PageSize, SaveOptions,
    images_to_pdf,
};

// ---- PNG writer (stored zlib blocks, real row filters) ----

fn adler(d: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for x in d {
        a = (a + u32::from(*x)) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

fn zlib_stored(d: &[u8]) -> Vec<u8> {
    let mut o = vec![0x78, 0x01];
    let chunks: Vec<&[u8]> = if d.is_empty() {
        vec![&[]]
    } else {
        d.chunks(65535).collect()
    };
    for (i, c) in chunks.iter().enumerate() {
        o.push(u8::from(i + 1 == chunks.len()));
        let n = c.len() as u16;
        o.extend_from_slice(&n.to_le_bytes());
        o.extend_from_slice(&(!n).to_le_bytes());
        o.extend_from_slice(c);
    }
    o.extend_from_slice(&adler(d).to_be_bytes());
    o
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = i16::from(a) + i16::from(b) - i16::from(c);
    let (pa, pb, pc) = (
        (p - i16::from(a)).abs(),
        (p - i16::from(b)).abs(),
        (p - i16::from(c)).abs(),
    );
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

/// Filter rows (each `rb` bytes) with filter `(row index % 5)`.
fn filter_rows(rows: &[Vec<u8>], bpp: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut prev = vec![0u8; rows.first().map_or(0, Vec::len)];
    for (j, r) in rows.iter().enumerate() {
        let f = (j % 5) as u8;
        out.push(f);
        for i in 0..r.len() {
            let a = if i >= bpp { r[i - bpp] } else { 0 };
            let b = prev[i];
            let c = if i >= bpp { prev[i - bpp] } else { 0 };
            let p = match f {
                0 => 0,
                1 => a,
                2 => b,
                3 => ((u16::from(a) + u16::from(b)) / 2) as u8,
                _ => paeth(a, b, c),
            };
            out.push(r[i].wrapping_sub(p));
        }
        prev.clone_from(r);
    }
    out
}

fn chunk(out: &mut Vec<u8>, kind: &[u8], body: &[u8]) {
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    out.extend_from_slice(&[0; 4]); // CRC is not checked
}

/// PNG of 8-bit pixels (`ch` samples each), optionally Adam7-interlaced.
fn png(
    w: u32,
    h: u32,
    ct: u8,
    ch: usize,
    px: &[u8],
    interlace: bool,
    extra: &[(&[u8], Vec<u8>)],
) -> Vec<u8> {
    let mut raw = Vec::new();
    let passes: &[(u32, u32, u32, u32)] = if interlace {
        &[
            (0, 0, 8, 8),
            (4, 0, 8, 8),
            (0, 4, 4, 8),
            (2, 0, 4, 4),
            (0, 2, 2, 4),
            (1, 0, 2, 2),
            (0, 1, 1, 2),
        ]
    } else {
        &[(0, 0, 1, 1)]
    };
    for &(x0, y0, dx, dy) in passes {
        let rows: Vec<Vec<u8>> = (y0..h)
            .step_by(dy as usize)
            .map(|y| {
                (x0..w)
                    .step_by(dx as usize)
                    .flat_map(|x| {
                        let i = ((y * w + x) as usize) * ch;
                        px[i..i + ch].to_vec()
                    })
                    .collect()
            })
            .filter(|r: &Vec<u8>| !r.is_empty())
            .collect();
        raw.extend(filter_rows(&rows, ch));
    }
    let mut o = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, ct, 0, 0, u8::from(interlace)]);
    chunk(&mut o, b"IHDR", &ihdr);
    for (k, v) in extra {
        chunk(&mut o, k, v);
    }
    chunk(&mut o, b"IDAT", &zlib_stored(&raw));
    chunk(&mut o, b"IEND", &[]);
    o
}

fn pixels(n: usize, ch: usize) -> Vec<u8> {
    (0..n * ch).map(|i| (i * 37 % 251) as u8).collect()
}

fn jpeg(w: u16, h: u16) -> Vec<u8> {
    let mut out = Vec::new();
    let enc = jpeg_encoder::Encoder::new(&mut out, 90);
    enc.encode(
        &pixels(usize::from(w) * usize::from(h), 3),
        w,
        h,
        jpeg_encoder::ColorType::Rgb,
    )
    .unwrap();
    out
}

/// Insert an EXIF APP1 with the given orientation right after SOI.
fn with_orientation(j: &[u8], o: u16) -> Vec<u8> {
    let mut tiff = b"MM\0\x2a\0\0\0\x08\0\x01".to_vec();
    tiff.extend_from_slice(&[0x01, 0x12, 0, 3, 0, 0, 0, 1]);
    tiff.extend_from_slice(&o.to_be_bytes());
    tiff.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
    let mut seg = b"Exif\0\0".to_vec();
    seg.extend(tiff);
    let mut out = j[..2].to_vec();
    out.extend_from_slice(&[0xFF, 0xE1]);
    out.extend_from_slice(&((seg.len() + 2) as u16).to_be_bytes());
    out.extend(seg);
    out.extend_from_slice(&j[2..]);
    out
}

// ---- helpers ----

fn make(images: &[&[u8]], opts: &ImagesOptions) -> Document {
    let doc = images_to_pdf(images, opts, OpenOptions::default()).unwrap();
    let bytes = doc.save(&SaveOptions::default()).unwrap();
    Document::open(
        bytes,
        OpenOptions {
            strict: true,
            ..OpenOptions::default()
        },
    )
    .unwrap()
}

fn nums(doc: &Document, d: &Dict, key: &[u8]) -> Vec<f64> {
    let Ok(Object::Array(a)) = doc.get_key(d, key) else {
        panic!()
    };
    a.iter()
        .map(|v| match v {
            Object::Integer(i) => *i as f64,
            Object::Real(r) => *r,
            _ => panic!(),
        })
        .collect()
}

/// (page dict, image stream dict, decoded image samples, decoded smask).
fn image(doc: &Document, page: usize) -> (Dict, Dict, Vec<u8>, Option<Vec<u8>>) {
    let p = doc.pages().unwrap()[page].dict.clone();
    let res = doc.get_key(&p, b"Resources").unwrap().as_dict().unwrap();
    let xo = doc.get_key(res, b"XObject").unwrap().as_dict().unwrap();
    let Object::Stream(s) = doc.get_key(xo, b"Im0").unwrap() else {
        panic!()
    };
    let smask = match doc.get_key(&s.dict, b"SMask") {
        Ok(Object::Stream(m)) => Some(doc.decoded(m).unwrap()),
        _ => None,
    };
    (p.clone(), s.dict.clone(), doc.decoded(s).unwrap(), smask)
}

fn content(doc: &Document, p: &Dict) -> String {
    let Object::Stream(s) = doc.get_key(p, b"Contents").unwrap() else {
        panic!()
    };
    String::from_utf8(doc.decoded(s).unwrap()).unwrap()
}

// ---- tests ----

#[test]
fn png_rgb_passed_through() {
    let px = pixels(5 * 4, 3);
    let doc = make(
        &[&png(5, 4, 2, 3, &px, false, &[])],
        &ImagesOptions::default(),
    );
    let (p, d, samples, smask) = image(&doc, 0);
    assert!(
        d.get(b"DecodeParms").is_some(),
        "predictor kept: data passed through"
    );
    assert_eq!(samples, px);
    assert!(smask.is_none());
    // 5 × 4 px at the 96 dpi default = 3.75 × 3 pt.
    assert_eq!(nums(&doc, &p, b"MediaBox"), [0.0, 0.0, 3.75, 3.0]);
    assert_eq!(content(&doc, &p), "q 3.75 0 0 3 0 0 cm /Im0 Do Q");
}

#[test]
fn png_alpha_becomes_smask() {
    let px = pixels(7 * 6, 4);
    let doc = make(
        &[&png(7, 6, 6, 4, &px, false, &[])],
        &ImagesOptions::default(),
    );
    let (_, d, samples, smask) = image(&doc, 0);
    let rgb: Vec<u8> = px.chunks(4).flat_map(|c| c[..3].to_vec()).collect();
    let a: Vec<u8> = px.chunks(4).map(|c| c[3]).collect();
    assert_eq!(samples, rgb);
    assert_eq!(smask.unwrap(), a);
    assert!(d.get(b"DecodeParms").is_none());
}

#[test]
fn png_interlaced_decoded() {
    let px = pixels(9 * 7, 3);
    let doc = make(
        &[&png(9, 7, 2, 3, &px, true, &[])],
        &ImagesOptions::default(),
    );
    assert_eq!(image(&doc, 0).2, px);
}

#[test]
fn png_palette_with_transparency() {
    let idx: Vec<u8> = (0..12u8).map(|i| i % 3).collect();
    let plte = vec![255, 0, 0, 0, 255, 0, 0, 0, 255];
    let doc = make(
        &[&png(
            4,
            3,
            3,
            1,
            &idx,
            false,
            &[(b"PLTE", plte), (b"tRNS", vec![0, 128])],
        )],
        &ImagesOptions::default(),
    );
    let (_, d, samples, smask) = image(&doc, 0);
    let Some(Object::Array(cs)) = d.get(b"ColorSpace") else {
        panic!()
    };
    assert_eq!(cs[0].as_name(), Some(&b"Indexed"[..]));
    assert_eq!(samples, idx);
    let want: Vec<u8> = idx.iter().map(|i| [0, 128, 255][usize::from(*i)]).collect();
    assert_eq!(smask.unwrap(), want);
}

#[test]
fn png_resolution_from_phys() {
    // 300 dpi ≈ 11811 px/m.
    let mut phys = 11811u32.to_be_bytes().to_vec();
    phys.extend(11811u32.to_be_bytes());
    phys.push(1);
    let doc = make(
        &[&png(
            300,
            150,
            0,
            1,
            &pixels(300 * 150, 1),
            false,
            &[(b"pHYs", phys)],
        )],
        &ImagesOptions::default(),
    );
    let mb = nums(&doc, &image(&doc, 0).0, b"MediaBox");
    assert!(
        (mb[2] - 72.0).abs() < 0.01 && (mb[3] - 36.0).abs() < 0.01,
        "{mb:?}"
    );
}

#[test]
fn jpeg_embedded_as_is_with_orientation() {
    let j = with_orientation(&jpeg(40, 20), 6);
    let doc = make(
        &[&j],
        &ImagesOptions {
            dpi: 72.0,
            ..ImagesOptions::default()
        },
    );
    let p = doc.pages().unwrap()[0].dict.clone();
    // Rotated 90°: the page is 20 × 40.
    assert_eq!(nums(&doc, &p, b"MediaBox"), [0.0, 0.0, 20.0, 40.0]);
    assert_eq!(content(&doc, &p), "q 0 -40 20 0 0 40 cm /Im0 Do Q");
    let res = doc.get_key(&p, b"Resources").unwrap().as_dict().unwrap();
    let xo = doc.get_key(res, b"XObject").unwrap().as_dict().unwrap();
    let Object::Stream(s) = doc.get_key(xo, b"Im0").unwrap() else {
        panic!()
    };
    assert_eq!(
        s.dict.get(b"Filter").and_then(Object::as_name),
        Some(&b"DCTDecode"[..])
    );
    assert_eq!(doc.raw(s).unwrap(), &j[..], "JPEG bytes unchanged");
}

#[test]
fn fit_to_paper_turns_and_centres() {
    let a4 = PageSize::Fit {
        width: 595.0,
        height: 842.0,
    };
    let opts = ImagesOptions {
        page: a4,
        margin: 36.0,
        dpi: 72.0,
    };
    let wide = png(200, 100, 0, 1, &pixels(200 * 100, 1), false, &[]);
    let tall = jpeg(10, 30);
    let doc = make(&[&wide, &tall], &opts);
    let p0 = image(&doc, 0).0;
    assert_eq!(
        nums(&doc, &p0, b"MediaBox"),
        [0.0, 0.0, 842.0, 595.0],
        "landscape page"
    );
    // 770 × 385 box, centred vertically in 595.
    assert_eq!(content(&doc, &p0), "q 770 0 0 385 36 105 cm /Im0 Do Q");
    let p1 = doc.pages().unwrap()[1].dict.clone();
    assert_eq!(nums(&doc, &p1, b"MediaBox"), [0.0, 0.0, 595.0, 842.0]);
}

#[test]
fn errors_name_the_image() {
    let ok = jpeg(4, 4);
    let e = images_to_pdf(
        &[&ok, b"\0\0\0\x18ftypheic...."],
        &ImagesOptions::default(),
        OpenOptions::default(),
    )
    .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Unsupported);
    assert!(e.message().starts_with("image 2:"), "{}", e.message());
    let truncated = &png(5, 4, 2, 3, &pixels(20, 3), false, &[])[..60];
    let e = images_to_pdf(
        &[truncated],
        &ImagesOptions::default(),
        OpenOptions::default(),
    )
    .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Syntax);
    let e = images_to_pdf(
        &[&ok],
        &ImagesOptions {
            margin: -1.0,
            ..ImagesOptions::default()
        },
        OpenOptions::default(),
    )
    .unwrap_err();
    assert_eq!(e.kind, ErrorKind::InvalidArgument);
}

#[test]
fn empty_list_is_an_empty_document() {
    let doc = make(&[], &ImagesOptions::default());
    assert_eq!(doc.pages().unwrap().len(), 0);
}

#[test]
fn corrupt_images_never_panic() {
    let inputs = [
        png(6, 5, 6, 4, &pixels(30, 4), true, &[]),
        png(
            4,
            3,
            3,
            1,
            &[0, 1, 2, 0, 1, 2, 0, 1, 2, 0, 1, 2],
            false,
            &[(b"PLTE", vec![1; 9]), (b"tRNS", vec![0])],
        ),
        with_orientation(&jpeg(8, 8), 6),
    ];
    for input in &inputs {
        for i in 0..input.len() {
            for flip in [0x01u8, 0x80, 0xFF] {
                let mut m = input.clone();
                m[i] ^= flip;
                if let Ok(doc) =
                    images_to_pdf(&[&m], &ImagesOptions::default(), OpenOptions::default())
                {
                    doc.save(&SaveOptions::default()).unwrap();
                }
            }
            let _ = images_to_pdf(
                &[&input[..i]],
                &ImagesOptions::default(),
                OpenOptions::default(),
            );
        }
    }
}

#[test]
fn image_info_reads_size_format_and_orientation() {
    use quire_pdf::{ImageFormat, ImageInfo, image_info};
    let info = |width, height, format, orientation| ImageInfo {
        width,
        height,
        format,
        orientation,
    };
    let p = png(5, 4, 2, 3, &pixels(20, 3), false, &[]);
    assert_eq!(image_info(&p).unwrap(), info(5, 4, ImageFormat::Png, 1));
    let j = jpeg(7, 3);
    assert_eq!(image_info(&j).unwrap(), info(7, 3, ImageFormat::Jpeg, 1));
    for o in 1..=8u16 {
        // 5–8 turn the picture a quarter.
        let (w, h) = if o >= 5 { (3, 7) } else { (7, 3) };
        let got = image_info(&with_orientation(&j, o)).unwrap();
        assert_eq!(got, info(w, h, ImageFormat::Jpeg, o as u8), "{o}");
    }
    // PNG's eXIf chunk, the same way.
    let exif = with_orientation(&jpeg(1, 1), 6);
    let tiff = exif[12..12 + 26].to_vec();
    let p = png(5, 4, 2, 3, &pixels(20, 3), false, &[(b"eXIf", tiff)]);
    assert_eq!(image_info(&p).unwrap(), info(4, 5, ImageFormat::Png, 6));
}

#[test]
fn image_info_refuses_what_placing_refuses() {
    use quire_pdf::image_info;
    let p = png(5, 4, 2, 3, &pixels(20, 3), false, &[]);
    let j = jpeg(7, 3);
    for bad in [&p[..60], &p[..20], &j[..30], &j[..2], &p[..8]] {
        assert_eq!(image_info(bad).unwrap_err().kind, ErrorKind::Syntax);
    }
    for other in [&b""[..], b"%PDF-1.7\n", b"\xFF"] {
        assert_eq!(image_info(other).unwrap_err().kind, ErrorKind::Unsupported);
    }
    // D229: a GIF is read, so a truncated one is broken, not unsupported.
    let e = image_info(b"GIF89a\x01\0\x01\0").unwrap_err();
    assert_ne!(e.kind, ErrorKind::Unsupported);
    // A palette PNG without its palette.
    let p = png(5, 4, 3, 1, &pixels(20, 1), false, &[]);
    assert!(image_info(&p).is_err());
    assert!(images_to_pdf(&[&p], &ImagesOptions::default(), OpenOptions::default()).is_err());
    // Cut anywhere, neither panics.
    for n in 0..j.len() {
        let _ = image_info(&j[..n]);
    }
}
