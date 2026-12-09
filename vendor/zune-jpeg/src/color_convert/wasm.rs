/*
 * Copyright (c) 2025.
 *
 * This software is free software;
 *
 * You can redistribute it or modify it under terms of the MIT, Apache License or Zlib license
 */

//! WebAssembly SIMD (simd128) YCbCr → RGB(A), added for Quire.
//!
//! The arithmetic of `scalar.rs` on eight lanes at a time: the same 14-bit
//! coefficients, widened to `i32` before multiplying, the same rounding
//! constant and arithmetic shift. Narrowing `i32 → i16` (signed saturation)
//! then `i16 → u8` (unsigned saturation) clamps to 0..=255 as the scalar
//! `clamp` does, so the bytes are identical.

#![cfg(all(feature = "wasm_simd", target_arch = "wasm32", target_feature = "simd128"))]

use core::arch::wasm32::*;

use crate::color_convert::scalar::{CB_CF, CR_CF, C_G_CB_COEF_2, C_G_CR_COEF_1, YUV_PREC, YUV_RND, Y_CF};

#[inline(always)]
fn load16(v: &[i16; 16]) -> (v128, v128) {
    // SAFETY: 16 `i16`s are 32 bytes; v128 loads need no alignment.
    unsafe {
        let p = v.as_ptr().cast::<v128>();
        (v128_load(p), v128_load(p.add(1)))
    }
}

/// R, G and B of eight pixels as `i16`s (not yet clamped).
#[inline(always)]
fn rgb8(y: v128, cb: v128, cr: v128) -> (v128, v128, v128) {
    let bias = i16x8_splat(128);
    let cb = i16x8_sub(cb, bias);
    let cr = i16x8_sub(cr, bias);
    let rnd = i32x4_splat(i32::from(YUV_RND));
    let shift = YUV_PREC as u32;

    let yc = i16x8_splat(Y_CF);
    let y_lo = i32x4_add(i32x4_extmul_low_i16x8(y, yc), rnd);
    let y_hi = i32x4_add(i32x4_extmul_high_i16x8(y, yc), rnd);

    let crc = i16x8_splat(CR_CF);
    let r_lo = i32x4_shr(i32x4_add(y_lo, i32x4_extmul_low_i16x8(cr, crc)), shift);
    let r_hi = i32x4_shr(i32x4_add(y_hi, i32x4_extmul_high_i16x8(cr, crc)), shift);

    let g1 = i16x8_splat(C_G_CR_COEF_1);
    let g2 = i16x8_splat(C_G_CB_COEF_2);
    let g_lo = i32x4_shr(
        i32x4_add(
            i32x4_add(y_lo, i32x4_extmul_low_i16x8(cr, g1)),
            i32x4_extmul_low_i16x8(cb, g2)
        ),
        shift
    );
    let g_hi = i32x4_shr(
        i32x4_add(
            i32x4_add(y_hi, i32x4_extmul_high_i16x8(cr, g1)),
            i32x4_extmul_high_i16x8(cb, g2)
        ),
        shift
    );

    let cbc = i16x8_splat(CB_CF);
    let b_lo = i32x4_shr(i32x4_add(y_lo, i32x4_extmul_low_i16x8(cb, cbc)), shift);
    let b_hi = i32x4_shr(i32x4_add(y_hi, i32x4_extmul_high_i16x8(cb, cbc)), shift);

    (
        i16x8_narrow_i32x4(r_lo, r_hi),
        i16x8_narrow_i32x4(g_lo, g_hi),
        i16x8_narrow_i32x4(b_lo, b_hi)
    )
}

/// R, G and B of sixteen pixels as clamped bytes.
#[inline(always)]
fn rgb16(y: &[i16; 16], cb: &[i16; 16], cr: &[i16; 16]) -> (v128, v128, v128) {
    let (y0, y1) = load16(y);
    let (cb0, cb1) = load16(cb);
    let (cr0, cr1) = load16(cr);
    let (r0, g0, b0) = rgb8(y0, cb0, cr0);
    let (r1, g1, b1) = rgb8(y1, cb1, cr1);
    (
        u8x16_narrow_i16x8(r0, r1),
        u8x16_narrow_i16x8(g0, g1),
        u8x16_narrow_i16x8(b0, b1)
    )
}

