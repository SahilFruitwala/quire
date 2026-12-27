# Render speed plan: closing the gap with MuPDF

Status: a plan, whose outcomes are recorded in [`DECISIONS.md`](../DECISIONS.md) from D162 on. Written 2026-12-07 from four parallel investigations on master v1.30.0.

## Where we are

Benchmark: quire-bench against MuPDF WASM 1.28.6, 1,239 files both engines render. The figures are Quire's time divided by MuPDF's, so below 1 means Quire is faster. They come from the D159 work, which isn't merged on master.

| Scale | Files | Quire / MuPDF |
|---|---|---|
| Preview 1.5× | All | 1.32× |
| Preview 1.5× | Tier C, pages with images | 1.15× |
| Preview 1.5× | Tier C, no images | 1.21× |
| Preview 1.5× | Tiers A + B | 2.16× |
| Thumbnail 0.25× | All | 0.61× |

## What is realistic

Both engines draw pages the same way (scanline, exact-area anti-aliasing) and run in the same WebAssembly engine (V8). On one thread, the most Quire can realistically gain is to be about 1–1.5× faster than MuPDF. The larger multipliers come from elsewhere:

- several pages rendered at once on worker threads: 2–4× throughput
- rendering only the visible part of a page: 2–4× when zoomed in
- re-showing a page or tile that is already cached: 100× or more

Goal: Quire at or below 1.0× MuPDF on every tier in Phase 2, then the multipliers in Phase 3.

## How the findings were measured

- **Fixed cost per page:** a v1.30.0 WASM build (wasm-release profile, `wasm-opt -O3`) in Node 22 next to mupdf 1.28.6, on near-blank pages at 1.5× (918×1188).
- **Image loading:** a native release build, profiled with callgrind, on the 14 slowest pages of 49 tier-C files from SafeDocs.
- **Drawing and blending:** 15 generated test PDFs, one feature each. Each was timed three ways: native, a minimal C-ABI WASM build, and MuPDF WASM.
- The machine was shared, so expect ±15% noise.
- "Measured" means a scratch patch was built and timed. "Inferred" means it was read from the code but not timed.

The root cause of the tier A + B gap is now known. It is not setup, fonts or resources: each of those costs under 0.05 ms per page. The extra time comes from Quire's RGBA→RGB conversion and from copying the pixels out of WASM. Both scale with the number of pixels, which is why 0.25× thumbnails are fine.

---

## Phase 0: make the benchmark fair (quire-bench)

Do this first, so every later phase is measured correctly.

1. **Count the same work on both sides.** `render-quire.mjs` times Quire's copy of the pixels into JS, but the MuPDF branch calls `toPixmap()` and then `destroy()` without ever reading them.
   - Read the pixels on the MuPDF side as well (`getPixels()` plus one copy), or time both without a copy once Quire has a zero-copy API (item 2.1).
2. **Report total time alongside the geomean.**
   - Most tier A + B pages take MuPDF under 5 ms, so a constant gap of about 3 ms makes the geomean 2.25×, while total time is only 1.14×. These numbers come from `results/render-quire-d90-to-1.29.3.json`.
   - Report total time, the median gap per page in ms, and the geomean.
3. **Run the RGB and RGBA outputs separately**, to confirm the fixed cost on the real corpus.
4. **Save the D159 results in `results/`** (not yet committed).
5. Not checked yet: whether ICC colour management is on in the MuPDF build.

Effort S. Risk none.

---

## Phase 1: small, exact changes (output identical)

Each item gets its own commit. Every item must render the corpus byte-identical to before; if one can't, it says so below. Gates: the `render` unit tests, the integration tests, and a quire-bench run before and after.

