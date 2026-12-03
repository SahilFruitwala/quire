//! Capped Flate (zlib) decoding over `miniz_oxide` (research: flate-crate).
//! With the `zlib-rs` feature (#86), zlib-rs decodes first (faster) and
//! miniz_oxide only redoes streams zlib-rs finds corrupt; deflate always
//! uses miniz.
//!
//! Memory is bounded by `cap` plus one 32 KiB chunk whatever the input
//! claims, and truncated or corrupt input still yields partial output.

use miniz_oxide::inflate::stream::{InflateState, inflate};
use miniz_oxide::{DataFormat, MZError, MZFlush, MZStatus};

/// How decoding ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Complete,
    /// Input ended before the compressed stream did.
    Truncated,
    /// Invalid data or checksum mismatch; output is best-effort.
    Corrupt,
    /// More than `cap` bytes would be produced; output holds `cap` bytes.
    LimitExceeded,
}

const CHUNK: usize = 32 * 1024;

/// Output chunk for one stream: 32 KiB, or less for a small stream (a
/// zeroed 32 KiB buffer per stream was most of the cost of files made of
/// many tiny object streams, #173). Deflate rarely expands data more than
/// ~8×; past the guess the loop just takes more passes.
fn chunk_len(input: usize, cap: usize) -> usize {
    input.saturating_mul(8).clamp(1024, CHUNK).min(cap.max(1))
}

/// zlib-rs decoding of a zlib stream. Agrees with `miniz_format` on valid
/// and truncated streams; on corrupt data it can stop earlier (it is
/// stricter, e.g. about distances before the start of the output), so
/// `inflate_capped` redoes those with miniz.
#[cfg(feature = "zlib-rs")]
fn zlib_rs_format(input: &[u8], cap: usize) -> (Vec<u8>, End) {
    use std::cell::RefCell;
    use zlib_rs::Inflate;
    thread_local! {
        static STATE: RefCell<Option<Box<Inflate>>> = const { RefCell::new(None) };
    }
    STATE.with(|cell| match cell.try_borrow_mut() {
        Ok(mut slot) => {
            let state = match slot.as_mut() {
                Some(s) => {
                    s.reset(true);
                    s
                }
                None => slot.insert(Box::new(Inflate::new(true, 15))),
            };
            zlib_rs_run(state, input, cap)
        }
        Err(_) => zlib_rs_run(&mut Inflate::new(true, 15), input, cap),
    })
}

/// [`zlib_rs_format`] with a fresh or reset `state`.
#[cfg(feature = "zlib-rs")]
fn zlib_rs_run(state: &mut zlib_rs::Inflate, input: &[u8], cap: usize) -> (Vec<u8>, End) {
    use zlib_rs::{InflateFlush, Status};
    let mut out = Vec::new();
    let mut chunk = vec![0u8; chunk_len(input.len(), cap)];
    let mut rest = input;
    loop {
        let (in0, out0) = (state.total_in(), state.total_out());
        let r = state.decompress(rest, &mut chunk, InflateFlush::NoFlush);
        let consumed = usize::try_from(state.total_in().saturating_sub(in0)).unwrap_or(0);
        let produced = usize::try_from(state.total_out().saturating_sub(out0)).unwrap_or(0);
        rest = rest.get(consumed..).unwrap_or_default();

        let room = cap.saturating_sub(out.len());
        let written = chunk.get(..produced).unwrap_or_default();
        if written.len() > room {
            out.extend_from_slice(written.get(..room).unwrap_or_default());
            return (out, End::LimitExceeded);
        }
        out.extend_from_slice(written);

        match r {
            Ok(Status::StreamEnd) => return (out, End::Complete),
            Ok(_) if produced == 0 && consumed == 0 => return (out, End::Truncated),
            Ok(Status::BufError) if rest.is_empty() => return (out, End::Truncated),
            Ok(_) => {}
            Err(_) => return (out, End::Corrupt),
        }
    }
}

/// Decodes with a per-thread `InflateState`, fully reset (as new, its
/// window zeroed) for each stream. Allocating and initialising a fresh one
/// (~43 KB) cost more than decoding the small streams of a file with tens
/// of thousands of object streams (#173).
fn miniz_format(input: &[u8], format: DataFormat, cap: usize) -> (Vec<u8>, End) {
    use miniz_oxide::inflate::stream::FullReset;
    use std::cell::RefCell;
    thread_local! {
        static STATE: RefCell<Option<Box<InflateState>>> = const { RefCell::new(None) };
    }
    STATE.with(|cell| match cell.try_borrow_mut() {
        Ok(mut slot) => {
            let state = match slot.as_mut() {
                Some(s) => {
                    s.reset_as(FullReset(format));
                    s
                }
                None => slot.insert(InflateState::new_boxed(format)),
            };
            miniz_run(state, input, cap)
        }
        Err(_) => miniz_run(&mut InflateState::new_boxed(format), input, cap),
    })
}

