# zune-jpeg 0.5.15, vendored for Quire

Upstream: <https://github.com/etemesi254/zune-image/tree/dev/crates/zune-jpeg>,
version 0.5.15 as published on crates.io. Licence unchanged: MIT OR
Apache-2.0 OR Zlib (`LICENSE-*`). The workspace and the fuzz crate use it
through `[patch.crates-io]`.

## Why

Quire's renderer draws large photos at a fraction of their size. Decoding
them at full size and then averaging was most of the time on image-heavy
pages (quire#174). libjpeg and MuPDF decode such images smaller through
the DCT instead. Upstream zune-jpeg can't, so this copy adds that (D90 in
Quire's `docs/DECISIONS.md`).

## Changes against upstream

- `src/scaled.rs` (new): `JpegDecoder::decode_scaled(scale)` decodes at
  1/2, 1/4 or 1/8, rounding the size up. Each block's low-frequency
  coefficients go through a smaller IDCT (`idct_scaled`), and subsampled
  components are decoded straight to the reduced size, so there's no
  upsampling. Only sequential images with every component in the first
  scan are handled. For anything else it returns `Ok(None)` before
  touching the decoder, and the caller decodes at full size. The usual
  block sizes (2×2, 4×4, 4×2, 2×4) get their own copy of the IDCT with the
  size fixed, so the loops unroll; the arithmetic and its order are the
  same, so the samples are identical (quire#174).
- `src/decoder.rs`: two fields, `scale` and `scaled_blocks`. In
  `reassemble_extended_xmp`, the segments are put in offset order by an
  insertion sort instead of `sort_by`, which was several KB of WASM for one
  element type (Quire D101). The order is the same: offsets ascending, ties
  kept in arrival order.
- `src/mcu.rs`: in `inner_decode_mcu_width`, while `scale > 1`, blocks are
  written at their reduced size and position. `McuContinuation` is
  `pub(crate)`, and `decode_mcu_width_pub` exposes one sequential MCU row to
  `scaled.rs`.
- `src/lib.rs`: `mod scaled;`, and the crate-level `#![macro_use]` removed
  (a no-op that warns on every build as a path dependency).
- Removed from the published crate: `Cargo.lock`, `Cargo.toml.orig`,
  `.cargo_vcs_info.json`.

Nothing else is changed. A full-size decode goes through the same code as
upstream.

## Updating

Copy the new release over `src/`, then reapply the changes above. They are
small and kept apart: `scaled.rs`, the two fields, the XMP segment sort,
and one branch in `inner_decode_mcu_width`. Quire's `render::image` tests
(`scaled_jpeg_decoding`) check the result against full decodes.
