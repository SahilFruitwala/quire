//! D230: baseline JPEGs written as one scan per component (non-interleaved,
//! as jpeg-encoder writes them with optimised Huffman tables) decode the same
//! as the single-scan file of the same image.
#![allow(
    clippy::panic,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use jpeg_encoder::{ColorType, Encoder, SamplingFactor};
use zune_core::bytestream::ZCursor;
use zune_core::options::DecoderOptions;
use zune_jpeg::JpegDecoder;

fn image(w: usize, h: usize, channels: usize) -> Vec<u8> {
    let mut v = Vec::with_capacity(w * h * channels);
    for y in 0..h {
        for x in 0..w {
            for c in 0..channels {
                let val = (x * (3 + c) + y * (5 - c) + (x * y) / 7 + c * 60) % 256;
                v.push(u8::try_from(val).unwrap_or(0));
            }
        }
    }
    v
}

fn encode(
    px: &[u8],
    w: u16,
    h: u16,
    ct: ColorType,
    sampling: Option<SamplingFactor>,
    optimised: bool,
) -> Vec<u8> {
    let mut out = Vec::new();
    let mut enc = Encoder::new(&mut out, 85);
    enc.set_optimized_huffman_tables(optimised);
    if let Some(s) = sampling {
        enc.set_sampling_factor(s);
    }
    enc.encode(px, w, h, ct)
        .map_err(|e| e.to_string())
        .unwrap_or_else(|e| panic!("{e}"));
    out
}

fn decode(data: &[u8], strict: bool) -> Vec<u8> {
    let opts = DecoderOptions::default().set_strict_mode(strict);
    let mut dec = JpegDecoder::new_with_options(ZCursor::new(data), opts);
    dec.decode()
        .unwrap_or_else(|e| panic!("decode failed: {e:?}"))
}

fn sos_count(data: &[u8]) -> usize {
    data.windows(2).filter(|w| w == &[0xFF, 0xDA]).count()
}

fn check(ct: ColorType, channels: usize, sampling: Option<SamplingFactor>) {
    let (w, h) = (53_u16, 37_u16);
    let px = image(usize::from(w), usize::from(h), channels);
    let single = encode(&px, w, h, ct, sampling, false);
    let multi = encode(&px, w, h, ct, sampling, true);
    assert_eq!(sos_count(&single), 1);
    if channels > 1 {
        assert!(
            sos_count(&multi) > 1,
            "encoder no longer writes several scans"
        );
    }
    let a = decode(&single, true);
    let b = decode(&multi, true);
    assert_eq!(a.len(), b.len());
    // Same coefficients apart from Huffman coding: the samples should match.
    let max = a
        .iter()
        .zip(&b)
        .map(|(x, y)| x.abs_diff(*y))
        .max()
        .unwrap_or(0);
    assert!(max <= 2, "{sampling:?}: multi-scan decode differs by {max}");
}

#[test]
fn multiscan_420() {
    check(ColorType::Rgb, 3, None);
    check(ColorType::Rgb, 3, Some(SamplingFactor::F_2_2));
}

#[test]
fn multiscan_422() {
    check(ColorType::Rgb, 3, Some(SamplingFactor::F_2_1));
}

#[test]
fn multiscan_444() {
    check(ColorType::Rgb, 3, Some(SamplingFactor::F_1_1));
}

#[test]
fn multiscan_gray() {
    check(ColorType::Luma, 1, None);
}
