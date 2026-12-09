/*
 * Copyright (c) 2023.
 *
 * This software is free software;
 *
 * You can redistribute it or modify it under terms of the MIT, Apache License or Zlib license
 */

//! WebAssembly SIMD (simd128) IDCT, added for Quire.
//!
//! A translation of `neon.rs` to `core::arch::wasm32`: the same two-pass
//! integer IDCT on eight rows of eight `i32`s held as pairs of `i32x4`, with
//! the same all-AC-zero shortcut. Every operation wraps like the scalar
//! code's `wrapping_*` arithmetic, and the final pack saturates to `i16`
//! before clamping to 0..=255, which equals the scalar clamp of the `i32`,
//! so the samples are identical to `scalar::idct_int`.

#![cfg(all(feature = "wasm_simd", target_arch = "wasm32", target_feature = "simd128"))]
#![allow(clippy::too_many_arguments)]

use core::arch::wasm32::*;
use core::ops::{Add, AddAssign, BitOr, Mul, Sub};

const SCALE_BITS: i32 = 512 + 65536 + (128 << 17);

/// Eight `i32`s: one row of the block.
#[derive(Clone, Copy)]
struct Row(v128, v128);

impl Row {
    #[inline(always)]
    fn load(src: &[i32; 8]) -> Row {
        // SAFETY: `src` is 8 `i32`s, 32 bytes; v128 loads need no alignment.
        unsafe {
            let p = src.as_ptr().cast::<v128>();
            Row(v128_load(p), v128_load(p.add(1)))
        }
    }

    #[inline(always)]
    fn is_zero(self) -> bool {
        !v128_any_true(v128_or(self.0, self.1))
    }

    #[inline(always)]
    fn shl<const N: u32>(self) -> Row {
        Row(i32x4_shl(self.0, N), i32x4_shl(self.1, N))
    }

    #[inline(always)]
    fn shra<const N: u32>(self) -> Row {
        Row(i32x4_shr(self.0, N), i32x4_shr(self.1, N))
    }
}

impl From<i32> for Row {
    #[inline(always)]
    fn from(v: i32) -> Row {
        let s = i32x4_splat(v);
        Row(s, s)
    }
}

impl<T: Into<Row>> Add<T> for Row {
    type Output = Row;
    #[inline(always)]
    fn add(self, rhs: T) -> Row {
        let r = rhs.into();
        Row(i32x4_add(self.0, r.0), i32x4_add(self.1, r.1))
    }
}

impl<T: Into<Row>> AddAssign<T> for Row {
    #[inline(always)]
    fn add_assign(&mut self, rhs: T) {
        *self = *self + rhs;
    }
}

impl<T: Into<Row>> Sub<T> for Row {
    type Output = Row;
    #[inline(always)]
    fn sub(self, rhs: T) -> Row {
        let r = rhs.into();
        Row(i32x4_sub(self.0, r.0), i32x4_sub(self.1, r.1))
    }
}

impl<T: Into<Row>> Mul<T> for Row {
    type Output = Row;
    #[inline(always)]
    fn mul(self, rhs: T) -> Row {
        let r = rhs.into();
        Row(i32x4_mul(self.0, r.0), i32x4_mul(self.1, r.1))
    }
}

impl<T: Into<Row>> BitOr<T> for Row {
    type Output = Row;
    #[inline(always)]
    fn bitor(self, rhs: T) -> Row {
        let r = rhs.into();
        Row(v128_or(self.0, r.0), v128_or(self.1, r.1))
    }
}

/// Transpose four rows of four `i32`s.
#[inline(always)]
fn transpose4(v0: &mut v128, v1: &mut v128, v2: &mut v128, v3: &mut v128) {
    let t0 = i32x4_shuffle::<0, 4, 1, 5>(*v0, *v1);
    let t1 = i32x4_shuffle::<2, 6, 3, 7>(*v0, *v1);
    let t2 = i32x4_shuffle::<0, 4, 1, 5>(*v2, *v3);
    let t3 = i32x4_shuffle::<2, 6, 3, 7>(*v2, *v3);
    *v0 = i64x2_shuffle::<0, 2>(t0, t2);
    *v1 = i64x2_shuffle::<1, 3>(t0, t2);
    *v2 = i64x2_shuffle::<0, 2>(t1, t3);
    *v3 = i64x2_shuffle::<1, 3>(t1, t3);
}

/// Transpose the 8×8 block: transpose each 4×4 quadrant and swap the two
/// off the diagonal (as `unsafe_utils_neon::transpose`).
#[inline(always)]
fn transpose(
    r0: &mut Row, r1: &mut Row, r2: &mut Row, r3: &mut Row, r4: &mut Row, r5: &mut Row,
    r6: &mut Row, r7: &mut Row
) {
    use core::mem::swap;
    swap(&mut r0.1, &mut r4.0);
    swap(&mut r1.1, &mut r5.0);
    swap(&mut r2.1, &mut r6.0);
    swap(&mut r3.1, &mut r7.0);
    transpose4(&mut r0.0, &mut r1.0, &mut r2.0, &mut r3.0);
    transpose4(&mut r0.1, &mut r1.1, &mut r2.1, &mut r3.1);
    transpose4(&mut r4.0, &mut r5.0, &mut r6.0, &mut r7.0);
    transpose4(&mut r4.1, &mut r5.1, &mut r6.1, &mut r7.1);
}

