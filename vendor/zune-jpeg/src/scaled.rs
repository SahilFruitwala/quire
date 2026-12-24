/*
 * Added for Quire (not part of upstream zune-jpeg). Same licences as the
 * rest of the crate: MIT, Apache-2.0 or Zlib.
 */

//! Decoding at a reduced size (1/2, 1/4 or 1/8), as libjpeg's DCT scaling
//! does: each 8×8 block's low-frequency coefficients go through a smaller
//! IDCT, so the per-pixel work after the entropy decoder (IDCT, upsampling,
//! colour conversion) is done for the reduced image only.
//!
//! Subsampled components are decoded straight to the reduced image's
//! resolution (a 2× subsampled chroma block covers 16 image pixels, so at
//! 1/2 it is a full 8×8 IDCT and at 1/4 a 4×4 one): every component then
//! has the same size and no upsampling is needed.
//!
//! Only sequential (baseline/extended) images whose components all come
//! in the first scan are supported; `decode_scaled` returns `Ok(None)`
//! for anything else, and the caller decodes at full size.

use alloc::vec;
use alloc::vec::Vec;

use zune_core::bytestream::ZByteReaderTrait;
use zune_core::colorspace::ColorSpace;

use crate::bitstream::BitStream;
use crate::decoder::MAX_COMPONENTS;
use crate::errors::DecodeErrors;
use crate::mcu::DCT_BLOCK;
use crate::misc::setup_component_params;
use crate::worker::color_convert;
use crate::JpegDecoder;

/// `cos((2x + 1)uπ / 4)`, by `x` then `u`.
#[rustfmt::skip]
const COS2: [[f32; 8]; 8] = [
    [1.000000000, 0.707106781, 0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000],
    [1.000000000, -0.707106781, 0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000],
    [0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000],
    [0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000],
    [0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000],
    [0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000],
    [0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000],
    [0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000],
];

/// `cos((2x + 1)uπ / 8)`, by `x` then `u`.
#[rustfmt::skip]
const COS4: [[f32; 8]; 8] = [
    [1.000000000, 0.923879533, 0.707106781, 0.382683432, 0.000000000, 0.000000000, 0.000000000, 0.000000000],
    [1.000000000, 0.382683432, -0.707106781, -0.923879533, 0.000000000, 0.000000000, 0.000000000, 0.000000000],
    [1.000000000, -0.382683432, -0.707106781, 0.923879533, 0.000000000, 0.000000000, 0.000000000, 0.000000000],
    [1.000000000, -0.923879533, 0.707106781, -0.382683432, 0.000000000, 0.000000000, 0.000000000, 0.000000000],
    [0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000],
    [0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000],
    [0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000],
    [0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000, 0.000000000],
];

/// `cos((2x + 1)uπ / 16)`, by `x` then `u`.
#[rustfmt::skip]
const COS8: [[f32; 8]; 8] = [
    [1.000000000, 0.980785280, 0.923879533, 0.831469612, 0.707106781, 0.555570233, 0.382683432, 0.195090322],
    [1.000000000, 0.831469612, 0.382683432, -0.195090322, -0.707106781, -0.980785280, -0.923879533, -0.555570233],
    [1.000000000, 0.555570233, -0.382683432, -0.980785280, -0.707106781, 0.195090322, 0.923879533, 0.831469612],
    [1.000000000, 0.195090322, -0.923879533, -0.555570233, 0.707106781, 0.831469612, -0.382683432, -0.980785280],
    [1.000000000, -0.195090322, -0.923879533, 0.555570233, 0.707106781, -0.831469612, -0.382683432, 0.980785280],
    [1.000000000, -0.555570233, -0.382683432, 0.980785280, -0.707106781, -0.195090322, 0.923879533, -0.831469612],
    [1.000000000, -0.831469612, 0.382683432, 0.195090322, -0.707106781, 0.980785280, -0.923879533, 0.555570233],
    [1.000000000, -0.980785280, 0.923879533, -0.831469612, 0.707106781, -0.555570233, 0.382683432, -0.195090322],
];

/// `cos` by `u` then `x`: a frequency's samples side by side.
const fn by_frequency(cos: &[[f32; 8]; 8]) -> [[f32; 8]; 8] {
    let mut out = [[0.0; 8]; 8];
    let mut i = 0;
    while i < 64 {
        out[i / 8][i % 8] = cos[i % 8][i / 8];
        i += 1;
    }
    out
}

