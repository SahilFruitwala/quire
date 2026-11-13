#![no_main]
//! `flate::inflate_capped` (built with the `zlib-rs` feature, #86) on
//! valid, truncated, corrupted and capped zlib / raw-deflate input:
//! never panics, never exceeds the cap, decodes an intact stream to the
//! original bytes, and gives a prefix of them when the stream is cut short
//! (repair relies on that partial output).
//!
//! Not a differential against miniz_oxide: under `cfg(fuzzing)` miniz skips
//! its Adler-32 check and ends differently. That comparison runs in a
//! normal build instead (see #86).
use libfuzzer_sys::fuzz_target;
use quire_pdf::flate::{End, inflate_capped};

fuzz_target!(|data: &[u8]| {
    let [mode, knob, rest @ ..] = data else {
        return;
    };
    let cap = if knob & 0x80 == 0 {
        usize::MAX
    } else {
        usize::from(knob & 0x7f) * 97
    };
    let level = mode / 8 % 10;
    let zlib = mode & 4 == 0;
    let encode = |d: &[u8]| {
        if zlib {
            miniz_oxide::deflate::compress_to_vec_zlib(d, level)
        } else {
            miniz_oxide::deflate::compress_to_vec(d, level)
        }
    };
    let (out, end) = match mode % 4 {
        // Arbitrary bytes.
        0 => inflate_capped(rest, cap),
        // Intact stream.
        1 => {
            let (out, end) = inflate_capped(&encode(rest), cap);
            // Raw deflate is only a fallback for broken zlib headers: it is
            // tried after a zlib attempt and kept only when it yields bytes,
            // so the exact rules below hold for zlib streams.
            if !zlib {
            } else if rest.len() <= cap {
                assert_eq!(end, End::Complete);
                assert!(out == rest, "intact stream decoded to different bytes");
            } else {
                assert_eq!(end, End::LimitExceeded);
                assert!(rest.starts_with(&out));
            }
            (out, end)
        }
        // Cut short.
        2 => {
            let mut z = encode(rest);
            let len = z.len();
            z.truncate(usize::from(*knob) % len.max(1));
            let (out, end) = inflate_capped(&z, cap);
            // With fewer than 2 bytes the zlib header is gone and the raw
            // fallback decodes other bits.
            if zlib && z.len() >= 2 {
                assert!(
                    rest.starts_with(&out),
                    "truncated stream gave non-prefix output"
                );
            }
            (out, end)
        }
        // One byte flipped.
        _ => {
            let mut z = encode(rest);
            let len = z.len();
            if let Some(b) = z.get_mut(usize::from(*knob) % len.max(1)) {
                *b ^= mode | 1;
            }
            inflate_capped(&z, cap)
        }
    };
    assert!(out.len() <= cap, "output over cap");
    if end == End::LimitExceeded {
        assert_eq!(out.len(), cap);
    }
});
