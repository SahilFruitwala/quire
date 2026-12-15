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
    let mut unlimited = usize::MAX;
    deflate_zlib_at_budgeted(input, level, &mut unlimited)
        .unwrap_or_else(|| deflate_zlib_level(input, level.clamp(1, 9)))
}

/// Like [`deflate_zlib_at`], but skips compression (returning `None`) if the
/// non-run bytes that miniz would have to compress exceed `*budget`.
/// When it runs, `*budget` is decremented by that non-run byte count.
pub(crate) fn deflate_zlib_at_budgeted(
    input: &[u8],
    level: u8,
    budget: &mut usize,
) -> Option<Vec<u8>> {
    let level = level.clamp(1, 9);
    if input.len() >= RUN_MIN {
        let runs = find_runs(input);
        let run_bytes: usize = runs
            .iter()
            .map(|&(s, e)| e.saturating_sub(s))
            .fold(0, usize::saturating_add);
        let work = input.len().saturating_sub(run_bytes);
        if work > *budget {
            return None;
        }
        *budget = budget.saturating_sub(work);
        if !runs.is_empty()
            && let Some(z) = deflate_spliced(input, level, &runs)
        {
            return Some(z);
        }
        return Some(deflate_zlib_level(input, level));
    }
    if input.len() > *budget {
        return None;
    }
    *budget = budget.saturating_sub(input.len());
    // The small-input encoder alone is cheaper than miniz's table reset
    // below `TINY_INPUT`, and loses 0.07% there; above `BOTH_INPUT` it wins
    // on 1 stream in 12 by a few bytes, for as much time as miniz takes
    // (D183). Between them, the smaller of the two, as before.
    if input.len() < TINY_INPUT {
        return Some(crate::deflate_small::deflate_zlib(input));
    }
    let best = deflate_zlib_level(input, level);
    if input.len() <= BOTH_INPUT {
        let small = crate::deflate_small::deflate_zlib(input);
        if small.len() < best.len() {
            return Some(small);
        }
    }
    Some(best)
}

/// Inputs shorter than this are encoded by [`crate::deflate_small`] alone
/// in [`deflate_zlib_at`].
const TINY_INPUT: usize = 512;
/// Inputs up to this are encoded both ways in [`deflate_zlib_at`] and the
/// smaller kept.
const BOTH_INPUT: usize = 2048;

/// zlib-compress `input` with miniz_oxide at `level` (0–10), reusing the
/// per-thread compressor. Compress uses 9.
pub fn deflate_zlib_level(input: &[u8], level: u8) -> Vec<u8> {
    use miniz_oxide::DataFormat;
    use miniz_oxide::deflate::core::TDEFLFlush;

    let done = with_compressor(DataFormat::Zlib, level, |comp| {
        let mut out = vec![0u8; (input.len() / 2).max(64)];
        let mut written = 0usize;
        feed(comp, input, TDEFLFlush::Finish, &mut out, &mut written).then(|| {
            out.truncate(written);
            out
        })
    });
    // Not expected, or the compressor is in use: the allocating path.
    done.unwrap_or_else(|| miniz_oxide::deflate::compress_to_vec_zlib(input, level))
}

thread_local! {
    static COMP: std::cell::RefCell<Option<Box<miniz_oxide::deflate::core::CompressorOxide>>> =
        const { std::cell::RefCell::new(None) };
}

/// Runs `f` on the per-thread compressor, reset and set to `format` and
/// `level`. `None` if it is already in use, or `f` gave up (the compressor
/// is then replaced, as its state is unknown).
fn with_compressor<R>(
    format: miniz_oxide::DataFormat,
    level: u8,
    f: impl FnOnce(&mut miniz_oxide::deflate::core::CompressorOxide) -> Option<R>,
) -> Option<R> {
    use miniz_oxide::deflate::core::{CompressorOxide, create_comp_flags_from_zip_params};
    COMP.with(|cell| {
        let mut slot = cell.try_borrow_mut().ok()?;
        let comp = slot.get_or_insert_with(|| {
            Box::new(CompressorOxide::new(create_comp_flags_from_zip_params(
                6, 1, 0,
            )))
        });
        comp.set_format_and_level(format, level);
        comp.reset();
        let r = f(comp);
        if r.is_none() {
            **comp = CompressorOxide::new(create_comp_flags_from_zip_params(6, 1, 0));
        }
        r
    })
}