#[inline(always)]
fn store(out: &mut [u8], at: usize, v: v128) {
    let dst = &mut out[at..at + 16];
    // SAFETY: `dst` is 16 bytes; v128 stores need no alignment.
    unsafe { v128_store(dst.as_mut_ptr().cast::<v128>(), v) }
}

pub fn ycbcr_to_rgb_wasm(
    y: &[i16; 16], cb: &[i16; 16], cr: &[i16; 16], out: &mut [u8], offset: &mut usize
) {
    let out = &mut out[*offset..*offset + 48];
    let (r, g, b) = rgb16(y, cb, cr);
    // Interleave into r0 g0 b0 r1 g1 b1 …: each 16-byte block takes its R and
    // G bytes in place first (lane 0 where a B goes), then its B bytes.
    let t = u8x16_shuffle::<0, 16, 0, 1, 17, 0, 2, 18, 0, 3, 19, 0, 4, 20, 0, 5>(r, g);
    let o0 = u8x16_shuffle::<0, 1, 16, 3, 4, 17, 6, 7, 18, 9, 10, 19, 12, 13, 20, 15>(t, b);
    let t = u8x16_shuffle::<21, 0, 6, 22, 0, 7, 23, 0, 8, 24, 0, 9, 25, 0, 10, 26>(r, g);
    let o1 = u8x16_shuffle::<0, 21, 2, 3, 22, 5, 6, 23, 8, 9, 24, 11, 12, 25, 14, 15>(t, b);
    let t = u8x16_shuffle::<0, 11, 27, 0, 12, 28, 0, 13, 29, 0, 14, 30, 0, 15, 31, 0>(r, g);
    let o2 = u8x16_shuffle::<26, 1, 2, 27, 4, 5, 28, 7, 8, 29, 10, 11, 30, 13, 14, 31>(t, b);
    store(out, 0, o0);
    store(out, 16, o1);
    store(out, 32, o2);
    *offset += 48;
}

pub fn ycbcr_to_rgba_wasm(
    y: &[i16; 16], cb: &[i16; 16], cr: &[i16; 16], out: &mut [u8], offset: &mut usize
) {
    let out = &mut out[*offset..*offset + 64];
    let (r, g, b) = rgb16(y, cb, cr);
    let a = u8x16_splat(255);
    let rg_lo = u8x16_shuffle::<0, 16, 1, 17, 2, 18, 3, 19, 4, 20, 5, 21, 6, 22, 7, 23>(r, g);
    let rg_hi = u8x16_shuffle::<8, 24, 9, 25, 10, 26, 11, 27, 12, 28, 13, 29, 14, 30, 15, 31>(r, g);
    let ba_lo = u8x16_shuffle::<0, 16, 1, 17, 2, 18, 3, 19, 4, 20, 5, 21, 6, 22, 7, 23>(b, a);
    let ba_hi = u8x16_shuffle::<8, 24, 9, 25, 10, 26, 11, 27, 12, 28, 13, 29, 14, 30, 15, 31>(b, a);
    store(out, 0, u16x8_shuffle::<0, 8, 1, 9, 2, 10, 3, 11>(rg_lo, ba_lo));
    store(out, 16, u16x8_shuffle::<4, 12, 5, 13, 6, 14, 7, 15>(rg_lo, ba_lo));
    store(out, 32, u16x8_shuffle::<0, 8, 1, 9, 2, 10, 3, 11>(rg_hi, ba_hi));
    store(out, 48, u16x8_shuffle::<4, 12, 5, 13, 6, 14, 7, 15>(rg_hi, ba_hi));
    *offset += 64;
}
