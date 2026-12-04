//! PNG and JPEG files from a rendered page (#123).
//!
//! PNG is written here: 8 bits per channel in the pixmap's own layout,
//! each row filtered with whichever of the five PNG filters gives the
//! smallest sum of absolute differences (the usual heuristic), then
//! zlib-compressed with the engine's deflate. JPEG goes through
//! `jpeg-encoder`, already used by compress (D8); it has no alpha, so
//! formats with alpha are composited over white first.

use super::{PixelFormat, Pixmap};
use crate::error::{Error, ErrorKind, Result};

/// CRC-32 (ISO 3309, as PNG uses) lookup table.
#[allow(clippy::arithmetic_side_effects, clippy::indexing_slicing)] // n < 256, compile time
const CRC_TABLE: [u32; 256] = {
    let mut t = [0u32; 256];
    let mut n = 0usize;
    while n < 256 {
        let mut c = n as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 == 1 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        t[n] = c;
        n += 1;
    }
    t
};

fn crc32(parts: &[&[u8]]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for b in parts.iter().flat_map(|p| p.iter()) {
        let i = usize::from((c as u8) ^ b);
        c = CRC_TABLE.get(i).copied().unwrap_or(0) ^ (c >> 8);
    }
    !c
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], body: &[u8]) {
    let len = u32::try_from(body.len()).unwrap_or(u32::MAX);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    out.extend_from_slice(&crc32(&[kind, body]).to_be_bytes());
}

#[allow(clippy::arithmetic_side_effects)] // sums of bytes in i16
fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let (ia, ib, ic) = (i16::from(a), i16::from(b), i16::from(c));
    let p = ia + ib - ic;
    let (pa, pb, pc) = ((p - ia).abs(), (p - ib).abs(), (p - ic).abs());
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

/// Appends `row` filtered with PNG filter `kind` (1–4; 0 copies it).
/// `prev` is the row above (zeros for the first), `bpp` bytes per pixel.
#[allow(clippy::arithmetic_side_effects)] // sum of two bytes in u16
fn filter(out: &mut Vec<u8>, kind: u8, row: &[u8], prev: &[u8], bpp: usize) {
    out.push(kind);
    for (i, (&x, &b)) in row.iter().zip(prev).enumerate() {
        let (a, c) = match i.checked_sub(bpp) {
            Some(j) => (
                row.get(j).copied().unwrap_or(0),
                prev.get(j).copied().unwrap_or(0),
            ),
            None => (0, 0),
        };
        let predicted = match kind {
            1 => a,
            2 => b,
            3 => ((u16::from(a) + u16::from(b)) / 2) as u8,
            4 => paeth(a, b, c),
            _ => 0,
        };
        out.push(x.wrapping_sub(predicted));
    }
}

/// 8-bit samples, `bpp` bytes per pixel, with each row given the PNG
/// filter (0–4) whose output has the smallest sum of absolute signed
/// bytes and its filter byte in front: PNG's `IDAT` before compression,
/// and PDF's `/Predictor 15` data (D152).
pub(crate) fn png_rows(
    data: &[u8],
    width: usize,
    height: usize,
    stride: usize,
    bpp: usize,
) -> Vec<u8> {
    let row_len = width.saturating_mul(bpp);
    let mut raw = Vec::with_capacity(row_len.saturating_add(1).saturating_mul(height));
    let zeros = vec![0u8; row_len];
    let mut prev: &[u8] = &zeros;
    let mut best = Vec::with_capacity(row_len.saturating_add(1));
    let mut trial = Vec::with_capacity(row_len.saturating_add(1));
    for y in 0..height {
        let start = y.saturating_mul(stride);
        let row = data
            .get(start..start.saturating_add(row_len))
            .unwrap_or(&zeros);
        best.clear();
        filter(&mut best, 0, row, prev, bpp);
        let mut best_score = score(&best);
        for kind in 1..=4 {
            trial.clear();
            filter(&mut trial, kind, row, prev, bpp);
            let s = score(&trial);
            if s < best_score {
                best_score = s;
                std::mem::swap(&mut best, &mut trial);
            }
        }
        raw.extend_from_slice(&best);
        prev = row;
    }
    raw
}

