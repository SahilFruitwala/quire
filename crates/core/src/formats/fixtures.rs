//! Fixture tests for the image readers (#143, D145): every file in
//! `tests/data/images` (made by `scripts/gen-image-fixtures.py`) decodes to
//! the pixels Pillow decodes from it.
#![allow(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

use crate::ccitt::{self, FaxParams};
use crate::codecs::Codecs;
use crate::create::{Image, read_all};
use crate::flate::inflate_capped;
use crate::object::{Dict, Object};
use std::path::PathBuf;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/images")
}

fn name_of<'a>(d: &'a Dict, k: &str) -> Option<&'a [u8]> {
    match d.get(k.as_bytes())? {
        Object::Name(n) => Some(n.as_bytes()),
        _ => None,
    }
}

fn int_of(d: &Dict, k: &str) -> i64 {
    match d.get(k.as_bytes()) {
        Some(Object::Integer(v)) => *v,
        _ => panic!("no {k}"),
    }
}

/// The samples an image's stream holds, decoded.
fn samples(dict: &Dict, data: &[u8], w: usize, h: usize, comps: usize) -> Vec<u8> {
    match name_of(dict, "Filter").unwrap() {
        b"FlateDecode" => inflate_capped(data, usize::MAX).0,
        b"DCTDecode" => crate::images::decode_jpeg(data, w, h, comps).expect("JPEG decodes"),
        b"CCITTFaxDecode" => {
            let black_is_1 = match dict.get(b"DecodeParms".as_slice()) {
                Some(Object::Dict(p)) => {
                    matches!(p.get(b"BlackIs1".as_slice()), Some(Object::Bool(true)))
                }
                _ => false,
            };
            ccitt::decode(
                data,
                &FaxParams {
                    k: -1,
                    columns: w,
                    rows: h,
                    byte_align: false,
                    black_is_1,
                },
            )
            .unwrap()
        }
        f => panic!("filter {}", String::from_utf8_lossy(f)),
    }
}

/// RGBA, or CMYK for a CMYK image, as Pillow gives it.
fn pixels(img: &Image) -> (Vec<u8>, bool) {
    let (w, h) = (img.w as usize, img.h as usize);
    let bpc = int_of(&img.dict, "BitsPerComponent") as usize;
    let (comps, palette, cmyk) = match img.dict.get(b"ColorSpace".as_slice()).unwrap() {
        Object::Name(n) if n.as_bytes() == b"DeviceGray" => (1, None, false),
        Object::Name(n) if n.as_bytes() == b"DeviceRGB" => (3, None, false),
        Object::Name(n) if n.as_bytes() == b"DeviceCMYK" => (4, None, true),
        Object::Array(a) => match &a[3] {
            Object::String(s) => (1, Some(s.bytes.clone()), false),
            _ => panic!("palette"),
        },
        o => panic!("colour space {o:?}"),
    };
    let raw = samples(&img.dict, &img.data, w, h, comps);
    let stride = (w * comps * bpc).div_ceil(8);
    let get = |x: usize, y: usize, c: usize| -> u8 {
        let i = x * comps + c;
        let row = &raw[y * stride..];
        if bpc == 8 {
            row[i]
        } else {
            let bit = i * bpc;
            (row[bit / 8] >> (8 - bpc - bit % 8)) & ((1 << bpc) - 1) as u8
        }
    };
    let alpha = img
        .smask
        .as_ref()
        .map(|(_, d)| inflate_capped(d, usize::MAX).0);
    let mut out = Vec::new();
    for y in 0..h {
        for x in 0..w {
            if cmyk {
                (0..4).for_each(|c| out.push(get(x, y, c)));
                continue;
            }
            let rgb = match (&palette, comps) {
                (Some(p), _) => {
                    let k = get(x, y, 0) as usize * 3;
                    [p[k], p[k + 1], p[k + 2]]
                }
                (None, 1) => {
                    let v = get(x, y, 0) as u32 * 255 / ((1u32 << bpc) - 1);
                    [v as u8; 3]
                }
                _ => [get(x, y, 0), get(x, y, 1), get(x, y, 2)],
            };
            out.extend_from_slice(&rgb);
            out.push(alpha.as_ref().map_or(255, |a| a[y * w + x]));
        }
    }
    (out, cmyk)
}