/// Compresses all of `src` into `out[*written..]` (growing it), then
/// applies `flush`. `true` when done: for `Finish` the stream is complete,
/// for `Full` everything is written, ending on a byte with the dictionary
/// cleared. `false` if the compressor failed.
fn feed(
    comp: &mut miniz_oxide::deflate::core::CompressorOxide,
    src: &[u8],
    flush: miniz_oxide::deflate::core::TDEFLFlush,
    out: &mut Vec<u8>,
    written: &mut usize,
) -> bool {
    use miniz_oxide::deflate::core::{TDEFLFlush, TDEFLStatus, compress};
    let mut pos = 0usize;
    loop {
        if out.len().saturating_sub(*written) < 64 {
            out.resize(
                out.len()
                    .saturating_mul(2)
                    .max(written.saturating_add(4096)),
                0,
            );
        }
        let (Some(rest), Some(dst)) = (src.get(pos..), out.get_mut(*written..)) else {
            return false;
        };
        let room = dst.len();
        let (status, n_in, n_out) = compress(comp, rest, dst, flush);
        pos = pos.saturating_add(n_in);
        *written = written.saturating_add(n_out);
        match status {
            TDEFLStatus::Done => return true,
            TDEFLStatus::Okay => {
                // A flush without `Finish` has no end marker: it is over
                // when the input is used up and the output did not fill.
                if flush != TDEFLFlush::Finish && pos >= src.len() && n_out < room {
                    return true;
                }
            }
            _ => return false,
        }
    }
}

/// A run of one byte at least this long is written apart from the bytes
/// around it (D183). Longer than the 32 KiB window, so nothing after the
/// run could have referred to anything before it.
pub const RUN_MIN: usize = 32 * 1024;

/// Index ranges of the runs of one byte in `data` that are at least
/// [`RUN_MIN`] long, in order. Probes every `RUN_MIN / 4` bytes, which any
/// such run contains, and measures a run by words, so the scan costs a small
/// part of what compressing the same bytes does.
fn find_runs(data: &[u8]) -> Vec<(usize, usize)> {
    const STRIDE: usize = RUN_MIN / 4;
    let word = |at: usize| {
        data.get(at..at.saturating_add(8))
            .and_then(|w| <[u8; 8]>::try_from(w).ok())
            .map(u64::from_le_bytes)
    };
    let mut runs = Vec::new();
    let (mut probe, mut floor) = (STRIDE, 0usize);
    while let Some(&v) = data.get(probe) {
        let pat = u64::from_ne_bytes([v; 8]);
        // Forward from the probe.
        let mut end = probe;
        loop {
            match word(end) {
                Some(w) if w == pat => end = end.saturating_add(8),
                Some(w) => {
                    end = end.saturating_add((w ^ pat).trailing_zeros() as usize / 8);
                    break;
                }
                None => {
                    while data.get(end) == Some(&v) {
                        end = end.saturating_add(1);
                    }
                    break;
                }
            }
        }
        // Back, not past the previous run.
        let mut start = probe;
        while start > floor.saturating_add(7) {
            match word(start.saturating_sub(8)) {
                Some(w) if w == pat => start = start.saturating_sub(8),
                Some(w) => {
                    start = start.saturating_sub((w ^ pat).leading_zeros() as usize / 8);
                    break;
                }
                None => break,
            }
        }
        while start > floor && data.get(start.saturating_sub(1)) == Some(&v) {
            start = start.saturating_sub(1);
        }
        if end.saturating_sub(start) >= RUN_MIN {
            runs.push((start, end));
            floor = end;
            probe = end.div_ceil(STRIDE).saturating_mul(STRIDE);
        } else {
            probe = probe.saturating_add(STRIDE).max(end);
        }
    }
    runs
}