fn miniz_run(state: &mut InflateState, input: &[u8], cap: usize) -> (Vec<u8>, End) {
    let mut out = Vec::new();
    let mut chunk = vec![0u8; chunk_len(input.len(), cap)];
    let mut rest = input;
    loop {
        let r = inflate(state, rest, &mut chunk, MZFlush::None);
        rest = rest.get(r.bytes_consumed..).unwrap_or_default();

        let room = cap.saturating_sub(out.len());
        let written = chunk.get(..r.bytes_written).unwrap_or_default();
        if written.len() > room {
            out.extend_from_slice(written.get(..room).unwrap_or_default());
            return (out, End::LimitExceeded);
        }
        out.extend_from_slice(written);

        match r.status {
            Ok(MZStatus::StreamEnd) => return (out, End::Complete),
            Ok(_) if r.bytes_written == 0 && r.bytes_consumed == 0 => return (out, End::Truncated),
            Ok(_) => {}
            Err(MZError::Buf) => return (out, End::Truncated),
            Err(_) => return (out, End::Corrupt),
        }
    }
}

/// Inflate raw deflate data (no zlib header), as ZIP stores it.
pub fn inflate_raw_capped(input: &[u8], cap: usize) -> (Vec<u8>, End) {
    miniz_format(input, DataFormat::Raw, cap)
}

