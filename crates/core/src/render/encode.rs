//! PNG, JPEG, PNM and PAM files from a rendered page (#123, D294).
//!
//! PNG is written here: 8 bits per channel in the pixmap's own layout,
//! each row filtered with whichever of the five PNG filters gives the
//! smallest sum of absolute differences (the usual heuristic), then
//! zlib-compressed with the engine's deflate. JPEG goes through
//! `jpeg-encoder`, already used by compress (D8); it has no alpha, so
//! formats with alpha are composited over white first. PNM (binary PGM or
//! PPM) has none either and takes the same samples; PAM keeps every
//! channel as it is.

use std::borrow::Cow;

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

pub(super) fn crc32(parts: &[&[u8]]) -> u32 {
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

/// The residual of filter `K` (0 none, 1 sub, 2 up, 3 average, 4 Paeth)
/// for sample `x` with left `a`, above `b` and above-left `c`.
#[inline(always)]
#[allow(clippy::arithmetic_side_effects)] // sum of two bytes in u16
fn residual<const K: u8>(x: u8, a: u8, b: u8, c: u8) -> u8 {
    x.wrapping_sub(match K {
        1 => a,
        2 => b,
        3 => ((u16::from(a) + u16::from(b)) / 2) as u8,
        4 => paeth(a, b, c),
        _ => 0,
    })
}

/// The heuristic's score of one residual byte: its absolute value as a
/// signed byte.
#[inline(always)]
fn cost(v: u8) -> u32 {
    u32::from((v as i8).unsigned_abs())
}

/// Bytes scored at a time: bounds the `u32` sums (128 · 128 each) and
/// keeps the residual scratch in registers or L1.
const BLOCK: usize = 128;

/// Score of filter `K` over `row`, whose left and upper-left samples
/// are `a` and `c` and whose upper ones are `b`, all of equal length
/// at most `BLOCK` (zip stops at the shortest, so none is bounds-checked).
#[inline(always)]
fn score_one<const K: u8>(
    row: &[u8],
    a: &[u8],
    b: &[u8],
    c: &[u8],
    scratch: &mut [u8; BLOCK],
) -> u32 {
    let out = scratch.get_mut(..row.len()).unwrap_or_default();
    for ((((o, &x), &a), &b), &c) in out.iter_mut().zip(row).zip(a).zip(b).zip(c) {
        *o = residual::<K>(x, a, b, c);
    }
    out.iter().map(|&v| cost(v)).sum()
}

/// Adds the scores of the five filters (index = filter kind) over `row`
/// to `sums`; `a`/`b`/`c` as in `score_one`.
#[allow(clippy::arithmetic_side_effects)] // block sums are tiny against u64
fn score_run(sums: &mut [u64; 5], row: &[u8], a: &[u8], b: &[u8], c: &[u8]) {
    let mut scratch = [0u8; BLOCK];
    let n = row.len().min(a.len()).min(b.len()).min(c.len());
    let mut i = 0;
    while i < n {
        let e = (i + BLOCK).min(n);
        let (Some(r), Some(a), Some(b), Some(c)) =
            (row.get(i..e), a.get(i..e), b.get(i..e), c.get(i..e))
        else {
            return;
        };
        sums[0] += r.iter().map(|&v| u64::from(cost(v))).sum::<u64>();
        sums[1] += u64::from(score_one::<1>(r, a, b, c, &mut scratch));
        sums[2] += u64::from(score_one::<2>(r, a, b, c, &mut scratch));
        sums[3] += u64::from(score_one::<3>(r, a, b, c, &mut scratch));
        sums[4] += u64::from(score_one::<4>(r, a, b, c, &mut scratch));
        i = e;
    }
}

/// Appends `row` filtered with `K`; `head` bytes are the first pixel,
/// without a left or upper-left neighbour.
fn emit_one<const K: u8>(raw: &mut Vec<u8>, row: &[u8], prev: &[u8], head: usize) {
    let (row_head, row_tail) = row.split_at(head.min(row.len()));
    let (prev_head, prev_tail) = prev.split_at(head.min(prev.len()));
    raw.extend(
        row_head
            .iter()
            .zip(prev_head)
            .map(|(&x, &b)| residual::<K>(x, 0, b, 0)),
    );
    raw.extend(
        row_tail
            .iter()
            .zip(row)
            .zip(prev_tail.iter().zip(prev))
            .map(|((&x, &a), (&b, &c))| residual::<K>(x, a, b, c)),
    );
}

/// 8-bit samples, `bpp` bytes per pixel, with each row given the PNG
/// filter (0–4) whose output has the smallest sum of absolute signed
/// bytes and its filter byte in front: PNG's `IDAT` before compression,
/// and PDF's `/Predictor 15` data (D152). Ties keep the lower filter.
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
    // The first pixel has no left or upper-left neighbour.
    let head = bpp.min(row_len);
    for y in 0..height {
        let start = y.saturating_mul(stride);
        let row = data
            .get(start..start.saturating_add(row_len))
            .unwrap_or(&zeros);
        let mut sums = [0u64; 5];
        let (row_head, row_tail) = row.split_at(head);
        let (prev_head, prev_tail) = prev.split_at(head);
        let zero_head = zeros.get(..head).unwrap_or_default();
        score_run(&mut sums, row_head, zero_head, prev_head, zero_head);
        // Past the first pixel, the left sample of `row_tail[i]` is
        // `row[i]` and the upper-left one `prev[i]`.
        score_run(&mut sums, row_tail, row, prev_tail, prev);
        let mut kind = 0u8;
        let mut best = sums[0];
        for (k, &s) in (0u8..).zip(&sums).skip(1) {
            if s < best {
                best = s;
                kind = k;
            }
        }
        raw.push(kind);
        match kind {
            1 => emit_one::<1>(&mut raw, row, prev, head),
            2 => emit_one::<2>(&mut raw, row, prev, head),
            3 => emit_one::<3>(&mut raw, row, prev, head),
            4 => emit_one::<4>(&mut raw, row, prev, head),
            _ => raw.extend_from_slice(row),
        }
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
    png_file(&raw, width, height, colour_type, None)
}

/// `pHYs` pixels per metre for `dpi`, when the chunk can say it.
fn per_metre(dpi: f64) -> Option<u32> {
    let v = (dpi / 0.0254).round();
    (v.is_finite() && v >= 1.0).then(|| v.min(f64::from(i32::MAX)) as u32)
}

/// A PNG file of the filtered rows `raw` (see [`png_rows`]), with its
/// resolution in a `pHYs` chunk when `density` (dots per inch across and
/// down) is given and usable.
fn png_file(
    raw: &[u8],
    width: u32,
    height: u32,
    colour_type: u8,
    density: Option<(f64, f64)>,
) -> Vec<u8> {
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, colour_type, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    if let Some((Some(x), Some(y))) = density.map(|(x, y)| (per_metre(x), per_metre(y))) {
        let mut phys = Vec::with_capacity(9);
        phys.extend_from_slice(&x.to_be_bytes());
        phys.extend_from_slice(&y.to_be_bytes());
        phys.push(1); // unit: metre
        chunk(&mut out, b"pHYs", &phys);
    }
    chunk(&mut out, b"IDAT", &deflate_samples(raw));
    chunk(&mut out, b"IEND", &[]);
    out
}

/// Filtered image rows above this many bytes deflate at level 3, not 6.
const LARGE_SAMPLES: usize = 1 << 20;

/// zlib data of filtered image rows for SVG, PDF and PNG page output (D152). Large
/// images use level 3: on a 30 MB photograph it is 3× faster than level 6
/// and 3% bigger.
pub(crate) fn deflate_samples(raw: &[u8]) -> Vec<u8> {
    if raw.len() > LARGE_SAMPLES {
        crate::flate::deflate_zlib_level(raw, 3)
    } else {
        crate::flate::deflate_zlib(raw)
    }
}

impl Pixmap {
    /// The page as a PNG file, in this pixmap's format (gray, gray and
    /// alpha, RGB or RGBA; 8 bits per channel).
    pub fn to_png(&self) -> Vec<u8> {
        self.to_png_at(None)
    }

    /// [`Pixmap::to_png`], recording `density` (dots per inch across and
    /// down) when given.
    pub(super) fn to_png_at(&self, density: Option<(f64, f64)>) -> Vec<u8> {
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
        png_file(&raw, self.width, self.height, colour_type, density)
    }

    /// The page as a baseline JPEG file at `quality` (1–100; values out of
    /// range are clamped). Gray formats give a grayscale JPEG, the others
    /// RGB; alpha is composited over white, since JPEG has none.
    pub fn to_jpeg(&self, quality: u8) -> Result<Vec<u8>> {
        let (px, comps) = self.flattened()?;
        let (w, h) = (self.width as usize, self.height as usize);
        crate::images::encode_jpeg(&px, w, h, comps, quality.clamp(1, 100))
            .ok_or_else(|| Error::new(ErrorKind::InvalidArgument, "page too large for JPEG"))
    }

    /// The page as a binary PNM file (D294): a PGM (`P5`) for the gray
    /// formats, else a PPM (`P6`). Alpha is composited over white, as in
    /// [`Pixmap::to_jpeg`], since PNM has none.
    pub fn to_pnm(&self) -> Result<Vec<u8>> {
        let (px, comps) = self.flattened()?;
        let magic = if comps == 1 { "P5" } else { "P6" };
        let mut out = format!("{magic}\n{} {}\n255\n", self.width, self.height).into_bytes();
        out.extend_from_slice(&px);
        Ok(out)
    }

    /// The page as a PAM file (`P7`, D294) holding this pixmap's own
    /// channels: gray, gray and alpha, RGB or RGBA, with alpha not
    /// premultiplied, as in [`Pixmap::to_png`].
    pub fn to_pam(&self) -> Result<Vec<u8>> {
        let depth = self.format.channels();
        let kind = match self.format {
            PixelFormat::Gray => "GRAYSCALE",
            PixelFormat::GrayAlpha => "GRAYSCALE_ALPHA",
            PixelFormat::Rgb => "RGB",
            PixelFormat::Rgba => "RGB_ALPHA",
        };
        let mut out = format!(
            "P7\nWIDTH {}\nHEIGHT {}\nDEPTH {depth}\nMAXVAL 255\nTUPLTYPE {kind}\nENDHDR\n",
            self.width, self.height
        )
        .into_bytes();
        let row_len = (self.width as usize).saturating_mul(depth);
        let h = self.height as usize;
        out.reserve(row_len.saturating_mul(h).min(self.data.len()));
        for y in 0..h {
            out.extend_from_slice(self.row(y, row_len)?);
        }
        Ok(out)
    }

    /// The first `row_len` bytes of row `y`.
    fn row(&self, y: usize, row_len: usize) -> Result<&[u8]> {
        let start = y.saturating_mul(self.stride);
        self.data
            .get(start..start.saturating_add(row_len))
            .ok_or_else(short)
    }

    /// The samples of an image without alpha, rows packed, and their
    /// components: gray (1) for the gray formats, else RGB (3), with alpha
    /// composited over white. JPEG and PNM take these.
    #[allow(clippy::arithmetic_side_effects)] // byte products in u32
    fn flattened(&self) -> Result<(Cow<'_, [u8]>, usize)> {
        let (w, h) = (self.width as usize, self.height as usize);
        let bpp = self.format.channels();
        let (comps, alpha) = match self.format {
            PixelFormat::Gray => (1, false),
            PixelFormat::GrayAlpha => (1, true),
            PixelFormat::Rgb => (3, false),
            PixelFormat::Rgba => (3, true),
        };
        let row_len = w.saturating_mul(bpp);
        // Packed rows without alpha are already what's wanted: no copy
        // (D233).
        if !alpha && self.stride == row_len {
            let px = self
                .data
                .get(..row_len.saturating_mul(h))
                .ok_or_else(short)?;
            return Ok((Cow::Borrowed(px), comps));
        }
        let mut px = Vec::with_capacity(w.saturating_mul(h).saturating_mul(comps));
        for y in 0..h {
            let row = self.row(y, row_len)?;
            if !alpha {
                px.extend_from_slice(row);
                continue;
            }
            for p in row.chunks_exact(bpp) {
                let (colour, a) = p.split_at(comps);
                let a = u32::from(a.first().copied().unwrap_or(255));
                // Opaque (most pixels): the formula below gives `c` back.
                if a == 255 {
                    px.extend_from_slice(colour);
                    continue;
                }
                // c·a + 255·(1 − a), rounded: over white.
                px.extend(
                    colour
                        .iter()
                        .map(|&c| ((u32::from(c) * a + 255 * (255 - a) + 127) / 255) as u8),
                );
            }
        }
        Ok((Cow::Owned(px), comps))
    }
}

fn short() -> Error {
    Error::new(ErrorKind::Internal, "pixmap shorter than its size")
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

    /// D233: the no-copy and opaque shortcuts in `to_jpeg` give the bytes
    /// the general path gives: packed rows encode as padded ones, and
    /// opaque RGBA (and GrayAlpha) as RGB (and Gray).
    #[test]
    fn jpeg_shortcuts_match_the_general_path() {
        for (plain, with_alpha) in [
            (PixelFormat::Rgb, PixelFormat::Rgba),
            (PixelFormat::Gray, PixelFormat::GrayAlpha),
        ] {
            let padded = pixmap(plain, 19, 7);
            let ch = plain.channels();
            let row = 19 * ch;
            let mut packed = Vec::new();
            let mut opaque = Vec::new();
            for y in 0..7 {
                let r = &padded.data[y * padded.stride..][..row];
                packed.extend_from_slice(r);
                for p in r.chunks(ch) {
                    opaque.extend_from_slice(p);
                    opaque.push(255);
                }
            }
            let packed = Pixmap {
                stride: row,
                data: packed,
                ..padded.clone()
            };
            let opaque = Pixmap {
                stride: 19 * (ch + 1),
                format: with_alpha,
                data: opaque,
                ..padded.clone()
            };
            let want = padded.to_jpeg(80).unwrap();
            assert_eq!(packed.to_jpeg(80).unwrap(), want);
            assert_eq!(opaque.to_jpeg(80).unwrap(), want);
        }
    }

    // The original one-filter-at-a-time implementation, kept as the
    // reference `png_rows` must match byte for byte.
    // Appends `row` filtered with PNG filter `kind` (1–4; 0 copies it).
    // `prev` is the row above (zeros for the first), `bpp` bytes per pixel.
    #[allow(clippy::arithmetic_side_effects)] // sum of two bytes in u16
    fn reference_filter(out: &mut Vec<u8>, kind: u8, row: &[u8], prev: &[u8], bpp: usize) {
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

    // 8-bit samples, `bpp` bytes per pixel, with each row given the PNG
    // filter (0–4) whose output has the smallest sum of absolute signed
    // bytes and its filter byte in front: PNG's `IDAT` before compression,
    // and PDF's `/Predictor 15` data (D152).
    fn reference_png_rows(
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
            reference_filter(&mut best, 0, row, prev, bpp);
            let mut best_score = reference_score(&best);
            for kind in 1..=4 {
                trial.clear();
                reference_filter(&mut trial, kind, row, prev, bpp);
                let s = reference_score(&trial);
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

    // Sum of the filtered bytes as signed values, the heuristic's score.
    fn reference_score(filtered: &[u8]) -> u64 {
        filtered
            .iter()
            .skip(1)
            .map(|&v| u64::from((v as i8).unsigned_abs()))
            .sum()
    }

    /// Deterministic xorshift bytes.
    fn noise(n: usize, mut seed: u64) -> Vec<u8> {
        (0..n)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                (seed >> 24) as u8
            })
            .collect()
    }

    #[test]
    fn png_rows_matches_the_one_filter_at_a_time_reference() {
        for bpp in 1..=4usize {
            for width in [0usize, 1, 2, 3, 7, 64, 257, 1500] {
                for height in [0usize, 1, 2, 5] {
                    for pad in [0usize, 5] {
                        let stride = width * bpp + pad;
                        let need = stride * height;
                        for pattern in 0..6u64 {
                            let mut data = match pattern {
                                0 => noise(need, 0x9E37_79B9 + bpp as u64 * 31 + width as u64),
                                1 => vec![77; need],
                                2 => (0..need).map(|i| (i / 3) as u8).collect(),
                                3 => (0..need)
                                    .map(|i| if i % 2 == 0 { 0 } else { 255 })
                                    .collect(),
                                // Small values: many ties between filters.
                                4 => noise(need, 7).iter().map(|v| v % 3).collect(),
                                // Too short: the missing rows fall back to zeros.
                                _ => noise(need / 2, 99),
                            };
                            data.truncate(need);
                            let got = png_rows(&data, width, height, stride, bpp);
                            let want = reference_png_rows(&data, width, height, stride, bpp);
                            assert_eq!(
                                got, want,
                                "bpp {bpp} width {width} height {height} pad {pad} pattern {pattern}"
                            );
                        }
                    }
                }
            }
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

    /// The samples of `p`'s rows without their padding.
    fn packed(p: &Pixmap) -> Vec<u8> {
        let row = p.width as usize * p.format.channels();
        p.data
            .chunks(p.stride)
            .flat_map(|r| r[..row].to_vec())
            .collect()
    }

    #[test]
    fn pam_holds_every_format_as_it_is() {
        for (format, depth, kind) in [
            (PixelFormat::Gray, 1, "GRAYSCALE"),
            (PixelFormat::GrayAlpha, 2, "GRAYSCALE_ALPHA"),
            (PixelFormat::Rgb, 3, "RGB"),
            (PixelFormat::Rgba, 4, "RGB_ALPHA"),
        ] {
            let p = pixmap(format, 7, 3);
            let mut want = format!(
                "P7\nWIDTH 7\nHEIGHT 3\nDEPTH {depth}\nMAXVAL 255\nTUPLTYPE {kind}\nENDHDR\n"
            )
            .into_bytes();
            want.extend(packed(&p));
            assert_eq!(p.to_pam().unwrap(), want, "{format:?}");
        }
    }

    #[test]
    fn pnm_is_a_pgm_or_ppm_with_alpha_over_white() {
        for (format, header) in [
            (PixelFormat::Gray, "P5\n7 3\n255\n"),
            (PixelFormat::Rgb, "P6\n7 3\n255\n"),
        ] {
            let p = pixmap(format, 7, 3);
            let mut want = header.as_bytes().to_vec();
            want.extend(packed(&p));
            assert_eq!(p.to_pnm().unwrap(), want, "{format:?}");
        }
        // Alpha 0 is white, 255 the colour, between them the rounded mix.
        let data = vec![0, 0, 0, 0, 10, 20, 30, 255, 0, 100, 200, 128, 9, 9, 9];
        let rgba = Pixmap {
            width: 3,
            height: 1,
            stride: 15,
            format: PixelFormat::Rgba,
            data,
        };
        let mut want = b"P6\n3 1\n255\n".to_vec();
        want.extend([255, 255, 255, 10, 20, 30, 127, 177, 227]);
        assert_eq!(rgba.to_pnm().unwrap(), want);
        let gray = Pixmap {
            width: 1,
            height: 2,
            stride: 3,
            format: PixelFormat::GrayAlpha,
            data: vec![0, 0, 7, 100, 128],
        };
        let mut want = b"P5\n1 2\n255\n".to_vec();
        want.extend([255, 177]);
        assert_eq!(gray.to_pnm().unwrap(), want);
    }

    #[test]
    fn a_short_pixmap_is_an_error() {
        for format in [
            PixelFormat::Gray,
            PixelFormat::GrayAlpha,
            PixelFormat::Rgb,
            PixelFormat::Rgba,
        ] {
            let mut p = pixmap(format, 7, 3);
            p.data.truncate(p.stride);
            for r in [p.to_pam(), p.to_pnm(), p.to_jpeg(80)] {
                assert_eq!(r.unwrap_err().kind, ErrorKind::Internal, "{format:?}");
            }
        }
    }

    #[test]
    fn phys_gives_the_density_in_pixels_per_metre() {
        let p = pixmap(PixelFormat::Rgb, 4, 2);
        let plain = p.to_png();
        assert!(!plain.windows(4).any(|w| w == b"pHYs"));
        let with = p.to_png_at(Some((72.0, 300.0)));
        // Signature and IHDR, then the chunk, then the rest unchanged.
        let ihdr = 8 + 25;
        assert_eq!(with[..ihdr], plain[..ihdr]);
        assert_eq!(with[ihdr..ihdr + 8], [0, 0, 0, 9, b'p', b'H', b'Y', b's']);
        let mut body = Vec::new();
        body.extend(2835u32.to_be_bytes());
        body.extend(11811u32.to_be_bytes());
        body.push(1);
        assert_eq!(with[ihdr + 8..ihdr + 17], body[..]);
        assert_eq!(
            with[ihdr + 17..ihdr + 21],
            crc32(&[b"pHYs", &body]).to_be_bytes()
        );
        assert_eq!(with[ihdr + 21..], plain[ihdr..]);
        for d in [
            (0.0, 72.0),
            (72.0, 0.0),
            (f64::NAN, 72.0),
            (72.0, f64::INFINITY),
        ] {
            assert_eq!(p.to_png_at(Some(d)), plain, "{d:?}");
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