static ROW1: [[f32; 8]; 8] = [[1.0; 8]; 8];
static ROW2: [[f32; 8]; 8] = by_frequency(&COS2);
static ROW4: [[f32; 8]; 8] = by_frequency(&COS4);
static ROW8: [[f32; 8]; 8] = by_frequency(&COS8);

/// The table for a reduced size of 2, 4 or 8.
fn cos_table(n: usize) -> &'static [[f32; 8]; 8] {
    match n {
        2 => &COS2,
        4 => &COS4,
        _ => &COS8
    }
}

/// Four numbers that are worked on together: a vector in WebAssembly with
/// the `wasm_simd` feature, else an array.
#[cfg(all(feature = "wasm_simd", target_arch = "wasm32", target_feature = "simd128"))]
mod four {
    use core::arch::wasm32::*;

    #[derive(Clone, Copy)]
    pub struct Four(v128);

    impl Four {
        #[inline(always)]
        pub fn of(v: [f32; 4]) -> Four {
            Four(f32x4(v[0], v[1], v[2], v[3]))
        }

        #[inline(always)]
        pub fn all(v: f32) -> Four {
            Four(f32x4_splat(v))
        }

        #[inline(always)]
        pub fn plus(self, o: Four) -> Four {
            Four(f32x4_add(self.0, o.0))
        }

        #[inline(always)]
        pub fn times(self, o: Four) -> Four {
            Four(f32x4_mul(self.0, o.0))
        }

        /// Whole numbers, 0 to 255.
        #[inline(always)]
        pub fn samples(self) -> [i16; 4] {
            let v = f32x4_pmin(f32x4_splat(255.0), f32x4_pmax(f32x4_splat(0.0), self.0));
            let v = i32x4_trunc_sat_f32x4(v);
            let v = u64x2_extract_lane::<0>(i16x8_narrow_i32x4(v, v)).to_le_bytes();
            core::array::from_fn(|k| i16::from_le_bytes([v[2 * k], v[2 * k + 1]]))
        }
    }
}

#[cfg(not(all(feature = "wasm_simd", target_arch = "wasm32", target_feature = "simd128")))]
mod four {
    #[derive(Clone, Copy)]
    pub struct Four([f32; 4]);

    impl Four {
        #[inline(always)]
        pub fn of(v: [f32; 4]) -> Four {
            Four(v)
        }

        #[inline(always)]
        pub fn all(v: f32) -> Four {
            Four([v; 4])
        }

        #[inline(always)]
        pub fn plus(self, o: Four) -> Four {
            Four(core::array::from_fn(|k| self.0[k] + o.0[k]))
        }

        #[inline(always)]
        pub fn times(self, o: Four) -> Four {
            Four(core::array::from_fn(|k| self.0[k] * o.0[k]))
        }

        /// Whole numbers, 0 to 255.
        #[inline(always)]
        pub fn samples(self) -> [i16; 4] {
            self.0.map(|v| v.clamp(0.0, 255.0) as i16)
        }
    }
}

use four::Four;

/// An IDCT of the first `bw × bh` coefficients of a dequantized block (in
/// natural order) to `bw × bh` samples at `out`, rows `stride` apart. The
/// sizes are 1, 2, 4 or 8. The DC term keeps the block's mean, as the full
/// IDCT does (`dc / 8 + 128`); 1×1 is exactly zune-jpeg's DC-only path.
pub(crate) fn idct_scaled(
    coeffs: &[i32; DCT_BLOCK], out: &mut [i16], stride: usize, bw: usize, bh: usize
) {
    // A copy for each width, so the work along a row is unrolled.
    match bw {
        1 => idct_wide::<1, 1>(coeffs, out, stride, bh),
        2 => idct_wide::<2, 1>(coeffs, out, stride, bh),
        4 => idct_wide::<4, 1>(coeffs, out, stride, bh),
        _ => idct_wide::<8, 2>(coeffs, out, stride, bh)
    }
}