/// Inflate zlib data, falling back to raw deflate when the zlib header is
/// broken and nothing was produced (a known real-world deviation).
pub fn inflate_capped(input: &[u8], cap: usize) -> (Vec<u8>, End) {
    #[cfg(feature = "zlib-rs")]
    {
        // Redone with miniz: corrupt streams, and streams that produced
        // nothing before running out (where miniz may report Corrupt), so
        // results match the miniz-only build exactly.
        let fast = zlib_rs_format(input, cap);
        match fast.1 {
            End::Corrupt => {}
            End::Truncated if fast.0.is_empty() => {}
            _ => return fast,
        }
    }
    let (out, end) = miniz_format(input, DataFormat::Zlib, cap);
    if end == End::Corrupt && out.is_empty() {
        let (raw, raw_end) = miniz_format(input, DataFormat::Raw, cap);
        if !raw.is_empty() {
            return (raw, raw_end);
        }
    }
    (out, end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use miniz_oxide::deflate::{compress_to_vec, compress_to_vec_zlib};

    /// The per-thread decoder state is reset between streams: a stream
    /// decodes the same after a corrupt, truncated or capped one as on its
    /// own, and a corrupt stream can't pick up an earlier stream's bytes
    /// (#173).
    #[test]
    fn reused_state_is_as_new() {
        let secret = compress_to_vec_zlib(&b"secret ".repeat(5000), 6);
        let small = compress_to_vec_zlib(b"BT /F1 12 Tf (x) Tj ET", 6);
        // A back-reference 100 bytes before the start of the output.
        let far = [0x78, 0x9c, 0x63, 0x00, 0x00, 0xff, 0xff, 0x0b, 0x00];
        let alone: Vec<_> = [&small[..], &far[..], &secret[..secret.len() / 2]]
            .iter()
            .map(|s| inflate_capped(s, usize::MAX))
            .collect();
        for _ in 0..3 {
            inflate_capped(&secret, usize::MAX);
            inflate_capped(&secret, 100);
            inflate_capped(&secret[..secret.len() / 2], usize::MAX);
            assert_eq!(inflate_capped(&small, usize::MAX), alone[0]);
            let f = inflate_capped(&far, usize::MAX);
            assert_eq!(f, alone[1]);
            assert!(!f.0.windows(6).any(|w| w == b"secret"));
            assert_eq!(
                inflate_capped(&secret[..secret.len() / 2], usize::MAX),
                alone[2]
            );
        }
        assert_eq!(
            inflate_capped(&small, usize::MAX).0,
            b"BT /F1 12 Tf (x) Tj ET"
        );
    }

    #[test]
    fn round_trip_and_cap() {
        let data = b"hello hello hello hello".repeat(100);
        let z = compress_to_vec_zlib(&data, 6);
        assert_eq!(
            inflate_capped(&z, usize::MAX),
            (data.clone(), End::Complete)
        );
        let (out, end) = inflate_capped(&z, 10);
        assert_eq!((out.len(), end), (10, End::LimitExceeded));
    }

    #[test]
    fn truncated_keeps_partial_output() {
        let data: Vec<u8> = (0..20_000u32).flat_map(|i| i.to_le_bytes()).collect();
        let z = compress_to_vec_zlib(&data, 6);
        let (out, end) = inflate_capped(&z[..z.len() / 2], usize::MAX);
        assert_eq!(end, End::Truncated);
        assert!(!out.is_empty() && data.starts_with(&out));
    }

    #[test]
    fn raw_deflate_fallback() {
        let raw = compress_to_vec(b"no zlib header here", 6);
        assert_eq!(inflate_capped(&raw, usize::MAX).0, b"no zlib header here");
    }
}

/// Inputs up to this size use the fixed-Huffman encoder, whose setup cost
/// is proportional to the input instead of a fixed table clear.
pub const SMALL_INPUT: usize = 32 * 1024;

/// zlib-compress `input`. Small inputs go to [`crate::deflate_small`];
/// larger ones are compressed at level 6. Output is identical to
/// `miniz_oxide::deflate::compress_to_vec_zlib(input, 6)`, but the
/// compressor (a few hundred KiB of tables) is reused per thread instead of
/// allocated for every stream: a split writes several streams per file.
pub fn deflate_zlib(input: &[u8]) -> Vec<u8> {
    if input.len() <= SMALL_INPUT {
        return crate::deflate_small::deflate_zlib(input);
    }
    deflate_zlib_level(input, 6)
}

/// Smallest zlib encoding available, for compress (D22): miniz level 9,
/// or the small-input encoder when that is smaller (level 9 can lose to
/// it on tiny inputs, which would make compress bigger than a plain save).
pub fn deflate_zlib_best(input: &[u8]) -> Vec<u8> {
    deflate_zlib_at(input, 9)
}

/// [`deflate_zlib_best`] at miniz `level` (clamped to 1–9) instead of 9:
/// what compress writes at its chosen level (D22, D92).
pub fn deflate_zlib_at(input: &[u8], level: u8) -> Vec<u8> {
    let best = deflate_zlib_level(input, level.clamp(1, 9));
    if input.len() <= SMALL_INPUT {
        let small = crate::deflate_small::deflate_zlib(input);
        if small.len() < best.len() {
            return small;
        }
    }
    best
}

/// zlib-compress `input` with miniz_oxide at `level` (0–10), reusing the
/// per-thread compressor. Compress uses 9.
pub fn deflate_zlib_level(input: &[u8], level: u8) -> Vec<u8> {
    use miniz_oxide::DataFormat;
    use miniz_oxide::deflate::core::{
        CompressorOxide, TDEFLFlush, TDEFLStatus, compress, create_comp_flags_from_zip_params,
    };
    use std::cell::RefCell;

    thread_local! {
        static COMP: RefCell<Option<Box<CompressorOxide>>> = const { RefCell::new(None) };
    }
    COMP.with(|cell| {
        let Ok(mut slot) = cell.try_borrow_mut() else {
            return miniz_oxide::deflate::compress_to_vec_zlib(input, level);
        };
        let comp = slot.get_or_insert_with(|| {
            Box::new(CompressorOxide::new(create_comp_flags_from_zip_params(
                6, 1, 0,
            )))
        });
        comp.set_format_and_level(DataFormat::Zlib, level);
        comp.reset();
        let mut out = vec![0u8; (input.len() / 2).max(64)];
        let (mut in_pos, mut out_pos) = (0usize, 0usize);
        while let (Some(src), Some(dst)) = (input.get(in_pos..), out.get_mut(out_pos..)) {
            let (status, n_in, n_out) = compress(comp, src, dst, TDEFLFlush::Finish);
            in_pos = in_pos.saturating_add(n_in);
            out_pos = out_pos.saturating_add(n_out);
            match status {
                TDEFLStatus::Done => {
                    out.truncate(out_pos);
                    return out;
                }
                TDEFLStatus::Okay => {
                    if out.len().saturating_sub(out_pos) < 30 {
                        out.resize(out.len().saturating_mul(2), 0);
                    }
                }
                _ => break,
            }
        }
        // Not expected; fall back to the allocating path.
        **comp = CompressorOxide::new(create_comp_flags_from_zip_params(6, 1, 0));
        miniz_oxide::deflate::compress_to_vec_zlib(input, level)
    })
}

#[cfg(test)]
mod deflate_tests {
    use super::deflate_zlib;

    #[test]
    fn roundtrips_and_reuse_is_clean() {
        let big: Vec<u8> = (0u32..200_000)
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
            .collect();
        let text = b"BT /F1 12 Tf 72 712 Td (Hello) Tj ET\n".repeat(500);
        let large_text = b"BT /F1 12 Tf 72 712 Td (Hello) Tj ET\n".repeat(5000);
        for input in [&b""[..], b"a", &text, &big, &large_text, &text] {
            let z = deflate_zlib(input);
            assert_eq!(
                miniz_oxide::inflate::decompress_to_vec_zlib(&z).unwrap(),
                input
            );
            if input.len() > super::SMALL_INPUT {
                // Large inputs still go through miniz level 6 unchanged.
                assert_eq!(z, miniz_oxide::deflate::compress_to_vec_zlib(input, 6));
            }
            // Switching level on the shared compressor must not leak state.
            assert_eq!(
                super::deflate_zlib_level(input, 9),
                miniz_oxide::deflate::compress_to_vec_zlib(input, 9)
            );
        }
    }
}