### 1.1 Rewrite the RGBA→RGB/Gray output conversion
- **Where:** `crates/core/src/render/mod.rs:433-476` (`convert`). Called from `mod.rs:440-455`, which always renders RGBA.
- **Problem:** pixels are pushed one at a time with a 3-byte `extend_from_slice` and a `[0,1,2,3].map(get)`. That costs about 3 ms per page in WASM. Gray and GrayAlpha go through the same loop.
- **Change:** size the output buffer once, then fill it with `chunks_exact` / zip. Better still, compact the RGBA buffer in place, which also avoids a second 3.3 MB allocation.
- **Measured (WASM, blank page):** 4.04 → 2.15 ms.
- **Effort S, risk low.**

### 1.2 Stop inserting the output header with `splice`
- **Where:** `crates/wasm/src/lib.rs:1791-1794`.
- **Problem:** when the buffer is already full (`len == cap`), inserting the 12-byte header in front reallocates the 3–4 MB buffer and moves every byte. wasm-bindgen's `into_boxed_slice` then shrinks it again.
- **Change:** reserve the header space up front (`with_capacity(12 + len)`), or have core write the pixels after a 12-byte gap.
- **Measured:** about −0.2 ms (RGB) and −0.3 ms (RGBA) per page.
- **Effort S, risk none.**

### 1.3 Skip transparency groups with no visible effect
- **Where:** `crates/core/src/render/interp.rs:1749`.
- **Problem:** a non-isolated group with Normal blend, alpha 1 and no soft mask is the same as drawing straight onto the page, but Quire always gives it its own layer.
- **Change:** draw such a group directly and set `inner.stroke_alpha = 1`. This is exact: `lerp` with k=1 is `*d = *s`.
- **Measured (WASM):** test page groups_trivial 776 → 7 ms. MuPDF takes 612 ms, so it does not skip these groups either.
- **Later:** isolated groups qualify too, once it is confirmed their content uses no blend mode other than Normal (effort M).
- **Effort S, risk very low.**

### 1.4 Limit group and blend layers to what was actually drawn
- **Where:**
  - `begin_group` (`crates/core/src/render/draw.rs:962`)
  - `end_group` → `composite_layer` (`draw.rs:442`)
  - the separate layer for each non-Normal blend (`interp.rs:424`, `interp.rs:1544`)
- **Problem:** each layer is cleared or copied, then composited, over clip ∩ /BBox, which is usually the whole page.
- **Change:**
  - Track a dirty rectangle for each layer: the union of fill bounds, image quads, glyph rows and shading areas.
  - Composite only that rectangle, and clear only that rectangle afterwards, so the reused buffer stays zero.
- **Measured (WASM):**

  | Test page | Before | After |
  |---|---|---|
  | multiply500 | 1141 ms | 8 ms |
  | groups_isolated | 727 ms | 27 ms |
  | groups_alpha | 5810 ms | 211 ms |

- **Follow-up:** copy the backdrop of a non-isolated group only where the dirty rectangle grows. Inferred: groups_alpha would drop to about 10 ms.
- **Effort S–M, risk low.**

### 1.5 Axial shadings: step per row, not per pixel
- **Where:** `axial_s` and the colour index (`crates/core/src/render/shading.rs`, `draw.rs:1324`).
- **Problem:** every pixel does an affine transform plus two f64 divides. But s is affine in x, so it can be stepped along each row.
- **Measured:** a page-sized shading takes 12.7 → 3.2 ms natively; test page axial20 in WASM takes 326 → 75 ms (MuPDF: 207 ms). Output is byte-identical.
- **Effort S, risk low.**

### 1.6 Radial shadings: same approach
- In the quadratic, b and c are affine along a row, which leaves one square root per pixel.
- **Inferred gain:** 1.5–2×.
- **Effort S.**

### 1.7 Faster image loading for plain 8-bit images
- **Where:** `crates/core/src/render/image.rs:1330`.
- **Problem:** each row is first expanded to u16, then each channel goes through a bounds-checked table lookup.
- **Change:**
  - Read the bytes straight through `[u8; 256]` tables for `Conv::Channels` and `Conv::Table`.
  - Write into a pre-sized output buffer instead of calling `extend_from_slice` per pixel.
- **Measured:** this step went from 144 to 104 ms (−28%), with byte-identical PNGs on all 14 pages.
- **Effort S.**