/// [`idct_scaled`] to rows of `W` samples, held in `F` vectors. Each sample
/// is the sum of its products in order of frequency, across and then down;
/// a whole row of them is added up at a time. Coefficients of zero add
/// nothing, so they are passed over (quire#174, D261).
#[inline(always)]
fn idct_wide<const W: usize, const F: usize>(
    coeffs: &[i32; DCT_BLOCK], out: &mut [i16], stride: usize, bh: usize
) {
    if W == 1 && bh == 1 {
        let v = ((coeffs[0].wrapping_add(4).wrapping_add(1024)) >> 3).clamp(0, 255) as i16;
        if let Some(o) = out.first_mut() {
            *o = v;
        }
        return;
    }
    let cx = match W {
        1 => &ROW1,
        2 => &ROW2,
        4 => &ROW4,
        _ => &ROW8
    };
    let cy = cos_table(bh);
    let c0 = core::f32::consts::FRAC_1_SQRT_2;
    // Horizontal pass over the rows that are kept.
    let mut rows = [[Four::all(0.0); F]; 8];
    let mut used = [false; 8];
    for (v, (row, used)) in rows.iter_mut().zip(&mut used).take(bh).enumerate() {
        let line: &[i32; W] = coeffs[v * 8..].first_chunk().unwrap_or(&[0; W]);
        for (u, (&f, cos)) in line.iter().zip(cx).enumerate() {
            if f == 0 {
                continue;
            }
            *used = true;
            let f = Four::all(if u == 0 { c0 } else { 1.0 } * f as f32);
            for (r, c) in row.iter_mut().zip(cos.as_chunks().0) {
                *r = r.plus(f.times(Four::of(*c)));
            }
        }
    }
    let (quarter, middle, half) = (Four::all(0.25), Four::all(128.0), Four::all(0.5));
    for y in 0..bh {
        let Some(line) = out.get_mut(y * stride..y * stride + W) else {
            return;
        };
        let mut s = [Four::all(0.0); F];
        for (v, (row, c)) in rows.iter().zip(&cy[y]).take(bh).enumerate() {
            if used[v] {
                let (cv, c) = (Four::all(if v == 0 { c0 } else { 1.0 }), Four::all(*c));
                for (s, r) in s.iter_mut().zip(row) {
                    *s = s.plus(cv.times(*r).times(c));
                }
            }
        }
        for (o, s) in line.chunks_mut(4).zip(s) {
            let s = s.times(quarter).plus(middle).plus(half).samples();
            for (o, s) in o.iter_mut().zip(s) {
                *o = s;
            }
        }
    }
}

