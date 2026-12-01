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

/// The table for a reduced size of 2, 4 or 8.
fn cos_table(n: usize) -> &'static [[f32; 8]; 8] {
    match n {
        2 => &COS2,
        4 => &COS4,
        _ => &COS8
    }
}

/// An IDCT of the first `bw × bh` coefficients of a dequantized block (in
/// natural order) to `bw × bh` samples at `out`, rows `stride` apart. The
/// sizes are 1, 2, 4 or 8. The DC term keeps the block's mean, as the full
/// IDCT does (`dc / 8 + 128`); 1×1 is exactly zune-jpeg's DC-only path.
pub(crate) fn idct_scaled(
    coeffs: &[i32; DCT_BLOCK], out: &mut [i16], stride: usize, bw: usize, bh: usize
) {
    // The usual sizes get a copy with the size fixed, so the loops unroll
    // and lose their bounds checks; the arithmetic, and its order, is the
    // same in every copy, so the samples are identical (quire#174).
    match (bw, bh) {
        (2, 2) => idct_sized(coeffs, out, stride, 2, 2),
        (4, 4) => idct_sized(coeffs, out, stride, 4, 4),
        (4, 2) => idct_sized(coeffs, out, stride, 4, 2),
        (2, 4) => idct_sized(coeffs, out, stride, 2, 4),
        _ => idct_sized(coeffs, out, stride, bw, bh)
    }
}

#[inline(always)]
fn idct_sized(
    coeffs: &[i32; DCT_BLOCK], out: &mut [i16], stride: usize, bw: usize, bh: usize
) {
    if bw == 1 && bh == 1 {
        let v = ((coeffs[0].wrapping_add(4).wrapping_add(1024)) >> 3).clamp(0, 255) as i16;
        if let Some(o) = out.first_mut() {
            *o = v;
        }
        return;
    }
    let cx = cos_table(bw);
    let cy = cos_table(bh);
    let c0 = core::f32::consts::FRAC_1_SQRT_2;
    // Horizontal pass over the rows that are kept.
    let mut rows = [[0.0f32; 8]; 8];
    for v in 0..bh {
        for x in 0..bw {
            let mut s = 0.0;
            for u in 0..bw {
                let f = coeffs[v * 8 + u] as f32;
                let cu = if u == 0 { c0 } else { 1.0 };
                s += cu * f * cx[x][u];
            }
            rows[v][x] = s;
        }
    }
    for y in 0..bh {
        let Some(line) = out.get_mut(y * stride..y * stride + bw) else {
            return;
        };
        for (x, o) in line.iter_mut().enumerate() {
            let mut s = 0.0;
            for v in 0..bh {
                let cv = if v == 0 { c0 } else { 1.0 };
                s += cv * rows[v][x] * cy[y][v];
            }
            let p = s / 4.0 + 128.0;
            *o = (p + 0.5).clamp(0.0, 255.0) as i16;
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