### 1.8 Palette (Indexed) images with masks: a dedicated loop
- **Where:** `crates/core/src/render/image.rs:1359`.
- **Problem:** this path costs 16–20 ns per pixel:
  - `Conv::rgb` is not inlined (12 million calls).
  - `ix()` divides on every pixel.
  - every pixel also checks mask, key and matte, and adds into saturating sums.
- **Change:**
  - Replace the divisions with an index table. Measured: 264 → 241 ms, byte-identical.
  - Add a dedicated loop for fx = fy = 1 (table lookup, alpha, premultiply). Inferred: 3–4× on this path, about 170 ms saved on the test pages.
- **Effort S–M.**

### 1.9 Small allocation fixes
- `push_edge` allocates a Vec for every edge (`raster.rs:139`).
- `Function::eval` allocates a Vec on every call (`function.rs:204`).
- `DrawDevice::new` builds an opaque black backdrop with `px4.repeat` (an allocation plus a copy) instead of a fill (`draw.rs:396`).
- Flate fills a 32 KiB chunk and then copies it out (`flate.rs:80`, `:131`). Decode straight into the output instead.
- **Effort S each.**

**Expected result of Phase 1:**
- Tiers A + B: from 2.16× to about 1.1×.
- Pages with groups or blend modes: well ahead of MuPDF.
- Tier C: a few percent better.

---

## Phase 2: medium changes, to beat MuPDF on every tier

### 2.1 Return pixels without copying them
- **Where:** the wasm-bindgen glue (`getArrayU8FromWasm0(...).slice()`), `crates/wasm/src/lib.rs`, `js/api.js:1398-1404`.
- **Change:**
  - Keep the pixel buffer in Rust, on `RawPdf`, and reuse it between renders.
  - Return its pointer and length; JS wraps them in a `Uint8ClampedArray` view of WASM memory.
  - Document that the view stays valid until the next render, until `free`, or until WASM memory grows.
  - Offer `.slice()` for callers who want their own copy.
- **Measured (WASM, blank page, together with 1.1, 1.2 and 2.5):** 4.04 → 0.51 ms. MuPDF takes 0.28 ms.
- **Effort M, risk medium.** This changes the API: a caller who keeps a view after it is invalidated reads garbage. Keep the copying call as the default and add `renderPageView` alongside it.