/// A PNG file of 8-bit samples in PNG colour type `colour_type` (0 gray,
/// 2 RGB, 4 gray and alpha, 6 RGBA), rows packed.
pub(crate) fn png(data: &[u8], width: u32, height: u32, colour_type: u8) -> Vec<u8> {
    let bpp = match colour_type {
        0 => 1,
        2 => 3,
        4 => 2,
        _ => 4,
    };
    let w = width as usize;
    let raw = png_rows(data, w, height as usize, w.saturating_mul(bpp), bpp);
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, colour_type, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &deflate_samples(&raw));
    chunk(&mut out, b"IEND", &[]);
    out
}

/// Filtered image rows above this many bytes deflate at level 3, not 6.
const LARGE_SAMPLES: usize = 1 << 20;

/// zlib data of filtered image rows for SVG and PDF output (D152). Large
/// images use level 3: on a 30 MB photograph it is 3× faster than level 6
/// and 3% bigger.
pub(crate) fn deflate_samples(raw: &[u8]) -> Vec<u8> {
    if raw.len() > LARGE_SAMPLES {
        crate::flate::deflate_zlib_level(raw, 3)
    } else {
        crate::flate::deflate_zlib(raw)
    }
}

/// Sum of the filtered bytes as signed values, the heuristic's score.
fn score(filtered: &[u8]) -> u64 {
    filtered
        .iter()
        .skip(1)
        .map(|&v| u64::from((v as i8).unsigned_abs()))
        .sum()
}

impl Pixmap {
    /// The page as a PNG file, in this pixmap's format (gray, gray and
    /// alpha, RGB or RGBA; 8 bits per channel).
    pub fn to_png(&self) -> Vec<u8> {
        let bpp = self.format.channels();
        let colour_type: u8 = match self.format {
            PixelFormat::Gray => 0,
            PixelFormat::Rgb => 2,
            PixelFormat::GrayAlpha => 4,
            PixelFormat::Rgba => 6,
        };
        let raw = png_rows(
            &self.data,
            self.width as usize,
            self.height as usize,
            self.stride,
            bpp,
        );
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&self.width.to_be_bytes());
        ihdr.extend_from_slice(&self.height.to_be_bytes());
        ihdr.extend_from_slice(&[8, colour_type, 0, 0, 0]);
        chunk(&mut out, b"IHDR", &ihdr);
        chunk(&mut out, b"IDAT", &crate::flate::deflate_zlib(&raw));
        chunk(&mut out, b"IEND", &[]);
        out
    }

    /// The page as a baseline JPEG file at `quality` (1–100; values out of
    /// range are clamped). Gray formats give a grayscale JPEG, the others
    /// RGB; alpha is composited over white, since JPEG has none.
    #[allow(clippy::arithmetic_side_effects)] // byte products in u32
    pub fn to_jpeg(&self, quality: u8) -> Result<Vec<u8>> {
        let (w, h) = (self.width as usize, self.height as usize);
        let bpp = self.format.channels();
        let (comps, alpha) = match self.format {
            PixelFormat::Gray => (1, false),
            PixelFormat::GrayAlpha => (1, true),
            PixelFormat::Rgb => (3, false),
            PixelFormat::Rgba => (3, true),
        };
        let row_len = w.saturating_mul(bpp);
        let mut px = Vec::with_capacity(w.saturating_mul(h).saturating_mul(comps));
        for y in 0..h {
            let start = y.saturating_mul(self.stride);
            let row = self
                .data
                .get(start..start.saturating_add(row_len))
                .ok_or_else(|| Error::new(ErrorKind::Internal, "pixmap shorter than its size"))?;
            if !alpha {
                px.extend_from_slice(row);
                continue;
            }
            for p in row.chunks_exact(bpp) {
                let (colour, a) = p.split_at(comps);
                let a = u32::from(a.first().copied().unwrap_or(255));
                // c·a + 255·(1 − a), rounded: over white.
                px.extend(
                    colour
                        .iter()
                        .map(|&c| ((u32::from(c) * a + 255 * (255 - a) + 127) / 255) as u8),
                );
            }
        }
        crate::images::encode_jpeg(&px, w, h, comps, quality.clamp(1, 100))
            .ok_or_else(|| Error::new(ErrorKind::InvalidArgument, "page too large for JPEG"))
    }
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]
mod tests {
    use super::*;

