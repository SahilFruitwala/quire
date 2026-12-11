# Handoff: Quire as a MuPDF replacement, state on 2026-12-11

Paste this into the next agent's first message. It reflects what one session learned. Check anything that matters against the repo; it may have moved on.

## Ground rules (from the user)
- Work on the remaining items **one at a time** and **stop after one thing**.
- For each item: think it through critically, **measure first**, write a proper plan and verify its claims against the code. Only then hand the implementation to a sub-agent (**Sonnet, effort high**). Review its work yourself before pushing.
- Ask the user when a decision is theirs (e.g. which reference renderer counts as "right").
- Repos: `sahilfruitwala/quire` (engine, Rust + WASM + C ABI + Python) and `sahilfruitwala/quire-bench` (benchmarks against MuPDF). Development branch: `claude/blissful-mayer-w2qvfo` (or whatever the session names). Open PRs only when asked. PR bodies carry a release marker, exactly one of `#major#`, `#minor#` or `#patch#`; rendering features have used `#minor#`.
- Clean-room (docs/CLEAN_ROOM.md): never read MuPDF, poppler or Ghostscript source. Using them as black boxes (render and compare pixels) is fine and common here.
- Every notable choice gets a `## Dnnn` entry in `docs/DECISIONS.md` (latest: **D188**). Hard WASM budget: 2.5 MiB (D130), enforced by `scripts/build-wasm.sh`.
- Checks: `cargo fmt --all --check`, `cargo clippy --workspace -- -D warnings`, `cargo test --workspace`, `cargo deny check`, `scripts/build-wasm.sh` (needs wasm-bindgen-cli at the version the script names, and binaryen `wasm-opt`), and the render gate in `tests/harness` (`npm ci`, `npm run fetch`, `npm run check`; pdf.js is the reference; needs **Node 24**).

## Where things stand
Scope: PDF, CBZ and image input; PDF, PNG, JPEG, SVG and text output. Rendering, text, redaction, merge/split, compression, forms, annotations and encryption are done (tracking issue #147).

| Item | State |
|---|---|
| **Group colour spaces, part of #121** | **Done in PR #261 (draft), branch `claude/blissful-mayer-w2qvfo`, commit 6776a54, D188. Not merged.** |
| Transparency #121, the rest | Knockout `/K`, `/TR` arrays, blends inside non-isolated groups. Low value, see the measurements below. |
| JBIG2 #118 | Rare variants left: Huffman-coded dictionaries and text regions, halftone, refinement regions, EXTTEMPLATE, reused contexts. None appear in tier C (D112). |
| Render gate #124 | Waits on the above plus the speed goal. |
| C/Python bindings #258, #146 | Parity with the JS API: signing, drawing, page resizing, image save options and more. Python publishing undecided. |

Where Quire still trails MuPDF (quire-bench, v1.35.1):
- previews with codecs take about 4% more time (8% on tier-C image pages);
- some tagged PDFs merge slowly;
- it writes more invalid output from damaged files (but also recovers more valid ones);
- CJK text without a Unicode map needs the extra CMaps.

Out of scope on purpose: XPS, EPUB, FB2, MOBI, OCR, HTML layout, printer formats, PDF JavaScript.

## PR #261: group colour spaces (D188), what to know
- **What it does:**
  - In a Gray or CMYK **page group**, or an **isolated** form group with `/CS`, colours are projected onto the space's gamut. That means the nearest colour Quire's own CMYK→sRGB map (pdf.js polynomial, `colour::cmyk_to_srgb`) or the group's ICC profile can produce, through a lazily solved 17³ table in `crates/core/src/render/gamut.rs`.
  - Layers composite in that space (`blend::composite_in`).
  - A `/CS` on a non-isolated group is ignored (§11.6.6).
  - The page pass runs before annotations (`interp::run_page`), via `Device::page_group` / `end_page_group`.
  - `begin_group` gained a `space` parameter.
- **Verified:**
  - Tier-C render hashes against v1.35.1: 39 files change, all with a CMYK page group (one with only an isolated CMYK form); everything else is byte-identical.
  - 791 tests pass.
  - Against MuPDF, on the 24 files where `/CS` matters: mean 7.15% → 6.47% of pixels differing by more than 15 levels; 0000825 p1 23.9% → 5.1%.
  - WASM 2,549,631 → 2,567,092 bytes (54 KB under budget).
- **Open before merge:**
  1. **Speed (the agreed next task).** The 73 files with a `/CS` group take 1.17× as long in total (pages 1–3, 1.5×, cold). Five take 1.6–2×: 0000826 (516 → 1,042 ms; ICC profile, large Multiply layers, about 360 ns/px in `composite_in`), 0000825, 0000925, 0000427 and 0000769. Ideas:
     - cache `composite_in` results for repeated (backdrop, source) pixel pairs or runs;
     - make the ICC forward map F cheaper (tabulate it once);
     - skip the page pass on untouched or white pixels;
     - measure first.
     The polynomial table costs 7.8 µs per node and the ICC table 22 µs per node; at most 4,913 nodes, solved lazily.
  2. **Unchecked spec rule.** The K rule for non-separable blends in CMYK (K from the backdrop for Hue/Saturation/Color, from the source for Luminosity) comes from memory; check it against ISO 32000-2 §11.3.5.
  3. The table at 17³ loosened two test bounds: projecting twice moves up to 4.1 levels, and F(G⁻¹) is off by up to 11.5 levels at pure cyan. 33³ halves those but cost 1.40× instead of 1.17×.
  4. ICC black and white points are compensated (not in the original plan). Dark neutrals now come out as (16,16,16) where MuPDF gives (29,29,27).

## Measurements worth keeping (tier C, pages 1–3)
- **Method:** remove a feature from the file with pikepdf and re-render with MuPDF. Then count pixels that differ by more than 15 levels.
- 90 of the 1,000 files draw transparency groups.
- **Knockout:** 4 files (0000247, 0000252, 0000364, 0000386). Toggling it changes MuPDF by at most 0.07%. Poppler doesn't do knockout either; MuPDF does (checked on a generated file).
- **Non-isolated groups in a blend mode:** 25 files. They change MuPDF only on 0000825 p1. Drawing them isolated is exact when the group's contents use Normal blending.
- **`/CS` on groups:** 73 files (DeviceCMYK 91 uses, ICCBased 87, DeviceRGB 25, DeviceGray 17). 24 change visibly, mostly from the gamut effect; real blending maths matters in about 5.
- **Calibration** (85 RGB swatches on a CMYK page group, mean worst-channel error against MuPDF): ignoring `/CS` 45.3; naive spec formula 34.8; gamut projection 28.0. What's left is MuPDF's own CMYK profile.

## Practical setup (a fresh container has none of this)
- **Tier-C corpus:** `node scripts/fetch-tier-c.mjs` in quire (1.27 GB zip from digitalcorpora, about 3 minutes); writes `tests/corpus/tier-c/` (gitignored).
- **MuPDF as a black box:** `npm ci` in quire-bench, then `import * as mupdf from "<quire-bench>/node_modules/mupdf/dist/mupdf.js"` (ESM only).
- **Poppler:** `pdftoppm` is installed. **pikepdf:** `pip install pikepdf`.
- **Handy examples** in `crates/core/examples`:
  - `render_file <pdf> <page> <scale> <out.png> [rgb]`
  - `render_hash <list> <out> [scales] [formats] [pages]`, which runs threaded; diff two builds' outputs for byte-identity.
- **Feature census:** to count how often a feature is drawn, add a temporary `eprintln!` in `render/interp.rs`, run `render_hash` per file, then revert.