/// Adler-32 state `(a, b)` after `data`.
fn adler_update((mut a, mut b): (u32, u32), data: &[u8]) -> (u32, u32) {
    for chunk in data.chunks(5552) {
        for &x in chunk {
            a = a.wrapping_add(u32::from(x));
            b = b.wrapping_add(a);
        }
        a %= 65521;
        b %= 65521;
    }
    (a, b)
}

/// Adler-32 state after `n` bytes of `v`, in closed form:
/// `a' = a + n*v`, `b' = b + n*a + v*n*(n+1)/2`.
fn adler_run((a, b): (u32, u32), v: u8, n: usize) -> (u32, u32) {
    const M: u128 = 65521;
    let (a, b, v, n) = (u128::from(a), u128::from(b), u128::from(v), n as u128);
    // n < 2^64, so n * (n + 1) fits.
    let tri = (n.saturating_mul(n.saturating_add(1)) / 2) % M;
    let n = n % M;
    let a2 = a.saturating_add(n.saturating_mul(v)) % M;
    let b2 = b
        .saturating_add(n.saturating_mul(a))
        .saturating_add(v.saturating_mul(tri))
        % M;
    (a2 as u32, b2 as u32)
}

/// zlib-compress `input` at `level` with the `runs` from [`find_runs`]
/// written as blocks of their own (D183): miniz handles what lies between
/// them and is flushed at each (dictionary cleared, block ended on a byte),
/// and each run becomes a literal and matches at distance 1, which costs
/// time proportional to the matches, not the bytes. `None` if the compressor
/// failed.
fn deflate_spliced(input: &[u8], level: u8, runs: &[(usize, usize)]) -> Option<Vec<u8>> {
    use miniz_oxide::DataFormat;
    use miniz_oxide::deflate::core::TDEFLFlush;

    // The two header bytes depend only on the level.
    let head = miniz_oxide::deflate::compress_to_vec_zlib(&[], level);
    let mut out = Vec::with_capacity((input.len() / 64).saturating_add(1024));
    out.extend_from_slice(head.get(..2)?);
    let mut adler = (1u32, 0u32);
    let mut at = 0usize;
    with_compressor(DataFormat::Raw, level, |comp| {
        let mut written = out.len();
        for &(start, end) in runs {
            let before = input.get(at..start)?;
            if !before.is_empty() {
                adler = adler_update(adler, before);
                if !feed(comp, before, TDEFLFlush::Full, &mut out, &mut written) {
                    return None;
                }
                out.truncate(written);
            }
            let byte = *input.get(start)?;
            let n = end.checked_sub(start)?;
            adler = adler_run(adler, byte, n);
            crate::deflate_small::push_run_blocks(&mut out, byte, n);
            written = out.len();
            at = end;
        }
        let rest = input.get(at..)?;
        adler = adler_update(adler, rest);
        if !feed(comp, rest, TDEFLFlush::Finish, &mut out, &mut written) {
            return None;
        }
        out.truncate(written);
        Some(())
    })?;
    out.extend_from_slice(&((adler.1 << 16) | adler.0).to_be_bytes());
    Some(out)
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

#[cfg(test)]
mod splice_tests {
    use super::{RUN_MIN, deflate_zlib_at, find_runs};

    fn noise(n: usize, seed: u32) -> Vec<u8> {
        (0..n as u32)
            .map(|i| (i.wrapping_add(seed).wrapping_mul(2_654_435_761) >> 15) as u8)
            .collect()
    }

    fn check(input: &[u8], level: u8) -> usize {
        let z = deflate_zlib_at(input, level);
        let back = miniz_oxide::inflate::decompress_to_vec_zlib(&z).expect("valid zlib");
        assert!(back == input, "round trip differs (len {})", input.len());
        z.len()
    }

    #[test]
    fn closed_form_adler_matches_the_loop() {
        for (v, n) in [
            (0u8, 0usize),
            (255, 1),
            (17, 5),
            (255, 65_521),
            (1, 2_000_003),
        ] {
            let start = super::adler_update((1, 0), b"seed bytes");
            let looped = super::adler_update(start, &vec![v; n]);
            assert_eq!(super::adler_run(start, v, n), looped, "v {v} n {n}");
        }
    }

    #[test]
    fn small_inputs_take_the_small_encoder() {
        let text = b"BT /F1 12 Tf (x) Tj ET\n".repeat(10);
        assert!(text.len() < super::TINY_INPUT);
        assert_eq!(
            deflate_zlib_at(&text, 6),
            crate::deflate_small::deflate_zlib(&text)
        );
        // Larger ones are miniz's, or the small encoder's when smaller.
        let more = text.repeat(40);
        let z = deflate_zlib_at(&more, 6);
        assert!(z.len() <= miniz_oxide::deflate::compress_to_vec_zlib(&more, 6).len());
    }

    #[test]
    fn finds_runs_of_any_alignment() {
        let mut data = noise(100_000, 1);
        data.splice(10_001..10_001, vec![9u8; RUN_MIN]);
        data.splice(90_007..90_007, vec![0u8; RUN_MIN + 5]);
        let runs = find_runs(&data);
        assert_eq!(
            runs,
            vec![(10_001, 10_001 + RUN_MIN), (90_007, 90_007 + RUN_MIN + 5)]
        );
        // One byte short of the minimum is not a run.
        let mut short = noise(100_000, 2);
        short.splice(50_000..50_000, vec![7u8; RUN_MIN - 1]);
        assert!(find_runs(&short).is_empty());
        assert!(find_runs(&noise(1000, 3)).is_empty());
        assert!(find_runs(&[]).is_empty());
    }

    #[test]
    fn runs_round_trip_at_every_remainder() {
        // Run lengths around the 258-byte match, so every tail (none, a
        // short match, one or two bytes over) is met, at each position.
        for extra in 0..520usize {
            let n = RUN_MIN + extra;
            for (before, after) in [(0, 0), (0, 77), (300, 0), (4000, 9000)] {
                let mut data = noise(before, 5);
                // Not the byte the noise ends on, so the run is maximal.
                data.extend(std::iter::repeat_n(0xA5u8, n));
                data.extend(noise(after, 6).into_iter().map(|b| b | 1));
                if before > 0 && data.get(before.wrapping_sub(1)) == Some(&0xA5) {
                    continue;
                }
                check(&data, 6);
            }
        }
    }

    #[test]
    fn many_runs_and_levels_round_trip() {
        let mut data = Vec::new();
        for i in 0..12u32 {
            data.extend(noise(1000 + 331 * i as usize, i));
            data.extend(std::iter::repeat_n(
                (i * 20) as u8,
                RUN_MIN * (1 + i as usize % 3) + i as usize,
            ));
        }
        // Different bytes back to back: two runs with no gap.
        data.extend(vec![1u8; RUN_MIN]);
        data.extend(vec![2u8; RUN_MIN + 1]);
        for level in [1, 4, 6, 9] {
            check(&data, level);
        }
        // Mostly runs: far smaller than the bytes, smaller than the
        // unspliced encoding's work could be told from here, so the check
        // is the size.
        assert!(check(&vec![0u8; 5_000_000], 6) < 6_000);
        assert!(check(&vec![255u8; RUN_MIN], 1) < 100);
    }

    #[test]
    fn run_blocks_end_on_a_byte_for_the_next_block() {
        // Text on both sides refers back within its own side only.
        let text = b"BT /F1 12 Tf 72 712 Td (Hello) Tj ET\n".repeat(900);
        let mut data = text.clone();
        data.extend(vec![0u8; RUN_MIN + 3]);
        data.extend(&text);
        let z = check(&data, 6);
        // Each side costs what it would alone; the run and its markers a
        // few dozen bytes.
        let alone = miniz_oxide::deflate::compress_to_vec_zlib(&text, 6).len();
        assert!(z < 2 * alone + 100);
    }
}
