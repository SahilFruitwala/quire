# Flate crate choice: `miniz_oxide` vs `zlib-rs`

Research for issue #5. Data gathered 2026-11-10. Versions and dates are from crates.io on that day.

## Recommendation

**Use `miniz_oxide` 0.9 directly (not through `flate2`), wrapped in one small internal `flate` module, and keep `zlib-rs` as a later opt-in backend.**

Why:

1. **Safety on hostile input.** `miniz_oxide` is `#![forbid(unsafe_code)]` and has no advisories. `zlib-rs` is a port of zlib/zlib-ng with pervasive `unsafe` (about 450 lines match `unsafe` in its `src/`), one RustSec advisory (RUSTSEC-2024-0401, stack overflow on malicious input, fixed in 0.4.0), and memory-safety fixes as recently as 0.6.6 (unsound lifetime) and 0.6.7 (use-after-free in `set_level`). This matches D3 ("memory safety on hostile input").
2. **It is already in the tree.** D8's `png` crate (0.18.1) pulls in `flate2` 1.1.11, `miniz_oxide` 0.9.1, `miniz_oxide` 0.8.9 and `fdeflate` 0.3.7 (checked with `cargo tree`). Choosing `miniz_oxide` adds no new dependency.
3. **Everything D10 needs works.** The streaming API lets the caller stop at an output cap, returns the bytes decoded before truncation or corruption, and has a zlib mode that ignores a bad Adler-32 (common in real PDFs). Tested natively, see below.
4. **Stable direct API.** `zlib-rs` says its Rust API "is under development and still unstable" and points users to `flate2`.

**Main trade-off: speed.** `zlib-rs` is about 2x faster at inflate on WASM (published, 2024) and in a rough native test here was 2.5x faster at inflate and 3x faster at deflate level 6 with the same ratio. If the D6 benchmarks show Flate is the bottleneck (most likely in `compress`), add `zlib-rs` behind a cargo feature; the internal module keeps that a local change.

Size does not decide this: both are well under 100 KB against the 2 MB budget.

## Comparison