/// Store eight `i16`s at `out[pos..pos + 8]`, or nowhere if that's out of
/// range (as the scalar code does for bad images).
#[inline(always)]
fn store8(out: &mut [i16], pos: usize, v: v128) {
    if let Some(dst) = out.get_mut(pos..pos + 8) {
        // SAFETY: `dst` is 8 `i16`s, 16 bytes; v128 stores need no alignment.
        unsafe { v128_store(dst.as_mut_ptr().cast::<v128>(), v) }
    }
}

#[allow(
    clippy::too_many_lines,
    clippy::similar_names,
    clippy::op_ref,
    unused_assignments,
    clippy::zero_prefixed_literal
)]
pub fn idct_wasm(in_vector: &mut [i32; 64], out_vector: &mut [i16], stride: usize) {
    macro_rules! row {
        ($at:expr) => {
            Row::load(in_vector[$at..$at + 8].try_into().unwrap())
        };
    }
    let mut row0 = row!(00);
    let mut row1 = row!(08);
    let mut row2 = row!(16);
    let mut row3 = row!(24);
    let mut row4 = row!(32);
    let mut row5 = row!(40);
    let mut row6 = row!(48);
    let mut row7 = row!(56);

    // The AC terms are coefficients 1..64: row 0 without its DC term is
    // coefficients 1..9, which overlaps row 1 harmlessly.
    let row8 = row!(01);
    let or_tree = ((row1 | row8) | (row2 | row3)) | ((row4 | row5) | (row6 | row7));

    let mut pos = 0;
    if or_tree.is_zero() {
        // As `scalar::idct_int_1x1`.
        let coeff = (in_vector[0].wrapping_add(4).wrapping_add(1024) >> 3).clamp(0, 255) as i16;
        let v = i16x8_splat(coeff);
        for _ in 0..8 {
            store8(out_vector, pos, v);
            pos += stride;
        }
        return;
    }

    macro_rules! dct_pass {
        ($SCALE_BITS:expr, $scale:tt) => {
            // even part
            let p1 = (row2 + row6) * 2217;

            let mut t2 = p1 + row6 * -7567;
            let mut t3 = p1 + row2 * 3135;

            let mut t0 = (row0 + row4).shl::<12>();
            let mut t1 = (row0 - row4).shl::<12>();

            let x0 = t0 + t3 + $SCALE_BITS;
            let x3 = t0 - t3 + $SCALE_BITS;
            let x1 = t1 + t2 + $SCALE_BITS;
            let x2 = t1 - t2 + $SCALE_BITS;

            let p3 = row7 + row3;
            let p4 = row5 + row1;
            let p1 = row7 + row1;
            let p2 = row5 + row3;
            let p5 = (p3 + p4) * 4816;

            t0 = row7 * 1223;
            t1 = row5 * 8410;
            t2 = row3 * 12586;
            t3 = row1 * 6149;

            let p1 = p5 + p1 * -3685;
            let p2 = p5 + (p2 * -10497);
            let p3 = p3 * -8034;
            let p4 = p4 * -1597;

            t3 += p1 + p4;
            t2 += p2 + p3;
            t1 += p2 + p4;
            t0 += p1 + p3;

            row0 = (x0 + t3).shra::<$scale>();
            row1 = (x1 + t2).shra::<$scale>();
            row2 = (x2 + t1).shra::<$scale>();
            row3 = (x3 + t0).shra::<$scale>();

            row4 = (x3 - t0).shra::<$scale>();
            row5 = (x2 - t1).shra::<$scale>();
            row6 = (x1 - t2).shra::<$scale>();
            row7 = (x0 - t3).shra::<$scale>();
        };
    }

    // columns: the scalar code's vertical pass
    dct_pass!(512, 10);
    transpose(&mut row0, &mut row1, &mut row2, &mut row3, &mut row4, &mut row5, &mut row6, &mut row7);
    // rows: the horizontal pass
    dct_pass!(SCALE_BITS, 17);
    transpose(&mut row0, &mut row1, &mut row2, &mut row3, &mut row4, &mut row5, &mut row6, &mut row7);

    let zero = i16x8_splat(0);
    let max = i16x8_splat(255);
    for r in [row0, row1, row2, row3, row4, row5, row6, row7] {
        // Saturate to i16, then clamp to 0..=255.
        let packed = i16x8_narrow_i32x4(r.0, r.1);
        store8(out_vector, pos, i16x8_min(i16x8_max(packed, zero), max));
        pos += stride;
    }
}