### 2.2 Images whose mask is finer than the image
- **Where:** `crates/core/src/render/image.rs:1094` (the reduction grid takes the mask's size) and `:1158` (the flush).
- **Problem:**
  - A 644×222 CMYK image with a mask at 4× its size is averaged and converted at 2680×924.
  - The flush converts each averaged CMYK value through a cache keyed on f64. Averaged values rarely repeat, so the cache mostly misses.
  - Each such image costs 20–50 ms, against about 1 ms to decode it.
- **Change:** when the grid is larger than the image, convert the source pixels first (160K conversions, which hit the `cmyk8` cache), then average the colour weighted by alpha.
- **Inferred:** about 300 ms saved on the 14 slowest pages, about 10% of their render time.
- **Effort M, risk medium:** pixels change slightly, so this needs a visual-diff check rather than byte identity.

### 2.3 Shrink masks while decoding them
- **Where:** `plane()` (`crates/core/src/render/image.rs:566`), which is shrunk only afterwards (`:1082`).
- **Problem:** one 18500×2431 soft mask took 89 ms plus the shrink, which went through a 45 MB buffer.
- **Change:** reduce the mask while unpacking it. Also decode JPEG soft masks at reduced size (DCT scaling): today they go through `samples(.., 1, ..)`.
- **Inferred:** 50–80 ms on that page.
- **Effort S–M.**

### 2.4 Render soft masks only where they are needed
- **Where:** `draw_soft_mask` (`crates/core/src/render/interp.rs:1383`).
- **Problem:** a mask is rendered over clip ∩ /BBox, which for a page-sized /BBox means the whole page plus a luminosity pass. Test page smask_many takes 623 ms; MuPDF takes 3.4 ms because it renders only over the masked object's bounds.
- **Change:** render the mask lazily, over the first painted bounds, and grow it on demand. Keep the existing (id, ctm) cache: it is why Quire already beats MuPDF on smask_fills (70 ms against 333).
- **Also:** `refresh_clip` (`draw.rs:488`) rebuilds a per-pixel mask on every clip push and pop while a soft mask is active and the clip is not a rectangle. Inferred to be costly with nested clips; measure it.
- **Effort M, risk medium.**

### 2.5 Turn on SIMD in the WASM build
- **Where:** `scripts/build-wasm.sh:16` sets no `target-feature=+simd128` (D158 may already do this; check first).
- **Uses:**
  - Conversion in place with `i8x16_swizzle` (with 1.1). Measured: another 0.6–0.7 ms per page.
  - zlib-rs builds its SIMD adler32 and inflate-writer paths only with `simd128` on.
  - Integer blending of spans (see 2.7).
- **Watch for:** with simd128 on, LLVM made the old scalar conversion loop slower (3.4 → 5.2 ms). Re-time every hot scalar loop after switching it on.
- **Effort S–M, risk low.**

### 2.6 JPEG decoding with WASM SIMD
- **Problem:** zune-jpeg has SIMD code only for AVX2 and NEON (`vendor/zune-jpeg/src/idct/neon.rs`, `color_convert/neon64.rs`). On WASM, the inverse DCT, upsampling and colour conversion all run without SIMD.
- **Change:** port the NEON paths to `core::arch::wasm32`, which is close to a one-to-one translation.
- **Inferred:** WASM JPEG decoding 25–40% faster.
- **Effort M.**

### 2.7 Integer compositing and span fills
- **Where:**
  - `composite` / `lerp` (`crates/core/src/render/blend.rs:206`, `:237`)
  - `composite_layer`, which calls `Mask::at` for each pixel
  - `Ink::row` (`draw.rs:238`)
- **Problem:** per-pixel f32 maths with divides, even for Normal blend. Opaque spans are copied 4 bytes at a time.
- **Change:**
  - Integer premultiplied src-over and lerp for Normal blend.
  - Read the mask a row at a time.
  - Fill opaque spans as u32 rows.
  - Add a fast path for rectangle fills: today `as_rect` (`draw.rs:162`) is used only for clips. Measured: 1.6–1.8× natively, but only about 8% in WASM until `Ink::row` is fixed.
- **Inferred:** 3–5× on the compositing that remains after 1.4; closes the gap on test pages alpha_rects (181 against 77 ms) and rects (87 against 52 ms).
- **Effort M.**

### 2.8 Function-based (type 1) shadings
- **Where:** `draw.rs:1525` evaluates the function for each pixel.
- **Change:** sample the function onto a grid and interpolate, as MuPDF does (64×64).
- **Measured gap:** test page funcshade takes 949 ms, against 167 ms for MuPDF.
- **Inferred:** 5–10×.
- **Effort M, risk low visually.**

### 2.9 Cache images by reduction level, not exact drawn size
- **Where:** `crates/core/src/render/interp.rs:1518` (key) and `mod.rs:158`.
- **Change:** key the cache by (object, fx, fy, budget), so a thumbnail and the preview, or nearby zoom levels, can share a decoded image.
- **Effect:** helps warm renders only, not the cold benchmark.
- **Effort S.**

### 2.10 JPEG 2000 (only pages that use it)
- **Measured:** one 1245×1759 image takes 568 ms in hayro, against 328 ms in OpenJPEG.
- **Change:** turn on hayro's `simd` feature (`crates/core/Cargo.toml` sets `default-features = false`).
- **Inferred:** 10–15%. Nothing cheap closes the rest of the gap.
- **Effort S for the feature; L for anything more.**

### 2.11 Rasteriser accumulator in f32
- **Where:** `crates/core/src/render/raster.rs:327` accumulates coverage in f64.
- **Change:** accumulate in f32, which halves memory traffic and allows 4-wide SIMD prefix sums.
- **Inferred:** 10–20% on pages heavy with fills. Quire already beats MuPDF on paths and strokes, so this comes last.
- **Effort M.**

**Expected result of Phase 2:** at or below 1.0× MuPDF on every tier.

---

## Phase 3: larger gains in throughput and responsiveness

These don't make a single cold render faster. They make the viewer faster.

### 3.1 Workers that stay up, rendering several pages at once
- **Where:** today's pool (`js/api.js:1909-1975`, `worker.js`) runs only image jobs for `saveAsync` and `compressAsync`. It starts workers on every call and ends them in `finally` (`api.js:1957`, `1973`).
- **Change:** a persistent render pool in which each worker holds its own open document. The API takes a list of pages and returns each as it finishes.
- **Measured (native, 4 vCPU, each thread opening its own document):** 1 thread 242 ms, 4 threads 102 ms (2.4×).
- **Cost:** memory grows with the number of workers.
- **Effort M, risk low–medium.**

### 3.2 Render only a region of the page
- **Change:** add a `region` option to `RenderOptions`. The base matrix is already a plain translate (`mod.rs:413-428`), and the interpreter already skips work outside `device_area` (`interp.rs:1128`).
- **Uses:** cost follows the pixels on screen. Combined with 3.1, the tiles of one page can be spread across workers.
- **Effort M, risk low.**

### 3.3 Show something at once, then sharpen
- **Change:** show a scaled-up thumbnail first (thumbnails are already 0.61× MuPDF's time), then the full render.
- **Effort S on the viewer side.**

### 3.4 Caches for re-display
- **Rendered pages and tiles:** keyed by (page, scale, region). Re-showing one costs under 1 ms, against 5–50 ms to render. This is where the honest 100× is.
- **Parsed content streams:** every render inflates and re-parses the content (`interp.rs:193`); keep a parsed version of the page. Inferred: 1.1–1.3× on text-heavy pages.
- **Glyphs:** the glyph cache is keyed by size on the page (`draw.rs:310`). With 2.9, decoded images carry over between zoom levels.
- **Effort S–M.**

### Not doing
- **Splitting one page across threads.** `Document` uses `RefCell`/`Cell`/`OnceCell` (`document.rs:14-16`, `61-99`) and rendering uses `Rc`. This would need a nightly build with atomics and COOP/COEP headers in browsers. 3.1 + 3.2 get most of the gain for much less.
- **GPU rendering (WebGPU/wgpu).** It would replace about 18,000 lines of rendering code, Node has no WebGPU, and reading pixels back adds latency. It would not help simple pages, whose cost is fixed overhead.

---

## Order of work

| Step | Items | Gate |
|---|---|---|
| 0 | Fair benchmark, D159 results committed | baseline numbers saved |
| 1a | 1.1, 1.2 | tiers A + B; output identical |
| 1b | 1.3, 1.4 | group/blend test pages; corpus identical |
| 1c | 1.5, 1.6, 1.7, 1.8, 1.9 | tier C; corpus identical |
| 2a | 2.5, then 2.1 | blank-page fixed cost ≤ 0.6 ms |
| 2b | 2.2, 2.3, 2.4 | visual diff within tolerance; tier C |
| 2c | 2.6, 2.7, 2.8, 2.9, 2.10, 2.11 | every tier ≤ 1.0× |
| 3 | 3.1, 3.2, 3.3, 3.4 | throughput and re-display numbers |

Each step lands as its own PR with a DECISIONS.md entry and a quire-bench result file.

## Caveats

- Measured on master v1.30.0. D158 (SIMD, faster image drawing) and D159 (faster image loading) aren't on this branch. Phase 1 should be rebased onto them once they land, and the numbers re-checked.
- The full 1,239-file corpus wasn't available. Fixed costs were measured on 25 generated files, images on 49 tier-C files, and drawing on 15 generated test pages.
- Partway through, one investigation overwrote another's scratch tree. Its results were reported as byte-identical with the tests passing, but every gain above gets measured again when it is implemented.