    fn pixmap(format: PixelFormat, w: u32, h: u32) -> Pixmap {
        let ch = format.channels();
        let stride = w as usize * ch + 3; // padded rows are allowed
        let mut data = vec![0u8; stride * h as usize];
        for y in 0..h as usize {
            for x in 0..w as usize {
                for c in 0..ch {
                    data[y * stride + x * ch + c] = (x * 37 + y * 11 + c * 90) as u8;
                }
            }
        }
        Pixmap {
            width: w,
            height: h,
            stride,
            format,
            data,
        }
    }

    #[test]
    fn crc_matches_the_png_spec() {
        // The IEND chunk's well-known CRC.
        assert_eq!(crc32(&[b"IEND"]), 0xAE42_6082);
        assert_eq!(crc32(&[b"123456789"]), 0xCBF4_3926);
    }

    /// Decodes our own PNG output: unfilters and checks it equals the
    /// pixmap. Every filter type must round-trip.
    fn decode(png: &[u8], ch: usize) -> (u32, u32, u8, Vec<u8>) {
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        let mut i = 8;
        let (mut w, mut h, mut ct, mut idat) = (0, 0, 0, Vec::new());
        while i < png.len() {
            let len = u32::from_be_bytes(png[i..i + 4].try_into().unwrap()) as usize;
            let kind = &png[i + 4..i + 8];
            let body = &png[i + 8..i + 8 + len];
            let crc = u32::from_be_bytes(png[i + 8 + len..i + 12 + len].try_into().unwrap());
            assert_eq!(crc, crc32(&[kind, body]));
            match kind {
                b"IHDR" => {
                    w = u32::from_be_bytes(body[0..4].try_into().unwrap());
                    h = u32::from_be_bytes(body[4..8].try_into().unwrap());
                    assert_eq!(body[8], 8);
                    ct = body[9];
                }
                b"IDAT" => idat.extend_from_slice(body),
                _ => {}
            }
            i += 12 + len;
        }
        let (raw, _) = crate::flate::inflate_capped(&idat, usize::MAX);
        let row = w as usize * ch;
        let mut out = vec![0u8; row * h as usize];
        for y in 0..h as usize {
            let f = raw[y * (row + 1)];
            for x in 0..row {
                let v = raw[y * (row + 1) + 1 + x];
                let a = if x >= ch { out[y * row + x - ch] } else { 0 };
                let b = if y > 0 { out[(y - 1) * row + x] } else { 0 };
                let c = if x >= ch && y > 0 {
                    out[(y - 1) * row + x - ch]
                } else {
                    0
                };
                let p = match f {
                    0 => 0,
                    1 => a,
                    2 => b,
                    3 => ((a as u16 + b as u16) / 2) as u8,
                    4 => paeth(a, b, c),
                    _ => panic!("filter {f}"),
                };
                out[y * row + x] = v.wrapping_add(p);
            }
        }
        (w, h, ct, out)
    }

    #[test]
    fn png_round_trips_every_format() {
        for (format, ct) in [
            (PixelFormat::Gray, 0),
            (PixelFormat::Rgb, 2),
            (PixelFormat::GrayAlpha, 4),
            (PixelFormat::Rgba, 6),
        ] {
            let p = pixmap(format, 17, 9);
            let ch = format.channels();
            let (w, h, got_ct, px) = decode(&p.to_png(), ch);
            assert_eq!((w, h, got_ct), (17, 9, ct));
            for y in 0..9 {
                let row = 17 * ch;
                assert_eq!(
                    &px[y * row..(y + 1) * row],
                    &p.data[y * p.stride..y * p.stride + row]
                );
            }
        }
    }

    #[test]
    fn jpeg_is_a_jpeg_and_alpha_goes_over_white() {
        let p = pixmap(PixelFormat::Rgb, 16, 8);
        let j = p.to_jpeg(90).unwrap();
        assert!(j.starts_with(&[0xFF, 0xD8]) && j.ends_with(&[0xFF, 0xD9]));
        // A fully transparent page is white.
        let clear = Pixmap {
            width: 8,
            height: 8,
            stride: 32,
            format: PixelFormat::Rgba,
            data: vec![0; 256],
        };
        let j = clear.to_jpeg(100).unwrap();
        let px = crate::images::decode_jpeg(&j, 8, 8, 3).unwrap();
        assert!(px.iter().all(|&v| v >= 250), "{px:?}");
        let g = pixmap(PixelFormat::GrayAlpha, 5, 3).to_jpeg(0).unwrap();
        assert!(g.starts_with(&[0xFF, 0xD8]));
    }
}
