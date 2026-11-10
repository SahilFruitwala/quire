# Decisions

## D1 — No copyleft dependencies
filemite is AGPL only because of MuPDF. The new engine must not depend on any GPL/AGPL code. Permissive (MIT/Apache/BSD/Zlib) dependencies are allowed with notices kept.

## D2 — Own engine core
We write our own object model, page operations, content writing, compression and content parsing (for redaction). Rendering sits behind an interface; it may start on a permissive renderer and be replaced later.

## D3 — Rust core, multi-language bindings
Core in Rust (memory safety on hostile input). Distributed via WASM (JS/TS), native bindings (e.g. Python), and a C ABI for other languages.

## D4 — v1 ships WASM/npm only
First (and only) v1 binding is WASM published to npm, to replace MuPDF in filemite. Other bindings come later; the Rust API stays binding-agnostic so they can be added without redesign.

## D5 — v1 scope
v1: Structure (merge, split, extract, organize), Writing (images→PDF, sign, fill & annotate), Optimize (compress), plus rendering via a temporary permissive renderer (pdf.js, Apache-2.0) behind the `Renderer` interface. Redact deferred to v1.1. Note: while any filemite tool still uses MuPDF, filemite remains AGPL — full relicensing happens once Redact moves off MuPDF.

## D6 — Success criteria (benchmarked vs MuPDF-WASM on a fixed corpus)
Release blockers: correctness 100% on corpus (opens cleanly in Acrobat/Chrome/pdf.js, pages & content preserved); robustness ≥ MuPDF on malformed files.
Tracked goals: speed ≤ MuPDF on merge/split/extract (500 pages); compress ratio within 5% at equal quality; WASM bundle < 2 MB (MuPDF ≈ 10 MB).

## D7 — Clean-room policy
See `CLEAN_ROOM.md`. No reading copyleft PDF engine source; spec + permissive code only; `cargo deny` license gate in CI.

## D8 — Build vs. borrow
Borrow (permissive crates): Flate (`miniz_oxide`/`zlib-rs`), JPEG (`zune-jpeg`, `jpeg-encoder`), PNG (`png`), crypto (RustCrypto), fonts (`ttf-parser`, `subsetter`).
Build ourselves: everything PDF-specific — lexer, parser, xref/object streams, object model, writer, page tree, content streams, encryption handlers. No `lopdf`/`pdf-rs`.

## D9 — JS API shape
Core: document handle (`Pdf.open` → edit methods → `save`, explicit `free()` / `using`). Thin one-shot helpers (`merge`, `split`, `extract`, `compress`, …) built on the handle API. Library is synchronous and worker-agnostic; caller runs it in a Web Worker. Optional worker client helper later.

## D10 — Malformed input & safety
Lenient by default: xref reconstruction by scanning, tolerant syntax, structured `warnings` instead of throws; throw only when unrecoverable. `{ strict: true }` option rejects non-conforming files. Resource limits always on (configurable): file size, object count, decompressed stream size (zip bombs), nesting depth, reference cycle detection. Parser fuzzed with `cargo fuzz` from day one.

## D11 — Repo layout & consumer integration
This repo (`all-pdf`) is a Cargo workspace: `crates/core` (engine), `crates/wasm` (npm binding); later `crates/ffi` (C ABI), `crates/python`. Engine is built independently of any consumer. If/when filemite adopts it: adapter interface with per-tool switch-over (not a big-bang swap).

## D12 — Name: Quire
Product name "Quire". Unscoped `quire` is taken on both crates.io and npm, so: crates `quire-pdf` (core), `quire-pdf-wasm`; npm `@sahilfruitwala/quire` (personal scope, private; assumes npm username matches GitHub handle — can move to an org scope later). Crates are not published while the repo is private.

## Open — Package license
Deferred. Until decided: repo stays private, no outside contributions accepted (keeps 100% copyright ownership so any license remains possible).