#[test]
fn fixtures_match_pillow() {
    let manifest = std::fs::read_to_string(dir().join("manifest.txt")).unwrap();
    let mut failures = Vec::new();
    for line in manifest.lines().filter(|l| !l.is_empty()) {
        let f: Vec<&str> = line.split(' ').collect();
        let (file, expect, tol, pages) = (
            f[0],
            f[1],
            f[3].parse::<u32>().unwrap(),
            f[4].parse::<usize>().unwrap(),
        );
        let data = std::fs::read(dir().join(file)).unwrap();
        let want = std::fs::read(dir().join(expect)).unwrap();
        let imgs = match read_all(&data, 1 << 28, &Codecs::default()) {
            Ok(v) => v,
            Err(e) => {
                failures.push(format!("{file}: {e}"));
                continue;
            }
        };
        if imgs.len() != pages {
            failures.push(format!("{file}: {} pages, want {pages}", imgs.len()));
            continue;
        }
        let mut got = Vec::new();
        let mut cmyk = false;
        for img in &imgs {
            let (p, c) = pixels(img);
            got.extend(p);
            cmyk = c;
        }
        if got.len() != want.len() {
            failures.push(format!("{file}: {} bytes, want {}", got.len(), want.len()));
            continue;
        }
        let ch = 4;
        let (mut worst, mut sum, mut n) = (0u32, 0u64, 0u64);
        for (g, w) in got.chunks(ch).zip(want.chunks(ch)) {
            // Colour under full transparency is not compared.
            let skip = !cmyk && w[3] == 0 && g[3] == 0;
            for c in 0..ch {
                if skip && c < 3 {
                    continue;
                }
                let d = (i32::from(g[c]) - i32::from(w[c])).unsigned_abs();
                worst = worst.max(d);
                sum += u64::from(d);
                n += 1;
            }
        }
        let mean = sum as f64 / n.max(1) as f64;
        if tol == 0 && worst > 0 || tol > 0 && (mean > f64::from(tol) / 4.0 || worst > tol * 4) {
            failures.push(format!(
                "{file}: worst {worst}, mean {mean:.2} (tolerance {tol})"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The single-strip Group 4 and JPEG files are passed through.
#[test]
fn passes_through() {
    for (file, filter) in [("bw-g4.tif", "CCITTFaxDecode"), ("jpeg.tif", "DCTDecode")] {
        let data = std::fs::read(dir().join(file)).unwrap();
        let img = read_all(&data, 1 << 28, &Codecs::default())
            .unwrap()
            .remove(0);
        assert_eq!(
            name_of(&img.dict, "Filter"),
            Some(filter.as_bytes()),
            "{file}"
        );
    }
}

#[test]
fn rle4_and_bottom_up_skips() {
    // 4 × 2, RLE4: row 0 (bottom) "1 2 1 2" encoded, then a delta to the
    // end; row 1 stays index 0.
    let mut bmp = b"BM".to_vec();
    let pal: Vec<u8> = (0..16u8)
        .flat_map(|i| [i * 16, i, 255 - i * 16, 0])
        .collect();
    let pixels = [4u8, 0x12, 0, 1];
    let off = 14 + 40 + pal.len() as u32;
    bmp.extend_from_slice(&(off + pixels.len() as u32).to_le_bytes());
    bmp.extend_from_slice(&[0; 4]);
    bmp.extend_from_slice(&off.to_le_bytes());
    bmp.extend_from_slice(&40u32.to_le_bytes());
    bmp.extend_from_slice(&4i32.to_le_bytes());
    bmp.extend_from_slice(&2i32.to_le_bytes());
    bmp.extend_from_slice(&1u16.to_le_bytes());
    bmp.extend_from_slice(&4u16.to_le_bytes());
    bmp.extend_from_slice(&2u32.to_le_bytes());
    bmp.extend_from_slice(&[0; 20]);
    bmp.extend_from_slice(&pal);
    bmp.extend_from_slice(&pixels);
    let img = read_all(&bmp, 1 << 20, &Codecs::default())
        .unwrap()
        .remove(0);
    let idx = inflate_capped(&img.data, 100).0;
    assert_eq!(idx, [0, 0, 0, 0, 1, 2, 1, 2]);
}

#[test]
fn refuses_and_limits() {
    use crate::error::ErrorKind;
    let data = std::fs::read(dir().join("rgb24.bmp")).unwrap();
    assert!(matches!(
        read_all(&data, 100, &Codecs::default()).err().unwrap().kind,
        ErrorKind::Limit(_)
    ));
    // BigTIFF and truncated headers.
    assert_eq!(
        read_all(b"II+\0\x08\0\0\0", 1 << 20, &Codecs::default())
            .err()
            .unwrap()
            .kind,
        ErrorKind::Unsupported
    );
    // Found by the formats fuzz target: a zero height reached `clamp`.
    let d = std::fs::read(dir().join("fuzz-zero-height.tif")).unwrap();
    assert_eq!(
        read_all(&d, 1 << 20, &Codecs::default())
            .err()
            .unwrap()
            .kind,
        ErrorKind::Syntax
    );
    for f in ["rgb-lzw.tif", "pal.gif", "lossless.webp", "rle8.bmp"] {
        let d = std::fs::read(dir().join(f)).unwrap();
        for cut in [8, 20, 40, d.len() / 2] {
            let _ = read_all(&d[..cut], 1 << 20, &Codecs::default()); // no panic
        }
    }
}

/// LZW past 511 table entries, written by ImageMagick: the decoder used
/// to widen its codes one step late and stop after 290 bytes.
#[test]
fn pdf_lzw_widens_on_time() {
    let doc = crate::Document::open(
        std::fs::read(dir().join("lzw.pdf")).unwrap(),
        Default::default(),
    )
    .unwrap();
    let want = std::fs::read(dir().join("rgb-none.tif.expect")).unwrap();
    let want: Vec<u8> = want.chunks(4).flat_map(|c| c[..3].to_vec()).collect();
    let mut seen = 0;
    for id in doc.object_ids() {
        if let Ok(Object::Stream(s)) = doc.resolve(&Object::Ref(id))
            && s.dict.get(b"Subtype".as_slice()).is_some()
        {
            assert_eq!(doc.decoded(s).unwrap(), want);
            seen += 1;
        }
    }
    assert_eq!(seen, 1);
}