| | `miniz_oxide` 0.9.1 | `zlib-rs` 0.6.8 |
|---|---|---|
| License | MIT OR Zlib OR Apache-2.0 | Zlib |
| Pure Rust, no C toolchain | Yes | Yes (must set `default-features = false, features = ["rust-allocator"]`; the default `c-allocator` imports `malloc`/`calloc` and breaks in the browser, zlib-rs issue #253) |
| `unsafe` | None (`forbid(unsafe_code)`). Optional `simd` feature adds `simd-adler32`, which uses `unsafe` | Extensive (pointer-based port of C zlib; SIMD intrinsics) |
| `no_std` | Yes; `with-alloc` (default) needs `alloc`. Without alloc: inflate only | `no_std` only without `rust-allocator`; with it, links `std` (fine on wasm32) |
| wasm32 | Works; has a wasm32-specific fix (boxed buffer, issue #188) | Works; `wasm32-unknown-unknown` is in CI |
| SIMD on wasm32 | None in the codec. `simd` feature gives simd128 Adler-32 only | simd128 for Adler-32, match copy, `compare256`, `slide_hash` |
| SIMD needs a target feature? | Yes: compile-time `target_feature = "simd128"` (`-C target-feature=+simd128`) | Yes, same: `cfg!(target_feature = "simd128")`, no runtime detection on wasm |
| Code size, inflate only (see note) | about 11 KB | about 40 KB |
| Code size, inflate + deflate | about 29 KB | about 77 KB |
| Inflate speed | Baseline | About 2x on WASM (Trifecta, 2024: `miniz_oxide` is 54.9% slower); 2.5x in native test here |
| Deflate speed | Baseline | On par with zlib-ng (published); about 3x `miniz_oxide` at levels 6 and 9 in native test here |
| Streaming with output cap | `inflate::stream::inflate(&mut InflateState, in, out, flush)` returns `bytes_consumed`, `bytes_written`, status | `Inflate::decompress(in, out, flush)` plus `total_in()`/`total_out()` |
| Truncated input | Returns all bytes decoded so far, then `Err(MZError::Buf)` | Same result (`Status::BufError` / no progress) |
| Corrupt input | Bytes decoded before the error are returned, then `Err(MZError::Data)` | Same (`InflateError::DataError`) |
| Bad Adler-32 | Full output returned, then error; `DataFormat::ZLibIgnoreChecksum` skips the check | Full output returned, then `DataError`; no public ignore-checksum switch (inflate raw and skip the trailer instead) |
| Raw deflate (no zlib header) | `DataFormat::Raw` | `Inflate::new(false, 15)` |
| Compression levels | 0-10 (10 = "uber"); strategies Default, Filtered, HuffmanOnly, RLE, Fixed | 0-9; same five strategies; `mem_level`, `window_bits` |
| Releases | 0.8.9 (2025-06), 0.9.0 (2026-01), 0.9.1 (2026-03); commits to 2026-11-02 | Eight releases in 2026, latest 0.6.8 (2026-09-15); commits to 2026-11-10 |
| Maintainer | Volunteer (oyvindln) | Trifecta Tech Foundation (funded) |
| Use | 1.10 B downloads; 543 reverse deps; Rust `std` (backtrace), `flate2` default, `png` | 236 M downloads; 56 reverse deps; `rustls`, `gix-zlib`, `flate2` backend |
| Advisories (OSV) | None | RUSTSEC-2024-0401 (fixed in 0.4.0) |
| MSRV | Not declared for 0.9 (README says 1.56 for 0.8) | 1.75 |

**Size note.** The `wasm32-unknown-unknown` target is not installed on this machine, so WASM size was not measured. The figures above are a proxy: an aarch64 macOS `cdylib` built with `opt-level = "z"`, fat LTO, `panic = "abort"`, stripped, and reported as the growth in `__text` plus `__const` over a baseline library. The only published WASM figure found is from 2023: a `miniz_oxide` 0.4.4 blob of 55.6 KiB (24.4 KiB gzipped). No published WASM size for `zlib-rs` was found.

**Speed note.** The native numbers here are one run on one Apple Silicon machine with synthetic 1 MiB content-stream-like data, `miniz_oxide` without its `simd` feature. Inflate (32 KiB chunks): 829 vs 2106 MB/s. Deflate, time and output size:

| Level | `miniz_oxide` | `zlib-rs` |
|---|---|---|
| 1 | 1.5 ms, 134,032 B | 1.4 ms, 166,305 B |
| 6 | 14.1 ms, 100,154 B | 4.2 ms, 99,695 B |
| 9 | 51.5 ms, 99,418 B | 14.0 ms, 98,336 B |

Treat them as indicative only. The published WASM benchmark predates both current versions (it used `zlib-rs` 0.4.0).

### Behaviour test (native, both crates)

A 1 MiB input compressed to 100,154 bytes, then damaged. Both crates gave identical results:

| Input | Result | Bytes returned | Correct prefix |
|---|---|---|---|
| Intact | Complete | 1,048,576 | all |
| Cap of 100,000 | Stopped at cap | 100,000 | all |
| Truncated at 50% | Truncated | 523,940 | all |
| Last 4 bytes (Adler-32) missing | Truncated | 1,048,576 | all |
| Adler-32 flipped | Error after full output | 1,048,576 | all |
| 8 bytes corrupted at 50% | Error at end of stream | 1,048,586 | 523,940 |
| Zlib header zeroed | Error | 0 | none |
| 64 MiB zero bomb (65 KB), cap 1 MiB | Stopped at cap, under 1 ms | 1,048,576 | all |

Two things to design around:

- **Mid-stream corruption is not always detected where it happens.** In the test both decoders kept producing garbage and only failed at the checksum. Output from a stream that ends in an error is best-effort and should carry a warning.
- **Do not use `miniz_oxide`'s one-shot helpers for recovery.** On error, `decompress_to_vec_zlib_with_limit` returned an `output` vector of 801,232 bytes of which only 523,940 were decoded data; the vector is not truncated to the valid length. Use the streaming API.

## Other crates, briefly

| Crate | Verdict |
|---|---|
| `flate2` 1.1.11 (MIT OR Apache-2.0) | Front end over either backend; `Decompress::decompress` supports the same capped loop and switching backend is a feature flag. Needs `std` (`no_std` only on nightly). Reasonable alternative to our own wrapper, but it hides `ZLibIgnoreChecksum` and adds a layer we do not need. |
| `fdeflate` 0.3.7 (MIT OR Apache-2.0) | Safe Rust, claims inflate speed rivalling `zlib-rs`. Built for PNG: zlib-wrapped streams, and the released 0.3.x compressor has only an "ultra-fast" mode. Levels 1-7 are on an unreleased 0.4 branch; last release 2024-12. Not suitable as the general codec yet; worth re-checking when 0.4 ships. |
| `libdeflater` 1.26.1 (Apache-2.0) | Bindings to C libdeflate: needs a C toolchain and is whole-buffer only. Rejected. |
| `zune-inflate` 0.2.54 | Pure Rust, no release since 2023-04, not streaming. Rejected. |
| `yazi` 0.2.2 (Apache-2.0 OR MIT) | Pure Rust streaming codec, updated 2026-11-01. Not evaluated in depth; much less used than the two candidates. |
| `zflate` 1.0.0 (MIT) | Published 2026-11-07, 64 downloads. Too new to consider. |
| `zopfli` 0.8.4 (Apache-2.0) | Pure Rust, very slow, smallest output. A candidate for an optional "maximum" mode in `compress` later, not for the default path. |

## Sketch: capped streaming inflate with `miniz_oxide`

This exact loop was compiled and run against the cases in the behaviour table.

```rust
use miniz_oxide::inflate::stream::{inflate, InflateState};
use miniz_oxide::{DataFormat, MZError, MZFlush, MZStatus};

#[derive(Debug, PartialEq)]
pub enum End {
    Complete,
    /// Input ended before the stream did. `out` holds what was decoded.
    Truncated,
    /// Invalid data or checksum mismatch. `out` is best-effort.
    Corrupt,
    /// More than `cap` bytes would be produced. `out` holds exactly `cap` bytes.
    LimitExceeded,
}

/// Memory use is bounded by `cap` plus one 32 KiB chunk, whatever the input claims.
pub fn inflate_capped(input: &[u8], format: DataFormat, cap: usize) -> (Vec<u8>, End) {
    let mut state = InflateState::new_boxed(format); // holds a 32 KiB window; reuse via `reset_as`
    let mut out = Vec::new(); // never pre-size from /Length or /DecodeParms
    let mut chunk = vec![0u8; 32 * 1024];
    let mut rest = input;
    loop {
        let r = inflate(&mut state, rest, &mut chunk, MZFlush::None);
        rest = &rest[r.bytes_consumed..];

        let room = cap - out.len();
        if r.bytes_written > room {
            out.extend_from_slice(&chunk[..room]);
            return (out, End::LimitExceeded);
        }
        out.extend_from_slice(&chunk[..r.bytes_written]);

        match r.status {
            Ok(MZStatus::StreamEnd) => return (out, End::Complete),
            Ok(_) if r.bytes_written == 0 && r.bytes_consumed == 0 => return (out, End::Truncated),
            Ok(_) => {}
            Err(MZError::Buf) => return (out, End::Truncated),
            Err(_) => return (out, End::Corrupt),
        }
    }
}
```

Suggested lenient policy on top of it: try `DataFormat::Zlib`; on `Corrupt` with a full-looking output, retry with `ZLibIgnoreChecksum` and record a warning; if the header is rejected, retry with `DataFormat::Raw`.

Cargo line: `miniz_oxide = { version = "0.9", default-features = false, features = ["with-alloc"] }`. Note that `flate2` enables `miniz_oxide/simd`, so if `png` is in the build, feature unification turns `simd-adler32` on for us as well.

## Not verified

- WASM size for either crate (target not installed; native proxy only).
- Current WASM speed gap; the only published `miniz_oxide` vs `zlib-rs` WASM benchmark is from November 2024.
- Reports that Firefox, uv and Cargo use `zlib-rs` came from a secondary source and were not checked against those projects.
- `fdeflate` and `yazi` behaviour on truncated input was not tested.

## Sources

- crates.io API, 2026-11-10: <https://crates.io/crates/miniz_oxide>, <https://crates.io/crates/zlib-rs>, <https://crates.io/crates/flate2>, <https://crates.io/crates/fdeflate>, <https://crates.io/crates/libdeflater>, <https://crates.io/crates/zune-inflate>, <https://crates.io/crates/yazi>, <https://crates.io/crates/zflate>, <https://crates.io/crates/zopfli>, <https://crates.io/crates/png>
- `miniz_oxide` README and source (0.9.1): <https://github.com/Frommi/miniz_oxide/tree/master/miniz_oxide>; wasm stack issue: <https://github.com/Frommi/miniz_oxide/issues/188>
- `zlib-rs` README, source (0.6.8) and releases: <https://github.com/trifectatechfoundation/zlib-rs>, <https://github.com/trifectatechfoundation/zlib-rs/releases>; browser allocator issue: <https://github.com/trifectatechfoundation/zlib-rs/issues/253>
- "The fastest WASM zlib" (2024-11-19): <https://trifectatech.org/blog/fastest-wasm-zlib/>
- "zlib-rs is faster than C" (2025-02-25): <https://trifectatech.org/blog/zlib-rs-is-faster-than-c/>; dashboard: <https://trifectatechfoundation.github.io/zlib-rs-bench/>
- `flate2` README, manifest and changelog (1.1.11): <https://github.com/rust-lang/flate2-rs>
- `fdeflate` README: <https://github.com/image-rs/fdeflate>; its benchmark thread: <https://github.com/image-rs/fdeflate/discussions/68>
- `simd-adler32` README (wasm32 simd128 support): <https://github.com/mcountryman/simd-adler32>
- Advisories: <https://rustsec.org/advisories/RUSTSEC-2024-0401.html>, queried through <https://api.osv.dev>
- Rust `std` depending on `miniz_oxide`: <https://github.com/rust-lang/rust/blob/master/library/std/Cargo.toml>
- 2023 WASM size figure for `miniz_oxide` 0.4.4: <https://github.com/mtcute/benchmarks>
