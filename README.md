# Quire

A from-scratch PDF engine in Rust, shipped to JS/TS as WASM. See `docs/DECISIONS.md`.

Status: v1. The D5 v1 scope is complete, and the API follows semver (D44).

## Layout

| Path | What |
|---|---|
| `crates/core` | `quire-pdf`, the engine |
| `crates/wasm` | `quire-pdf-wasm`, the npm binding (`@sahilfruitwala/quire`); `js/` holds the hand-written entries |
| `fonts` | optional substitute-font packages for rendering (`@sahilfruitwala/quire-fonts`, `-cjk`; D66) |
| `fuzz` | `cargo fuzz` targets (nightly, outside the workspace) |
| `deny.toml` | license gate: permissive licences only |

## Rendering

`pdf.renderPage(page, opts)` draws a page to pixels (experimental, D62–D67). Fonts that a PDF doesn't embed need substitutes, which ship separately to keep the WASM small (D66):

```js
import { Pdf, registerFonts } from "@sahilfruitwala/quire";
import { loadFonts } from "@sahilfruitwala/quire-fonts";       // Latin, symbols
registerFonts(await loadFonts());                             // once per WASM instance
// CJK: registerFonts(await (await import("@sahilfruitwala/quire-fonts-cjk")).loadFonts({ slots: ["cjk-japanese"] }));
```

The packages hold OFL fonts only: Liberation, Courier Prime, Noto. To match the original fonts more closely, register your own instead of them or ahead of them, for example system fonts, licensed Adobe fonts, or pdf.js's Foxit fonts. Accepted formats are `.ttf`, `.otf`, `.pfb`/`.pfa` and bare CFF. You decide whether each font's licence suits your product:

```js
registerFont("serif", await readFile("FoxitSerif.pfb"));       // tried before anything registered later
registerFont("mono", await readFile("/usr/share/fonts/…/cour.ttf"));
```

Slots: `sans`, `serif`, `mono` (each also `-bold`, `-italic`, `-bolditalic`), `symbol`, `dingbats`, `cjk-japanese`, `cjk-korean`, `cjk-simplified`, `cjk-traditional`. Several fonts in one slot are tried in the order registered.

## Commands

```sh
cargo test                      # unit tests
cargo clippy --workspace -- -D warnings
cargo deny check                # license / ban / advisory gate
./scripts/build-wasm.sh         # builds crates/wasm/pkg, fails above 2 MB
python3 scripts/build-fonts.py  # builds the font packages into target/fonts (needs fonttools, dpkg-deb)
node scripts/smoke.mjs          # Node calls into the built package
(cd tests/harness && node content.mjs)   # content rewriter gate: pdf.js text + pixels (D46)
(cd tests/harness && node outline.mjs)   # outline gate: read and edit vs pdf.js (D60)
(cd tests/harness && node glyphs.mjs)    # glyph geometry gate: positions vs pdf.js (D47)
(cd fuzz && cargo fuzz run parse_object -- -max_total_time=60)
(cd fuzz && cargo fuzz run xref ../tests/corpus/generated -- -max_total_time=60)
python3 scripts/gen-corpus.py   # regenerate tests/corpus/generated (needs qpdf)
python3 scripts/gen-std14.py <afm-dir>   # regenerate standard-14 metrics (needs fonttools)
cargo run --release -p quire-pdf --example xref_dump -- f.pdf   # diff with qpdf --show-xref
```

Tools: Rust 1.99.1 with `wasm32-unknown-unknown` (pinned in `rust-toolchain.toml`), nightly for fuzzing, `wasm-bindgen-cli` 0.2.130 (must match the crate pin), Binaryen `wasm-opt`, `cargo-deny`, `cargo-fuzz`.