impl<T: ZByteReaderTrait> JpegDecoder<T> {
    /// Decode at 1/`scale` (2, 4 or 8) into the output colour space set in
    /// the options: `Some((width, height, pixels))`, the size being the
    /// full size divided by `scale`, rounded up. `Ok(None)` when this image
    /// can't be decoded scaled (progressive, components over several scans,
    /// unusual sampling or colour conversion); decode it at full size then.
    ///
    /// # Errors
    /// As for [`JpegDecoder::decode`].
    pub fn decode_scaled(
        &mut self, scale: usize
    ) -> Result<Option<(usize, usize, Vec<u8>)>, DecodeErrors> {
        if !matches!(scale, 2 | 4 | 8) {
            return Ok(None);
        }
        self.decode_headers()?;
        let in_cs = self.input_colorspace;
        let out_cs = self.options.jpeg_get_out_colorspace();
        let n = self.components.len();
        if self.is_progressive
            || usize::from(self.num_scans) != n
            || !matches!(n, 1 | 3 | 4)
            || out_cs.num_components() != n
        {
            return Ok(None);
        }
        // The conversions `color_convert` makes from rows of this shape.
        let convertible = match (in_cs, out_cs) {
            (ColorSpace::Luma, ColorSpace::Luma) => true,
            (ColorSpace::YCbCr, ColorSpace::RGB) => true,
            (a, b) => a == b && n >= 3
        };
        if !convertible {
            return Ok(None);
        }
        // Everything is decided before the decoder is touched: on `None`
        // the caller decodes at full size with this same decoder, and
        // `setup_component_params` must run only once.
        // A single component is one block per MCU, whatever its sampling
        // factors say (the baseline decoder resets them too).
        let single = n == 1;
        let sampling = |c: &crate::components::Components| {
            if single {
                (1, 1)
            } else {
                (c.horizontal_sample, c.vertical_sample)
            }
        };
        let h_max = self.components.iter().map(|c| sampling(c).0).max().unwrap_or(0);
        let v_max = self.components.iter().map(|c| sampling(c).1).max().unwrap_or(0);
        if h_max == 0 || v_max == 0 || h_max > 4 || v_max > 4 {
            return Ok(None);
        }
        // Each component's block size at this scale; all must reach the
        // same reduced grid.
        let mut blocks = [(8usize, 8usize); MAX_COMPONENTS];
        for (k, c) in self.components.iter().enumerate() {
            let (h, v) = sampling(c);
            if h == 0 || v == 0 || h_max % h != 0 || v_max % v != 0 || k >= MAX_COMPONENTS {
                return Ok(None);
            }
            let (bw, bh) = (8 * (h_max / h), 8 * (v_max / v));
            if bw % scale != 0 || bh % scale != 0 || bw / scale > 8 || bh / scale > 8 {
                return Ok(None);
            }
            blocks[k] = (bw / scale, bh / scale);
        }
        let (width, height) = (usize::from(self.info.width), usize::from(self.info.height));
        let (out_w, out_h) = (width.div_ceil(scale), height.div_ceil(scale));
        if out_w == 0 || out_h == 0 {
            return Ok(None);
        }
        setup_component_params(self)?;
        self.check_tables()?;
        let (mcu_x, mcu_y) = if single {
            if self.is_interleaved {
                self.reset_params();
            }
            (width.div_ceil(8), height.div_ceil(8))
        } else {
            (self.mcu_x, self.mcu_y)
        };
        if (self.h_max, self.v_max) != (h_max, v_max) {
            return Err(DecodeErrors::FormatStatic("Sampling factors changed"));
        }
        // Rows of the reduced image per MCU row, and the padded row width
        // (the same for every component).
        let rows = 8 * v_max / scale;
        let stride = mcu_x * 8 * h_max / scale;
        if out_w > stride {
            return Err(DecodeErrors::FormatStatic("Scaled width over the MCU row"));
        }
        for (k, c) in self.components.iter_mut().enumerate() {
            c.width_stride = stride;
            c.needed = true;
            c.raw_coeff = vec![0; stride * c.vertical_sample * blocks[k].1];
        }
        self.scaled_blocks = blocks;
        self.scale = scale;

        let mut pixels = vec![0u8; out_w * out_h * n];
        let mut stream = BitStream::new();
        let mut tmp = [0_i32; DCT_BLOCK];
        let mut unused: [Vec<i16>; 4] = core::array::from_fn(|_| vec![]);
        let mut done = 0usize;
        for i in 0..mcu_y {
            if stream.overread_by > 0 {
                break;
            }
            let next = self.decode_mcu_width_scaled(mcu_x, i, &mut tmp, &mut stream, &mut unused);
            // Convert this MCU row's rows into the output.
            for r in 0..rows {
                let y = i * rows + r;
                if y >= out_h {
                    break;
                }
                let mut samples: [&[i16]; MAX_COMPONENTS] = [&[], &[], &[], &[]];
                for (s, c) in samples.iter_mut().zip(&self.components) {
                    *s = c
                        .raw_coeff
                        .get(r * stride..(r + 1) * stride)
                        .ok_or(DecodeErrors::FormatStatic("Missing samples"))?;
                }
                let line = &mut pixels[y * out_w * n..(y + 1) * out_w * n];
                color_convert(&samples, self.color_convert_16, in_cs, out_cs, line, out_w, stride)?;
                done = y + 1;
            }
            if !next? {
                break;
            }
        }
        // Rows never decoded (a truncated stream) are mid-gray, as in a
        // full-size decode.
        if let Some(rest) = pixels.get_mut(done * out_w * n..) {
            rest.fill(128);
        }
        Ok(Some((out_w, out_h, pixels)))
    }

    /// One row of MCUs through the regular decoder (which writes reduced
    /// blocks while `scale > 1`); `false` when decoding should stop.
    fn decode_mcu_width_scaled(
        &mut self, mcu_x: usize, i: usize, tmp: &mut [i32; DCT_BLOCK], stream: &mut BitStream,
        unused: &mut [Vec<i16>; 4]
    ) -> Result<bool, DecodeErrors> {
        use crate::mcu::McuContinuation;
        match self.decode_mcu_width_pub(mcu_x, i, tmp, stream, unused)? {
            McuContinuation::Ok => Ok(true),
            _ => Ok(false)
        }
    }
}
