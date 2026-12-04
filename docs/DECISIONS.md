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
  - *Amended 2026-11-18 (#99):* the v1.1 Redact item is done (D48–D52): `Document::redact` and JS `pdf.redact` replace MuPDF's redaction for filemite.

## D6 — Success criteria (benchmarked vs MuPDF-WASM on a fixed corpus)
Release blockers: correctness 100% on corpus (opens cleanly in Acrobat/Chrome/pdf.js, pages & content preserved); robustness ≥ MuPDF on malformed files.
Tracked goals: speed ≤ MuPDF on merge/split/extract (500 pages); compress ratio within 5% at equal quality; WASM bundle < 2 MB (MuPDF ≈ 10 MB; *raised to 2.5 MiB in D130*).
  - *Amended 2026-11-13 (#85):* compress speed is tracked too: lossless compress (open + save) ≤ MuPDF `garbage=deduplicate,compress,objstms` time, per file and in total. It was measured in wasm (Node, best of 3) on a 28-ebook set, with MuPDF 1.28.6 as a black box (D7). With font subsetting off, Quire takes 540 ms in total against MuPDF's 3920 ms, and MuPDF is faster on 0 of 28 books; sizes are 83.0% vs 83.2%. With subsetting on, Quire takes 808 ms, and MuPDF is still faster on most small books, because the subset walk reads every page's content. The bundle trade for speed (opt-level 2, `wasm-opt -O3`, zlib-rs inflate with a miniz redo for corrupt streams: 1.29 MB) stays inside the 2 MB goal.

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

## D13 — Object model and loading
- **Input:** `Document` owns the file bytes (`Arc<[u8]>`); streams reference them by `(offset, len)`. No lifetime parameters in the public types.
- **Loading:** `open` parses only xref + trailer. Objects are parsed on first resolve and cached (`OnceCell`, `get(&self)`).
- **Identity & edits:** objects keep their file `(num, gen)`. Edits and new objects live in an overlay that shadows the cache; new numbers start after trailer `/Size`. The overlay is the dirty set for a future incremental save (needed by v1 signing).
- **Values:** owned `Object` enum — `Null, Bool, Integer(i64), Real(f64), Name(Box<[u8]>), String(bytes + hex flag), Array, Dict (ordered Vec of pairs), Stream, Ref(ObjId)`. Ordered dicts keep output deterministic.
- **Streams:** raw (encoded) by default; `doc.decoded(&stream)` decodes on demand (on `Document`, since a stream holds only offsets into the source) with the D10 size cap, uncached. A bounded decode cache can be added behind `decoded()` later (redaction/text extraction) without API change. Writer copies raw bytes unless the stream is overridden.
- **Resolver safety:** an in-progress set detects reference cycles (typed error; lenient mode falls back to `endstream` scan for `/Length`, or `Null` + warning); depth cap plus D10 limits bound the rest. Graph walkers keep their own visited sets.
- **Threading:** single-threaded for now (`OnceCell`/`RefCell`), and **must stay parallelism-ready**: no global or static mutable state, every document fully independent, so later we can (a) swap to thread-safe types (`OnceLock`/`Mutex`) for native bindings, and (b) add an optional threaded WASM build or per-object parallel work (e.g. image recompression in compress) without redesign. Today, callers get parallelism by running several Web Workers, one document each (D9).

## D14 — Errors, warnings and resource limits
- **Error type:** single `quire_pdf::Error { kind, obj: Option<ObjId>, offset: Option<u64>, msg }`; `ErrorKind = Syntax | Xref | Unsupported | Encrypted | Password | Limit(LimitKind) | InvalidArgument | Internal`. Hand-written `Display`, no error-crate dependency. Binding maps it to one JS error class with a `code` string.
- **Warnings:** per-document log. `Warning { code: WarningCode, obj, offset, msg }` with stable codes (e.g. `xref-reconstructed`, `bad-length`). After 100 of one code, further ones are only counted. JS reads `doc.warnings`; one-shot helpers return warnings with their output.
- **Strict mode:** `strict: true` turns every warning into an error with the same code. Codes marked *notice* (purely informational, e.g. `dropped-outlines`) never escalate. No separate validation pass.
- **Resource limits:** always on, every limit configurable per open via `Limits` (JS options object). Defaults: file size 1 GiB; objects 5,000,000; decoded per stream 256 MiB; decoded per document 1 GiB; nesting depth 256; reference-chain depth 64; xref sections 1,024; kept warnings per code 100. Cycles always detected. Exceeding one fails with `Limit(kind)`.
- **Fatal vs recoverable (lenient):** recover and warn wherever possible. Fatal only for: an unsupported security handler (`Encrypted`) or a wrong/missing password (`Password`) (see D21), a limit hit, a non-Flate filter on an xref stream (`Unsupported`), or no catalog/page tree after xref reconstruction.
  - *Amended 2026-11-10 (D6 robustness run):* an object stream with an unsupported filter is no longer fatal. Its objects read as missing (`unreadable-object`, then null) and strict mode keeps the `Unsupported` error. When no referenceable catalog exists, one is synthesized from a direct trailer `/Root` dictionary or a parentless `/Type /Pages` node found by the rebuild scan (`xref-reconstructed`).
- **No panics:** `crates/core` must not panic on any input. Enforced by clippy (`unwrap_used`, `expect_used`, `indexing_slicing`, `panic` denied; `arithmetic_side_effects` warned) and by fuzzing (any panic is a bug). If a panic escapes in WASM, the handle is poisoned and later calls throw `Internal`.

## D15 — Save strategy and output format
- **Mode:** full rewrite only (skeleton). Write objects reachable from the trailer `/Root` (and `/Info`), renumber densely from 1 in traversal order, generation 0, one xref section. Linearization data and unreachable objects drop out. Incremental save comes later (v1 signing) using the D13 overlay.
- **Xref:** default xref stream + object streams (all non-stream objects with generation 0 go in object streams, except the xref stream itself); a classic-table mode is kept as an option.
- **Streams:** encoded bytes copied raw; streams created by the engine are Flate-compressed. No recompression.
- **Version:** header = highest input version (header or catalog `/Version`), at least 1.5 because of object streams; catalog `/Version` dropped in favour of the header.
- **`/ID`:** first element kept from the (first) input; second = hash of the output body. Missing input `/ID` → both from the hash.
- **Metadata:** `/Info` and XMP copied from the first document unchanged; no `/Producer` or `/ModDate` written.
- **Determinism:** identical input + options → byte-identical output (no clock, no randomness, ordered dicts, fixed traversal order).

## D16 — Merge semantics (skeleton)
- **Input:** a list of `(document, optional page selection)`; selections are page lists/ranges (e.g. `1, 3-5`), whole document when absent. Same page may appear more than once.
- **Copying:** deep copy of everything a selected page reaches; objects shared within one source are copied once (per-source id map); no cross-document dedup (later, v1 compress). Never follow `/Parent`.
- **Inheritance:** `/Resources`, `/MediaBox`, `/CropBox`, `/Rotate` flattened onto each page before copying.
- **Page tree:** fresh balanced tree (at most 32 kids per node), correct `/Count` and `/Parent`.
- **Annotations:** kept. Internal links (`/Dest` arrays, `/GoTo` actions) are remapped if the target page is in the output, otherwise the annotation is dropped with a notice. Links through named destinations are dropped (names are not carried). *Superseded by D24: named destinations are resolved and kept.* Form widgets are dropped with AcroForm.
- **Document-level data:** (*outlines and named destinations: superseded by D24; AcroForm: superseded by D25*) outlines, AcroForm, named destinations, structure tree (and `/StructParents`-dependent marking) dropped, each with a notice warning (`dropped-outlines`, `dropped-acroform`, `dropped-names`, `dropped-struct-tree`, `dropped-links`); notices never fail strict mode. Catalog `/ViewerPreferences`, `/PageLayout`, `/PageMode` (unless it refers to outlines), `/Lang`, `/OutputIntents`, `/Metadata` and trailer `/Info` come from the first input.

- **Optional content (amendment, found by the D19 harness):** catalog `/OCProperties` is carried. `/OCGs` from all inputs are concatenated; the first input's `/D` is the base, and later inputs add their `/ON`, `/OFF`, `/Order`, `/RBGroups` and `/Locked` (their `/BaseState` is turned into explicit ON/OFF entries when it differs). Alternate `/Configs` are not carried. Without this, hidden layers became visible after merge.

## D17 — JS API surface (skeleton)
- **Handle:** `Pdf.open(data: Uint8Array | ArrayBuffer, opts?): Pdf`; `pdf.pageCount`; `pdf.warnings`; `pdf.save(opts?): Uint8Array`; `pdf.free()` and `[Symbol.dispose]` (`using`). Any call on a freed handle throws `QuireError` code `freed`.
- **Merge:** static, mirrors core: `Pdf.merge(inputs: (Pdf | { pdf: Pdf, pages?: string | number[] })[]): Pdf` returns a new handle; inputs untouched. `pages` is 1-based — a range string via the core parser (`"1-3,7,10-"`) or an explicit list. Output inherits `strict`/limits of the first input; its `warnings` are the inputs' plus its own.
- **One-shot:** `merge(inputs: (Uint8Array | ArrayBuffer | { data, pages? })[], opts?: OpenOptions & SaveOptions): { bytes: Uint8Array, warnings }`; frees all handles internally.
- **Options:** camelCase. Open: `{ strict?, limits?: Partial<{ maxFileSize, maxObjects, maxDecodedPerStream, maxDecodedPerDocument, maxNestingDepth, maxRefChainDepth, maxXrefSections, maxWarningsPerCode }> }` (unset = D14 defaults). Save: `{ xref?: "stream" | "classic" }`. Unknown keys throw `invalid-argument`.
- **Errors:** one `QuireError extends Error` with `code` (`syntax`, `xref`, `unsupported`, `encrypted`, `password`, `limit:<kind>`, `invalid-argument`, `internal`, `freed`, `not-initialized`), `objId?: [num, gen]`, `offset?: number`. Warnings: `{ code, msg, objId?, offset? }[]`.
- **Bytes:** input copied once into WASM, caller's buffer untouched; output is a fresh `Uint8Array` copied out.
- **Init:** Node entry initialises at import (`init()` is a no-op); browser/bundler entry needs `await init()` once, then everything is synchronous. Calls before init throw `not-initialized`.

## D18 — MuPDF lives outside this repo
- The AGPL `mupdf` npm package (the D6 MuPDF-WASM baseline) is used only in the separate private repo `SahilFruitwala/quire-bench`. No MuPDF code, dependency or submodule ever enters this repo, so its source cannot be read by accident (clean room) and the package licence choice is unaffected.
- One-way flow: quire-bench consumes a built Quire package (`npm pack` tarball) and produces JSON results; this repo never depends on quire-bench.
- This repo's `cargo deny` and any npm licence check stay strict with no MuPDF exception; quire-bench keeps its own allowlist (permissive + `mupdf`).

## D19 — Skeleton definition of done
- **Corpus:** tier A (generated, committed) + tier B (~270 third-party files fetched by a pinned, hashed manifest, cached in CI). Tier C (nightly 1,000-file SafeDocs) belongs to the v1 map.
- **Merges checked:** every corpus file merged with itself and with a fixed tier-A partner, plus one page-range merge per file, all driven through the JS binding (`Pdf.open` → `Pdf.merge` → `save`).
- **Correct merge:** `qpdf --check` exits 0 with no warnings; pdf.js in Node loads with `stopAtErrors` and no xref-recovery warning; page count equals the selection; per-page text and same-renderer raster diff (`pixelmatch`) show zero differences.
- **Threshold:** 100%. Files whose *input* already fails these checks go in a reviewed exclusion list with a reason per file, not a percentage.
- **Damaged / encrypted:** tier-A damaged files must open and merge with the expected warning code (`xref-reconstructed`, …); encrypted files must throw `QuireError` code `encrypted` from JS. (Superseded by D21: supported encryption is decrypted; a wrong password throws `password`.)
- **CI (GitHub Actions, every PR):** fmt, clippy, tests, `cargo deny`, wasm build + 2 MB size gate, Node binding tests, the corpus A+B gate, and a 60 s fuzz smoke per target. Long fuzzing runs locally: every target must reach ≥ 1M runs clean before the map closes.

## D20 — Versioning
- **Semver, one version for everything:** the workspace crates (`quire-pdf`, `quire-pdf-wasm`) and the npm package `@sahilfruitwala/quire` share one version, starting at 0.0.0.
- **The PR decides the bump:** every PR into `master` carries exactly one of `#major#`, `#minor#`, `#patch#` in its body (outside code spans, so quoted markers do not count), and CI fails without it (*since D129, a missing marker bumps patch*). On merge, `.github/workflows/version.yml` runs `scripts/version.mjs`, which bumps `Cargo.toml`, `Cargo.lock` and `crates/wasm/js/package.json`, commits `chore(release): vX.Y.Z` and pushes the tag `vX.Y.Z`.
- Direct pushes to `master` (no PR) leave the version unchanged.
- *Amended 2026-11-11:* `main` is treated the same as `master`. Only PRs whose base is `master`/`main` need a marker or bump the version; stacked PRs (based on another branch) are skipped until retargeted, and the bump on push looks only for a PR merged into the pushed branch.

## D21 — Encrypted documents (decryption)
- **Scope:** the Standard security handler, `/V` 1, 2, 4, 5 (`/R` 2–6): RC4 40–128-bit, AES-128 (`AESV2`), AES-256 (`AESV3`, R5 and R6), per-stream `/Crypt` filters, `/EncryptMetadata false`. Public-key and custom handlers stay fatal (`Encrypted`).
- **Passwords:** `OpenOptions.password` (JS `open(data, { password })`, one-shot `merge` per input) is tried as the user password, then as the owner password; omitted means the empty user password. A wrong or missing password is `ErrorKind::Password` (JS code `password`) so apps can prompt. R2–R4 passwords are encoded as Latin-1; R5/R6 as UTF-8 truncated to 127 bytes (*SASLprep added in D30*).
- **Where:** objects are decrypted as they load from the file (`crypt.rs`), so parsing, merge and the writer only see plain data. Never decrypted: the `/Encrypt` dictionary, xref streams, a signature's `/Contents`, metadata streams when `/EncryptMetadata false`. If `/Length` is missing or invalid for R3/R4, 40-bit then 128-bit keys are tried.
- **Output is unencrypted.** Every save of a decrypted document drops encryption, and permission flags (`/P`) are not enforced. Opening reports the notice warning `decrypted` (never fails strict mode). Re-encrypting on save is future work.
  - *Amended 2026-12-01 (#140):* `SaveOptions.encrypt` encrypts the output (D118). Without it, output is still unencrypted.
- **Crypto:** AES and SHA-2 from RustCrypto (`aes`, `sha2`, D3); MD5 and RC4 are local. The writer's second `/ID` element uses a fast non-cryptographic hash, not MD5 (D15 only asks for "a hash of the output body").

## D22 — Compress (lossless)
- **API:** `SaveOptions.compress` (JS `save({ compress: true })`, one-shot `compress(data, opts)`, and `compress` in one-shot `merge` options). Default off.
- **What it does:** Flate streams (single FlateDecode, predictors kept) are re-deflated at level 9 (*amended by D92:* level 6 by default, chosen with `compress_level`) and unfiltered streams Flate-encoded, each only when smaller; Flate streams whose zlib header marks the default or maximum level (FLEVEL ≥ 2) are kept as they are (*amended 2026-11-11:* on tier B they gained 77 KB of 5.2 MB at level 9 for ~70% of compress time; compress time 941 → 298 ms, output +0.83%); streams with any other filter or external `/F` data are copied raw. Identical objects are merged to a fixpoint (first one kept, deterministic). Pages, page-tree nodes, annotations, form fields and structure elements are never merged (their containers require distinct objects). *Amended 2026-12-03:* neither is anything listed in a `/Kids` or `/Annots` array, whatever its `/Type`. Readers accept leaf pages without `/Type /Page`, and two identical ones were merged, so `/Kids` listed one page twice and the file lost a page (found by the `clean` fuzz target). Unused objects already drop out (D15); object streams are deflated at level 9.
- **Not done (lossy, later):** image downsampling/re-encoding, font subsetting, content-stream rewriting. (*Amended:* images in D23; TrueType font subsetting in D41.)
- **Gate:** the corpus harness compresses every passing file and requires qpdf-clean output, identical per-page text and pixels, and size ≤ plain save. D6 measures it against MuPDF `garbage=deduplicate,compress,objstms`.
- **Save fix (same change):** a document whose pages were recovered by scanning, or that has placeholder pages, is saved through merge so the pages are written under a fresh page tree (previously a plain save dropped them all).

## D23 — Compress (lossy images)
- **API:** `SaveOptions.images: Option<ImageOptions { quality: u8 (1–100, default 75), max_dpi: Option<u32> (default 150; None keeps pixel sizes) }>`. JS: `save({ images: true | { quality?, maxDpi? } })` (`maxDpi: null` keeps sizes), also accepted by one-shot `compress` and `merge`. Default off: without it image data is never changed. Independent of `compress` (usually used together).
- **Which images:** only images drawn on a page, found by walking page content streams and the form XObjects they draw (current transformation matrix through `q`/`Q`/`cm`, forms' `/Matrix`, cycle-guarded, depth ≤ 12, inline images skipped). The largest drawn size over all uses decides the target. Images used any other way (soft/explicit masks of other images, patterns, annotation appearances) are not touched.
- **Eligible:** 8-bit, single filter DCTDecode (no `/DecodeParms`) or FlateDecode, colour space DeviceGray/DeviceRGB, CalGray/CalRGB or ICCBased with N 1 or 3 (kept as is). Skipped: ImageMask, `/Decode`, colour-key `/Mask` arrays, an `/SMask` with `/Matte`, CMYK/YCCK JPEGs, Indexed and other spaces, other filters, external `/F` data. Flate images that compress to under 15% of their samples are treated as line art or flat colour (JPEG artefacts would show) and kept.
- **Processing:** decode (Flate via the existing decoder; JPEG with `zune-jpeg`), downsample with an exact area-average box filter when the image is drawn at more than 1.25 × `max_dpi`, encode with `jpeg-encoder` (D8). The result replaces the image only when smaller than the original stream; a same-size re-encode of a JPEG must save at least 10% (another lossy generation for less is not worth it). Any decode or encode failure keeps the original. Deterministic.
- **Gate:** corpus harness saves every passing file with `{ compress: true, images: true }`: qpdf-clean, pdf.js loads, same page count and per-page text, mean absolute pixel difference ≤ 6 (not exact pixels), never larger than lossless compress. Fuzz `save` target also runs it.
- **Cost:** WASM bundle 129 → 179 KB brotli. Codec work dominates (≈ 70 ms per 8-megapixel scan page natively, ≈ 100 ms in WASM); parallel image work stays possible (D13).
- **Not done (later):** CMYK JPEGs, Indexed/1-bit images (e.g. JBIG2/CCITT re-encoding), font subsetting, content-stream rewriting.

## D24 — Merge keeps outlines, named destinations and links
Amends D16 (v1 scope item: merge without losing navigation).
- **Destinations made explicit:** every internal destination that is kept (link `/Dest`, link `GoTo` action `/D`, outline item) is resolved in its source to an explicit `[page …]` array pointing at the copied page, written directly in the annotation or item. Names are looked up in the `/Names /Dests` name tree and the PDF 1.1 catalog `/Dests` dictionary (the tree wins on a duplicate name). So links and outlines from different inputs can never collide on names, and they keep working even when a name loses a clash. A chained `/Next` on such a `GoTo` action is not carried.
- **Links:** an internal link whose page is in the output is kept (also through names); one whose page is not, or whose name does not resolve, is dropped with the `dropped-links` notice. When the same document is merged twice, each copy's links lead to that copy's pages.
- **Outlines:** each input's outline is copied (iterative walk, cycle-guarded, at most 1,000,000 items per input) and the top-level items of all inputs are concatenated in input order under one new outline root. Only `/Title`, `/C`, `/F` and the destination (`/Dest` or `/A`) are carried; `/SE` is not. An item whose destination page is not in the output is dropped, unless it has kept children, in which case it stays without a destination. Non-GoTo actions (URI, launch, remote GoTo, …) are kept as they are. Open/closed state is kept and `/Count` recomputed from the kept items. Each pruned item counts toward one `dropped-outlines` notice per input. Catalog `/PageMode /UseOutlines` from the first input is kept when the output has an outline.
- **Named destinations:** a name whose page is in the output goes into one output `/Names /Dests` name tree (sorted; one node up to 64 entries, else a root over leaves of 64 with `/Limits`). On a name clash between inputs the first input wins, and the rest are counted in a `dropped-names` notice. Names whose page is not in the output are left out silently (as with pages themselves). Other name trees (`/EmbeddedFiles`, `/JavaScript`, …) are still dropped, with a `dropped-names` notice naming them.
- **Not done (later):** AcroForm fields (done in D25), structure tree, article threads, other name trees. Merging one document twice gives its outline twice (once per input, each pointing at its own copy).

## D25 — Merge keeps interactive forms
Amends D16 and D24 (v1 scope item: merge without losing form fields).
- **Which fields:** per input, every widget on a kept page is kept with its whole `/Parent` chain. All other fields of that input are pruned: `/Kids` arrays are filtered to kept nodes, and any other reference to a pruned field (`/CO`, actions, …) becomes null. A field with no widget on a kept page is therefore left out silently, as with pages that are not selected. The `/Parent`/`/Kids` hierarchy is otherwise kept as it is. Fields are copied once per input (like annotations), so merging one document twice gives two independent sets.
- **Renaming rule:** a clash is checked on top-level fields only. A top-level field whose partial name `/T` was already used by a top-level field of an *earlier* input is renamed `<name>_<k>`, using the smallest k ≥ 2 that no top-level field of the output uses. Renaming the root renames every fully qualified name below it, so fields from different inputs never share a name. Clashes within one input are left as they are (that input already treats them as one field). Each renamed input gets one `renamed-fields` notice. Scripts that refer to a renamed field by name are not rewritten.
- **One output `/AcroForm`:** `/Fields` holds the kept top-level fields in input order (source `/Fields` order, then any top-level fields reachable only from a widget's `/Parent` chain). `/DR` is the union per resource category, and the first input wins on a name clash. `/DA` and `/Q` come from the first input that has a form. A later input whose `/DA` or `/Q` is different has that value written onto each of its top-level fields that does not set it already (both keys are inheritable). `/CO` is concatenated, with pruned entries removed. `/NeedAppearances` is true if any input sets it. The form is left out when no field is kept.
- **Not carried:** `/XFA` (one `dropped-acroform` notice per input; the AcroForm fallback stays) and `/SigFlags` (a merged file's signatures no longer cover its bytes). Signature fields are kept as ordinary fields. What merge should do with signed documents is a separate decision. An input without an `/AcroForm` keeps the old behaviour: its widgets are dropped with a `dropped-acroform` notice.

## D26 — Merge: attachments carried; JavaScript, other name trees and threads still dropped
Amends D24 (it listed these as later work).
- **Attachments (`/Names /EmbeddedFiles`):** carried into one output `/EmbeddedFiles` name tree (same layout as D24's `/Dests` tree). Each source document contributes its attachments once, even when it is merged more than once. When a name was already used by an earlier input, it gets the smallest free suffix `_k` (k ≥ 2), the same rule as D25. The file spec's own `/F`/`/UF` (the file name a viewer shows) are not changed. Each input that had names changed gets one `renamed-attachments` notice. Page-level file attachment annotations were already kept as annotations.
- **Kept dropped, on purpose:** document JavaScript (`/Names /JavaScript`). Scripts from one input cannot run safely against a merged document, and running them is a security risk for a tool that processes files people upload. Also dropped: the other name trees (`/AP`, `/Templates`, `/Pages`, `/IDS`, `/URLS`, `/Renditions`, `/AlternatePresentations`), which are rare and tied to a single document. Each input still gets one `dropped-names` notice naming what it lost. Article threads (`/Threads`, and the page `/B` beads) are still dropped silently. They are rare, and a thread that crosses pages breaks once pages are selected.
- **Structure tree:** still dropped with `dropped-struct-tree`. Merging it is a separate ticket.

## D27 — Images → PDF
v1 scope item (D5).
- **API:** core `images_to_pdf(&[&[u8]], &ImagesOptions { page: PageSize, margin, dpi }, OpenOptions) -> Document`. JS `Pdf.fromImages(images, { pageSize?, margin?, dpi?, strict?, limits? })` and one-shot `imagesToPdf(images, opts & SaveOptions) → { bytes, warnings }`. One page per image, in order. An empty list gives an empty document in core; JS rejects it with `invalid-argument`.
- **Inputs:** JPEG and PNG, detected by signature. Anything else throws `unsupported`, and errors are prefixed `image N:`. TIFF, GIF, WebP and HEIC are not supported (convert them in the app first).
  - *Amended 2026-12-03 (#143, D145):* BMP, GIF (first frame), TIFF (a page per image) and WebP (first frame) are read too. HEIC is still not supported.
  - **JPEG** is embedded byte for byte as `DCTDecode`. Only the header is read: baseline, extended and progressive, 8-bit, 1/3/4 components. An Adobe CMYK JPEG gets `/Decode [1 0 …]`. Lossless, hierarchical, arithmetic-coded and 12-bit JPEGs throw `unsupported`.
  - **PNG**: non-interlaced gray, RGB or palette images without per-pixel alpha are passed through. The concatenated IDAT becomes `FlateDecode` with `/Predictor 15` (PNG rows are exactly what that predictor reads), any bit depth, and a palette becomes `[/Indexed /DeviceRGB …]`. A gray/RGB `tRNS` becomes a colour-key `/Mask`. All other PNGs (alpha channel, palette with `tRNS`, interlaced) are decoded to 8-bit samples (16-bit keeps the high byte), deflated, and get an `/SMask` when any pixel is not opaque. IDAT is always inflated once (capped at the expected size) to reject truncated or corrupt data up front. CRCs are not checked. Colour profiles (`iCCP`, JPEG ICC) and gamma are not carried yet.
- **Page size:** `"image"` (default): the image's size at its resolution, from JFIF density or PNG `pHYs`, else `dpi` (default 96), plus margins. A side over 14,400 pt is scaled down. A fixed paper size (`a4`, `a3`, `a5`, `letter`, `legal` or `[w, h]` in points): the image is scaled up or down to fit inside the margins and centred, and the page turns landscape for a landscape image (and portrait for a portrait one).
- **EXIF orientation** (JPEG `APP1`, PNG `eXIf`) is applied by the image matrix in the page content (no re-encoding), and the page takes the rotated size. All 8 orientations were checked by rendering with pdf.js against reference images rotated in software.
- **Cost:** no new runtime dependency. The WASM bundle grows by the PNG decoder only.

## D28 — Form filling
v1 scope item (D5). Flattening and adding annotations are separate tickets.
- **API:** core `Document::fields() -> Vec<FieldInfo { name, kind, value, options, read_only, required, max_len }>` and `Document::set_field(name, FieldValue::{Text, Checked, Choice})`. JS: `pdf.fields`, `pdf.setField(name, string | boolean | string[])`, and `pdf.fill({ name: value })`. Fields are addressed by fully qualified name. Read-only fields can still be set (the flag is for viewers; apps can check `readOnly`).
- **Values:** text is truncated to `/MaxLen` and stored as PDFDocEncoding, or UTF-16BE when that cannot hold it. Check boxes use the widget's on state (`/V` and `/AS`). Radio groups take an on-state name; `false` clears the group unless it has NoToggleToOff. Choices accept an export value or a display text and store the export value. List boxes also get `/I`. Multi-select only where the flag allows it. A combo with the Edit flag takes any text. Push buttons and signature fields throw `unsupported`; a wrong value type, an unknown option or an unknown name throws `invalid-argument`.
- **Appearances:** generated for text fields (single line, multiline with word wrap, comb, password shown as `*`), combo boxes and list boxes (rows from `/TI`, selected rows highlighted), using `/DA` (font, size, colour; size 0 = auto), `/Q` alignment, `/MK` background and border, and `/BS` width. Fonts come from `/DR`; a new standard Helvetica is used when `/DA` names a font `/DR` does not have. Metrics are standard-14 Helvetica widths for every font except Courier (600). Text is encoded as WinAnsi. A character it cannot show is drawn as `?`, and `/NeedAppearances true` is set so viewers regenerate the appearance. The same fallback is used for buttons without named appearance states. Not handled yet: `/MK /R` rotation, embedded/CID fonts' own widths, rich text (`/RV`).
- **Save:** a full rewrite (D15). Filling a signed document therefore invalidates its signatures until incremental save lands (signing ticket).
- **Checked:** unit tests for every field kind. Every form in tier B (6 files) was filled field by field, then checked with qpdf `--check` and a pdf.js strict load and render, all clean. A render was inspected by eye.

## D29 — Incremental save
Step 1 of the signing ticket. Amends D15 (full rewrite only) and D28 (filling a signed document can now keep its signatures).
- **API:** `SaveOptions.incremental` (JS `save({ incremental: true })`). Cannot be combined with `compress` or `images` (`invalid-argument`). `xref` is ignored.
- **Output:** the original bytes unchanged (a newline is added only if the file did not end with one). Then every changed or new object, with its own number and its original generation, unfiltered streams Flate-encoded. Then one new cross-reference section and trailer: `/Prev` points at the last `startxref`, `/Size` is the larger of the old size and the next free number, `/Root` and `/Info` are carried over, and `/ID` keeps the first element and gets a new second one. The section matches the file's last one: a classic table (subsections over contiguous numbers) after a table, an xref stream (`/W [1 4 2]`, `/Index`, Flate) after a stream. A document with no changes is returned byte for byte.
- **Refused (`unsupported`):** documents that were encrypted (new objects would have to be encrypted; output of a normal save is decrypted, D21), documents whose cross-reference table was rebuilt by scanning, documents with recovered or placeholder pages, and documents created in memory (merge, images → PDF). The caller saves normally instead.
- **Checked:** unit tests (classic and xref-stream originals, a chain of two updates, no-op, refusals). Corpus sweep (`corpus_sweep`, run by hand): every tier-B file had its catalog edited and was saved incrementally. 195 were written, and 40 were refused with `unsupported`. The original bytes are always a prefix of the output, the file reopens, and the edit is visible. All 127 outputs whose input passes `qpdf --check` pass it too.

## D30 — SASLprep for AES-256 passwords
Amends D21.
- R5/R6 passwords are first prepared with SASLprep (RFC 4013, via the `stringprep` crate): non-ASCII spaces become a space, characters such as the soft hyphen are removed, the result is NFKC-normalized, and prohibited characters and the bidi rules are checked. The result is UTF-8 encoded and truncated to 127 bytes. If that fails, or SASLprep rejects the password, the password **as given** is tried too, because some tools write files without SASLprep. R2–R4 are unchanged (Latin-1).
- **Cost:** four MIT/Apache-2.0 crates (`stringprep`, `unicode-normalization`, `unicode-bidi`, `unicode-properties`). The WASM bundle grows 704 → 851 KB raw, 228 → 292 KB brotli (+63 KB), mostly NFKC tables. That is a lot for a rare case. If it matters for filemite, a later option is a cut-down normalizer covering only the compatibility mappings that show up in passwords.
- **Test:** tier-A `encrypted-aes256-unicode.pdf` (user "café 日本", owner "ABC file", both already NFKC) opens with a decomposed é, a no-break space, full-width letters with the ﬁ ligature, and a soft hyphen with an em space. Near misses still throw `password`.

## D31 — Flatten form fields
Amends D28.
- `Document::flatten(names)` / `pdf.flatten({ fields })`: all widgets, or the widgets of the named terminal fields. Each widget's normal appearance (`/AP /N`, or the `/AS` entry of a state dictionary) is drawn as a form XObject with the matrix that maps its `/Matrix`-transformed `/BBox` onto `/Rect`. The page's existing content is wrapped in `q` … `Q` first, so an unbalanced graphics state can't move the drawn widgets.
- Widgets that are hidden or no-view (`/F` bits 2 and 6), or have no usable appearance (no `/AP`, no `/BBox`, empty box), are removed without drawing. The print flag is not checked: flatten is for what a viewer shows.
- Annotations that are not widgets stay as they are; flattening markup is left for a later ticket if wanted.
- Fields: flattening everything removes `/AcroForm`. Flattening a chosen set removes those fields and any parents left with no kids. `/AcroForm` is removed once `/Fields` is empty. Unknown names throw `invalid-argument`.
- **Check:** all 6 corpus forms filled then flattened pass qpdf and pdf.js. Checked by eye on the LibreOffice form: text, checkboxes and radios are drawn where the widgets were.
- **Known gap (D28, not flatten):** text in very short fields (under ~12 pt) is placed a little low and clipped.

## D32 — Add markup annotations
Amends D28.
- **API:** one entry point, `Document::add_annotation(page, &Annotation)` / `pdf.addAnnotation(page, spec)`, where `spec.type` is one of `note`, `highlight`, `underline`, `strikeout`, `ink`, `square`, `circle`, `line`, `polygon`, `polyline` or `freetext`. One method keeps the WASM surface small, and the TypeScript union gives per-type checking anyway.
- **Coordinates** are PDF points in the page's default user space, before `/Rotate`. Converting from viewer pixels is up to the app, which knows its viewport. Text markup takes `quads` (in `/QuadPoints` order) or plain `rects`.
- **Common fields:**
  - `color` (`/C`, default yellow) and `fill` (`/IC`, or the background for free text)
  - `opacity` (`/CA`, plus `/CA` and `/ca` in the appearance's ExtGState)
  - `width` (`/BS /W`), `author` (`/T`), `contents` (`/Contents`)
  - `date` (`/M`): a JS `Date` is written as a UTC PDF date. The core takes the string, because WASM has no clock.
  - Every annotation gets `/F 4` (print) and `/P`.
- **Appearances:** every annotation gets `/AP /N`, so viewers that don't generate their own still show it.
  - The BBox equals the Rect and is drawn in page coordinates, with no Matrix.
  - Highlight fills its quads with blend mode Multiply. Underline and strike-out draw a line at 7% and 50% of the quad height.
  - Circles are four Béziers.
  - Free text uses the D28 Helvetica/WinAnsi layout with word wrap, clipped to the box. `/DA` is set and `/Contents` defaults to the text.
  - The note icon is a small filled square with three lines. It is not a copy of any viewer's icon.
- **Not in v1:** popups (`/Popup`), replies (`/IRT`), line endings (`/LE`), clouds, stamps, editing or deleting existing annotations.
- **Limits:** numbers must be finite. Colours and opacity are clamped to 0–1, the width to 0–1000 and the font size to 1–500. At most 100,000 points per annotation. An empty quad list, or a polygon with fewer than two points, throws `invalid-argument`.
- **Check:** every type drawn over a corpus page passes qpdf. pdf.js renders them all as expected, checked by eye.

## D33 — Merge: signed documents and XFA
Amends D25.
- **Signatures:** a merged file is new bytes, so every signature from an input would show as broken. Merge removes the value (`/V`) of each signed signature field (`/FT /Sig`, inherited, with a `/V`) and the "signed" appearance (`/AP`) of its widgets. The empty signature field is kept so the merged file can be signed again. Each input with removed signatures gets one `cleared-signatures` notice.
  - Rejected: keeping the values (viewers show "signature invalid", which looks like tampering) and flattening (draws a signature stamp that nothing backs).
  - Unsigned signature fields are unchanged.
  - `/SigFlags` and `/Perms` (DocMDP) are not carried. The merged catalog is built fresh.
- **XFA:** never carried. Dynamic XFA can't be merged page by page, and static XFA forms already have AcroForm fields, which D25 carries. The existing `dropped-acroform` notice ("XFA form data dropped") stays.
- **Other saves:** rewriting a signed file in any other way (compress, lossy, plain save) also breaks its signatures. Only `save({ incremental: true })` (D29) keeps them. This is documented and not warned about: the file is still the user's own, unlike a merge.

## D34 — Merge carries the structure tree (tagging)
Amends D16 and D26.
- **Pruning:** each tagged input's structure elements are pruned to the output pages.
  - MCIDs, `/MCR` and `/OBJR` are kept when their page (own `/Pg`, or inherited from the element) is kept.
  - An element is kept when anything below it is.
  - An element with no content at all is kept only alongside a kept sibling, never on its own, and is dropped if its own `/Pg` is not kept.
  - Pruned elements become null wherever else they are referenced.
- **One root:** the kept top-level elements of every input become kids of one output `/StructTreeRoot`. Each source root maps to it, so `/P` links follow without rewriting. Each input gets its own copies of its elements, and of everything else copied for its tree, even when the same document is merged twice.
- **ParentTree** is rebuilt with new keys, in output order: `/StructParents` of the first copy of each kept page, then `/StructParent` of its annotations, then `/ParentTreeNextKey`.
  - A page selected twice shares one content stream, so it shares one set of MCIDs. Only its first copy is tagged; later copies are untagged content.
  - It is written as a flat `/Nums` array.
- **`/RoleMap` and `/ClassMap`** are merged. On a clash the first input wins, and the input gets a `dropped-struct-tree` notice naming the count.
- **`/IDTree` is not rebuilt.** Elements keep their `/ID`, but lookup by ID is lost. It is rarely used, and it can be added if a reader needs it.
- **`/MarkInfo << /Marked true >>`** is set only when every input is marked as tagged. A partly tagged output is not claimed as tagged.
- `dropped-struct-tree` now also means an unreadable `/StructTreeRoot`, which is dropped.
- **Check:** for all 23 tagged files in the corpus, pdf.js's per-page structure tree (`getStructTree`) of a whole merge, an odd-pages merge and a file merged with itself is identical to the original's matching pages. qpdf passes on every output.

## D36 — Lossy compress: CMYK, Indexed and bilevel images
Amends D23.
- **CMYK** (DeviceCMYK, or ICCBased with N = 4), 8-bit, from Flate or DCT, is downsampled and re-encoded as CMYK JPEG.
  - Black-box tests show pdf.js and Ghostscript both take a CMYK JPEG's stored samples as they are, Adobe APP14 marker or not. So the output stores exactly the source's samples: the Flate values, or the source JPEG's stored values. The encoder's own inversion is undone.
  - A `/Decode` array is linear, so it survives averaging and is kept. This covers Adobe inverted CMYK, which carries `[1 0 1 0 1 0 1 0]`.
  - Skipped:
    - YCCK sources (Adobe transform 2), which the decoder can't convert
    - CMYK JPEGs whose components have different sampling factors, because the decoder asserts on them and D14 forbids panics; checked from the SOF header before decoding
  - Output is always 4:4:4.
- **Indexed** over gray, RGB or CMYK bases, 1/2/4/8-bit, Flate only.
  - Indices are expanded through the lookup table to base colours, then go through the same downsample → JPEG path. `/ColorSpace` becomes the base and `/BitsPerComponent` becomes 8.
  - The "already compresses well, so it is line art" guard compares against the packed index size.
  - A custom `/Decode` is still skipped.
- **Bilevel** (1-bit gray, and image masks), unfiltered or Flate, is re-encoded as CCITT Group 4 (`/K -1`) with Quire's own T.6 encoder (`ccitt.rs`, written from the ITU-T recommendation).
  - Sample 0 is coded as black (the `/BlackIs1 false` default), so samples and any `/Decode` are unchanged. The encoding is lossless.
  - It is kept only when smaller than the current data.
  - Bilevel images are never resampled, because downsampling a scan to fewer 1-bit pixels loses legibility for little gain.
  - JBIG2 is not written: the generic-region arithmetic coder is a much larger job for a further ~2× on scans.
- **Check:**
  - The G4 encoder round-trips 300 random images (runs 1 to 3000, many repeated rows) exactly through libtiff (via PIL).
  - A synthetic page with all four kinds renders identically in Ghostscript and pdf.js for the bilevel images. CMYK has mean error under 3/255, and Indexed differs only where the palette is noisy.
  - On tier A+B, three files shrink (a CMYK sample 444 → 225 KB, a 1-bit grayscale sample 40 → 14 KB), lossy output is 3.4% smaller overall, and the D19 visual and text checks still pass.
- **pdf.js note:** pdf.js decodes CCITT through its JBIG2 WASM module, so an app must pass `wasmUrl` (the harness already does) or CCITT images, including ones Quire didn't write, render blank.

## D37 — Recovery: encrypted object streams, damaged update trailers
Amends D14 (lenient open). Done for #58 by black-box comparison with qpdf and MuPDF only.
- **Encrypted object streams after a rebuild scan.** The scan sees raw stream bytes, which are still ciphertext in an encrypted file. A lenient decode can even "succeed" on them and index garbage. So when the trailer has `/Encrypt`, the scan indexes no object streams. It records them in `Xref::pending_objstms`, along with any unencrypted stream it failed to decode. After `setup_crypt`, the document decrypts and decodes each pending stream, adds the missing `Compressed` entries (it never overrides entries the scan found), and rebuilds itself, keeping the overlay and synthetic root. The scan-and-rebuild fallback now also sets up decryption, which it skipped before.
- **Damaged update trailer.** A trailer whose `/Size` is missing, non-numeric or zero can't prove the table complete. `xref_has_gaps` now treats that as a gap, so the lenient reader rebuilds by scan instead of trusting an update section that has lost `/Prev` and has no page tree.
- **Merge:** a page reached through the page tree is written with `/Type /Page`, whatever a damaged `/Type` says.
- **Not fixed: one of the six bench files.** The damage destroyed a page's content stream. MuPDF gets the page count, but there's no content left to recover. Quire won't invent an empty page in silence. The file stays a reported failure.
- **Check:** generated corpus files `encrypted-aes256-objstm-bad-startxref.pdf` (opens with the same fingerprint as `objstm.pdf`) and `damaged-update-trailer.pdf` (tier A, expects `xref-reconstructed`). Five of the six bench files now match MuPDF's page counts.

## D38 — Digital signing (PAdES B-B and B-T)
Closes the signing half of #50; builds on D29 (incremental save). Written from ISO 32000-2 12.8, RFC 5652 (CMS), RFC 5035 (ESS), RFC 3161 and ETSI EN 319 142-1, and checked with pyHanko as a black box.
- **The key never enters Quire.** Signing is two steps:
  1. `prepare_signature` adds the field and signature dictionary, saves incrementally with a zeroed `/Contents` and a fixed-width `/ByteRange` placeholder, patches `/ByteRange` to cover everything but `/Contents`, hashes it, and builds the DER signed attributes.
  2. The caller signs those bytes, and `finish` wraps the raw signature in CMS `SignedData` and writes it as hex into the placeholder.
  - JS: `await pdf.sign({ certificate, chain?, signer, timestamp?, ... })`. `signer(data, info)` returns the raw signature (WebCrypto, an HSM, a server); `webCryptoSigner(key)` covers RSASSA-PKCS1-v1_5 and ECDSA keys.
  - Rejected: a raw private key inside WASM. It would need RSA and ECDSA code in the bundle (size, licences, constant-time worries) and puts key handling in Quire.
- **Format:** `/Filter /Adobe.PPKLite`, `/SubFilter /ETSI.CAdES.detached`.
  - Signed attributes: content-type, message-digest and signing-certificate-v2 (with issuer and serial). No CMS signing-time, which PAdES forbids; the time is `/M`.
  - Digest SHA-256 (default), SHA-384 or SHA-512. RSA is PKCS#1 v1.5 (`rsaEncryption` OID). ECDSA uses `ecdsa-with-SHA*`. The key type comes from the certificate.
  - ECDSA signatures may be raw `r || s` (WebCrypto) or DER; raw is converted to DER.
  - Every certificate passed is embedded, signer first, duplicates dropped.
- **Timestamps (B-T):** optional `timestamp(request)` callback. Quire builds the RFC 3161 request over the signature value (SHA of the same family, `certReq` true, nonce derived from the signature since WASM has no RNG). Quire does no networking. The response's status, message imprint and nonce are checked, and the token goes in the `signatureTimeStampToken` unsigned attribute.
- **Field:** a new invisible or visible field (`SignatureN` by default) on a chosen page, or an existing empty signature field by name (D33 keeps such fields after merge). A field that already has a `/V` is refused. Widget flags Print + Locked. `/SigFlags` gets 3.
  - Visible appearance: a thin border with "Digitally signed by <name>", date, reason and location in Helvetica, sized to fit.
  - `/Name` defaults to the certificate's common name.
- **Document state:** edits made before signing are part of the update, so fill-then-sign is one revision. The `Document` is restored afterwards, so a failed or abandoned signing changes nothing.
- **Room:** `/Contents` reserves 4 KB + 2× the certificates, +12 KB with a timestamp, unless `contents_size` says otherwise. A CMS blob that doesn't fit fails with a clear message.
- **Limits:** the same as D29 (no encrypted, rebuilt or recovered files). No DocMDP certification signatures, no LTV/DSS (B-LT) yet, no RSA-PSS.
- **Size:** +61 KB raw WASM (999 KB total).
- **Check:**
  - pyHanko accepts every output as intact, valid and trusted, with coverage ENTIRE_FILE: RSA, ECDSA P-256 (SHA-256 and SHA-384), visible, an existing field, and a second signature (the first stays valid with modification level FORM_FILLING). A B-T file's timestamp is valid and trusted.
  - Flipping one covered byte makes pyHanko report the signature as not intact.
  - qpdf `--check` passes. pdf.js renders the visible appearance and reports the `Sig` field.
  - Test PKI (test only) and a recorded TSA response are in `tests/corpus/sign`; `scripts/validate-signatures.py` and `scripts/test-tsa.py` drive pyHanko in CI.

## D39 — Rendering: Quire output through stock pdf.js
Closes #51; settles the D5 "temporary permissive renderer".
- **Integration point:** after Quire processes a file, the app hands the output bytes to stock pdf.js (`getDocument({ data })`) in pdf.js's own worker. Quire needs to provide nothing beyond valid output bytes. Quire has no renderer API, and pdf.js is not a dependency of the package.
  - Rejected for v1: a custom pdf.js worker that renders from Quire's open document. pdf.js's worker does more than parse: its evaluator turns content streams into operator lists, converts every font for the browser and decodes images. Replacing it means rewriting most of pdf.js against an internal message protocol with no stability promise.
  - **Planned later (owner's call):** a separate rendering worker of Quire's own. The benchmark below is its baseline.
- **Correctness** is already gated. The D19 corpus harness loads every merge, compress and lossy output in pdf.js with `stopAtErrors` and no xref recovery, then compares text and rasters with the source. The nightly tier-C run does the same over 1,000 files.
- **Speed** (quire-bench `render.mjs` and `render-browser.mjs`, Quire 0.6.1, pdf.js 6.5.438, MuPDF 1.28.6, median of 5, from bytes):

  | file | mode | MuPDF | pdf.js, Node | Quire save → pdf.js, Node | pdf.js, Chromium |
  |---|---|---|---|---|---|
  | text-500 (2 MB) | thumbnail p1 @0.25 | 8 ms | 29 ms | 35 ms | 182 ms |
  | text-500 | 20 thumbnails | 40 ms | 268 ms | 293 ms | 499 ms |
  | text-500 | preview p1 @1.5 | 15 ms | 41 ms | 47 ms | 170 ms |
  | text-500-zip (0.3 MB) | 20 thumbnails | 37 ms | 298 ms | 298 ms | 485 ms |
  | scan-100 (52 MB) | thumbnail p1 | 67 ms | 411 ms | 496 ms | 308 ms |
  | scan-100 | 20 thumbnails | 359 ms | 8.2 s | 8.3 s | 3.0 s |
  | scan-100 | preview p1 | 72 ms | 370 ms | 440 ms | 294 ms |

  - pdf.js is 3–8× slower than MuPDF on text and 4–23× on scans. Quire's save adds 0–90 ms. In Chromium each `getDocument` has a fixed cost of about 150 ms (worker start-up and copying the bytes), and a text thumbnail then costs about 17 ms a page against MuPDF's 2 ms. Headless Chromium draws in software, so a real GPU canvas will do somewhat better.
  - Peak memory is 2–3× MuPDF's for pdf.js alone, and higher when Quire's save comes first (scan-100 preview: 406 MB vs 166 MB).
  - D6's speed goals cover merge, split and extract, so this does not block v1. It is the main reason for the planned worker.
- **Guidance for filemite:** open each document once and reuse the `PDFDocumentProxy` for every page. Render thumbnails lazily as they scroll into view, at the size shown. Pass `wasmUrl` (CCITT and JBIG2, see D36) and `standardFontDataUrl`.

## D40 — Save streams its output; merges share input bytes (#53)
- **Writer:** a save first lays out the file. Small parts (object headers, dictionaries, cross-reference data) are built, and stream data is only referenced where it lives: the input buffer, or a recompressed buffer. That gives every offset and the exact total before any byte is written. One emit pass then sends the pieces, in order, to a `Sink` (`begin(total)`, then `write(chunk)`).
  - The second `/ID` hash covers the bytes before the cross-reference data. It is computed during that emit pass with an incremental hasher (`idhash::Hasher`, any split gives the same digest), then written into its fixed-width slot.
  - **Output is byte-identical to before:** 347 corpus and bench files × 6 modes (stream, classic, compress, lossy, incremental, merge) hash the same.
- **API:**
  - `Document::save` still returns a `Vec`, which is now the sink and is reserved exactly.
  - In JS, `save()` allocates the final `Uint8Array` once at the announced size and copies each chunk in from a view of WASM memory. The output no longer exists in WASM and in JS at the same time.
  - New `pdf.saveTo(sink)` streams to a synchronous writer (`fs.writeSync`, an OPFS `FileSystemSyncAccessHandle`), so the output need never sit in memory. A sink's exception comes through unchanged.
  - Rejected:
    - concatenating chunks in JS (two copies again at the end)
    - a resizable `ArrayBuffer` (V8 copies on `transfer` / `transferToFixedLength`; measured)
    - over-allocating to an estimate (wasted memory, or a 2.5× peak when the estimate is short)
- **Merge shares bytes:** `StreamData::Shared` points into another document's source buffer (`Arc`, equality by pointer). A merged document no longer copies every input stream, so merge, split and extract hold the input once.
- **Peak memory, quire-bench `heavy.mjs`** (MB above the process baseline; before = master `a6d9d99`):

  | file | op | before | after | MuPDF |
  |---|---|---|---|---|
  | scan-500 (258 MB) | resave | 788 | 479 | 1,576 |
  | scan-500 | merge | 1,045 | 472 | out of memory |
  | scan-500 | extract | 657 | 261 | 1,599 |
  | scan-500 | compress | 1,046 | 470 | 1,577 |
  | scan-500 | `saveTo` → file | n/a | 262 | n/a |
  | photo-20 (228 MB) | merge | 934 | 469 | out of memory |
  | photo-20 | compress | 1,148 | 477 | 1,107 |
  | scan-100 (52 MB) | merge | 223 | 144 | 851 |
  | scan-100 | `saveTo` → file | n/a | 22 | n/a |

  - Peak is now about input + output, or about input alone with `saveTo`. Times are the same or faster (scan-100 merge 117 → 67 ms).
  - photo-20 split reads 695 MB because the benchmark's repeat loop lets earlier outputs wait for GC. A one-shot probe shows split and merge both at about 239 MB.
- **Left as is:** the input copy into WASM at open (D17: the caller's buffer is untouched), and the recompressed stream data a compress or lossy save holds until it is written.

## D41 — Compress subsets embedded TrueType fonts
Closes #56 for TrueType; amends D22. Written from the OpenType specification and ISO 32000 (9.6–9.10); fontTools used only as a black box.
- **Why TrueType:** in the 1,000-file SafeDocs set, embedded fonts are 195 MB of 1,379 MB, and 92% of that is TrueType. 1,482 programs (53 MB in 224 files) are embedded whole, and split or extract output carries the whole document's subset. CFF (Type1C, CIDFontType0C) is 12 MB and left for later; Type 1 and OpenType/CFF are not touched.
- **Glyph IDs are kept.** Unused glyphs become empty and `loca` is rebuilt, while `cmap`, `hmtx`, `post`, `maxp` and glyph order stay as they are. So content streams, `/Widths`, `/W` and `CIDToGIDMap` need no change, and every drawn glyph is byte-identical.
  - Tables no PDF renderer reads are dropped: DSIG, GSUB, GPOS, GDEF, BASE, JSTF, MATH, kern, kerx, hdmx, VDMX, LTSH, PCLT, morx, mort, feat, trak, FFTM.
  - Checksums and `head.checkSumAdjustment` are recomputed.
  - The result is used only when smaller.
  - Rejected: renumbering glyphs (the `subsetter` crate's model). It would mean rewriting cmaps, `/Widths` and text, which is much riskier for a few more KB.
- **Which glyphs:**
  - **Where text is found:** every stream that can show text is walked, with the current font tracked across `q`/`Q`, `gs` (`/Font`) and into forms. That covers page contents, form XObjects, annotation appearances (every state), tiling patterns, soft-mask groups and Type 3 glyph procedures.
  - **Type 0 fonts:** `Identity-H`/`-V`, CIDs through an identity or stream `CIDToGIDMap`.
  - **Simple fonts:** each code maps to the union of every lookup a viewer might use. An extra kept glyph costs bytes; a missing one breaks text.
    - The code itself: as a glyph ID, in `cmap` (3,0) including the 0xF000/0xF100/0xF200 ranges, and in (1,0).
    - The code's Unicode under WinAnsi, MacRoman and Standard: in (3,1), (3,10) and every platform-0 subtable; the MacRoman code of that Unicode in (1,0) and (3,0); and its standard glyph names in `post`.
    - A `/Differences` name adds its Unicode (Adobe Glyph List, `uniXXXX`) and its `post` glyph.
- **Left alone when anything is uncertain:**
  - **Fonts:**
    - A font in the AcroForm `/DR`, since field edits may need any glyph.
    - A font in the resources of a stream that fails to decode or lex.
    - Other encodings or CMaps.
    - A `/Differences` name with no glyph.
  - **Programs:**
    - A program also used by a font dictionary not seen in walked resources, or by an inline font dictionary.
    - Programs whose tables are inconsistent: `cmap` subtables past their table end, or short `hhea`/`hmtx`/`vmtx`/`maxp`. A rebuilt font would change the bytes a viewer reads past such a table.
- **Names are not changed.** The ticket and ISO 32000 9.6.4 call for a subset tag, but pdf.js groups extracted text by font name. Re-tagging changed the extracted text items of 170 of 460 changed tier-C files, and adding a tag to untagged fonts changed 10 of 10 tested. Rendering was identical either way. Viewers always prefer the embedded program, so a kept name costs nothing.
- **API:** opt-in with `compress` (`SaveOptions.subset_fonts`; JS `subsetFonts`, also on one-shot `compress`). Plain and incremental saves never change fonts.
  - **Default off (v0.11).** Shipped on by default in v0.9 and v0.10; the content-stream walk was most of the compress time gap with MuPDF (#85), while most files gain nothing (352 of 997 tier-C files got smaller). It pays off mostly after a split or extraction, where fonts keep glyphs no remaining page draws, so callers who want it pass `subset_fonts: true` / `subsetFonts: true`.
- **Results:**
  - **Tier C (997 files):** compress output 1,256.2 → 1,193.8 MB, 62.4 MB or 5.0% smaller, with 352 files smaller (e.g. 3.26 MB → 474 KB, 1.24 MB → 236 KB).
  - **Fixtures:** fonts-truetype-simple 30.6 → 12.2 KB, -type0 30.7 → 9.3 KB.
- **Checks:**
  - **fontTools** (`scripts/check-subset-fonts.py`) loads every subset program from tier C (2,753 before the thresholds, 1,949 after). Glyph order, `cmap` and `hmtx` match the original and every kept glyph's outline is identical. The ones that fail to load (37, then 27) fail the same way in the original (over-long `hmtx`); those tables are carried byte for byte.
  - **pdf.js:** all changed tier-C files (460 before the cost thresholds, 352 after) render identically with and without subsetting, pixel for pixel, with identical extracted text (up to 30 pages each at 0.75 scale, one process per file).
    - This check found two gaps, both fixed with regression cases. A Type 0 font with an *inline* CIDFont shared its program with a simple font and was not counted. Some fonts reach glyphs only through a platform-0 or MacRoman (1,0) lookup.
    - A deep reference scan now blocks any program referenced from an object not accounted for.
    - Rendering many documents in one pdf.js process gave occasional false differences (font-name collisions in the canvas backend), hence one process per file.
  - **Corpus gate:** passes on the five new fixtures (simple, Type 0 with a composite glyph, `/Differences`, AcroForm `/DR`, and a program shared with an inline CIDFont), including raster and text diffs.
- **Cost control.** The first version made compress 3× slower per file on tier C (0000849: 3.3 s → 20.3 s). Now:
  - Candidate programs are found before any content is walked, and a file with none returns at once.
  - A program that could not lose 2 KB and 5% even with every glyph unused is not a candidate (already-tight subsets; one file embeds the same 369 KB program 457 times with a 196-byte `glyf`).
  - Streams whose resources cannot reach a candidate font are neither decoded nor lexed; their forms are still walked.
  - A dedicated content scanner skips numbers and keeps strings as slices. Output is byte-identical to the general lexer's on all 997 tier-C files.
  - A program is rebuilt only when the glyph and table bytes it loses reach that threshold. It is deflated once at level 6, which compress keeps as already well compressed, and used only when smaller than the stream as stored.
- **Benchmark, quire-bench `compress.mjs`** (lossless, against MuPDF 1.28.6 `garbage=deduplicate,compress,objstms`):

  | corpus | Quire / MuPDF size, total | geomean | Quire / MuPDF time, geomean |
  |---|---|---|---|
  | tiers A+B, without subsetting | 1.000 | 0.961 | 1.00 |
  | tiers A+B, with subsetting | **0.998** | **0.915** | 1.12 |
  | tier C, without subsetting | 0.973 | 0.939 | 1.34 |
  | tier C, with subsetting | **0.941** | **0.785** | 2.72 |

  - Tier C total compress time: Quire 29.9 s without subsetting, 43.0 s with it; MuPDF 40.7 s.
  - The geomean ratio is driven by small files, where the font scan is a fixed cost next to a fast save.
  - In single-process benchmark runs, MuPDF sometimes fails to reopen outputs late in the run, in both modes. A fresh MuPDF process reopens every subset output (996 of 997; the other has no pages in the original either).
- **Size:** +83 KB raw WASM (1,087 KB).

## D42 — Organize: rotate and delete pages in place (#45)
- **API:** `pdf.rotate(pages, degrees)` and `pdf.deletePages(pages)` on the handle; core `Document::rotate_pages` and `Document::delete_pages` (0-based indices). `pages` is a `PageSelection`, 1-based like merge's (`"1,3-5"` or `[1, 3]`). Reordering stays with merge's page selection.
- **In place, not a rebuild.** Both are ordinary overlay edits, like fill and annotate. Later edits, a full save and an incremental save or signature (D29, D38) all see them, and the original bytes stay the prefix of an incremental save. Building a new document through merge would have lost the original bytes, so `sign()` and incremental save would no longer work on the handle.
- **Rotate:** `degrees` must be a multiple of 90; negative turns counter-clockwise. The turn adds to the page's current rotation, inherited or not, and the result (0, 90, 180 or 270) is written on the page itself. An off-grid `/Rotate` (invalid, §7.7.3.3) is read as the multiple of 90 below it. A page listed twice turns once.
- **Delete:**
  - At least one page must remain.
  - The kept pages get a new balanced page tree (merge's builder), and inherited attributes are copied onto each kept page, since the old intermediate nodes become unreachable and drop out of the save (D15).
  - Each deleted page object becomes null. References to it from outline entries, links, named destinations or structure elements then resolve to null: a destination that goes nowhere, which viewers ignore. A form field whose only widget was on a deleted page keeps its value but has no visible widget.
  - Content used only by deleted pages drops out of the next save.
- **Checked on:** every unencrypted file with 2+ pages among the 1,284 corpus files, 28 books and 9 tax forms (797 files): rotate the first and last pages, delete a middle one, save and reopen. All page counts are correct, and `qpdf --check` reports no errors. The same 7 files warn with or without the edits (problems already in the source files).

## D43 — Lossy compress on a worker pool (#54)
- **Option B of #54:** a pool of Web Workers (worker_threads in Node), each running the normal wasm build. Shared-memory threads (`wasm-bindgen-rayon`) were rejected: they need cross-origin isolation (COOP/COEP) on every page that loads Quire, a nightly toolchain, and a second wasm build.
- **Engine split (D23):** per image, `prepare` (needs the document: colour spaces, palettes, limits, Flate decoding) makes a self-contained job; `run` (pure: JPEG decode, palette expansion, downsampling, JPEG or CCITT G4 encode) makes an outcome; `finish` writes the new dictionary. A plain lossy save runs the three in sequence, so pooled and single-threaded saves give the same bytes.
- **API:**
  - Core: `Document::image_jobs`, `run_image_job` (bytes in, bytes out), `Document::save_with_images` / `save_to_with_images`.
  - JS: `pdf.saveAsync({ ...saveOptions, workers })` and one-shot `compressAsync`. `workers` defaults to the core count, capped at 8. With 1 worker, without `images`, or where workers cannot start, jobs run on the calling thread (same bytes). The sync API is unchanged (D9).
  - While jobs are pending the job set holds the document, so edits to that `Pdf` throw until the promise settles; the jobs describe its images as they were.
- **Wire format:** jobs and outcomes cross into workers as a small versioned binary encoding. Malformed bytes decode to "keep the image", never to a misread.
- **Repaired files** (page tree recovered by scanning, or placeholder pages) save through a rebuilt page tree with new object numbers, so `image_jobs` returns none for them and they recompress single-threaded.
- **Checked:**
  - Byte-identical on 1,287 files (corpus, 28 books, 9 tax forms; 10,456 image jobs): the refactored single-threaded save matches the code before it, and the job path matches the single-threaded save.
  - JS: `saveAsync` with 1, 3 and 8 workers equals `save`.
- **Speed (wasm in Node, 8 cores of which 4 are performance cores), `images: true` with `compress`:**

  | file | images | save | 2 workers | 4 workers | 8 workers |
  |---|---|---|---|---|---|
  | tier-C 0000849 | 1,478 | 6.80 s | 4.33 s | 3.13 s | **2.77 s (2.5×)** |
  | tier-C 0000826 | 226 | 1.15 s | 0.82 s | 0.71 s | 0.69 s (1.7×) |
  | tier-C 0000328 | 1,013 | 0.27 s | 0.22 s | 0.16 s | 0.15 s (1.8×) |
  | tier-C 0000333 | 9 (huge) | 0.88 s | 0.82 s | 0.78 s | 0.77 s (1.1×) |

  - The rest is serial. For 0000849 it is mostly the final save's lossless compress of the other streams (about 1 s natively). For 0000333 it is preparing the jobs, which inflates its large Flate images on the main thread.
  - Moving Flate decoding into the job would help files like 0000333, but it would bypass the document-wide decode budget and decode warnings, so it is left for later.
- **Size:** 1.32 MB raw wasm (+20 KB), plus `worker.js`.

## D44 — v1.0.0: the v1 scope is complete (#45)
- **Scope (D5) shipped:** merge, split, extract and organize (rotate, delete); images to PDF; fill, flatten and annotate; incremental save and signing (PAdES B-B, B-T); decryption; lossless and lossy compress, including font subsetting (opt-in, D41) and a worker pool (D43); rendering through stock pdf.js (D39).
- **D6 scorecard:** passes on every criterion at 0.12.0 (quire-bench `results/D6-quire-0.12.0.md`). On tiers A + B: merge / split / extract take 0.25× / 0.77× / 0.59× of MuPDF's time, real files 0.59×, lossless compress 0.90× at the same size. Valid output on damaged files is 1,068 vs 837. Quire also completes the large scans that MuPDF runs out of memory on.
- **Full corpus, run one chunk per process** (quire-bench #11, tiers A + B + C): merge-with-self takes 1.04× MuPDF's time, and lossless compress is 0.946× MuPDF's size at 1.35× its time. Tier C is not part of the D6 gate. It is where speed work after v1 should look.
- **Stability:** from 1.0.0 the JS API (D9) and the `quire-pdf` public API follow semver. Breaking changes need a major version.
- **Not in v1:** redaction (D5: v1.1), a rendering worker (#79), re-encrypting on save, CFF/Type 1 subsetting, content-stream rewriting, the C ABI and Python bindings (D11). The package license is still open (below).

## D45 — Scope after v1: a full MuPDF replacement (#147)
Decided 2026-11-16. Amends D5 and D39; supersedes the filemite-subset map #111.
- **Goal:** a library that can replace MuPDF directly, not only filemite's ten tools.
- **Rendering:** Quire gets its own renderer (umbrella #79, design in #112). This replaces D39's "stock pdf.js" for rendering. pdf.js and MuPDF stay black-box references in the render gate (#124), never dependencies (D7).
- **Input formats:** PDF, plus CBZ and single or multi-frame image files opened as documents (#143).
- **Output formats:** PDF, PNG, JPEG, SVG and text (plain, HTML, JSON) (#123, #127, #144).
- **Out of scope:** XPS, EPUB, FB2, MOBI, OCR, HTML layout, printer outputs (PCL, PWG, PostScript), and executing PDF JavaScript (calculation order is honoured, scripts are not run; #137).
- **Order:** the content-stream parser and rewriter (#93) comes first: redaction, the render interpreter (#113), cleaning (#141) and vector trimming (#108) all build on it. Redaction still closes D5's v1.1 item.

## D46 — Content-stream parser and rewriter (#93)
- **Module:** `quire_pdf::content`. `parse` turns content bytes into `Vec<Op>` (operator plus operands, or an inline image with its dictionary and raw data), and `write` turns them back into bytes. `StateTracker` follows the graphics state (CTM, line style, colours, a conservative clip box) and the text state (Tf, Tc, Tw, Tz, TL, Tr, Ts, Tm and Tlm). `walk_page` runs the tracker over a page, recurses into form XObjects (cycle-guarded, at most 12 deep, clipped to `/BBox`) and applies ExtGState line and font entries. `Document::page_ops` and `set_page_ops` read and replace a page's content.
- **Lenient (D14):** junk and stray `]` or `>>` are kept as operators, trailing operands become an operation with an empty operator, unbalanced `q`/`Q` are written back as they were (the tracker ignores an extra `Q`). An inline image ends at its computed length when the image is unfiltered or has `/L`; otherwise it ends at the first whitespace-`EI`-delimiter followed by text that looks like content.
- **Fail safe:** a content stream that can't be decoded makes `page_ops` and `walk_page` return an error rather than empty content, so no rewrite can drop what it couldn't read. A form that can't be decoded is skipped by the walk.
- **Text advance:** showing text doesn't move Tm in the tracker, because glyph widths need the font (#94). Callers call `advance_text`.
- **Filters:** ASCIIHexDecode, ASCII85Decode, RunLengthDecode and LZWDecode (with predictors and `/EarlyChange`) are now decoded, written from §7.4 (D8: build). Image codecs are still `Unsupported` in `filters::decode`.
- **Gate:** `tests/harness/content.mjs` saves each tier-A and tier-B file twice, once as is and once with every page parsed and written back, then compares pdf.js text and pixels (threshold 0). Result: 248 pass, 0 fail, 32 skipped (files Quire or pdf.js can't open, or that have no pages). Tier C runs with `--tier c`. Cargo tests cover parse → write → parse on every tier-A page plus a random token soup, and there is a `content` fuzz target.

## D47 — Glyph geometry: font metrics and encodings (#94)
- **Module:** `quire_pdf::font`. `Font::load` reads a font dictionary into what geometry needs: how a string splits into codes, each code's advance, the glyph's vertical extent and the font matrix. `font::show` turns a `Tj`, `TJ`, `'` or `"` into `GlyphBox`es in page space and advances the text matrix (§9.4.4). Each box has a quad, a bounding box, the baseline origin, the pen position after the glyph, the code, and its source (which operand or `TJ` element, and which bytes), so redaction can split strings (#95). `walk_page` now passes each operation as a `Visit` with its glyphs and font, keeping Tm correct across operations and forms.
- **Simple fonts:** `/Widths` from `/FirstChar`, with `/MissingWidth` for other codes. Without `/Widths`, standard-14 metrics are used through `/Encoding` (Standard, WinAnsi or MacRoman base, plus `/Differences`). Symbol and ZapfDingbats use their built-in encodings. Subset tags and the metric-compatible aliases (Arial, Times New Roman, Courier New, with style suffixes) map to the standard fonts.
- **Composite fonts:** `/W` and `/DW`, `/W2` and `/DW2` (default `[880 -1000]`, `vx = w0/2`), Identity-H/V, and embedded CMaps (`codespacerange` for code lengths, `cidrange`/`cidchar`/`notdef*`, `WMode`, `usecmap` of Identity). The CMap parser reuses the content tokenizer (D46).
- **Type 3:** `/Widths` in glyph space through `/FontMatrix`, extent from `/FontBBox`.
- **Text state:** advance is `(w0·Tfs + Tc + Tw) · Th` horizontally and `w1·Tfs + Tc + Tw` vertically. Tw applies only to a single-byte code 32. `TJ` numbers move by `-n/1000 · Tfs` (times Th horizontally). Ts raises the box. A negative Tfs mirrors the glyphs and runs the pen backwards.
- **Extent:** descriptor `/Ascent` and `/Descent`, else `/FontBBox`, else standard-14 ascender and descender. Vertical boxes are offset by the position vector v.
- **Never fails, flags guesses:** `Font::approximate` is set for guessed widths (no `/Widths` and no standard match, or a loose name such as `Times-Italics`), unbundled predefined CMaps (read as 2 bytes with CID = code until #125 brings the CMap data), missing extents and broken dictionaries. A font that's missing or unreadable falls back to approximate Helvetica, so shown text always gets boxes. An ExtGState `/Font` entry sets the font too.
- **Data:** `std14.rs` is generated by `scripts/gen-std14.py` from Adobe's Core14 AFMs (notice in `THIRD_PARTY_NOTICES`).
- **Gate:** `tests/harness/glyphs.mjs` checks that every pdf.js text item starts at one of Quire's glyph origins and ends at one of its pen positions, within max(0.5 pt, 5% of the size). On tiers A and B: 36,267 of 36,271 items on 244 files (99.99%), with no misses outside three reviewed exclusions:
  - NegativeFontSize: viewers disagree, and Quire's negative run mirrors its positive one.
  - UnknownFilter-Linearized: pdf.js loses the font, while Quire's rebuild scan finds its real `/Widths`.
  - bad34: Quire reads the page as null, an xref recovery gap and not geometry.

  Pages with approximate or vertical fonts are reported but don't gate. An item may end at a glyph's far edge, at the pen after it, or at the next origin: pdf.js leaves out the trailing Tc/Tw, and a following `TJ` number can cancel Tc.
- **Tier C (`--tier c`, nightly, not a gate):** 1,420,025 of 1,423,517 items on 996 files (99.75%). Misses are in 35 files. Every one traced (five files) is pdf.js departing from the PDF while Quire follows it:
  - in a form XObject, pdf.js uses the page's font of the same name instead of the form's own `/Resources` (§8.10.1);
  - pdf.js takes widths from the embedded font program instead of `/Widths`, `/W` or the default `/DW 1000` (§9.7.4.3).

  Where `/W` is missing, Quire's spec width is the wider one, which is the safe side for redaction. Items ending in whitespace (pdf.js-inserted spaces) check only their start. Item ends allow half the font size of drift across the line, because pdf.js merges raised glyphs into baseline items.

## D48 — Redact text under a rectangle (#95)
- **What:** `redact::redact_text` (and `Document::redact_page_text`) drops every glyph whose box (D47) overlaps a redaction rect, including boxes that only touch it, from the page's own content. Each shown string is split and every removed glyph's advance (width × size + Tc, + Tw for a single-byte space) becomes a `TJ` number, so the rest of the line keeps its position. `'` and `"` become `T*` (after `Tw`/`Tc` for `"`) followed by `TJ`. The removed bytes are gone from the output. A `BDC` span that held removed text loses `/ActualText`, `/Alt` and `/E`; a named property list is inlined as a stripped copy. A page with nothing to remove isn't rewritten.
- **Not yet:** text inside form XObjects and annotation or widget appearances (#98).
- **Benchmark (black box, D7; MuPDF 1.28.6 via PyMuPDF, run outside this repo per D18):** text-only redaction of a 40–60% height band on every page of tiers A and B (239 unencrypted files), counted with one extractor on the original and both outputs. Times are open + redact + save, best of 3.

  | | Quire | MuPDF |
  |---|---|---|
  | files processed | 235 | 228 |
  | total time (227 shared files) | 482 ms | 1066 ms |
  | median per file | 0.09 ms | 1.39 ms |
  | text left in the band (files / chars) | 5 / 97 | 2 / 92 |
  | text lost or moved outside the band (files / chars) | 2 / 11 | 5 / 286 |

  - Quire's leaks are text in form XObjects (DefaultRGBColourSpaces ×2, ocg_map_test, GeoTopo) and form fields (form-bad-fields-array, where MuPDF leaks the same 7 chars). All of them are #98 scope.
  - Quire's losses are bad34 (xref recovery gap, see D47) and PatternTextInsideText (MuPDF loses the same 5 chars).
  - MuPDF's worst files are test_fontArialNotEmbedded (85 left, 185 lost), NegativeFontSize (70 lost) and cropped-rotated-scaled (25 lost).
  - Quire fails on two files whose page content it can't decode (it won't drop content it can't read). MuPDF is faster only on GeoTopo (283 vs 317 ms).

## D49 — Redact image pixels under a rectangle (#96)
- **What:** `redact::redact_images` maps each rect through the inverse of an image's matrix to a pixel region and paints it, for image XObjects and inline images in the page's own content. The bounding box of the mapped rect is used, so a rotated or skewed image is painted on the safe side.
- **Paint:** black for Gray/RGB/CMYK (Cal and ICC-based count by `/N`), mapped through `/Decode`. For Indexed it's the darkest palette entry. Image masks are left unpainted. A soft mask is painted opaque over the same region, scaled to its own size, so the black shows.
- **Copy, not edit:** the painted image is a new object drawn under a fresh `/QRedactN` name, and the page gets its own `/Resources` copy. Other pages and other draws of the same image keep the original. (*Until D116 the original also stayed in the page's own resources, so its unredacted data was saved.*) `/Alternates` and `/OPI` are dropped from the copy.
- **Encoding:** Flate, LZW, RunLength and ASCII data (1–16 bpc) is decoded, painted and written raw, then Flate encoded on save. DCT data, alone or behind other filters, is decoded and re-encoded as plain `DCTDecode` at quality 92. A DCT `ColorTransform` override is refused.
- **Fail safe:** an image drawn under a rect is removed whole if it can't be painted exactly. That covered CCITT, JBIG2 and JPX data until the decoders existed (#118; *painted since D115*), unknown filters, JPEG whose size disagrees with `/Width`/`/Height` or that won't decode, Lab/Separation/DeviceN, external `/F` data, a stencil `/Mask`, a `/Matte` soft mask, and a colour key that would make the paint transparent.
- **Not yet:** images inside form XObjects, patterns and annotation appearances (#98).
- **Benchmark (black box, D7; MuPDF 1.28.6 `apply_redactions(images=PIXELS)` via PyMuPDF, outside this repo per D18):** the 34 tier-A/B files with an image under a 40–60% height band on any page, images only. Times are open + redact + save, best of 3. Pages were rendered with MuPDF and compared with the original.
  - Both tools process all 34. Quire totals 397 ms against MuPDF's 1242 ms; MuPDF is faster on 6, mostly large JPEG and Flate images that Quire re-encodes.
  - Quire paints 51 images and removes 13. Every removal is CCITT, JPX, an unknown filter (MuPDF removes it too), a JPEG with a wrong `/Height`, or a corrupt JPEG.
  - The painted regions match MuPDF's. MuPDF fills them with white or the annotation's colour, Quire with black.
  - MuPDF leaves the band of scan-bad unredacted (no pixel changes); Quire paints it.
  - Outside the band, both change at most about 2% of pixels on normal pages. Quire's changes come from JPEG re-encoding (scan-bad 0.9%), and MuPDF's from colour conversion. MuPDF also rewrites some 8-bit gray images as 1-bit (imagemagick set).

## D50 — Remove line art touching a rectangle (#97)
- **What:** `redact::redact_line_art` removes each path-painting op (`S s f F f* B B* b b*`) whose path bounds touch a rect, along with the construction ops that built that path. The bounds include Bézier control points. For stroking ops they also include half the line width, mapped through the CTM and multiplied by √2 to cover square caps and bevel joins. Long miter spikes aren't covered, which is a known approximation. A path that also sets a clip (`W`/`W*`) keeps its construction and the clip, and is painted with `n` instead, so later content is clipped as before.
- **Shadings:** an `sh` is bounded by the current clip, narrowed by the shading's `/BBox`. With neither it covers the whole page, so it touches every rect and is removed.
- `walk_page`'s `Visit` now carries `path`, the bounds of the path under construction.
- **Not yet:** form XObjects, patterns and annotation appearances (#98).
- **Benchmark (black box, D7; MuPDF 1.28.6 `apply_redactions(graphics=REMOVE_IF_TOUCHED)` via PyMuPDF, outside this repo per D18):** the 34 tier-A/B files with vector drawings under a 40–60% height band, line art only. Pages were rendered with MuPDF and compared.
  - Both tools process all 34. Quire takes 270 ms in total against MuPDF's 454 ms, and MuPDF is faster on none.
  - On 24 files the two outputs render identically, inside and outside the band.
  - ColorBurn, ColorDodge, GeoTopo and ocg_map_test: Quire keeps paths that are inside form XObjects (#98).
  - LineCap-Degenerate: MuPDF removes table borders well outside the band.
  - CompactedPDFSyntaxTest: MuPDF drops the squares' transparency and removes one that doesn't touch the band.
  - OverlappingGlyphClipping: MuPDF thins the strokes it keeps.
  - TextClippingModeChanges: the two differ on fills clipped by text.

## D51 — Whole-page redaction: forms, annotations, black boxes (#98)
- **What:** `redact::redact_page` (and `Document::redact_page`) runs the text, image and line-art passes (D48–D50) over the page's content. It then recurses into every form XObject a rect touches: the form's `/BBox` under its matrix, within the clip, or any form with no bounds. A touched form is redacted as a copy: a new object, unfiltered (Flate on save), with its own direct `/Resources`, drawn under a fresh `/QRedactN` name. Other pages and other draws keep the original. A form that can't be redacted safely (undecodable content, deeper than `MAX_FORM_DEPTH`, a cycle) is dropped from the stream that draws it.
- **Passes per stream:** the three passes now run on a `Target` (ops, owned resources, starting state), so a page and a form are handled alike. `content::walk_ops` walks any stream from a given state.
- **Annotations:** every annotation whose `/Rect` touches a rect is removed, along with its popup (by `/Popup` or `/Parent`). That includes links and widgets. Removed widgets' fields leave the field tree through `prune_fields` (parents left empty go too, D-flatten) and leave `/AcroForm /CO`, so their values aren't written.
- **Black boxes:** after the content, open `q` levels and a text object are closed, then `q r g b rg <rects> re f Q` is drawn. `RedactOptions { fill: None }` skips the boxes.
- **Benchmark (black box, D7; MuPDF 1.28.6 `apply_redactions()` with text, image pixels and line art via PyMuPDF, outside this repo per D18):** the same 239-file band test as D48, both tools with no fill.
  - Quire now leaves no text in the band, down from 97 chars on 5 files with page content only. MuPDF leaves 92 chars on 2 files.
  - Text lost outside the band: Quire 12 chars on 3 files (bad34, PatternTextInsideText, and one char of a widget that reaches past the band), MuPDF 286 chars on 5 files.
  - Quire takes 777 ms in total against MuPDF's 1801 ms on 227 shared files; MuPDF is faster on 11.
  - qpdf `--check` finds no new errors in any of Quire's 235 outputs.

## D52 — Redaction API and corpus gate (#99)
- **API:** Rust `Document::redact(page, &[Rect])` and `redact_with(page, rects, &RedactOptions)`. JS `pdf.redact(page, rects, { fill })` returns a `RedactionReport`. Pages are 0-based, like `addAnnotation`. `fill` is the box colour; it defaults to black, and `null` draws no box. `Rect` and `RedactOptions`/`Redaction` are re-exported at the crate root. `redact_page` (D51) stays for rects in default user space.
- **Coordinates:** displayed-page coordinates, as a viewer shows the page at scale 1 (a pdf.js viewport). Units are points, the origin is the top-left of the visible area (CropBox within MediaBox) after `/Rotate`, y points down, and everything is scaled by `/UserUnit`. `redact::DisplayFrame` maps between this and default user space (`of`, `size`, `to_user`, `to_display`). filemite's boxes weren't available to check against; this matches what pdf.js reports. A file with `/UserUnit 10` (LineCap-Degenerate) showed that the unit must be included.
- **Gate:** `tests/harness/redact.mjs`, in CI after the corpus gate. On every tier-A/B file, `examples/redact_file.rs` redacts a band across 40–60% of each displayed page with black boxes. Checks:
  - No text is left in the band. This is checked twice: pdf.js text items whose centre is inside the band, and Quire's glyph boxes over the saved output's decoded content and forms.
  - qpdf `--check` finds no error the plain save doesn't have.
  - Outside the band, pixels are unchanged (pixelmatch threshold 0.1, at most 0.5% of pixels). This is checked on pages where only glyphs were removed or pixels painted; the compared rows leave out the glyphs that overlap the band, since those go whole. MuPDF removes the same glyphs (checked on Dialect-ContentStreams, whose heading's ascent reaches into the band). Pages with whole paths, images, forms or annotations removed are counted, not gated: that removal reaches outside the band by design (D50, D51).
- **Result:** 248 files pass, 0 fail. 32 are skipped: 29 need a password (the example passes none), 2 have a non-dictionary page and 1 has page content in an unknown filter, which Quire refuses to redact rather than drop. Pixels are gated on 1,001 pages; 164 pages have whole-object removals.

## D53 — Place an image on a page (#100)
- **What:** `Document::place_image(page, bytes, rect, &ImageStamp)` and JS `pdf.placeImage(page, bytes, rect, { fit, mode, opacity })` place a JPEG or PNG for filemite's ImageMark and visible signature pictures. Decoding is the images → PDF path (D27): JPEG passes through, PNG alpha becomes an `/SMask`, EXIF orientation is applied.
- **Coordinates:** `rect` is in displayed-page coordinates, like `redact` (D52). The unit square is mapped so the picture shows upright on any `/Rotate` and `/UserUnit`, then the EXIF orientation is applied inside it. `fit: contain` (default) keeps the aspect ratio, using the image's dpi, and centres it; `fill` stretches it.
- **Modes:** `content` (default) draws `q [gs] cm /QImN Do Q` at the end of the page content, after closing any open `q`/`BT` (`content::closers`) and wrapping the content in `q … Q` (D123). The page gets direct `/Resources` with the image and, for opacity below 1, an ExtGState with `/ca /CA`. `annotation` adds a printable `/Stamp` (`/F 4`) whose `/N` appearance draws the image, with `/CA` for opacity; the page content is untouched. filemite draws its overlays into content (#101), so content is the default; whether annotations are acceptable there remains #101's decision.
- **Check:** unit tests cover PNG with alpha, contain fit and closing an unbalanced `q`, the 90° matrix, the stamp's appearance and `Rect`, and bad input. JS binding tests cover both modes. Placements on 0/90/180/270° pages rendered upright in MuPDF.

## D54 — Document metadata: Info and XMP (#128)
- **What:** `Document::metadata()` and `set_metadata(&Metadata)`; JS `pdf.metadata` get/set. Fields: title, author, subject, keywords, creator, producer, creation and modification dates.
- **Read:** `/Info` first; a field `/Info` lacks is taken from the catalog's XMP packet (`dc:title`, `dc:creator`, `dc:description`, `pdf:Keywords`, `xmp:CreatorTool`, `pdf:Producer`, `xmp:CreateDate`, `xmp:ModifyDate`). Empty values count as absent.
- **Write replaces:** every `Some` field is set and every `None` removed. Other `/Info` keys (custom ones, `/Trapped`) are kept. In JS, fields left out are removed, so changing one is `pdf.metadata = { ...pdf.metadata, title }`.
- **XMP sync:** when the document already has a readable UTF-8 packet, the managed properties (element or attribute form) and `xmp:MetadataDate` are removed and one new `rdf:Description` with the current values is inserted before `</rdf:RDF>`, reusing the packet's `rdf:about`. Everything else (PDF/A identification, other schemas, padding) is kept. No packet is created where none existed. A packet without `</rdf:RDF>` is replaced by a fresh one; one that isn't UTF-8 is left alone. Prefixes are matched as written (`dc:`, `pdf:`, `xmp:`), which is how the files we've seen write them.
- **Dates:** ISO 8601 on the API (`2024-05-01T10:20:30+02:00`, `Z`, trailing parts optional, fractional seconds dropped); stored as PDF dates (`D:20240501102030+02'00'`). An unparseable stored date is returned as written; an unparseable date to set is an `InvalidArgument`.
- **Not automatic:** saving does not touch `/ModDate` or `/Producer`; callers set them.
- **Text strings:** a UTF-16LE string with an `FF FE` mark is decoded too (not allowed by ISO 32000, but written by some tools and accepted by MuPDF).
- **Benchmark (black box, D7; MuPDF 1.28.6 via PyMuPDF, outside this repo per D18):** every corpus file (281: generated plus tier B). Read = open + read metadata; write = open + set title, author and ModDate + full save. Best of 3.

  | | Quire | MuPDF |
  |---|---|---|
  | Read OK | 251 | 250 |
  | Write OK | 251 | 242 |
  | Read time, total (250 shared) | 16 ms | 145 ms |
  | Write + save time, total (242 shared) | 159 ms | 597 ms |
  | XMP packets updated (45 writable) | 45 | 0 |
  | PDF/A `pdfaid` kept (7) | 7 | 7 |

  - Read values agree on 240 of 250 files (239 before the UTF-16LE fix, utf16LE-test). 8 of the other 10 are PDF 2.0 files with metadata only in XMP: Quire reads it there, MuPDF returns nothing. Two more (UnknownFilter-xrefstm, wrong-references) have an `/Info` MuPDF can't reach.
  - Quire's 251 outputs read back correctly in MuPDF. Quire reads 236 of MuPDF's 242 outputs correctly; on the other 6 (bad25, bad26, bad27, bad32, bad34, bad-xref-entry), MuPDF's save left out `/Info`.
  - MuPDF fails to save 9 files Quire saves (5 with zero pages after its repair, 3 with unknown filters or a null `/Metadata` it rejects, and a damaged encrypted file it won't open). MuPDF is faster on 9 reads and 1 write.
  - MuPDF doesn't update XMP, so 30 of its outputs keep the old `dc:title` next to the new `/Title`.
  - MuPDF's one faster write, base64image (13 vs 56 ms), is a trade-off: the file has about 2 MB of unfiltered stream data, which Quire's full save Flate-encodes (1.78 MB out) and MuPDF copies (2.27 MB). An incremental save of the same edit takes 2.2 ms and touches only `/Info` and the XMP stream, so it is the mode to use for metadata-only edits. Its 9 faster reads are each under 0.25 ms apart.

## D55 — Page geometry (#110)
- **What:** `Document::page_info(i)` returns a `PageInfo`; JS `pdf.pageInfo(i)` (0-based, like `redact` and `addAnnotation`) returns `{ mediaBox, cropBox, bleedBox, trimBox, artBox, rotate, userUnit, width, height }`. filemite gets page sizes for previews and overlay coordinates without a renderer.
- **Boxes (ISO 32000-1 §14.11.2):** in default user space, normalised so x0 ≤ x1 and y0 ≤ y1. A box is exactly four numbers, each possibly an indirect reference, with positive area; anything else is ignored, as pdf.js does. A missing or unusable `/MediaBox` reads as US Letter. The crop, bleed, trim and art boxes are clipped to the media box. The crop box defaults to the media box, and the other three default to the crop box, as does any box whose clipped area is empty.
- **Rotation and size:** `rotate` is the inherited `/Rotate` normalised to 0/90/180/270. A whole-number real (`90.0`) counts; off-grid values read as 0, as in pdf.js. `width`/`height` are the frame `redact` and `placeImage` measure in (`DisplayFrame`, D52): crop box after rotation, times `/UserUnit`, as pdf.js shows it at scale 1. The zero-area crop box, indirect box numbers and real `/Rotate` rules were added to `DisplayFrame` itself, so redaction and image placement get them too; the redaction gate is unchanged (248 pass, 0 fail).
- **Check:** unit tests cover defaults, inheritance from the parent node, clipping, a box outside the media box, negative and real rotation, malformed and indirect boxes, and `/UserUnit`. A JS binding test covers the same, plus a size change after `rotate`.
- **Comparison (black box, D7; pdf.js from the harness, MuPDF 1.28.6 via PyMuPDF outside this repo per D18):**
  - Corpus (generated plus tier B, 280 files): Quire reads 251, MuPDF 243 (the other 8 have no pages after MuPDF's repair, or it won't open them). On the 1,099 pages of the 242 files where both find the same page count, all five boxes, rotation and size agree on every page. The corpus has few interesting pages (4 crop boxes, 7 rotated, 2 with `/UserUnit`, no bleed/trim/art), so 44 generated edge cases were run as well.
  - Edge cases: Quire matches pdf.js on all 44 (rotation, displayed size and crop box). It differs from MuPDF on 10, each a MuPDF quirk Quire doesn't copy: MuPDF reports boxes unclipped (crop/bleed/trim beyond the media box), falls back to Letter rather than the media box for a crop box outside the media box or with no area, reads a 3-number box, swaps width and height for `/Rotate 45` while reporting rotation 0, and applies `/UserUnit 0` and `-2` (sizes 0×0 and 600×800).
  - One file, xref-compressed-in-compressed, has a page tree that lists one kid twice: Quire skips the repeat (29 pages), MuPDF and qpdf copy it (30). That is page-tree recovery, not geometry, and is unchanged here.
- **Benchmark (same 243 files, 1,128 pages, best of 3; Quire WASM in Node 22, MuPDF native through Python):**

  | | Quire | MuPDF |
  |---|---|---|
  | Open + geometry of every page, total | 48 ms | 318 ms |
  | Geometry only (document already open), total | 10.6 ms | 162 ms |
  | Geometry per page | 9.4 µs | 144 µs |
  | Median file, open + geometry | 26 µs | 257 µs |

  - MuPDF is faster on 2 files for open + geometry (single pages, under 0.05 ms apart) and on none for geometry alone. Quire's page tree is walked once and cached, so `pageInfo` is a lookup plus a few box reads; MuPDF loads each page object. The MuPDF numbers include PyMuPDF's Python overhead per call, so the per-page gap overstates the engines' difference; the totals with open show the order of magnitude.

## D56 — Reorder pages in place (#102)
- **What:** `Document::reorder_pages(order)` (0-based) and JS `pdf.reorder(order)`, a 1-based `PageSelection` like `rotate` and `deletePages` (`"3-1"`, `[3, 1, 2]`). This replaces D42's "reordering stays with merge's page selection": merging a file with itself lost the original bytes, so incremental save and `sign()` no longer worked on the handle.
- **Order must be a permutation:** every page exactly once. A missing, repeated or out-of-range page is an `InvalidArgument`; dropping pages stays explicit with `deletePages`, and repeating one needs a page copy (#133). The current order is a no-op (no edit, so an incremental save stays empty).
- **How:** the pages get a new balanced page tree in the new order, built by the same code as delete (D42, now `rebuild_tree`), with inherited attributes copied onto each page. Page objects keep their ids, so outline entries, links, named destinations, structure elements and form widgets still point at the same pages. Old intermediate nodes become unreachable and drop out of a full save.
- **Page-number destinations:** some writers (wkhtmltopdf) give local destinations as a page *number* (`[0 /XYZ …]`), which ISO 32000-1 §12.3.2.2 allows only for remote GoTo; viewers read it as a page index, so it would point at whatever page moved into that slot. Before the tree is rebuilt, reorder and delete rewrite these to reference the page object they name now, in outline items, link annotations, GoTo actions (not GoToR), `/OpenAction`, catalog `/Dests` and the `/Names /Dests` tree, including indirect arrays. Out-of-range numbers are left alone. After a delete, those pointing at a deleted page go nowhere, like reference destinations (D42). 2 of 703 tier-C files have them (29 outline entries); MuPDF drops these outlines.
- **Known limit:** an incremental save over a source whose later xref sections are malformed (e.g. a `0 1` subsection marking object 0 in use) can be misread by pdf.js, which stops at the bad section; Quire's reader repairs it silently. This applies to every edit that rewrites the catalog (delete as well as reorder; 1 of 682 tier-C files saved incrementally). Full saves are unaffected. Fixed by D57: such files now refuse incremental save.
- **Check (black box, D7/D18; pdf.js from the harness, qpdf 11.9.0, MuPDF 1.28.6 via PyMuPDF outside this repo):** every multi-page file in the corpus and tier C, reversed with Quire (full and incremental save) and with MuPDF (`select` + `tobytes`). Each output's pages are compared with the original's in reverse in pdf.js (pixels at scale 0.5 and text, first 30 pages), outline entries are resolved to page indexes, and `qpdf --check` is compared with the original's.

  | | Quire full | Quire incremental | MuPDF |
  |---|---|---|---|
  | Corpus (52 files, 934 pages): correct | 52 | 37 (15 repaired or encrypted: unsupported) | 50 |
  | Tier C (703 files, 15,955 pages): correct | 703 | 681 (21 unsupported, 1 misread by pdf.js) | 699 |
  | Outline entries on the right page (corpus + tier C) | 5,535 of 5,535 | 5,436 of 5,436 | 5,416 of 5,524 |
  | New `qpdf --check` problems | 0 | 0 | 0 |

  - Quire's one wrong incremental file is the malformed-xref case above. Before page-number destinations were rewritten, 29 outline entries (both saves) were wrong.
  - Delete, which now shares that rewrite, rechecked the same way without rendering: page 1 deleted from all 755 multi-page files, every page count right, all 5,276 outline entries to remaining pages on the right page, no new `qpdf --check` problems.
  - MuPDF: no output for 2 files, pages render differently on 4 (form widgets on form-bad-fields-array and tier-C 0000045, 0000073, 0000737), and the outline is dropped on 6 files (108 entries).
- **Benchmark (open + reverse + save, best of 3; Quire WASM in Node 22, MuPDF native through Python):**

  | | Quire full | Quire incremental | MuPDF |
  |---|---|---|---|
  | Corpus, 51 files both reorder | 94 ms | 23 ms (37 files) | 276 ms |
  | Tier C, 702 files both reorder | 5.14 s | 1.41 s (681 files) | 13.46 s |
  | Output size, tier C | 1,081 MB | — | 1,146 MB |

  - MuPDF is faster on 0 corpus files and 25 tier-C files (at most 11 ms on one file, tier-C 0000524; median 0.8 ms). On all 25, Quire's full save writes a smaller file than MuPDF's, as in D54. On 12 of the 25, Quire's incremental save of the same edit is faster than MuPDF's full save.

## D57 — No incremental update over an xref that marks object 0 in use
- **Problem:** ISO 32000-1 §7.5.4 says object 0 is always free. Quire's reader already treats a classic xref entry marking it in use as free, silently. pdf.js instead rejects such a section ("Invalid XRef table: unexpected first object") and stops following `/Prev`, losing every older section. On the source alone it then falls back to scanning the file, because the catalog is unreachable. But an incremental update whose own section defines the catalog (delete, reorder) makes pdf.js trust the chain, so pages whose content sits in older sections render empty. Found by the reorder check (D56) on tier-C 0000838, whose writer emits `0 1 / … n` subsections pointing at a `0 0 obj`.
- **Rule:** such an entry now raises a `bad-xref-entry` warning ("xref section marks object 0 in use; read as free"), so strict mode rejects the file, and incremental save is refused with `Unsupported`, as for repaired (rebuilt) and encrypted files (D29). Full saves write a clean table and are unaffected. Signing, which needs an incremental update, is refused for these files too. Only classic tables are checked; that is where pdf.js rejects it.
- **Not a public API change:** the flag lives in a crate-private field of `Diagnostics`; `Xref` and `WarningCode` are unchanged.
- **Scope:** 1 of the 1,248 corpus, tier-B and tier-C files that open has such an entry (0000838); no other file's open, warnings or incremental save changes. MuPDF 1.28.6 (black box, D7/D18) does save it incrementally, and pdf.js misreads that output the same way (a reversed copy shows an empty first page).
- **Benchmark (WASM in Node 22, this change against the v1.3.0 build, both in one process, alternating, best of 5 opens and best of 3 saves):** open of all 1,248 files 402.6 ms before, 402.9 ms after (+0.07%, noise; per-file median −0.1 µs). Open + metadata edit + incremental save on the 1,172 files that allow it: 1,138.2 ms before, 1,139.0 ms after (+0.07%). The only changed outcome is 0000838's incremental save (2.4 ms before, now `Unsupported`). MuPDF opens the same 1,248 files in 402 ms (PyMuPDF, best of 5).
- **Check:** an integration test builds a valid form plus an update marking object 0 in use: lenient open with the warning, strict open fails, incremental save refused, full save reopens strictly, an ordinary update still saves incrementally.

## D58 — Merge: one bookmark per input (#103)
- **What:** `merge_with(inputs, &MergeOptions)` with `bookmarks: true` adds one top-level outline item per input; JS `Pdf.merge(inputs, { bookmarks: true })` and the one-shot `merge(inputs, { bookmarks: true })`, with an optional `title` per input. `merge()` is unchanged (it is `merge_with` with default options, byte for byte). `MergeOptions` is `#[non_exhaustive]` (built from `Default`), so later options are not breaking; `MergeInput` was left alone because adding a field to it would be.
- **The item:** titled with the input's `title`, else its metadata title (D54), else `Document N`; blank titles count as missing. It points at the input's first page in the output (`[page /Fit]`). The input's own outline, after D24's pruning to the selected pages, is nested under it with parents and siblings rewired, and the item is closed (`/Count` negative), so the top level shows one line per file. An input with no page in the output gets no item. `/PageMode` still comes from the first input.
- **Check:** unit tests cover titles (given, Unicode, metadata fallback, blank), first-page destinations, nesting and counts, page selections (pruned outline, input with no pages) and that default options give the same bytes as `merge`. A JS binding test covers both entry points and bad options.
- **Comparison (black box, D7/D18; pdf.js from the harness, MuPDF 1.28.6 via PyMuPDF outside this repo):** the 135 corpus and tier-C files with an outline (5,594 items), merged in 45 groups of three with bookmarks. MuPDF has no such option, so it was given the usual equivalent: `insert_pdf` for each input, then `set_toc` with a level-1 entry per input over its `get_toc` shifted one level down. Outputs were read back with pdf.js.

  | | Quire | MuPDF |
  |---|---|---|
  | Merges written | 45 | 43 (malformed page tree; stack overflow) |
  | Top-level items, right title and first page | 135 of 135 | 129 of 129 |
  | Nested items carried | 5,491 of 5,594 | 4,857 of 4,957 |

  - Quire's nested items are exactly a plain merge's outline in all 45 merges, so bookmarks lose nothing. The 103 items a merge drops are D24 behaviour: 50 have no destination and no kept children; 34 are wkhtmltopdf page-number destinations (`[0 /XYZ …]`, see D56), which merge's destination resolver treats as lost; 19 point at page objects outside the page tree (0000485: an orphaned page under a `/Pages` node that is not in the tree), which pdf.js resolves through `/Parent` and Quire does not. 6 items that look misplaced are matching artefacts on repeated titles ("Sheet1") in tier-C 0000522.
- **Benchmark (45 merges of three, open + merge + full save, best of 3; Quire WASM in Node 22, MuPDF native through Python), on the 43 both write:** Quire 2,493 ms without bookmarks and 2,481 ms with them (no measurable cost); MuPDF 3,143 ms without and 3,478 ms with `set_toc`.

## D59 — Character codes to Unicode, part 1 (#125)
- **What:** `Font::unicode(code)` gives the text a character code shows; nothing else is public until structured text (#126). The `text_dump` example prints each page's mapped text for comparison with other engines.
- **Order, as viewers do:** a non-empty `/ToUnicode` CMap first; then, for simple and Type 3 fonts, the glyph name the encoding gives the code; then `Uni…-UCS2`/`-UTF16` Type 0 encodings (the code is UTF-16); then the embedded TrueType program. Unknown codes give `None`.
- **`/ToUnicode`:** `bfchar`, `bfrange` with a string (stepping the last UTF-16 unit) or an array, names as values, multi-character values (ligatures), surrogate pairs, one-byte values, `/Identity-H`. Later definitions win. Stored as sorted disjoint intervals over one shared buffer of UTF-16 units, never expanded, so a 65,536-entry CMap is a few allocations and a lookup is a binary search; parsed once per document (cache keyed by stream, cleared on edits). An earlier version that expanded ranges into a map took 4.6 s on one file (tier-C 0000931) against MuPDF's 21 ms; it now takes 18 ms.
- **Encodings (§9.6.6):** base encoding (WinAnsi, MacRoman, Standard) plus `/Differences`. With no `/Encoding`, the font's built-in encoding: Symbol and ZapfDingbats from the standard-14 data, embedded Type 1 programs from the `/Encoding` in their cleartext part, embedded CFF (`Type1C`) from the Top DICT's encoding and charset (TN 5176), else StandardEncoding (WinAnsi for TrueType). `/Differences` without `/BaseEncoding` apply to the built-in encoding of a symbolic font, else to the standard one. pdfTeX output depends on the built-in encodings: before them, whole pages of LaTeX papers mapped to nothing.
- **Glyph names:** the full Adobe Glyph List (4,281 names), `uniXXXX[YYYY…]`, `uXXXX`–`uXXXXXX`, the Zapf Dingbats list, ligatures joined by `_`, `.suffix` ignored (`scripts/gen-agl.py`, BSD-3-Clause and MIT data, stored as string blobs with offsets to keep the WASM small).
- **TrueType fallback:** for Type 0 fonts with an Identity encoding and a CIDFontType2 descendant (`/CIDToGIDMap` Identity or a stream), and for simple TrueType fonts whose encoding gave no names (symbolic: the (3,0) cmap at `0xF000 + code`, or (1,0)), the glyph's text comes from the program's Unicode `cmap` inverted (lowest non-PUA code point per glyph), then its `post` names. This also covers `/ToUnicode` streams that contain only a codespace, which Office-made files have.
- **Not yet (part 2):** CID → Unicode for the Adobe CJK collections (Japan1, GB1, CNS1, Korea1) and the other predefined CJK CMaps; this is most of what is still unmapped, and the tables need a size decision for the WASM budget (D6). Combining marks from some `/Differences` are still unmapped.
- **Comparison (black box, D7/D18; pdf.js from the harness, MuPDF 1.28.6 via PyMuPDF outside this repo):** every corpus, tier-B and tier-C file (1,280; 1,247 open in both Quire and MuPDF). Per page, the multiset of non-space characters after NFKC (so ligatures compare equal), U+FFFD counted separately.

  | | vs pdf.js | vs MuPDF |
  |---|---|---|
  | Pages compared | 17,394 | 17,375 |
  | Pages with identical characters | 92.4% | 87.5% |
  | Characters shared (of the larger count) | 97.71% | 97.86% |

  - On the 15,071 pages where pdf.js and MuPDF agree with each other, Quire agrees on 14,638 (97.1%). Of the rest, 374 pages have only extra text in Quire: text outside the page or on a hidden optional-content layer, which the engines' text extractors drop and #126 will handle. 100 pages have unmapped codes (part 2), 9 have different characters.
  - Unmapped codes: Quire 64,141, MuPDF 26,737. pdf.js maps no fewer codes but often prints raw codes as letters (tier-C 0000535) and misses text in `Uni…-UCS2` fonts without an embedded program (tier-C 0000908: 65 of 1,442 characters), which Quire reads as MuPDF does.
- **Benchmark (best of 3, all pages):** Quire's `text_dump` (native; open, walk every page with glyph geometry, map every code) 24.2 s for the 1,247 files; MuPDF (PyMuPDF, open + `get_text`) 39.3 s. The WASM build grows from 1.54 to 1.68 MB.

## D60 — Outline read and edit (#129)
- **What:** `Document::outline()` returns the tree as `OutlineItem`s (title, target, open, bold, italic, colour, children, source `id`); `set_outline(&[OutlineItem])` replaces it, and `[]` removes it. JS `pdf.outline` get/set, the same tree as plain objects. Insert, delete, move, retitle and retarget are edits of the tree that was read, the same pattern as `pdf.metadata` (D54). `OutlineItem` and `OutlineTarget` are `#[non_exhaustive]`, so fields and target kinds can be added later.
- **Targets:** `Page { page, view }` (0-based, like `pageInfo`; `view` is one of the eight §12.3.2.2 forms in default user space, with `null`s kept), `Uri`, `None`, or `Other`, which covers any other action (named, remote, launch, JavaScript …) or a destination that names no page of the document. A target is read from `/Dest` or a GoTo `/A`, including named destinations (the catalog `/Dests` dictionary and the `/Names /Dests` tree) and page-number destinations (D56). `Other` can't be created; on write it keeps what the item had. In JS, a page target has `page` and `view` (default `Fit`), and the others have `uri` or `other: true`.
- **Writing keeps what isn't modelled:** an item with an `id` starts from its source dictionary, so `/SE`, other `/F` bits and unknown keys survive. A title, target or colour equal to the source's keeps its original bytes, so a named destination stays named and an untouched title isn't re-encoded. Items reuse their object ids, new items get new ones, and dropped items become unreachable. `/Count` is recomputed (positive when open, only on items with children; `open` is read as false on a leaf). A tree equal to the current one is not an edit, so an incremental save stays empty.
- **Validation before any edit:** page in range, finite view numbers (zoom ≥ 0), colour in 0–1, an `id` must be an item of this document's outline and used once, `Other` only on an item read with it, depth ≤ 256. A failed call leaves the document unchanged. The reader cuts loops and repeats, reads at most 1,000,000 items and 256 levels, and reads a negative `/XYZ` zoom as `null`, so anything read can be written back (checked by the `document` fuzz target).
- **PDFDocEncoding (fix, also affects D54 metadata and form values):** text strings without a byte-order mark were decoded as Latin-1. PDFDocEncoding differs at 0x18–0x1F and 0x80–0xA0 (dashes, curly quotes, €, ligatures …), so "Yang–Baxter" came back with a control character. These bytes are now decoded per ISO 32000-1 Annex D.2. When encoding, 0xAD (undefined in PDFDocEncoding) now forces UTF-16. The gate found 6 tier-C files with titles misread this way.
- **Gate:** `tests/harness/outline.mjs` (in CI on tiers A + B). It compares Quire's read with pdf.js `getOutline()` item by item (title, page, URI, bold, italic, colour, open). Then it reverses the top level, retitles the first item, adds one, and checks that pdf.js reads back exactly that tree after a full and an incremental save, with kept actions unchanged.

  | | Files with an outline | Read matches pdf.js | Full save | Incremental save |
  |---|---|---|---|---|
  | Tiers A + B | 28 (294 items) | 28 | 28 | 19 (9 repaired or encrypted: unsupported) |
  | Tier C | 107 (5,300 items) | 107 | 107 | 106 (1 unsupported) |

  - One tier-C item (0000485) has no destination, only `/SE`. pdf.js goes to the structure element's page, but ISO 32000 gives `/SE` no destination, so Quire reads `None`. The key is kept on write, so pdf.js behaves the same afterwards.
- **Comparison (black box, D7/D18; MuPDF 1.28.6 via PyMuPDF outside this repo):** the same edit through MuPDF's usual recipe (`get_toc`, then `set_toc` with the top level reversed, one item retitled and one appended), on the 135 corpus and tier-C files with an outline. Outputs were read back with pdf.js and items matched by title and level.

  | | Quire | MuPDF |
  |---|---|---|
  | Edits written | 135 | 134 (append-xref-loop: no output) |
  | Items with the right title, level and page | 5,594 of 5,594 | 5,469 of 5,583 |
  | Non-page actions kept | 2 of 2 | 0 of 2 |

  - Most of MuPDF's misses are titles changed on the way through, in the 10 files whose read-back differs: a no-break space is written as byte 0xA0, which is € in PDFDocEncoding ("1.€Het Handvest"), and line breaks come back as "·". It also gives items with no destination one to page 1 (0000776: 11 items). Passing `get_toc(simple=False)` entries does worse (5,146 items right): `set_toc` drops their named destinations.
- **Benchmark (best of 3; Quire WASM in Node 22, MuPDF native through Python):**

  | | Quire | MuPDF |
  |---|---|---|
  | Open + read outline, 1,249 files both open | 530 ms | 497 ms |
  | Open + edit + full save, 134 files both write | 1,560 ms | 4,332 ms |

  - Quire is faster on all 134 edits (median 0.33× MuPDF's time, at most 0.69×). Reading is roughly even: the totals are dominated by open, and MuPDF's include PyMuPDF's per-call overhead.

## D61 — Overlays: annotations, with an opt-in content mode (#101)
Decided 2026-11-20. Amends D31 and D32.
- **Problem:** filemite draws its overlays (text, check/cross, rectangle and ellipse, highlight, line, pen, step numbers) into the page content. `addAnnotation` (D32) only writes annotations, which viewers let users move or delete and some tools drop.
- **API:** JS `pdf.addAnnotation(page, { ...spec, mode })` takes `mode: "annotation"` (default, unchanged) or `"content"`. It still returns nothing. `annotation` stays the default because changing it would break 1.x callers (D44). This matches `placeImage`'s modes (D53), but `placeImage` defaults to `content`.
  - In Rust, `Annotation` isn't `#[non_exhaustive]` and `add_annotation` returns the new `ObjId`, so a field or a mode would be a breaking change. Content mode is a new method instead: `Document::draw_annotation(page, &Annotation) -> Result<()>`.
- **How content mode works:** it builds the same annotation and `/AP /N` as annotation mode, then flattens it through the same path as below. There is one appearance generator for both modes, so a content overlay looks exactly like the annotation would. Coordinates stay as D32 has them: default user space, before `/Rotate`.
- **Flatten existing annotations:** flattening (D31) gets an option for annotations that aren't widgets. In Rust, `flatten(names)` is kept and a new `flatten_with(&FlattenOptions)` takes `FlattenOptions { fields, annotations }`, marked `#[non_exhaustive]` with a `Default`. In JS it's `pdf.flatten({ fields, annotations })`. `annotations` is `false` (default, widgets only), `true`, or a list of subtypes. Each annotation's normal appearance (honouring `/AS`) is drawn as a form XObject mapped onto `/Rect`, the same way widgets are (§12.5.5). Hidden or no-view annotations (`/F` bits 2 and 6) and annotations without an appearance are removed without drawing. A flattened annotation's `/Popup` is removed with it. `/Link` annotations are never drawn and are left in place, since they carry behaviour, not marks. The report counts drawn and removed annotations separately from widgets.
- **Not Quire's job:** check marks, crosses and step numbers aren't PDF annotation types. filemite builds them from existing kinds (ink for check and cross, circle plus free text for step numbers), so Quire's annotation set stays to real PDF types.
- **Opacity:** flattening doesn't apply the annotation's `/CA` on top of its appearance. pdf.js doesn't apply it either (checked in pdfjs-dist 6.5.438: `/CA` is only used for appearances pdf.js generates), and Quire's own appearances already carry their opacity in an ExtGState (D32), so applying it again would double it.
- **Optional content:** an annotation with `/OC` is drawn inside `/OC /QOCn BDC … EMC`, with the group added to the page's `/Properties`, so its layer still hides it.
- **Nesting:** the first flatten wraps the page content in `q`/`Q` (D31). Later flattens and content-mode draws join the existing wrap instead of nesting another `q`: the first content stream is `q` alone and the last is `Q` followed only by draws. 41 overlays on one page leave the `q` depth at 2.
- **Refusal:** content mode refuses a page whose content uses a filter Quire can't decode (`unsupported`). pdf.js stops at such a stream, so an overlay drawn after it would not show (tier-B UnknownFilter-PageContentStream). Annotation mode still works there.
- **Check:**
  - **Content vs annotation mode:** the same six overlays (square, translucent filled circle, highlight, ink, line, free text) were added to page 1 of every generated and tier-B file, once in each mode, and both were rendered with pdf.js (annotations on, scale 1.5). 245 files compared; 22 skipped (password, no pages, or the refusal above). 244 differ on at most 0.5% of pixels (pixelmatch threshold 0.1; the 16 generated files are pixel-identical). The other is a page whose video annotation's poster image covers the overlay in content mode, as it covers anything in the page content. 4 more files have 6 × 6 pt pages where the overlays fall outside the page in both modes. `qpdf --check` finds no error in any content-mode output that the plain save doesn't have.
  - **Flattening existing annotations:** `flatten({ fields: [], annotations: true })` on the same files flattens 164 annotations in 6 files. 4 files render identically to the original with annotations shown, and one differs by less than 0.01%. The sixth (tier-B annotated_pdf) has 3 annotations without `/AP`, which are removed. pdf.js draws its own appearance for those, and MuPDF may too. Generating missing appearances belongs with #135 and #136.
  - Rust tests cover content mode, the nesting bound, errors and the refusal, `All` and `Subtypes` (pop-up removal, links kept, hidden and appearance-less annotations removed, `/OC` kept), and the default doing nothing. The JS binding tests cover both `addAnnotation` modes and `flatten({ annotations })`.
- **JS report:** `flatten()` also returns `annotations: { drawn, removed }`; the top-level counts remain the widget counts.

## D62 — Render pipeline: device, display list, pixmap (#112)
Decided 2026-11-20. Design for umbrella #79 under D45; it sets the shape that #113–#124 fill in. Clean room (D7): ISO 32000, papers and permissive code only. MuPDF and pdf.js are black boxes in the gate (#124).
- **Build, not borrow (D8):** Quire writes its own rasteriser and compositor rather than using tiny-skia. PDF needs nonzero and even-odd fills, dashed strokes, arbitrary clip paths, the 16 blend modes, isolated and knockout groups, luminosity soft masks, and later overprint. Owning all of it avoids working around another library's model and keeps the WASM size under our control (D6, < 2 MB). Existing borrows still apply: `ttf-parser` for TrueType and CFF outlines, and `zune-jpeg` for JPEG.
- **Layers:**
  1. **Interpreter** (#113): drives a `Device` from a page's content. It builds on `content::StateTracker` and `walk_page` (D46) and on glyph geometry (D47), adding colour spaces, shadings, patterns, images, groups and soft masks. It resolves resources once (fonts, decoded images, functions) and passes them to the device as shared handles (`Rc`).
  2. **`Device` trait** in `quire_pdf::render`, with every coordinate given in page space plus a CTM:
     - `fill_path(path, rule, ctm, paint)` and `stroke_path(path, stroke, ctm, paint)`
     - `clip_path(path, rule, ctm)`, `clip_stroke`, `clip_text` and `pop_clip`
     - `fill_text(run, ctm, paint)`: a glyph run with font handle, glyph ids, positions and render mode
     - `fill_image(image, ctm, alpha)` and `fill_image_mask(mask, ctm, paint)`
     - `fill_shading(shading, ctm, alpha)`
     - `begin_group(bbox, isolated, knockout, blend, alpha)` and `end_group`
     - `begin_mask(bbox, luminosity, backdrop)` and `end_mask`
     - `begin_tile` and `end_tile` for tiling patterns

     A paint is a colour space and its components plus alpha and blend mode, and the device converts the colour itself. This keeps SVG (#144) and other non-raster devices free of the raster colour pipeline.
  3. **Devices:** `DrawDevice` renders to a pixmap and `ListDevice` records a display list. Later devices are `SvgDevice` (#144) and a bounds device for hit-testing and the text work in #126.
- **Display list:** opt-in.
  - `renderPage` interprets straight into a `DrawDevice`, which is the fastest and lowest-memory path for a one-off render.
  - A display list records the device calls once (Rust `Document::display_list(page)`, JS `pdf.displayList(page)`, a handle with `render(opts)` and `free()`), shares resource handles, and can be replayed at any scale, rotation or clip. This serves thumbnails, then a preview, then zoom.
  - The list is immutable and doesn't borrow the `Document`, so editing the document doesn't invalidate it, but it shows the page as it was recorded.
- **Rasteriser** (#114): anti-aliased coverage with per-cell area accumulation over sparse scanlines, with nonzero and even-odd rules and a fast path for rectangles. Strokes become fill outlines through our own stroker (joins, caps, miter limit, dashes, and hairlines for zero width). Clips are coverage masks, with a rectangle fast path. Groups and soft masks draw into offscreen pixmaps sized to the clipped bbox. Compositing is premultiplied 8-bit. Precision is revisited only if the gate (#124) shows banding.
- **Pixmap:** `Pixmap { width, height, format, stride, data }`, where `format` is `Gray`, `GrayAlpha`, `Rgb` or `Rgba` (8 bits per channel).
  - Output is non-premultiplied, so JS `Rgba` goes straight into `ImageData`.
  - The background is white by default. `transparent: true` keeps alpha instead (formats with alpha only).
  - CMYK and other device colours are converted to sRGB at paint time: a naive formula until colour management (#119).
  - CMYK pixmaps and overprint simulation are not planned (D45 leaves printer outputs out). They can be added later as new `format` values without changing the API.
- **Threading:** each render runs on one thread, and the core stays synchronous (D9). Parallelism comes from rendering different pages in several workers, the same pattern as the D43 pool. Each worker opens its own copy of the document, which costs memory per worker, and hosts need no cross-origin isolation.
  - *Future alternative:* WASM shared-memory threads (`wasm-bindgen-rayon`), splitting one page into bands. That needs COOP/COEP on every host page, a nightly toolchain and a second threaded build (the reasons D43 rejected it). Revisit if single large renders (600 dpi scans, poster-size pages) dominate the gate's slow cases. Native bindings (#145, #146) may use threads behind a cargo feature without that cost.
- **Limits** (D10, D14), new fields on `Limits`. Going over a limit is an `ErrorKind::Limit` error, not a silent partial render.
  - `max_render_bytes`: final plus offscreen pixmaps, default 256 MiB.
  - `max_display_list_bytes`: default 256 MiB.
  - Glyph cache: LRU, 32 MiB per document.
  - `max_group_depth`: default 64.
  - Tiling pattern cells per fill: default 1,000,000.
  - Content nesting reuses the form-XObject depth guard (D46).
- **JS shape:** `pdf.renderPage(page, opts)`, with the same `opts` for `displayList(...).render(opts)`. It returns `{ width, height, stride, format, data: Uint8Array }`.
  - **Size:** `scale` (default 1, meaning 72 dpi), or `dpi`, or `width` and/or `height` to fit.
  - **Area:** `clip: [x0, y0, x1, y1]` renders a viewport or tile. It is in displayed-page coordinates, as in D52: CropBox, after `/Rotate`, scaled by `/UserUnit`, y down.
  - **Appearance:** `rotate` (an extra 0, 90, 180 or 270) and `annotations` (default `true`, meaning normal appearances per #122, with forms drawn as viewers show them).
  - **Pixels:** `format` (default `"rgba"`), `background` and `transparent`.
  - **Encoded output** (`encode: "png" | "jpeg"`, `quality`) is #123. There is no progress or cancel inside a render: a sync call in a worker is cancelled by terminating the worker (D9).
- **Order:** #113 interpreter and #114 rasteriser (path-only pages render, with a `DrawDevice` and a minimal gate); then #115 fonts and #117 images, which make most real pages readable; then #116, #118 and #119–#122; then #123 output and #124 gate.
- *Amended 2026-11-20 (#113, #114):*
  - **Bundle budget (option 6 of four weighed):** rendering is built inside the one WASM module for now, and the growth is measured with each stage. The other options were a separate render module loaded on first use, a higher single budget, or a build-time feature. The split is decided when the bundle nears D6's 2 MB, most likely at fonts (#115) or the image decoders (#118). To keep the split cheap, `quire_pdf::render` depends on the rest of the crate only through `Document`, the content parser and the object types.
  - **Limits:** they live on `RenderOptions` (`max_bytes`, default 256 MiB, covering the pixmap and clip masks), not on `Limits`. `Limits` and `LimitKind` aren't `#[non_exhaustive]`, so a new field or variant would break 1.x callers (D44). Going over the limit is an `invalid-argument` error. The glyph cache, group depth and pattern-cell caps come with the stages that need them.
  - **Device trait:** a paint arrives as a device colour (gray, RGB or CMYK, after the content's colour space is resolved) plus alpha, rather than the raw space and components. The device still does the sRGB conversion, so ICC (#119) attaches there. `Device`, paths and paints are crate-internal until the display list and SVG output (#123, #144) settle their shape. The public surface is `Document::render_page`, `RenderOptions`, `Pixmap` and `PixelFormat`.

## D63 — Render paths: interpreter and rasteriser (#113, #114)
First stage of D62.
- **API:** Rust `Document::render_page(index, &RenderOptions) -> Pixmap`. JS `pdf.renderPage(page, { scale, dpi, width, height, format, background, transparent })` returns `{ width, height, stride, format, data }`. It is marked experimental: only paths are drawn so far, and output will change as text (#115), images (#117), shadings and patterns (#120), groups and soft masks (#121) and annotations (#122) arrive.
  - The page is shown as viewers show it: CropBox, after `/Rotate`, scaled by `/UserUnit` (the D52 frame).
  - The size is `ceil(points × scale)`. `width`/`height` fit the page inside those bounds, keeping its aspect ratio.
- **Interpreter** (`render::interp`): handles graphics state (`q Q cm w J j M d gs`) and path construction and painting (`m l c v y h re`, `S s f F f* B B* b b* n`). Clipping (`W W*`) applies after painting, as §8.5.4 says.
  - **Colour:** device spaces, Cal*, ICCBased (by `/N`, else `/Alternate`), Lab (to sRGB), Indexed (string or stream lookup).
  - **Separation/DeviceN:** these still have no tint transform (functions come with #120). Process colorant names map onto CMYK, other spot colours show as gray darkness of their tint, `/All` shows as gray and `/None` paints nothing.
  - **ExtGState:** `LW LC LJ ML D CA ca` are applied. `BM` and `SMask` are ignored until #121.
  - **Form XObjects:** honour `/Matrix`, are clipped to `/BBox`, fall back to the parent's resources, are cycle-guarded and nest at most 12 deep (D46).
  - **Damaged content:** a content stream that can't be decoded ends the page there, as pdf.js does; earlier streams still draw. Bad operands skip their operator.
- **Rasteriser** (`render::raster`): exact-area anti-aliasing by signed-area accumulation. A row's running sum is the winding number, so nonzero coverage is `min(|w|, 1)` and even-odd folds `|w|` into a triangle wave.
  - Rows are processed in 16-row bands, so memory follows the width, not the area.
  - Edges are cut at the box: parts to the left become vertical at x = 0, parts to the right are dropped. Non-finite and huge coordinates are harmless.
  - Curves are flattened to 0.2 px (Wang's bound, at most 256 segments each).
- **Stroker** (`render::stroke`): each segment quad, join and cap is a separate, positively oriented polygon, and the nonzero fill of all of them is the stroke. This is simple and robust, and the gaps between pieces stay below the tolerance.
  - Joins are miter (to the miter limit, else bevel), round or bevel. Caps are butt, round or square, and zero-length subpaths draw dots with round and square caps.
  - Dashes are cut along the flattened path. Odd-length patterns repeat with on and off swapped. Patterns that are all zero or negative draw solid. A dash due exactly at the path's end is not drawn, as in canvas renderers.
  - Round shapes are polygons whose area equals the circle's.
  - Strokes are built in user space, so non-uniform scaling shapes the pen. Lines thinner than one device pixel (and `0 w`) are drawn one pixel wide, as viewers do.
- **Compositing:** a premultiplied RGBA canvas with normal source-over blending. Clips are coverage masks over their bounding box, intersected with the enclosing clip. Output is unpremultiplied. Gray is Rec. 601 luma.
- **Gate:** `tests/harness/render.mjs`, in CI after the outline gate. It compares against pdf.js at scale 2 with annotations off, using pixelmatch at threshold 0.1.
  - **Fixtures:** 16 vector fixtures built in the script (fills and rules, curves, caps, joins, miter limit, dashes, hairlines, transforms, nested and even-odd clips, alpha, colour spaces, forms, a rotated page and a cropped page). Each may differ on at most 1% of pixels. Result: all 16 at 0.000–0.001%. Eight of them were also checked by eye side by side and with a strict per-channel diff: at most 1.6% of pixels differ by more than 8 levels, all on anti-aliased edges and dash corners.
  - **Corpus:** the first 3 pages of every tier-A/B file must render without throwing. 359 pages of 251 files render, none throw, taking 10 s at scale 2 in WASM (text and images aren't drawn yet, so this is not a speed result; #124 benchmarks against MuPDF). Pages pdf.js draws with paths alone (no text, images, shadings, patterns, groups or soft masks in its operator list) are compared, gated at 2%. 18 such pages: median 0.000%, p90 0.264%, max 1.326%.
  - **Miter limit:** the worst corpus page is pdf-differences LargeMitreLimit. With `333 M` and a join whose miter ratio is about 166, ISO 32000 §8.4.3.5 draws the miter. Quire draws the long spikes the test is built to show (its marker line is at the limit), while pdf.js clips them.
- **Fuzzing:** a `render` target feeds the input as page content (with a self-referencing form and a dashed, translucent ExtGState) and as a whole document. 27,344 runs over 3 minutes found no crash; CI runs it for 60 s like the other targets.
- **Size:** the WASM build grows from 1,759,859 to 1,825,251 bytes (+65 KB), leaving about 270 KB under D6's 2 MiB (measured with binaryen 124; CI uses 133).

## D64 — Render text: embedded font outlines (#115)
Second stage of D62, following D63.
- **Programs** (`render::fonts`), each written from its specification. A program is recognised by its first bytes rather than the key it's filed under, because fonts are often filed under the wrong one.
  - **TrueType** (`glyf`): simple and composite glyphs, quadratic splines converted exactly to cubics. It reuses the D41 table reader in a new lenient mode: tables that overrun their headers are tolerated, and `loca` entries that are out of order or past the end become empty glyphs rather than rejecting the font, as viewers do. The subsetter stays strict.
  - **CFF** (TN 5176/5177): bare, or as the `CFF ` table of OpenType. Both name-keyed and CID-keyed (FDArray, FDSelect, per-FD Private subroutines and font matrices). Type 2 charstrings: every path operator including flex, the arithmetic and storage operators, hint masks skipped by stem count, and `endchar` accents. DICT reals are read (the D59 encoding reader treated them as 0).
  - **Type 1:** eexec (binary or hex, PFB segments stripped), `/lenIV`, `/Subrs`, `/CharStrings` (with `RD` or `-|`), `/FontMatrix`. Charstrings include `hsbw`/`sbw`, flex through othersubrs 0–2, hint replacement (othersubr 3) and `seac`.
  - **Type 3:** glyph procedures run through the interpreter under FontMatrix × text matrix, cycle-guarded and nested at most 12 deep with forms. A `d1` glyph ignores colour operators and takes the text's fill colour.
  - Hints are never applied, and outlines are not grid-fitted.
- **Code → glyph:**
  - **Simple Type 1 and CFF:** the glyph name from `/Encoding`, a base name or `/Differences` over the program's built-in encoding (Symbol and ZapfDingbats use theirs), then by name in the program. A CFF without a usable charset takes the code as the glyph index.
  - **Simple TrueType** (§9.6.6.4 plus viewers' fallbacks): the glyph name through AGL to the (3,1) cmap, then `post`; then the code through (3,0), also at 0xF000/0xF100/0xF200 + code, (1,0) and (3,1). The code goes first for a symbolic font without `/Differences`.
  - **Composite:** CMap → CID (D47). CIDFontType2 maps through `/CIDToGIDMap` (a stream, or Identity). CIDFontType0 maps through the charset of a CID-keyed CFF, otherwise CID = glyph index.
- **Text state:** `Tc Tw Tz TL Tf Tr Ts Td TD Tm T* Tj TJ ' "` follow §9.3–9.4, with the advances and vertical origins of `font::show` (D47).
  - Glyphs are built in user space (glyph → FontMatrix → `[Tfs·Th 0 0 Tfs 0 Ts]` → Tm) and then filled or stroked under the CTM, so text strokes use the line width in user space, as §9.3.6 says.
  - **Render modes:** 0–2 fill and/or stroke. 3 is invisible. 4–7 add glyph outlines to a clip applied at `ET`. A clipping mode in a font Quire can't draw clips to nothing rather than not at all: viewers draw such text and clip to it, so nothing is closer than everything. Type 3 glyphs don't add to the clip yet.
  - An ExtGState `/Font` entry isn't applied yet.
- **Not embedded:** text in a font without a readable embedded program advances but isn't drawn. The standard 14 and CJK substitutes are #116. *Amended by D66:* drawn with substitutes the caller registers.
- **Glyph cache:** outlines are cached per font and code, in glyph space and scale-free, at most 4,096 per font before the cache is cleared. Fonts are cached per page by object. #115's "glyph, font and scale" bitmap cache was left out: outlines were enough for the speed seen here, and #124 will measure whether coverage bitmaps are worth adding.
- **Gate** (`tests/harness/render.mjs`): pages are now also compared when they add text in fonts that are all embedded. That is judged on a second pdf.js document opened without its standard-font data, so fonts that aren't embedded show up as `missingFile`. The gate is 2%.
  - On tiers A/B, 61 such pages give median 0.006%, p90 0.078%, max 0.225%. The path pages are unchanged (18 pages, max 1.326%).
  - Checked by eye side by side: TrueType (simple, Identity-H), CFF (pdfLaTeX Type1C), Type 1 (pdfTeX), Type 3 (pdf-differences Type3WordSpacing; nested Type 3) and text clip modes.
- **Fuzzing:** the `render` target also files its input as a TrueType, Type1C, Type 1, CIDFontType2 and CIDFontType0C program and shows every code with fill + stroke and a clipping mode. Seeded with 85 font programs from the corpus, it ran 8,646 times over 200 s, coverage went from 5.5k to 10.1k edges, and there were no crashes.
- **Size:** WASM 1,825,251 → 1,909,857 bytes (+85 KB), about 187 KB under D6's 2 MiB (binaryen 124). Per D62, the split decision is now close: #116's substitute fonts, if bundled, won't fit in one module.

## D65 — Render benchmark against MuPDF and pdf.js; clip and canvas fast paths (#115)
- **Method** (black box, D7/D18; the script runs outside this repo):
  - **Engines:** Quire's WASM build, pdf.js 6.5.438 on @napi-rs/canvas, and MuPDF.js 1.28.6 (MuPDF's own WASM build, what D6 measures against), all in Node 24. MuPDF draws with annotations off.
  - **Pages:** the render gate's 79 comparable pages from tiers A/B: 18 path-only pages and 61 with text all in embedded fonts. Quire draws everything on these pages, so the times compare like with like.
  - **Timing:** each page is timed warm (document already open), best of 3, at thumbnail (0.25×) and preview (1.5×) scale as in D39.
  - **Correctness:** pixelmatch at threshold 0.1 against MuPDF's pixels, for Quire and, as a yardstick, for pdf.js.
- **First run** (at #115): correct, but slow at preview scale. All 79 pages took 3,848 ms in Quire, 903 ms in pdf.js and 323 ms in MuPDF. One page, safedocs CompactedPDFSyntaxMatrix, took 2.8 s: it wraps every text run in `q … re W* n … Q`, and each such clip rasterised and allocated a page-sized mask. Every fill also cloned the current mask.
- **Fixes:**
  - **Rectangle clips:** an axis-aligned rectangle clip is kept as its fractional edges (anti-aliased by area), on top of the mask it narrows, if any. It allocates nothing, and two rectangles intersect exactly. Other shapes still rasterise a mask, now shared by reference rather than copied. CompactedPDFSyntaxMatrix: 1,680 → 32 ms natively.
  - **Solid pixels:** an opaque, fully covered pixel is written directly instead of blended.
  - **Canvas:** a white or clear background is a single memset. Unpremultiplying is skipped over an opaque background, where every pixel stays opaque. The JS binding prepends its header in place instead of copying the image.
  - The render gate is pixel-for-pixel unchanged, and its corpus pass (359 pages at 2×) went from 11.1 s to 3.0 s.
- **Result** (ms; totals, then per-page medians):

  | pages | scale | Quire | pdf.js | MuPDF | Quire faster than pdf.js | Quire faster than MuPDF |
  |---|---|---|---|---|---|---|
  | 18 paths | 0.25 | 5 (0.03) | 5 (0.21) | 7 (0.12) | 15 | 13 |
  | 61 text | 0.25 | 206 (1.49) | 367 (2.00) | 64 (0.23) | 47 | 5 |
  | 18 paths | 1.5 | 114 (0.85) | 55 (1.23) | 97 (0.80) | 10 | 4 |
  | 61 text | 1.5 | 475 (3.62) | 586 (4.76) | 158 (1.54) | 56 | 7 |
  | all 79 | 1.5 | 590 (3.54) | 641 (4.29) | 255 (1.27) | 66 | 11 |

  - **Speed:** Quire is now faster than pdf.js on most pages and in total at both scales. It is 2–3× behind MuPDF on text, about level on path-only pages at thumbnail size, and behind on most of them at preview size.
  - **Where the gap is:** what remains is per glyph. Quire rasterises every glyph's outline each time, while MuPDF caches glyph bitmaps. #115's bitmap cache (keyed by font, glyph and scale) is therefore the next speed step, for #124 to gate. The fixed costs per page (canvas, transfer) are now small.
  - **Correctness against MuPDF:** Quire and pdf.js differ from MuPDF by similar amounts. At 1.5×: Quire median 0.053%, p90 0.93%; pdf.js median 0.055%, p90 1.02%. The largest differences are at 0.25×, on a few tiny thumbnails: GeoTopo, where pdf.js also differs by 12.5%, the Type 3 word-spacing test and LargeMitreLimit-Beziers, all small images where anti-aliasing of thin lines dominates.
- **Size:** 1,913,098 bytes (+3 KB).

## D66 — Render text in fonts that aren't embedded: substitutes in separate packages (#116)
Decided 2026-11-21. Third stage of D62, following D64. Amends D64's "Not embedded".
- **Problem:** text in a font with no embedded program (often the standard 14, Arial or Times New Roman, and CJK fonts such as `MS-Mincho` or `STSong-Light`) was laid out but not drawn. Drawing it needs substitute fonts, and the WASM had about 184 KB left under D6's 2 MiB. Liberation Sans/Serif/Mono are about 140 KB per face, 12 faces in all, and a CJK face is 4–8 MB.
- **Packaging (option 1 of 3 weighed):** Quire bundles no fonts. The caller registers substitutes, and two optional npm packages carry them:
  - `@sahilfruitwala/quire-fonts` (`fonts/latin`, 4.8 MB): the 12 Liberation 2.1.5 faces, unmodified, metric-compatible with Helvetica, Times and Courier, plus Noto Sans Math, Noto Sans Symbols and Noto Sans Symbols 2 cut down to symbol ranges (≈280 KB).
  - **Mono is Courier Prime first** (3.18, OFL, four styles, 600-unit advances like Courier), with Liberation Mono behind it for the scripts Courier Prime lacks (Greek, Cyrillic, more Latin). Liberation Mono alone is a modern sans-like monospace, and Courier text looked clearly wrong in it. Courier Prime has slab serifs, as Courier does.
  - `@sahilfruitwala/quire-fonts-cjk` (`fonts/cjk`, 23 MB): Noto Sans JP, KR, SC and TC 2.004 regular, unmodified. A caller loads only the ones it needs.
  - *Rejected:* bundling a minimal Latin set (three regular faces cut to Latin with synthetic bold and oblique, about 70 KB): every render would pay for it, styles would be faked, and the budget would be nearly gone before images (#117, #118). Splitting the render module now (D62's deferred split) is a larger change of its own and still needs CJK packaged separately.
  - `scripts/build-fonts.py` builds both packages into `target/fonts/` from sources pinned by URL and SHA-256: Ubuntu's `fonts-liberation_2.1.5-3` .deb, Noto's `noto-monthly-release-2024.12.01` tag, and `noto-cjk` `Sans2.004`. Each package carries `OFL.txt` and a `NOTICE.txt` with every font's copyright. Publishing them is not yet part of the release workflow.
- **Licences:** OFL-1.1 only, as `docs/CLEAN_ROOM.md` requires for bundled fonts. #116's text also allowed BSD; that was declined, so the Foxit Type 1 fonts pdf.js uses (PDFium, BSD-3) are not used. Liberation reserves its font names, so its files ship unmodified. Noto declares no reserved names, so cutting it down is allowed as an OFL Modified Version, and the package notes that.
- **API:** Rust `FontSet` (cheap to clone, fonts parsed once and shared) with `add(FontSlot, &[u8])` for an OpenType font with TrueType or CFF outlines (not a collection), a Type 1 font (`.pfb`/`.pfa`) or a bare name-keyed CFF program, on the new `RenderOptions::fonts`, which defaults to empty, so nothing changes for callers who don't register. `FontSlot` is `#[non_exhaustive]`: `sans`, `serif`, `mono` in regular, bold, italic and bolditalic, `symbol`, `dingbats`, `cjk-japanese`, `cjk-korean`, `cjk-simplified`, `cjk-traditional`. A slot can hold several faces, tried in order. JS: `registerFont(slot, bytes)`, `registerFonts({ slot: bytes | bytes[] })`, `clearFonts()`, `fontSlots()`, applying to every later render in that WASM instance, so each worker registers its own. The packages' `loadFonts({ slots })` (fetch in browsers, `fs` in Node) resolves to what `registerFonts` takes.
- **Choosing a slot:** for a font whose program is missing or unreadable:
  - A composite font goes by its descendant's `/CIDSystemInfo /Ordering`: Japan1, GB1, CNS1 or Korea1.
  - Otherwise `/BaseFont` (subset tag dropped) decides. `Symbol…` → symbol, `…Dingbats` → dingbats. Then the family: fixed pitch (flag 1, or Courier, Mono, Consolas, …), then serif (flag 2, or Times, Roman, Georgia, Garamond, …, unless the name says sans, Arial or Helvetica), else sans. Bold comes from the name, `/FontWeight` ≥ 600 or ForceBold; italic from the name, flag 64 or a non-zero `/ItalicAngle`.
  - **Chain:** the chosen slot, then the family's regular face, sans, serif, symbol, dingbats, then the CJK slots. Symbol starts at serif, because Adobe's Symbol Greek is Times-like. A missing style falls back to the regular face; it is not synthesised.
- **Finding a glyph:** by Unicode, in the first face whose `cmap` has it ((3,10), (0,4), (3,1), (0,3), then (3,0) at 0xF000 + code for symbol-encoded faces).
  - The value comes from the code's glyph name (AGL, `uniXXXX`, Zapf Dingbats names), else `/ToUnicode` or a `Uni…-UCS2` CMap (#125), else, for a simple font, the code itself. A symbolic font that isn't Symbol or ZapfDingbats and has no `/Encoding` is looked up by code.
  - The Adobe Glyph List's private-use values for Symbol's bracket, brace and paren pieces and for its serif/sans ©, ® and ™ (U+F6D9–F6DB, U+F8E5–F8FE) are remapped to their standard Unicode (U+239B–23AE and so on).
  - **Coverage:** Symbol 188 of 189 glyphs (℘, U+2118, is in none of the fonts), and ZapfDingbats 202 of 202.
- **Widths:** a substitute glyph is stretched horizontally to the advance the PDF gives it (`/Widths`, `/W`), so lines keep their length and positions whatever face draws them. Vertical text is not stretched. Glyph positions came from the PDF before this change and still do; only the outlines are new.
- **Bring your own fonts:** `quire-fonts` is the default set, not the only one. A caller can register any font it is licensed to use, in place of the package's fonts or in front of them: system fonts, licensed Adobe fonts, URW's base 35 clones (AGPL), or the Foxit fonts pdf.js uses (BSD-3). The licence decision is then the caller's, and Quire distributes nothing outside `docs/CLEAN_ROOM.md`. This is the same arrangement as pdf.js's `standardFontDataUrl`.
  - Type 1 and bare CFF fonts have no `cmap` or `hmtx`, so their glyphs are found by name (Unicode through AGL, `uniXXXX` and the Zapf Dingbats list) and their advance comes from the charstring (`hsbw`/`sbw`; a Type 2 width operand over `nominalWidthX`, else `defaultWidthX`). Both are needed: pdf.js's `Foxit*.pfb` files are actually bare CFF, and URW ships Type 1.
  - Checked with pdf.js's own Foxit files registered for serif, mono, Symbol and Dingbats: Quire's output then matches pdf.js's by eye.
- **Not yet:** CJK text in a CMap other than `Uni…-UCS2`/`-UTF16` without `/ToUnicode` (e.g. `90ms-RKSJ-H`, or Identity-H with no ToUnicode) has no Unicode, so it isn't drawn: that needs the Adobe CID → Unicode tables, which could ship in the CJK package. Vertical CJK uses horizontal glyph forms (no `vert` alternates).
- **Gate** (`tests/harness/render.mjs`): pages whose only extra is text in fonts that aren't embedded, all simple fonts, are now compared too. Quire draws them with `quire-fonts`, and pdf.js with its standard fonts (Liberation Sans for sans; Foxit for serif, mono, Symbol and Dingbats). The gate is 4%.
  - On tiers A/B, 200 such pages give median 0.000%, p90 0.008%, max 0.896% under the 4% gate. Paths and embedded-text pages are unchanged.
  - Two test pages where glyph design dominates are gated at 15%: pdf-differences OverlappingGlyphClipping (Times-Bold at 500 pt, 8.9%) and CutHereExample (one dingbat at 88 pt, 3.8%). Both were checked by eye: same glyphs, different designs.
  - CI builds `quire-fonts` (`--latin-only`) before the gate. pdf.js has no CJK fonts in Node, so composite fonts aren't compared. Japanese text in a `UniJIS-UCS2-H` font was checked by eye with `quire-fonts-cjk`.
  - Checked by eye side by side with pdf.js: Helvetica, Times-BoldItalic, Courier (Courier Prime), Symbol (Greek, operators, bracket pieces), ZapfDingbats, and a Calisto MT serif page. Where pdf.js uses Foxit (serif, mono, Symbol, Dingbats), the glyph designs differ, but positions and widths match.
- **Fuzzing:** the `render` target also registers its input as a sans-bold, symbol and Japan1 substitute and shows every code in fonts that aren't embedded, and the whole-document pass renders with those substitutes. Seeded with the tier-A corpus, the three Noto symbol subsets and small cuts of Liberation Sans and Noto Sans JP (CFF), it ran 4,644 times over 240 s, coverage went from 7.2k to 9.5k edges, and there were no crashes. With Type 1 and bare-CFF faces added (seeded also with a synthetic CFF and a Foxit file), a further 4,107 runs over 180 s took coverage to 10.0k edges, still with no crashes.
- **Size:** WASM 1,913,084 → 1,955,710 bytes (+43 KB: selection, lookup, the `FontSet` registry, and Type 1 and bare-CFF faces; no font data), about 141 KB under D6's 2 MiB (both measured with binaryen 132).

## D67 — Render images (#117)
Fourth stage of D62, following D66.
- **What's drawn** (`render::image`, written from ISO 32000 §8.9): image XObjects and inline images in every colour space the renderer knows (device, Cal*, ICCBased, Lab, Indexed, and Separation/DeviceN without their tint transforms until #120), 1, 2, 4, 8 and 16 bits per component, `/Decode` arrays, stencil masks (`/ImageMask`) in the fill colour, colour-key `/Mask` arrays, explicit `/Mask` images, `/SMask` with `/Matte`, `/Interpolate`, and constant alpha (`ca`).
  - **Data:** every filter of the document's decoder (D10 limits apply), or the filters ahead of a trailing `DCTDecode` and then the JPEG through `zune-jpeg`. A JPEG's own size and component count win over the dictionary's, as in viewers. Adobe YCCK becomes CMYK; CMYK is taken as stored, and the PDF's `/Decode` does any inversion (as in the compress path). Data shorter than the image reads as 0.
  - **Not drawn:** JPX, JBIG2 and CCITT data (#118), images in a filter Quire doesn't know (pdf.js draws their raw bytes; drawing nothing is closer to the intent), images over 2²⁸ pixels, and stencil masks in a pattern colour (#120).
  - **Inline images:** abbreviated keys win when both forms are given (`/F` over `/Filter`, `/D` over `/Decode`, `/I` over `/Interpolate`), as pdf.js does and as pdf-differences' InlineAbbreviations expects. A named colour space is looked up in the resources.
  - **Masks:** an `/SMask` or explicit `/Mask` of another size is sampled at the image's pixel (nearest). `/SMask` wins over `/Mask`. The `/Matte` colour is undone in sRGB rather than in the image's colour space, which is exact for device RGB and gray.
- **Resolution:** an image is box-filtered while it is converted, by whole factors, down to no less than the device pixels it covers (the CTM's lengths through the device's pixel matrix). A 5,000 × 7,000 scan drawn as a 150-pixel thumbnail is held at about 150 × 210, not 35 million pixels. The raster (premultiplied RGBA, or one coverage byte per pixel for stencils) counts against `RenderOptions::max_bytes`. If it doesn't fit, the factors double until it does, so a page is drawn at lower image resolution rather than refused. Rasters are cached per page by object and drawn size, up to 64 MiB.
- **Drawing** (`DrawDevice::fill_image`, `fill_image_mask`): the transformed unit square is scan-converted like a path, so edges are anti-aliased by area and clips apply, and each covered pixel samples the image at its centre.
  - **Smoothing:** bilinear when the image is reduced or enlarged by at most 4/3 along either axis, or when it asks for `/Interpolate`; otherwise the nearest sample, so enlarged pixels stay sharp. This is pdf.js's rule at its default resolution.
  - **Grid fitting:** an axis-aligned or quarter-turned image has its device rectangle snapped to whole pixels, at least one each way, as MuPDF does, so abutting strips of a scan leave no seams.
- **`zune-jpeg` 0.4 → 0.5** (and `zune-core`): fuzzing the new path found an integer overflow in 0.4's scalar IDCT on corrupt coefficients. It panics in builds with overflow checks (debug, tests, fuzzing) and wraps silently in release, so the shipped WASM was never affected. 0.5.15 uses wrapping arithmetic there. The compress path uses the same decoder and gets the fix too. Licences are unchanged (MIT/Apache-2.0/Zlib).
  - *Rejected:* staying on 0.4 with `overflow-checks = false` for that one package. It saves about 46 KB of WASM, but cargo-fuzz sets overflow checks through `RUSTFLAGS`, which override per-package profiles, so the CI fuzz job could still hit the panic, and D14 allows none.
- **Gate** (`tests/harness/render.mjs`): pages with images are now compared too, in files with no JPX, JBIG2 or CCITT data (found by a byte scan, since image dictionaries are never in object streams), gated at 2%.
  - **Fixtures:** six image fixtures (an enlarged RGB image, a 1-bit stencil, a soft mask, a rotated image, an inline 2-bit Indexed image, and a gradient both enlarged and reduced): 0.000–0.077%.
  - **Corpus:** on tiers A/B, 43 such pages give median 0.004%, p90 0.245%, max 1.286%. The other pages are unchanged (18 paths, max 1.326%; 61 text, max 0.225%; 200 substitute, max 0.896% outside the two design-only pages).
  - Five image pages are listed in the gate with the reason, reported but not gated, because the difference isn't in drawing images: a CMYK photo (naive CMYK → sRGB until #119), an ICC space whose profile has an unknown filter (pdf.js uses `/Alternate`; #119), an image in an unknown filter (above), and two pages whose forms are hidden by optional content, which Quire doesn't apply yet.
  - Checked by eye side by side with pdf.js: the inline-abbreviation test, a grayscale photo, the CMYK photo (same image, different colours), and a hi-res logo at 0.25× (edges only).
  - The corpus pass (359 pages at 2×) takes 4.2 s, as before.
- **Fuzzing:** the `render` target also files its input as the data of eight image dictionaries (RGB with a soft mask and `/Matte`, 2-bit Indexed with a colour key, 16-bit CMYK with `/Decode` and `/Interpolate`, a stencil, 4-bit gray with an explicit mask, a 300 × 200 1-bit image, JPEG, and DeviceN through Flate), drawn enlarged, reduced and rotated, next to an inline image. Seeded with the tier-A corpus and 46 JPEGs taken from tier B, it found the `zune-jpeg` overflow above. After the upgrade, a further 4,020 runs over 300 s took coverage from 9.8k to 10.0k edges with no crashes.
- **Size:** WASM 1,954,601 → 2,029,464 bytes (binaryen 133): +29 KB for image drawing, +46 KB for `zune-jpeg` 0.5. That leaves about 66 KB under D6's 2 MiB, not enough for #118's JPX, JBIG2 and CCITT decoders in one module, so D62's deferred split (a separate render module, or a separate decoder module loaded on first use) has to be decided at the start of #118.

## D68 — WASM budget: image decoders in a separate, optional module (#118)
Decided 2026-11-21. Settles D62's deferred split (amended at #113/#114, "option 6"), now due: after D67 the WASM is 2,029,464 bytes, about 66 KB under D6's 2 MiB. What's left of rendering needs roughly 150–270 KB (estimates, not measured): JPX 60–150 KB, JBIG2 about 40 KB and CCITT about 10 KB (#118), shadings, patterns and functions 20–30 KB (#120), colour management 20–40 KB (#119).
- **Chosen (option 1 of 4):** the JPX and JBIG2 decoders go in a second WASM module, shipped as an optional package (working name `@sahilfruitwala/quire-codecs`), on the D66 pattern: the caller loads it once per WASM instance (working names `registerCodecs(await loadCodecs())`), and each worker registers its own.
  - **Boundary:** a decoder takes encoded bytes plus its parameters (`/DecodeParms`, a JBIG2 `/JBIG2Globals` stream's bytes) and returns samples. It needs no parsed document, so nothing but bytes crosses between modules. Once the codec module is loaded, the core calls it synchronously through a JS import, so rendering stays synchronous (D9).
  - **Without it:** pages render as today, and images in those codecs are left blank. Nothing else changes for callers who don't register it.
  - **CCITT stays in the core:** it's small and its encoder is already there.
  - **The core keeps** rendering, #119 and #120, each still measured against D6 as it lands. The 2 MiB budget is unchanged.
  - **Rust callers** get the decoders behind Cargo features; the split concerns only the WASM packages.
- *Rejected:*
  - **Rendering as its own module** (D62's first idea): rendering reads the parsed document throughout, and two WASM modules can't share memory, so it would need its own parser or copy large structures across. It's the largest change and duplicates code.
  - **A larger budget** (2.5–3 MiB): every user would download decoders that most documents never need.
- *For future reference, option 4: two builds.* One codebase with a Cargo feature, published as a light and a full WASM package, the full one carrying the decoders (and later anything else too big for the light one). It avoids cross-module calls and a second load step, but every feature would be built, tested and size-gated twice, and callers choose a build up front. Worth revisiting if the codec module's JS glue or its per-image call overhead proves costly, if more optional features pile up beyond decoders, or if a host can't load a second module.

## D69 — Render shadings and patterns (#120), stage 1
Fifth stage of D62, following D67. Written from ISO 32000 §7.10 and §8.7.
- **Functions** (`render::function`): sampled (type 0, multilinear), exponential (2), stitching (3) and PostScript calculator (4), plus arrays of 1-output functions for shadings. Unreadable functions are `None`; a calculator that fails mid-run (stack underflow, type error, more than 10,000 steps) stops and returns what it has, clipped to `/Range`.
- **Tint transforms:** Separation and DeviceN now go through their tint transform into the alternate space, replacing D63's gray-darkness stand-in, which remains only when the transform or alternate can't be read. `/None` still paints nothing.
- **Shadings** (`render::shading`): all seven types. Function, axial and radial shadings are evaluated at each pixel centre, axial and radial through a 1,024-step colour table over `t`, with `/Extend`. Free-form and lattice meshes are triangles; Coons and tensor patches are split into up to 64 × 64 grids (about one step per 4 device pixels) and become triangles. Triangles are filled by pixel centre without anti-aliasing, so shared edges leave no seams (clips still anti-alias the outline). Without a function, a mesh's colour is interpolated in sRGB, which is exact for RGB and gray. `/BBox` clips; `/Background` is painted under shading patterns only, as §8.7.4.3 says.
- **Patterns:** fills and strokes of paths, and text (fill and stroke modes), in shading patterns and in coloured and uncoloured tiling patterns. Pattern space is relative to the CTM the content stream started with (page, form, glyph or pattern cell). Setting a Pattern colour space with `cs` clears the pattern, so nothing is painted until `scn` names one.
  - **Tiling:** up to 64 cells are each drawn straight onto the page (exact at any zoom); more are drawn once into a tile at device resolution, with neighbouring cells' content where their `/BBox` reaches in, and the tile repeats over the clip. A tile over 8,192 pixels a side or the render budget falls back to cell-by-cell drawing, up to D62's 1,000,000 cells. Patterns are cycle-guarded and nest with forms.
  - **Not yet:** stencil image masks painted with a pattern (still skipped), Type 3 glyphs in clipping modes.
- **CMYK JPEGs:** subsampled CMYK and YCCK JPEGs, Photoshop's usual output, are now decoded for drawing. D67 skipped them because `zune-jpeg` 0.4 asserted on them; 0.5 decodes them. Found on tier C, where whole photos were missing.
- **Gate** (`tests/harness/render.mjs`): pages with shadings or patterns are compared too, gated at 2%. Ten new fixtures (axial, radial, function-based, free-form mesh, lattice, Coons patch, coloured tiling fill and stroke, uncoloured tiling at both drawing sizes, shading pattern fill/stroke/text, Separation and DeviceN tints): 0.000–0.195%. Tiers A/B have one such page (0.080%). `PatternTextInsideText` is listed as a known difference: pdf.js leaves out the stroke of pattern-filled text in render mode 2.
  - **Tier C** (not gated in CI, run by hand): 65 such pages, median 0.280%, p90 6.5%, 18 over 2%. The largest (40%, 32%) were the missing CMYK JPEGs above; with them decoded, those pages fall to 0.6% and 3.4%.
  - *Stage 2 triage* of the 18: each was checked side by side with pdf.js, and none shows a shading or pattern drawn in the wrong place or shape. Most differ only in colour: DeviceCMYK gradients and CMYK photos come out more saturated under the naive `(1 − c)(1 − k)` conversion than under pdf.js's fitted one (0000682 at 35.7%, 0000795 at 13.6%, 0000501 at 9.7%, 0000416 at 7.0%, 0000468 at 6.5%). The rest (2–4%) differ on anti-aliased text edges, as tier-C text pages did before #120. CMYK is common in print PDFs, so colour management (#119) is now the largest gap in real-world output.
- **Fuzzing:** the `render` target also files its input as mesh data for five shading dictionaries (drawn at quarter scale: random mesh data is mostly page-sized triangles), as a PostScript tint transform and function shading, and as a tiling pattern's content drawn both ways.
  - *Stage 3:* seeded with tier A, the tier-B JPEGs, 20 CMYK JPEGs from tier C and a few mesh and calculator seeds, capped at 64 KB per input. 2,745 runs over 15 minutes, then 4,146 over 10 minutes, took coverage from 9.6k to 11.4k edges with no crashes.
  - The first run managed 3 runs a second, and a random 60 KB input took 3 s. Sampling showed it was the triangle filler. Two fixes followed. Triangles are now filled row by row between their edges, so slivers cost their area, not their bounding box. Patch meshes skip patches off the visible area and are split into at most 2¹⁸ triangles per draw, with coarser grids when there are many patches. The gate's pixels are unchanged. With the quarter-scale mesh pages the target runs about twice as fast; many overlapping page-sized triangles still cost as much as that many page-sized fills.
- **Size:** WASM 2,029,464 → 2,092,268 bytes (+62 KB: functions ~19 KB, shading parsing ~11 KB, shading drawing ~10 KB, tiling ~7 KB), about 5 KB under D6's 2 MiB. Colour management (#119) won't fit in the main module as D68 planned; the budget has to be revisited before #119.

## D70 — WASM budget: make room by shrinking, keep 2 MiB
Decided 2026-11-21. D69 left the WASM about 5 KB under D6's 2 MiB, and #121 (transparency) and #119 (colour management, 20–40 KB) are next. Measured options: raise the budget, build everything at `opt-level = "s"` (−255 KB, but about 15% slower compress, undoing #85), two builds (D68's option 4), or shrink without touching speed. Chosen: shrink, keeping the 2 MiB budget.
- **Packed tables** (`packed.rs`): generated tables that were Rust arrays are now zlib data (`agl.bin`, `std14.bin`), inflated once on first use with the existing inflate and kept for the program's life. They are the Adobe Glyph List and Zapf Dingbats list with their code points, the CFF standard strings, and the Standard 14 glyph names, widths and built-in encodings. 83 KB of glyph-list data packs into 28 KB, and the Standard 14 data into 7 KB. The small encoding tables and font names stay as Rust constants. `gen-agl.py` and `gen-std14.py` write the `.bin` files and a loader. Both were checked to reproduce the old tables exactly before the change. A test checks the loaded counts and sample values, because bad data would otherwise give empty tables (D14: no panics). Runtime cost: one inflate of about 120 KB, the first time a glyph name or standard font is looked up.
- **Result:** WASM 2,093,418 → 2,031,516 bytes (binaryen 132; −61.9 KB), about 64 KB under 2 MiB. Tests, the corpus, redaction and outline gates, and the render gate are unchanged (same pixel figures as D69).
- **Benchmark** (WASM in Node 24, the 281-file corpus, builds interleaved in one process, 30 rounds): every operation's output is byte-identical to v1.13.0 (open, save, compress with and without subsetting, split, render, redact, whole-corpus merge). Times are within noise: median open −1.5%, save −3.0%, split 0.0%, compress with subsetting +2.8% (best-of time lower); an A/A run of v1.13.0 against itself varied ±5%. Unpacking takes 0.8 ms native, once per process. The script is `tests/harness/bench.mjs`, for later size or speed changes: it takes any number of built packages and exits 1 if their outputs differ.
- *Rejected after measuring:* building the dependencies that handle little data at `opt-level = "s"` (all but the inflate, JPEG and AES crates). It saved only 5.7 KB but made open about 6% slower and save and split 3–4% slower over 30 rounds. Moving the JPEG and AES crates as well would save 13 KB more, but on the compress and decryption paths #85 tuned.
- *Next, if more is needed:* the 333 KB data section also holds Unicode normalisation tables (`unicode-normalization`, through `stringprep`, used only for AES-256 passwords) and panic and format strings. And the whole-build `"s"` trade is still on the table for a later decision.

## D71 — Colour management (#119), stage 1
Sixth stage of D62, following D69. ICC profiles written from ICC.1:2010 (profile version 4.3) and ICC.1:2001-04 (version 2).
- **DeviceCMYK** without a profile uses pdf.js's fitted CMYK → RGB polynomial (`colour::cmyk_to_srgb`), replacing D62's naive `(1 − c)(1 − k)`. The coefficients come from pdfjs-dist 6.5.438 (`DeviceCmykCS`, Apache-2.0, Mozilla), a permissive source CLEAN_ROOM.md allows; THIRD_PARTY_NOTICES carries the notice and the licence text. Until now pdf.js was only a black box. Chosen over bundling a CMYK profile, so unmanaged CMYK looks as it does in pdf.js, the gate's reference. Pure K is a dark gray (44, 46, 53), as pdf.js shows it. It also applies to Separation and DeviceN colours whose tint transforms end in DeviceCMYK.
  - *Alternative, for later:* pdf.js in browsers instead runs DeviceCMYK through `CGATS001Compat-v2-micro.icc`, an 8.4 KB CC0 profile it ships. Quire's ICC code reads that profile (the `icc-cmyk` fixture uses it), so switching would cost a few KB and one line.
- **ICCBased** (`render::icc`): gray (`kTRC`) and RGB matrix/TRC profiles (`rXYZ`/`gXYZ`/`bXYZ` with `curv` or `para` curves), and `AToB` lookup tables (`mft1`, `mft2`, `mAB `: A curves, CLUT, M curves, matrix, B curves) for gray, RGB and CMYK input, with XYZ or L*a*b* connection spaces (v4 and v2 legacy Lab encodings). Gray and RGB use their matrix/TRC model when they have one; otherwise the first of `A2B0`, `A2B1`, `A2B2` (perceptual first, as pdf.js's qcms). The PCS goes to sRGB through the D50 → D65 Bradford matrix. Device-link, abstract and named-colour profiles, other input spaces, and profiles that don't match `/N` fall back to the alternate space, as before.
  - Profiles are parsed once per stream and cached on the `Document` (each re-decode would also count against D10's decode limit). Offsets, counts and tables are bounds-checked and capped (2²² CLUT entries, 2¹⁶ curve entries); a bad profile is refused.
- **Not yet (stage 2):** rendering intents (`ri`, `/Intent`; today the perceptual table is used whatever the intent), CalRGB and CalGray (still device RGB and gray), OutputIntents, overprint.
- **Gate** (`tests/harness/render.mjs`): pdf.js now colour-manages ICCBased spaces with its qcms WASM module, as it does in browsers. In Node it needs `useWorkerFetch`, `wasmUrl` and its package files served to its synchronous XHR and `fetch`, which the harness provides. DeviceCMYK stays on pdf.js's polynomial (no `iccUrl`), as in Quire. Three fixtures (`icc-cmyk` through the CGATS profile as fills and an image, `icc-rgb` with Adobe-RGB-like primaries, `icc-gray` with a linear TRC) are compared by exact colour, within 4 levels per channel. pixelmatch's 0.1 threshold let v1.13.0's wrong colours pass, so it's not used for them. All three pass at 0.000%, and v1.13.0 fails all three (94%, 75%, 100%). Spot values are within 2 levels of qcms: cyan (0, 174, 239) against (0, 173, 239), magenta (236, 0, 140) against (234, 2, 140). On tiers A/B the CMYK photo listed as a known difference since D67 is now at 0.000% and gated, as is the ICC page with an unknown filter (0.143%).
  - **Tier C** (not gated in CI; both builds run by hand against the same ICC-aware gate): pages over their gate fall from 70 to 33 among image pages (max 60.7% → 8.5%), from 16 to 1 among shading pages (35.7% → 3.9%), from 24 to 1 among text pages (10.2% → 3.9%) and from 1 to 0 among path pages. Substitute pages are unchanged (24 over 4%, glyph design, D66).
- **Speed.** The first version made tier C render 10% slower, and up to 5× slower on files of ICC-tagged or CMYK photos: profiling showed every image pixel paying for `powf` (sRGB curve and gamma curves), a heap allocation and a 2ⁿ-corner CLUT interpolation. Four fixes followed, with the same output to within a level:
  - *sRGB profiles are skipped:* a matrix/TRC profile whose primaries and curves match sRGB (within 0.003 and 0.002) is treated as DeviceRGB. Most ICC-tagged photos carry one.
  - *Simplex interpolation* in CLUTs (tetrahedral for 3 inputs, as in qcms): n + 1 corners, not 2ⁿ (5 rather than 16 for CMYK).
  - *Tables instead of `powf`:* gamma and parametric curves are sampled into 1,024-step tables when a profile is read, and the sRGB curve is a 4,096-step table.
  - *A colour cache per image:* images of up to 4 components of up to 8 bits keep 4,096 recent colours in a direct-mapped cache. This applies to every colour space converted per pixel (ICC, Lab, tint transforms, the CMYK polynomial).
  - *Result:* tier C renders 2.6% faster than v1.13.0 overall (279.4 s → 272.2 s, WASM, first 3 pages at 2×, best of 2). A few files of CMYK-profile photos stay slower (worst +58%, 0.6 s → 1.0 s), since each pixel needs a lookup-table transform. Instruction counts (callgrind, native): 0000826 16.9 → 15.7 billion, 0000991 4.5 → 7.6 billion. Tiers A/B (`bench.mjs`, 15 rounds): render −0.1%; open, compress and redact within noise, with byte-identical output.
- **Fuzzing:** the `render` target also files its input as the profile of an ICCBased space with `/N` 1, 3 and 4, used for a fill and an image. Seeded with the CGATS profile and the fixtures' RGB and gray profiles, 4,439 runs over 10 minutes took coverage from 5.2k to 5.7k edges with no crashes.
- **Size:** WASM 2,031,516 → 2,057,346 bytes (+25.8 KB: ICC parsing and transforms, sRGB detection, the polynomial, the colour cache), about 39 KB under D6's 2 MiB.

## D72 — Render speed against MuPDF: glyph cache and faster row blending
Decided 2026-11-22. A three-way benchmark (D65's method, run outside this repo per D18: Quire WASM, pdf.js 6.5.438 and MuPDF.js 1.28.6 in Node 24) over 576 pages: every comparable tier-A/B page of each gate kind, plus about 60 evenly spaced tier-C pages per kind.
- **Two measures.** *Warm* is D65's: the document is open and each page renders three times, keeping the best. MuPDF keeps decoded images and glyph bitmaps between renders, so this measures re-rendering (zoom, scrolling back). *Cold* opens the document afresh for each render, as on first view.
- **Before** (v1.13.0 plus D71), Quire against MuPDF in total: cold 1.90× at 0.25× scale and 2.56× at 1.5×; warm 6.37× and 4.67×. Text at preview size was 1.9× cold. Images were 2.6–4.1× cold and up to 30× warm, gradients and patterns 2.3–2.8× cold. Line art was level. Quire was about level with pdf.js overall.
- **Glyph cache** (`DrawDevice::fill_glyph`, a new `Device` method whose default fills the outline as before): a filled glyph's coverage is rasterised once per outline, device size and rotation (the matrix's linear part) and quarter-pixel position, then blended at each use with the current colour, alpha and clip. Glyphs over 256 device pixels to the em are filled as paths, and the cache is emptied past 8 MB. Snapping to quarter pixels, as MuPDF does, moves text pages slightly in the gate (p90 0.078% → 0.213%, max unchanged at 0.619%).
- **Row blending:** fills and cached glyphs share one row blender (`Ink::row`). It takes the row's pixels as one slice instead of indexing per pixel, and under a plain rectangular clip computes the row's clip share once, with no per-pixel lookup inside the rectangle. The pixels are unchanged (line-art pages identical in the gate). On a text-heavy tier-C page this took 2.11 → 1.20 billion instructions.
- **After**, against MuPDF in total: cold 1.82× and 2.26× (Quire faster on 438 of 576 thumbnails, up from 367); warm 6.19× and 4.02×. Text pages at preview size: cold 1.92× → 1.37× (A/B), and thumbnails now faster than MuPDF (0.64×). The render gate's corpus pass went from 5.3 s to 4.2 s.
- **Next:** images are now the largest gap (3.5–4× cold, 8–27× warm). Keeping decoded images, and glyphs, between renders would close most of the warm gap. Decoding JPEGs at reduced size for thumbnails, and cheaper image sampling, would close part of the cold one.
- **Size:** WASM 2,057,346 → 2,064,779 bytes (+7 KB), about 32 KB under D6's 2 MiB.

## D73 — Keep decoded images between renders
Decided 2026-11-22, following D72. Decoded image XObjects were cached per render, and each render decoded every image again. MuPDF keeps them in its store, which was most of the re-render gap (images 8–27× behind).
- **Cache** (`render::ImageCache`, on the `Document`): keyed as before by object and drawn size in pixels, so re-rendering a page at the same scale (scrolling back, a second thumbnail pass) reuses its images. A different zoom decodes again at its own size. Up to 64 MB per document, emptied when full, and cleared on every edit (`set`, `add`, `trailer_mut`, `restore`), like the other per-document caches. Entries are `Arc`, so `Document` stays `Send` (D13; a new test checks it). Images held there no longer count against a single render's `max_bytes`, since the cache has its own limit. A test edits an image after rendering it and checks the next render shows the edit; with the clearing removed, it fails.
- **Memory:** a document that has been rendered can keep up to 64 MB of decoded images until it is edited or dropped. MuPDF's store holds such data too. If WASM callers need a lower ceiling, a setting or a `clearCaches()` is the follow-up.
- **Benchmark** (D72's setup, re-run on a new machine against the D72 build): re-render (warm) against MuPDF in total 6.61× → 1.79× at 0.25× and 4.03× → 2.44× at 1.5×. Image pages 25.4× → 2.5× (A/B thumbnails) and 5.9× → 2.5× (tier C previews). First view and output are unchanged (`bench.mjs` render −3.2%, byte-identical).
- **Not yet:** fonts and glyph bitmaps still start afresh each render. Fonts use `Rc`, which a `Send` document can't hold, so they belong in a render cache the caller keeps next to the document (the WASM `Pdf` could own one).
- **Size:** WASM 2,064,779 → 2,065,005 bytes.

## D74 — Keep fonts and glyphs between renders: `RenderCache`
Decided 2026-11-22, following D73. Fonts (with their glyph outlines) and D72's glyph bitmaps were rebuilt for each render. They can't live on the `Document`, whose caches hold `Arc`s so it stays `Send` (D13), while fonts use `Rc`.
- **API:** `RenderCache` (exported), which the caller keeps next to the document. `Document::render_page_with(index, &opts, &mut cache)` uses it; `render_page` is unchanged and uses a throwaway one. The WASM `RawPdf` owns one per document, so `pdf.renderPage` gets the benefit with no API change.
- **Staleness:** the cache records the document's *stamp* and the substitute `FontSet`'s address and stamp, and empties itself when any differs. A stamp is a globally unique number, taken when a document is created and again on every edit (`set`, `add`, `trailer_mut`, `restore`; the xref rebuild makes a new document) and when `FontSet::add` runs. A count of edits wouldn't do: another document, or the same one edited differently, could reach the same count. Address alone wouldn't do for `FontSet`: `add` changes it in place when nothing else shares it. Past 512 fonts, the cache starts afresh; glyphs stay capped at 8 MB (D72).
- **Tests:** a cached render matches an uncached one; registering a substitute after a render draws with it; editing the page content, and replacing a font object, show in the next cached render. Removing the document-stamp check, or the font-set check, makes the test fail.
- **Benchmark** (D72's setup, against the D73 build on the same machine): re-render against MuPDF in total 1.79× → 1.13× at 0.25× and 2.44× → 2.25× at 1.5×. Text pages re-render faster than MuPDF at thumbnail size (0.80× on A/B, 0.84× on tier C; were 2.5–2.7×), and 2.1× at preview size (were 3.1–3.3×). Substitute-font thumbnails: 0.85× (were 1.5–2.5×). First view is unchanged (`bench.mjs` render −2.8%, byte-identical).
- **Size:** WASM 2,065,005 → 2,067,968 bytes, about 29 KB under D6's 2 MiB.

## D75 — Faster first view of images
Decided 2026-11-22, following D74. On first view (cold), image pages were the largest gap to MuPDF: 3.6× (A/B) and 2.6× (tier C) at 0.25×, 4.0× and 2.7× at 1.5×. Profiling the worst thumbnail showed most of the time in per-pixel work on source pixels that were then averaged away: unpacking, CMYK → sRGB and YCCK conversion.
- **Reduce in sample space:** a reduced image (D67's box filter) with no soft mask, explicit mask or colour key, and not Indexed, is averaged in its own decoded samples, and each output pixel is converted once. That is up to fx × fy fewer conversions. The average keeps its fraction (a 1-bit checkerboard is mid gray). Averaging before a non-linear conversion (CMYK, ICC) differs slightly from averaging after, but on the 108 benchmark image pages the difference to pdf.js is unchanged: at 0.25× median 1.202% before and after, p90 5.170% → 5.189%, max the same; 1.5× identical. Indexed images keep the old order, since an average of palette indices is no colour, as do masked images, since alpha is per source pixel.
- **YCCK JPEGs:** rounding with `+ 0.5` instead of `f32::round`, which this build calls through software `roundf`, a quarter of decoding such photos. The bytes are the same for the clamped range.
- **Unreduced images and drawing** (byte-identical output, checked with `bench.mjs`): the box filter's flush skips the division for 1 × 1 blocks; a mask the size of its image is read without scaling; `draw_raster` takes each canvas row once and, under a plain rectangular clip, works out the clip per row (`RowClip`, exactly `Clip::at`'s values).
- **Result** (cold, against MuPDF, same machine, against the D74 build): image pages 3.56× → 2.17× (A/B) and 2.57× → 1.64× (tier C) at 0.25×; 3.98× → 3.53× and 2.73× → 2.48× at 1.5×. Image and shading pages in total: 2.43× → 1.76× at 0.25×, 2.64× → 2.46× at 1.5×. A worst-case CMYK-photo thumbnail went from 460 to 192 ms natively.
- **Not done:** decoding JPEGs at reduced size (DCT scaling, which MuPDF has) would cut thumbnails further, but zune-jpeg has no such option, so it would mean patching or replacing the decoder. At preview size what's left is spread over small per-pixel costs in sampling and blending: bilinear sampling in floating point, bounds checks. Fixed-point sampling, or WASM SIMD (which needs a build decision), are the next steps there.
- **Size:** WASM 2,067,968 → 2,070,173 bytes, about 27 KB under D6's 2 MiB.

## D76 — Fixed-point image sampling
Decided 2026-11-23, following D75's "not done". At preview size the rest of the image cost was per-pixel floating point in `draw_raster`: a fresh `f64` position per pixel, `floor` and clamping for each of the four bilinear pixels, `f32` interpolation and blending, and bounds checks per pixel.
- **Integer path:** images (not pattern tiles or stencil masks, which keep the old path) step their image position along each row in 32.32 fixed point. Bilinear weights are the top 8 bits of the fraction, and the two rows are read directly when all four pixels lie inside the image. The blend is integer, and an opaque, fully covered pixel is copied as it is. Every product is bounded in the code's comments and fits `u32`.
- **Accuracy:** within one level of the floating-point path (tests compare the two over random images, positions, coverage and translucent pixels). The exception is samples on pixel boundaries. A first version truncated to fixed point, and the steps added up just below a boundary, so images enlarged 1.5×, 4/3× and so on took the neighbouring pixel on every third column (0.166% of pixels on the 1,300 image pages more than 2 levels off at 1.5×). The conversion now rounds, and each row starts 2⁻¹² pixel further on. That is far above the drift along any row (under 2⁻³³ a step) and too small to see, so exact boundaries pick the pixel after, as the floating-point path does. What's left (0.013% of pixels more than 2 levels off at 1.5×, 0.001% at 0.25×) are boundaries where the floating-point path's own rounding fell just short. A test draws alternating columns at non-dyadic scales over 6,000-pixel rows. It fails without the offset.
- **Render gate:** tier A/B is unchanged, figure for figure. Tier C fails on the same pages as before. Image pages: p90 0.811% → 0.810%, max 8.477% → 8.414%. Shading pages: p90 0.867% → 0.865%.
- **Result** (cold open and render of every page pdf.js finds an image on among the first three pages of each tier-A/B/C file, 1,300 pages; Node 24, builds and MuPDF.js 1.28.6 interleaved in one process, median of 3, geometric mean): 18.1% faster at 1.5×, 2.7% at 0.25×. Against MuPDF that is 1.74× → 1.42× at 1.5× and 1.10× → 1.07× at 0.25×. This page set is image pages only, so the ratios aren't comparable with D75's mixed set.
- **Not done:** WASM SIMD (a build decision: it drops older browsers), and the same treatment for stencil masks and tiles. Those were rare in the benchmark pages.
  - *WASM SIMD measured 2026-11-30 and not taken:* a build with `-C target-feature=+simd128` (and `wasm-opt --enable-simd`), relying on the compiler to vectorise, is 7.4 KB larger (2,069,646 → 2,077,024 bytes) and gives byte-identical output. Speed is unchanged: the 153 tier-C CMYK pages −0.4% at 1.5× (median of 7) and +0.1% at 0.25× (median of 9), against ±0.1% for the same package run twice. `bench.mjs` on tiers A + B moves only within its noise (render best run +4%, median −3.8%). Gains would need hand-written SIMD in the hot loops (bilinear sampling, the IDCT, colour conversion). That's a larger change, and it still drops browsers older than Chrome 91, Firefox 89 and Safari 16.4.
- **Size:** WASM 2,070,190 → 2,073,212 bytes (+3.0 KB), about 24 KB under D6's 2 MiB.

## D77 — Thumbnails: Quire's image reduction, not a reduced-size JPEG decoder
Decided 2026-11-23, following D76. D75 proposed decoding JPEGs at reduced size (DCT scaling), which zune-jpeg lacks. Before forking it, a callgrind profile of 40 random JPEG pages drawn at 0.25× (the new `render_bench` example) showed where the time goes. zune-jpeg took about 10% in all, and only about 6% in the stages a reduced decode removes (IDCT, upsampling, colour conversion), since Huffman decoding stays at full size. Quire's own work on every source pixel took about 35% (`load`, `unpack`, `plane`), and undoing PNG predictors 14%.
- **Chosen:** speed up Quire's reduction instead.
  - **8-bit images** (every JPEG): a reduced image's samples are summed straight from its bytes, whole pixels at a time for 1, 3 and 4 components, without unpacking each row to `u16`. The output is byte-identical.
  - **Masked images:** a reduced image with a soft or explicit mask is now averaged in its own samples too (D75 left it out), weighing each sample by its alpha. The colour is the alpha-weighted mean, converted once per output pixel and drawn at the block's mean alpha. That is exact for linear spaces, and for others it differs in the same way D75's averaging does. Images with a colour key or a matte, and Indexed images, keep converting each source pixel. A test draws a reduced image of alternating opaque red and transparent blue columns: it shows half-covered red, and an unweighted average fails it.
- **Accuracy:** the tier A/B and tier C render gates are unchanged, figure for figure (they render at 2×, where reduction is rare). At the scales the change affects, the pages that differ from D76 were compared with pdf.js at that scale: 159 pages at 0.25× and 88 at 1.5×. No page's mean error moved by more than 0.05 levels either way, and the medians are equal.
- **Result** (D76's benchmark: 1,300 image pages, cold, WASM in Node 24, against D76's build): 11.4% faster at 0.25× and 2.9% at 1.5×. Against MuPDF.js 1.28.6 that is 1.07× → 0.95× (faster than MuPDF) at 0.25× and 1.43× → 1.38× at 1.5×. Natively, on the 981 JPEG pages at 0.25×, the total went from 27.6 s to 21.7 s.
- *Measured and dropped:* a per-pixel `png_undo` (in place, a loop per filter, whole pixels at a time). It added only 0.3% at 0.25× natively and cost 5.0 KB of WASM.
- *Not done:* the zune-jpeg fork. It would save at most the 6% above and means vendoring and maintaining about 9,700 lines. Worth reconsidering only if a profile of JPEG-only pages shows the decoder's later stages dominating.
- **Size:** WASM 2,073,212 → 2,075,322 bytes (+2.1 KB), about 21.8 KB under D6's 2 MiB.

## D78 — Transparency, stage 1 (#121)
Decided 2026-11-23. Before this, the renderer drew constant alpha only. Pages with soft masks, groups or blend modes were drawn wrong, and the render gate didn't compare them. Formulas from ISO 32000-2 §11.3.5 (blend functions), §11.3.6 (compositing), §11.6.5 (soft masks) and §11.6.6 (groups).
- **Blend modes:** all 16 (`render::blend`), from `/BM` as a name or an array (the first known name wins). An object painted in a mode other than Normal (a path, a shading, a text-showing operator, an image) is drawn into an isolated layer and composited onto the page with the blend function. That is exact for a single object.
- **Transparency groups** (forms with `/Group /S /Transparency`) draw into a layer, starting with alpha 1, Normal blending and no soft mask, and are then composited at the outer alpha and soft mask.
  - **Isolated groups** start transparent and are composited with the blend formula.
  - **Non-isolated groups** start from a copy of the backdrop, so objects inside blend with the page. They are composited as `lerp(backdrop, layer, alpha × mask)`, which is algebraically the spec's backdrop removal followed by Normal compositing, at any group alpha.
  - A non-isolated group in a mode other than Normal is drawn isolated (stage 1).
- **Soft masks** (`/SMask` in an ExtGState): the group `/G` is drawn once, under the CTM in force, over `/BC` in the group's colour space for luminosity (black by default) or over nothing for alpha. The mask then takes luminosity (0.3, 0.59, 0.11) or alpha, through `/TR` as a 256-entry table.
  - **Applied like a clip:** the device multiplies the mask into its effective clip, so every drawing path honours it with no layer. That is exact with Normal blending.
  - **Lifetime:** `Q` and `/SMask /None` end it. A group switches it off inside and applies it when compositing.
  - **Cache:** masks are cached by mask dictionary and CTM, because documents set the same one again and again.
  - **Only within the clip:** a mask is drawn only over the clip in force when it is set, on a canvas that size. The clip can only narrow while the mask applies.
- **Layers:** sized to the canvas, and only the group's rectangle (the clip at its start) is cleared, copied or composited. A finished layer's buffer is kept for the next group. If no layer fits under the render limit, the group is drawn straight onto the page.
- **Render gate:** pages with groups, soft masks or blend modes are now compared, in a `transparency` category gated at 2%. Five new fixtures (the 16 blend modes, group opacity, isolated and non-isolated groups, luminosity and alpha soft masks) match pdf.js at 0.000%.
  - **Tier A/B:** 3 pages, max 0.010%.
  - **Tier C:** 122 pages, median 0.123%, p90 1.236%, max 7.171%. Before this change the same pages were at median 1.502%, p90 17.643% and max 80.610%. 78 moved closer to pdf.js and none further.
  - **Over 2%:** 10 pages. 7 of them are unchanged from before, so something other than transparency causes them.
  - **Other categories:** every one is unchanged, failing on exactly the same pages.
- **Speed** (cold, WASM, against MuPDF.js 1.28.6):
  - **The 122 transparency pages:** 1.34× → 1.82× of MuPDF at 1.5×, and 1.32× → 1.39× at 0.25×. Before, they skipped this work and drew wrong.
  - **All 1,300 image pages:** 1.38× → 1.43× at 1.5× and 0.95× → 0.96× at 0.25×. That difference is the transparency pages among them.
  - **Worst page:** six page-sized gradient soft masks, about 7× its old time, mostly drawing the gradients. Making shadings write opaque, fully covered pixels directly and making their per-pixel loop generic cut that page's instructions by 27%.
- **Not done (stage 2):** knockout groups (`/K`), group colour spaces (`/CS`, blending happens in sRGB), page-level groups, non-isolated groups in other blend modes, and `/TR` arrays. Faster large shadings, or soft masks drawn at lower resolution, would close most of the preview gap.
- **Size:** WASM 2,075,322 → 2,090,342 bytes (+15.0 KB), about 6.8 KB under D6's 2 MiB. Blend names come from a table and the mask cache is a list, which saved about 3 KB.

## D79 — Faster shadings: rows and lazy colour tables
Decided 2026-11-24, following D78, where most of the extra time on transparency pages at preview size went to large gradients (often a soft mask's group) and to building colour tables.
- **A row at a time:** axial and radial shadings now go through a row-based loop. Each row's slice of the canvas and its clip (`RowClip`, exactly `Clip::at`'s values) are worked out once. A pixel's position and its table index use the same arithmetic as before. The worst soft-mask page (tier C 0000319, six page-sized gradient masks) went from 2.19 to 1.52 billion instructions (−31%).
- **Lazy colour tables:** every shading draw built all 1,024 table entries, each through the shading's colour space, so through a tint transform for Separation and DeviceN (often a PostScript calculator function of about 8,000 instructions). That happened even for a shading a few pixels wide: one page set drew shadings 2,454 times. Entries are now computed the first time a pixel needs one, with the same formula, and kept for the draw as colours and as opaque pixels. On the 12 slowest transparency pages that cut instructions by 17.6%.
- **Same output:** byte-identical to D78 on all 1,422 benchmark pages at 1.5× and 0.25×.
- **Result** (cold, WASM, against MuPDF.js 1.28.6, against D78's build):
  - **122 transparency pages:** 1.83× → 1.74× at 1.5×, and 1.41× → 1.30× at 0.25×.
  - **All 1,300 image pages:** 1.45× → 1.43× at 1.5×, and 0.97× → 0.96× at 0.25×.
- **What's left** on the slowest transparency pages is spread out: image decoding and per-pixel image work (no line over 1% of the total), function-based shadings evaluated per pixel, and soft-mask compositing.
- **Size:** WASM 2,090,342 → 2,093,236 bytes (+2.9 KB), about 3.9 KB under D6's 2 MiB. The next feature needs a size decision first.

## D80 — SASLprep of our own: 112 KB back
Decided 2026-11-24, following D79, which left about 3.9 KB under D6's 2 MiB. Measured: the `stringprep` crate (SASLprep of AES-256 passwords, D30) and the Unicode crates it brings (`unicode-normalization`, `unicode-bidi`, `unicode-properties`) were 148.7 KB of the WASM, more than 7%, for one small job.
- **Chosen:** our own SASLprep (RFC 4013, the stringprep profile of RFC 3454, `saslprep.rs`), on Unicode 3.2 as RFC 3454 defines it. That covers the B.1 and C.1.2 mapping, NFKC (full compatibility decomposition, canonical ordering and canonical composition, with Hangul handled algorithmically), the prohibited tables (C.1.2, C.2.1–C.9), the bidi rules (D.1, D.2) and unassigned code points (A.1).
  - **Tables:** `scripts/gen-saslprep.py` generates them from Python's standard library: the RFC 3454 tables in `stringprep`, and the Unicode 3.2 database in `unicodedata.ucd_3_2_0`. The data is under the Unicode licence, already on the allowlist.
  - **Packing:** they are a D70 packed file of 17 KB. Sorted sections are stored as LEB128 differences, which shrank them from 33 KB. They are unpacked on the first non-ASCII password.
- **Tested against a reference:** the generator also writes 27,770 reference results (7,741 of them rejections) from Python's Unicode 3.2 NFKC and RFC 3454 tables, and a test checks every one. They cover each code point the tables concern on its own, combining-mark sequences, Hangul jamo and random mixes. RFC 4013's examples are tested too.
- **Behaviour:** the crate mixed versions: RFC 3454's unassigned table, with current Unicode for NFKC and bidi. Unicode 3.2 throughout is what the RFC specifies, and characters assigned after 3.2 are rejected as unassigned either way. As before, a password SASLprep rejects is still tried as its raw UTF-8 bytes, and a prepared password that differs is tried both ways. ASCII passwords without control characters are unchanged, as before.
- **Size:** WASM 2,093,236 → 1,981,068 bytes (−112.2 KB), about 116 KB under D6's 2 MiB. That's room for the features after #121 without D70's speed trade or D68's split.
- *Not needed now:* D70's other idea, panic and format strings (part of the 268 KB `.rodata`). Also measured and kept: zlib-rs and miniz_oxide both inflate, by design (#86). miniz redoes streams zlib-rs finds corrupt.

## D81 — Render failures checked against a second reference
Decided 2026-11-24. Tier C still had 48 pages over their gate after D78–D79. pdf.js is the gate's only reference, so a failure can't tell whether Quire or pdf.js is wrong. For each failing page, Quire's and pdf.js's renders were compared with MuPDF's, run as a black box outside the repo (D7, D18): where pdf.js and MuPDF agree and Quire doesn't, the bug is Quire's; where Quire and MuPDF agree, it's pdf.js's.
- **Bug: a mask finer than its image.** Some exporters write text as a tiny solid-colour image (2 × 2) whose shape is all in a much larger soft or explicit mask (453 × 186). Quire built the raster at the image's size, sampling the mask at four points, so words came out as blocks. Such an image is now drawn on the mask's grid, each pixel taking the colour of the image pixel it falls in. Fixed 0000079, 0000360 (3 pages), 0000395 (2) and 0000504; 0000360 went from 3.2–5.3% off pdf.js to 0.10–0.28%.
- **Bug: Adobe RGB JPEGs.** After the headers alone, zune-jpeg can report CMYK for a three-component JPEG with an Adobe marker whose transform is 0 (untransformed RGB), and it then decodes the image as RGB. Quire asked for CMYK, got an error, and left the image out. The output is now chosen by the frame's component count. 0000945's photos are drawn again.
- **pdf.js wrong, listed as known in the gate:**
  - 0000744: pdf.js leaves out most of the text.
  - 0000825: a Multiply blend over a photo, which pdf.js draws flat.
  - 0000558, 0000552: soft-masked artwork.
  - On these Quire is within 0.8–3.7% of MuPDF, and pdf.js 2.9–6.4% off.
- **Scans, listed as known in the gate:** 0000356 and 0000247 are scans that each renderer resamples its own way. pdf.js and MuPDF differ from each other as much as from Quire.
- **Checked and kept: the enlargement rule.** Quire smooths an enlarged image up to 4/3× and keeps its pixels sharp beyond that, unless `/Interpolate` asks otherwise. Measured with a checkerboard, that is exactly pdf.js's rule; MuPDF smooths up to 2×. Matching the reference stays the choice.
- **Result, tier C:**
  - Image pages over 2%: 35 → 25 (p90 0.810% → 0.757%).
  - Transparency pages: 10 → 0 (p90 1.236% → 0.354%).
  - Text pages: 2 → 1.
  - No page newly over its gate. Tier A/B unchanged.
- **Size:** WASM +344 bytes.

## D82 — The rest of tier C checked against a second reference
Decided 2026-11-24, following D81. Tier C had 51 pages over their gate: 25 image, 24 substitute-font, 1 text and 1 shading. Each was checked the D81 way: Quire's and pdf.js's renders against MuPDF's, run as a black box outside the repo (D7, D18). For substitute fonts, Quire was also rendered with pdf.js's own Foxit faces registered (D66's bring-your-own-fonts), so that glyph design drops out and only placement is left. Six Quire bugs were found and fixed, and the gate had two bugs of its own.
- **Bug: Latin text in CJK fonts.** Predefined CMaps aren't bundled (#125), so a code in `UniGB-UCS2-H` and the like was read as its own CID. Latin text set in a CJK font that isn't embedded then took each letter's width from another CID's `/W` entry, and letters were stretched or squashed into each other. Printable ASCII in the `Uni{CNS,GB,JIS,KS}-{UCS2,UTF16}-{H,V}` CMaps now maps exactly: U+0020–007E to CIDs 1–95, except Japan1, where `\` is CID 97 and the codes after it shift (CID 61 is ¥). The ranges come from Adobe's `cmap-resources`; `-V` CMaps use their `-H` CMap for ASCII; half-width and other CMaps keep CID = code. An embedded CID font now also gets the right glyph for those codes. Eight tier-C files (all four collections): against MuPDF, 6.6–9.4% → 2.0–4.7%, the rest being glyph design.
- **Bug: TCPDF's OpenType fonts.** A CIDFontType2 can hold CFF outlines (OpenType in `/FontFile2`), and its `/CIDToGIDMap` was ignored for them, so every glyph was another. 0000693: 2.195% → 0.333%.
- **Bug: reduction factors.** An image was box-filtered by whole factors (⌊2874 / 948⌋ = 3), which can leave a bilinear step of nearly 1×. That step blends neighbouring pixels about half and half, so scans came out softer than in either reference. Factors are now powers of two, halving while more than 2 image pixels fall on a device pixel (sizes rounded up), as pdf.js does: the bilinear step then always reduces by more than 1× and at most 2×. A hard edge reduced 2874 → 948 px is now 0 px different from pdf.js (it was spread over 1.5 px, against pdf.js's 0.83). 0000219: 8.17% → 0.017%. Rasters stay within D67's bound of 2× the drawn size per axis.
- **Bug: reduced images drifted.** A reduced image whose size isn't a multiple of its factor ends in a partial block (3,507 rows halved are 1,753.5 rows of raster), but its raster was stretched over the whole image, shifting rows by up to half a block towards that edge. On 300-dpi A4 scans the offset against both references grew from 0.04 px at the top of the page to 0.35 px at the bottom. A raster now carries its image's extent in raster pixels (`Raster::extent`), and drawing maps over that. This fixed the most pages of the six: 97 better, none worse beyond 0.11%; image p90 0.727% → 0.591%.
- **Bug: thin text strokes.** Strokes thinner than a device pixel are widened to one, as pdf.js does for paths. For glyph outlines (render modes 1, 2, 5, 6) pdf.js and MuPDF keep the width (a zero width is still a hairline), so faux-bold text (fill and stroke at 0.2) came out heavy. `StrokeStyle::text` keeps it. 0000062: 3.35% → 1.48%.
- **Bug: nearest-sample ties and the smoothing rule.** Enlarged 1.5 (or 2.5…) times, every third device pixel samples exactly on a boundary between image pixels. Quire took the pixel after; pdf.js takes the one before, along both axes and in all four orientations. And pdf.js smooths an image only when both scales are at most 4/3, while D67's rule smoothed when either was. Both now follow pdf.js (`TIE_BIAS` is −2⁻¹² pixel, and the floating-point path takes ⌊x − 2⁻¹²⌋). 0000446: 4.06% → 0.032%; 0000783: 3.21% → 0.011%. The rotated-image fixture went 0.065% → 0.185%: pdf.js's canvas breaks diagonal ties its own way.
- **Gate bug: CMaps.** pdf.js was given no `cMapUrl`, so it failed to load fonts with predefined CMaps, drew none of their text, and returned the error message where `classify()` expected a font. Such pages were compared against blank text. pdf.js now gets its CMaps; CJK fonts that aren't embedded are skipped, as intended (37 pages), and embedded ones are drawn in the reference (0000657 p3: 2.012% → 0.251%). A font pdf.js couldn't load makes a page incomparable.
- **Known, not Quire's** (listed in the gate; `KNOWN` now takes `"file pN"` for one page):
  - pdf.js wrong: draws Times `timesb` as sans (0000090); draws embedded Arial Narrow heavier and wider (0000110, 0000467, 0000716); stretches a page-sized image about 0.9 px wider (0000542, 0000597; Quire matches MuPDF across); smooths a 1.5× image although its own rule says not (0000875, at some image sizes only: a canvas quirk; MuPDF smooths up to 2×).
  - Glyph design: substitute serif faces, where Quire with pdf.js's Foxit faces registered is 0.28–0.68% from pdf.js (0000945, 0000816).
  - Resampling: a full-page scan where, blurred by 1.5 px, Quire and pdf.js are identical (0000916); a flyer drawn as one enlarged, rotated JPEG (0000683 p2), where pdf.js and MuPDF differ from each other more than from Quire.
- **Result, tier C** (pages over their gate, before → after):
  - Image: 25 → 0 (11 listed as known). Over all 900 pages, median 0.108% → 0.088% and p90 0.757% → 0.514%; as gated (886 pages), median 0.085%, p90 0.458%, max 1.859%.
  - Substitute: 24 → 0 (one file known); p90 2.130% → 0.977%.
  - Text 1 → 0, shading 1 → 0; transparency p90 0.354% → 0.288%.
  - Tier A/B: no page over its gate; images median 0.007% → 0.002%, p90 0.248% → 0.145%.
- **Speed** (native `render_bench`, the 900 tier-C image pages, median of 3, two rounds against the build before these changes): 0.25× +0.6% and +2.9%, 1.5× +1.6% and +2.8%. Power-of-two factors make some rasters larger; about 2%, within D70's ±5% noise.
- **Size:** WASM +2,178 bytes, about 113.6 KB under D6's 2 MiB.

## D83 — A placed image is stored once (#172)
- **Problem:** `place_image` (D53) added a new image object, and soft mask, on every call. Placing one logo on every page (filemite's ImageMark) wrote one copy per page: a 1.08 MB PNG on 100 pages saved as 108 MB. A plain save doesn't merge identical objects; only compress does (D17).
- **Fix:** the document keeps the image objects `place_image` added. A later call whose decoded image, dictionary and soft mask are identical to one of them reuses it, in both modes. Same test: 1.09 MB, and 3× faster. An object edited since it was placed (a lossy compress replacing it, `set`) no longer matches, so a new one is added. The list is per open document; nothing is shared across documents.
- **Check:** a unit test places one PNG three times (content, annotation, content) and gets one image and one mask, a different PNG adds a pair, and an edited object isn't reused.

## D84 — Render to PNG and JPEG files (#123)
- **What:** `Pixmap::to_png()` and `Pixmap::to_jpeg(quality)` in Rust; JS `pdf.renderPageImage(page, { type: "png" | "jpeg", quality, ...renderPage options })` returns `{ width, height, type, data }` with `type` the MIME type. A `render_file` example writes a page to either.
- **PNG, built (D8):** no PNG crate is a dependency, and an encoder is small: 8-bit, in the pixmap's own layout (gray, gray + alpha, RGB, RGBA), each row given whichever of the five filters has the smallest sum of absolute signed bytes, deflated with the engine's level-6 zlib. CRC-32 is a 1 KB table built at compile time.
- **JPEG, borrowed:** `jpeg-encoder`, already used by compress. Gray formats give a gray JPEG, the others RGB. Alpha is composited over white in Rust; the JS API refuses `transparent: true` with JPEG instead, since that is almost surely a mistake. Quality defaults to 85 in JS.
- **Check:** unit tests decode every PNG format back (all filter types) and compare with the pixmap, check CRCs against known values, and check a transparent page becomes a white JPEG. Pillow 13 reads all four PNG formats and the JPEG of a corpus page at 2×. A binding test checks signatures, `IHDR`, sizes and the argument errors.
- **Size:** WASM 1,984,216 → 1,990,148 bytes (+5.9 KB), about 107 KB under D6's 2 MiB.
- **Left in #123:** drawing annotation appearances, which needs #122.

## D85 — Inflate state reused per thread (#173)
- **Search:** #173 (slow saves on files with many object streams) came from a benchmark log that isn't in the repo, so synthetic files were made: 20,000-page files with 10 objects per object stream, one object per stream (80,000 streams), `/Extends` chains, and a broken `startxref` that forces a rebuild scan. Open + save time grows linearly in all of them. Native, against PyMuPDF 1.26.6 (`garbage=1, use_objstms=1`): 1.29 s vs 1.00 s at one object per stream, 2.07 s vs 1.35 s with the rebuild. So no pathology was found.
- **Cost found:** callgrind on the one-per-stream file showed 45% of instructions in `InflateState::new_boxed`, plus a zeroed 32 KiB output chunk per stream: each Flate stream allocated and initialised ~75 KB to decode a few hundred bytes.
- **Fix:** each thread keeps one miniz `InflateState`, reset with `FullReset` (window zeroed, as new) per stream, and one zlib-rs `Inflate` (`reset`, which also forgets its window). A stream decoded inside another decode (re-entry) gets a fresh state. The output chunk is sized to the stream (8× input, 1–32 KiB, at most `cap`). The window stays zeroed so a corrupt stream that refers back past its start can't read an earlier stream's bytes: output stays deterministic, and nothing leaks between documents.
- **Result** (native, median of 7): one per stream 1.417 → 1.209 s (−15%), rebuild 2.083 → 1.654 s (−21%), `/Extends` −12%, Quire's own object streams −11%, a classic file −5%. Saves are byte-identical. WASM timings on the test machine varied ±20% between runs of the same build, so no WASM number is claimed. WASM +843 bytes.
- **Left in #173:** the benchmark's own slow files have to be found again to tell whether this was the cause.

## D86 — Even-odd coverage without `fmod`
- **Found by** the render benchmark (quire-bench `render-quire.mjs`, 2026-11-25). In a callgrind profile of the eight tier-C preview pages with the largest gap to MuPDF, `fmod` was 13.6% of instructions. Its one caller was the even-odd rule in `raster::fill`, `sum.abs() % 2.0` per pixel: Rust lowers float `%` to a software `fmod` natively and in WASM, which has no remainder instruction.
- **Change:** `a − 2·floor(a/2)`. It gives the same result: halving, `floor` and doubling are exact, and the subtraction is exact by Sterbenz's lemma (for `a ≥ 2` the two operands are within a factor of two; below that, `floor` is 0).
- **Result:** WASM, 12 tier-C preview pages, alternating builds, median of 7: 12,967 → 12,469 ms (−3.8%). Natively only about −1%: `fmod` runs many cheap instructions, so callgrind overstated it. Pixels are identical on 649 first pages (tiers A/B and 400 of tier C, 0.75×) between the two WASM builds.

## D87 — Render: rectangle clips, unreduced images and DeviceRGB fast paths
- **Found by** quire-bench's render benchmark (tiers A + B + C, first 3 pages, 1.5×) and callgrind on the pages furthest behind MuPDF. #174 assumed JPEG decoding was the gap: on typical image pages it is ~13% of instructions. The gap was mostly pathologies and per-pixel overhead.
- **Clips (D65's rectangle path, widened):**
  - `as_rect` compared corners to 1e-9 px. Transformed rectangles carry ~1e-5 px of float noise, so they rasterised a page-sized mask each: 196 per page on tier-C 0000330, 506 → 34 ms. The tolerance is now 1e-3 device px.
  - Fills and clips drop subpaths of under 3 points (they enclose nothing; their edges cancel). A rectangle clip followed by a stray `m` was two subpaths and missed the rectangle path: 780 masks on tier-C 0000389, 1,158 → 40 ms. Strokes keep such subpaths (caps on zero-length lines).
  - These change pixels only on the edges of the clips that now take the rectangle path, where its area coverage replaces the mask rasteriser's: 30 of 2,591 corpus pages at 1.5× (max 113 levels, a few edge pixels each). Against MuPDF, 12 of 29 tier-C pages moved closer, none further, 17 unchanged.
- **Images (byte-identical):**
  - An unreduced image with no mask, key or stencil skips the accumulate-and-average path; at alpha 255 with one sample per pixel it produced the colour itself.
  - `plane()` converts mask samples of up to 8 bits by a table of the same values (an 8892×200 mask took 46% of tier-C 0000509).
  - DeviceRGB of up to 8 bits converts through a table per channel (it is per-channel), not the per-pixel colour cache. Reduced Gray and RGB averages skip the `to_device`/`to_srgb` dispatch.
  - Byte-identical on 2,591 preview pages and 1,247 thumbnails; a unit test checks the tables against the general path, including inverted and partial `/Decode` ranges.
- **Result** (quire-bench `render-quire.mjs`, WASM, Node 22, cold open + render of each corpus file's first 3 pages, median of 3, master 1fd2631 alongside): previews (1.5×) 148.5 → 122.0 s in total, geomean −7.9%; against MuPDF, tier-C image pages 1.45× → 1.24× its time, all tier-C pages 1.39× → 1.26×. Thumbnails (0.25×) 54.1 → 51.7 s; Quire was already faster than MuPDF there (0.74×).
- **Not done:** CMYK conversion per pixel (pdf.js's polynomial, D71) through the colour cache; soft-mask groups; JPEG decoding at reduced size.

## D88 — Sparse coverage rows; 8-bit colour-cache path
- **Rows (raster `fill`):** each row summed every cell of the fill's bounding box. `accumulate` now notes the columns each edge touches. The row walk visits only those (merged, insertion-sorted, since rows usually hold a handful of spans; a general sort cost ~5 KB of WASM) and gives the runs between them one value, so the result is the same as summing the zero cells. Rows with more than 64 spans keep the dense walk, which bounds the sort. Zero runs of 32 px or more split a row into separate `emit` calls (every consumer treats zero coverage as nothing), so painters don't walk a frame's hole.
- **Why:** tier-C 0000967 p2 draws about 100 page-sized frames (two subpaths each, a thin band between them). Each scanned and painted ~1.6M pixels: 1,238 → ~390 ms native.
- **Colour cache:** unreduced 8-bit images of 2–4 components (CMYK, Lab, ICC and the like) build the cache key from the bytes, keep the last key as a `u64` and probe the cache inline, calling the colour space only on a miss. −13% instructions on a CMYK photo page, about neutral corpus-wide.
- **Narrow fills keep the dense walk** (box under 128 px wide). A first quire-bench run with the sparse walk everywhere had thumbnails 6% slower, because glyphs and small shapes paid for the span bookkeeping.
- **Pixels:** byte-identical to D87 on 2,591 preview pages and 1,247 thumbnails. WASM 1,993,751 → 1,996,585 bytes.
- **Result** (quire-bench `render-quire.mjs`, WASM, D87's build alongside): previews 113.1 → 103.6 s in total (geomean −4.7%); against MuPDF, tier-C image pages 1.25× → 1.18× its time, all tier-C pages 1.27× → 1.20×. Thumbnails unchanged (0.999×, still 0.75× MuPDF).

## D89 — Soft masks drawn over their group's BBox only
- **Found by** timing soft masks across tier C (first 3 pages, 1.5×, native): 69 pages draw at least one, for 2.55 s of 65 s in total. Each mask was drawn over the whole clip area, usually the page, though its group's BBox is often a small part of it: on 0000769 p2, 16 masks of 1233×1890 px for groups of about 500×470.
- **Change:** a mask draws its group only over the clip area ∩ the group's BBox in device space (corners through `/Matrix`, the CTM and the pixel matrix, plus one pixel for the BBox clip's anti-aliased edges). The group paints nothing outside its BBox, so there the mask is the backdrop's level (`/BC`'s luminosity, or alpha 0), through `/TR`. `Mask` keeps that value as `outside`, returned beyond its rectangle; clips keep 0. Clip × mask products cover the clip's whole area when `outside` isn't 0.
- **Pixels:** byte-identical on all 2,992 page renders of tier C's first 3 pages, at 1.5× and 0.25×. A test checks the level beyond the BBox for a white, black and mid-gray backdrop, an inverting `/TR`, and under a clip that isn't a rectangle.
- **Result** (native, median of 5, the 69 pages, alternating builds): previews 9.45 → 8.63 s (−8.7%); soft-mask time over the corpus 2.55 → 1.76 s. Thumbnails unchanged. What's left is mostly what the groups draw, often JPEGs (0000826 p0). WASM +3.3 KB before `wasm-opt`.

## D90 — JPEGs decoded at reduced size through the DCT (vendored zune-jpeg)
- **Found by** quire-bench's interleaved render benchmark and callgrind on the 36 preview pages furthest behind MuPDF: image loading was 81% of instructions. Large JPEGs were decoded at full size and then box-filtered down. On those pages 256 M source pixels went through the unmasked reduction and 86 M through the masked one, against 3 M drawn unreduced. Making the sums themselves faster (u32 per block, column sums) gave the same pixels but no speed-up, so they were dropped.
- **Change:** a JPEG that the reduction (D75) would shrink by at least k in both directions (k a power of two, at most 8) is decoded at 1/k through the DCT, as libjpeg's scaled decoding (and MuPDF) does. The rest of the reduction then works on the smaller image as before. A soft or explicit mask the JPEG's size is averaged down by the same factor, so the masked fast path still applies.
- **Decoder:** `zune-jpeg` 0.5.15 is vendored in `vendor/zune-jpeg` with `decode_scaled` added (changes listed in its `QUIRE.md`; the workspace and the fuzz crate use it through `[patch.crates-io]`):
  - Each 8×8 block's low-frequency coefficients go through a smaller IDCT (2×2 or 4×4 in f32; 1×1 is zune's own DC-only path; 8×8 is zune's IDCT, picked by coefficient count as upstream does).
  - Subsampled components are decoded straight to the reduced size (a 2× subsampled chroma block at 1/2 is a plain 8×8 IDCT), so there's no upsampling.
  - Only sequential images with every component in the first scan are handled. Progressive JPEGs, and components split over scans, return `None` before the decoder is touched and decode at full size.
  - A single-component image is one block per MCU whatever its sampling factors say, as in the baseline decoder (tier C has gray JPEGs that claim 2×2).
  - The alternative, `jpeg-decoder` for scaled decodes alongside zune, measured +70 KB of WASM. That leaves 27 KB under D6 before #118's decoders, so it wasn't taken.
- **Checks:** a unit test decodes gray, 4:4:4, 4:2:0, 4:2:2, 4:4:0, CMYK and Adobe YCCK (4:2:0) JPEGs at 1/2, 1/4 and 1/8, at sizes that aren't whole blocks, and compares them with the full decode averaged over the same blocks: mean error 0.6–2.0 levels, worst ≤ 16. It also covers a gray JPEG claiming 2×2 sampling, and a declined image (4:1:1 written one component per scan) whose full decode must match a fresh one.
- **Pixels:** 342 of 2,570 corpus pages change at 1.5× (tiers A + B + C, pages 1–3) and 822 at 0.25×. Against MuPDF: at 1.5× mean +0.04 dB, 20 pages closer by more than 0.5 dB and 22 further; at 0.25× mean +0.13 dB, 109 closer and 115 further. The largest drops (up to 8 dB, on detailed maps and line art) come from DCT scaling being slightly softer than an exact average. They are resampling differences, not errors: on tier-C 0000234 the mean absolute error against MuPDF falls from 13.3 to 10.0 levels while PSNR drops.
- **Size:** WASM 2,000,572 → 2,010,990 bytes (+10.4 KB; binaryen 123), about 86 KB under D6's 2 MiB.
- **Result:** natively, the 36 preview pages furthest behind MuPDF go from 3.83 to 2.60 s (−32%). quire-bench `render-quire.mjs` (WASM, Node 22, tiers A + B + C, pages 1–3, median of 3, builds interleaved; D89 given twice as an A/A control, whose totals agree within 0.3%): previews (1.5×) 89.0 → 78.0 s in total (−12%), and against MuPDF tier-C image pages go from 1.345× to 1.231× its time and all files from 1.43× to 1.35×. Thumbnails (0.25×) 39.3 → 26.6 s (−32%), now 0.575× MuPDF's time (tier-C image pages 0.96× → 0.68×). Pages without images are unchanged. Absolute ratios differ from D87/D88's because the machine and method differ; compare builds within a run.

## D91 — Annotations drawn from their appearance streams (#122)
Decided 2026-11-26.
- **What:** after the page content, each annotation in `/Annots` is drawn from its normal appearance, `/AP /N`, or the sub-dictionary entry that `/AS` names. It is placed as flattening places it (D31): `/Matrix`, then the transformed `/BBox` mapped onto `/Rect` (ISO 32000-1 §12.5.5). Flattening's `placement` is shared, so the two can't drift apart.
- **Not drawn:** hidden and no-view annotations (`/F` bits 2 and 6), annotations without an appearance, and `/Popup`s, which viewers show as interface rather than page content. `/Link` appearances are drawn, which flattening never does.
- **Lenient:** an appearance stream may leave out `/Subtype /Form`; many writers do. `form()` now refuses only an explicit other subtype. Every other caller had already checked for `/Form`, so they aren't affected.
- **`/DR` fallback:** a widget whose appearance has no `/Resources` takes the AcroForm's `/DR`, so text in a font only `/DR` names is drawn instead of dropped. pdf.js has no such fallback (an ExtGState only in `/DR` is ignored there), so the gate fixture doesn't test it; a unit test does.
- **Option:** `RenderOptions::annotations`, true by default, as in pdf.js and MuPDF. In JS it is `renderPage(page, { annotations: false })`, also accepted by `renderPageImage`.
- **Gate:** `render.mjs` still compares page content with annotations off in both renderers. A page where pdf.js's operator list (annotations enabled) holds an annotation is compared a second time with annotations on in both. It is gated at `--max-annotation-diff` (2%), or at the limit for what the page draws with or without its annotations when that is higher. An `annotations` fixture covers an appearance with no `/Subtype`, a check box in its `/On` state with a rotated `/Matrix`, a half-opaque widget and a hidden annotation: 0.000%.
- **Results:** tiers A + B: 19 annotation pages, median 0.026%, max 0.585%. Tier C: 35 pages, median 0.187%, p90 0.757%, max 3.124% (0000893, whose text in substitute fonts is already 3.1% off with annotations off). With annotations off, the six tier-C pages over their limits are byte-identical to master's. Five of those (image pages 0000930 p3, 0000964 p1–2, 0000970 p1, 0000992 p2, 2.1–4.1%) already failed before this change.
- **Size:** WASM 2,010,990 → 2,013,745 bytes (+2.8 KB).
- **Not yet:** generated appearances for fields without `/AP` (`/NeedAppearances`; *done in D94*), the NoRotate and NoZoom flags (`/F` bits 4 and 5; NoRotate *done in D96*), optional content (`/OC`) on annotations, as for page content (*done in D95*), and print-only rendering (the Print flag).

## D92 — Compress level is an option, default 6 (#173)
Decided 2026-11-26. Amends D22.
- **Why:** #173 found lossless compress 30–330× slower than MuPDF on files whose images are Flate-compressed at zlib's fastest level. D22 inflates those and deflates them again at level 9, where MuPDF leaves them as they are. Quire's output is much smaller (`0000902.pdf`: 750 KB vs MuPDF's 1,847 KB), so this was a choice of level, not a bug.
- **Option:** `SaveOptions::compress_level` (1–9; `DEFAULT_COMPRESS_LEVEL` = 6) is the miniz level for every stream compress writes: recompressed Flate streams, newly encoded unfiltered streams, and object streams. In JS, `save({ compress: { level } })` (`true` is level 6), and `level` on one-shot `compress` and `compressAsync`. The rules for which streams are recompressed don't change: streams marked default or maximum (FLEVEL ≥ 2) are still kept, and a result is still used only when it is smaller. The small-input encoder still wins on small streams when it is smaller.
- **Measured** with Quire's encoder (`compress_bench`, native release, one run each):

  | | level 9 | level 6 | level 4 | level 1 |
  |---|---|---|---|---|
  | tier C, 997 files: time | 22.7 s | 15.9 s | – | 10.1 s |
  | tier C: output | 1,256.24 MB | 1,256.52 MB (+0.02%) | – | 1,264.64 MB (+0.67%) |
  | tier B, 234 files: time | 458 ms | 331 ms | 252 ms | 260 ms |
  | tier B: output | 9.418 MB | 9.423 MB (+0.06%) | 9.438 MB (+0.21%) | 9.607 MB (+2.0%) |

  #173's slow files at 9 / 6 / 4: `0000902` 1,078 / 577 / 544 ms (750 / 823 / 929 KB), `0000355` 2,274 / 1,683 / 1,296 ms, `0000062` 3,027 / 1,792 / 1,354 ms, `0000164` 649 / 501 / 357 ms (1,035 / 1,067 / 1,143 KB). #173 estimated level 6 at 1.5–4× faster from Python's zlib; with miniz it is 1.3–1.9× on these files.
- **Default 6:** it removes about 30% of compress time corpus-wide for 0.02–0.06% of output. Level 9 is still there for callers who want the smallest file.
- **Not closed by a level:** at any level these files stay far slower than MuPDF, which doesn't recompress them at all. Inflating and deflating again is most of the cost. D93 adds an opt-in that skips it.
- **Size:** WASM +107 bytes.
- **zlib-rs's compressor instead of miniz's, measured and rejected (2026-11-29):** zlib-rs already ships for inflate (D86), so only its deflate code would be new. At level 6, against miniz at level 6:

  | | miniz | zlib-rs |
  |---|---|---|
  | WASM | 2,065,106 B | +21.7 KB with miniz's deflate removed (+44 KB, over 2 MiB, with both) |
  | tiers A + B compress, WASM (`bench.mjs`, 10 rounds) | 500 ms | −10.2% |
  | tier C compress, WASM (1,000 files) | 18.1 s | −12.3%, output +0.09% |
  | #173's four files, WASM | 4.26 s | −22.8%, output +2.4% (0000902 9% slower, 0000355 4% larger) |
  | native, tiers A + B / tier C | 341 ms / 14.7 s | −38% / −24% |

  Natively zlib-rs gains from SIMD, which the WASM build doesn't use. A 12% gain doesn't justify two thirds of the room left under D6, and #173's files stay 100× and more slower than MuPDF either way: the gap is the recompression itself, which D93's `recompressFlate: false` skips.

## D93 — Compress can keep Flate streams as they are (#173)
Decided 2026-11-26. Amends D22 and D92.
- **Option:** `SaveOptions::recompress_flate`, true by default. False keeps every stream that is already Flate-encoded byte for byte, as MuPDF's compress does. Compress still Flate-encodes unfiltered streams (at `compress_level`), merges duplicate objects and writes object streams. In JS, `save({ compress: { recompressFlate: false } })`, and `recompressFlate` on one-shot `compress` and `compressAsync`. `compress_bench` takes `keep`.
- **Default stays on:** output size is what compress is for, and recompressing is where most of Quire's size lead over MuPDF on image-heavy files comes from (0000902: 823 KB vs 1,847 KB).
- **Measured** against MuPDF 1.28.6 (PyMuPDF `garbage=3, deflate, use_objstms`), WASM in Node 24 for Quire. Each file is open + compress save, median of 3 runs. Tools were run one after another on one 4-core machine, and files either tool can't open are left out:

  | tier C, 996 files | level 9 | level 6 | level 6, kept | MuPDF |
  |---|---|---|---|---|
  | time, total | 26.0 s | 20.7 s | 8.7 s | 18.3 s |
  | time vs MuPDF, total / geomean | 1.42× / 1.13× | 1.13× / 1.22× | 0.48× / 0.90× | – |
  | output | 1,256.2 MB | 1,256.5 MB | 1,264.0 MB | 1,328.8 MB |
  | files ≥ 50 ms slower than MuPDF | 38 of 64 | 38 of 58 | 8 of 37 | – |

  #173's files, kept vs level 6 vs MuPDF: `0000902` 1 / 624 / 2 ms (1,847 / 823 / 1,848 KB), `0000355` 25 / 2,145 / 27 ms, `0000062` 36 / 2,134 / 61 ms, `0000164` 19 / 701 / 46 ms (1,462 / 1,067 / 1,903 KB). Tier B (226 files) totals under half a second, too short to separate the modes from run-to-run noise. Its output is 3.2% under MuPDF's in every mode.
- **Remaining:** in kept mode the slowest files against MuPDF take 4–22 ms, and their output is smaller than MuPDF's (0000517: 22 ms vs 4.5 ms, 591 vs 1,285 KB). That time goes on Flate-encoding unfiltered streams and merging duplicates.
- **Size:** WASM +53 bytes.

## D94 — Field appearances generated for rendering (#122)
Decided 2026-11-26. Extends D91.
- **What:** a text field, combo box or list box widget gets an appearance generated from its current value when it has none, or always when the AcroForm sets `/NeedAppearances true`, as viewers do. Check boxes, radio buttons and push buttons keep their own appearance (with none, nothing is drawn). Hidden and no-view widgets stay undrawn.
- **Same generator as filling (D28):** `fill.rs`'s appearance builder is split from the code that stores it, so rendering reads the document without changing it. The layout is shared: `/DA` font, size and colour, `/Q` alignment, `/MK` background and border, comb, multi-line and list layouts, password masking. A new Helvetica is a direct font dictionary while rendering, and still its own object when filling. Filling's output is byte-identical to before (checked on two corpus forms against `master`).
- **Values:** text from `/V`; combo boxes show the option's display text; list boxes highlight `/I`, else the options matching `/V`.
- **Against pdf.js:** pdf.js generates its own appearances. A `generated-fields` fixture is 1.9% from it, against 14.4% with no fields drawn, and is gated at 3%. The rest is layout: Quire puts text about 1 pt further in, as `fill()` does, and draws `/MK` borders heavier. Auto-sized text (`/DA` size 0) is capped at 12 pt as in `fill()`, where pdf.js fills the field's height. Of the six tier-B files with a plain-text `/NeedAppearances true`, the five whose pages pdf.js draws annotations on pass the annotation stage at 0.009–0.086%. Tier C's annotation stage is unchanged: 35 pages, median 0.187%, max 3.124%.
- **Size:** WASM 2,013,905 → 2,020,968 bytes (+7.1 KB): the generator was only reachable from `fill` before, and is now used by rendering too.
- **Not yet:** generated check-box and radio appearances (ZapfDingbats glyphs from `/MK /CA`; *done in D96*), and the NoRotate and NoZoom flags (NoRotate *done in D96*).

## D95 — Optional content hidden as the default configuration says
Decided 2026-11-26.
- **Before:** rendering ignored optional content, so layers a document turns off were drawn. Two tier-B files were on the render gate's known list for it, 28.6% from pdf.js.
- **Configuration:** only `/OCProperties /D` is read. Groups in `/OFF` are off. With `/BaseState /OFF`, every group in `/OCGs` that isn't in `/ON` is off. `/BaseState /Unchanged` counts as on. A document without `/OCProperties` shows everything (§8.11.4.3). `/AS` usage states, `/Intent` and other configurations are ignored, as in pdf.js's default view.
- **Visibility:** a group is visible unless it is off. A membership dictionary uses `/VE` when present (`/And`, `/Or`, `/Not`, nested up to 32 deep; deeper counts as visible), else `/OCGs` under `/P`: `AnyOn` (the default), `AllOn`, `AnyOff` or `AllOff`. Membership with no groups is visible, as is anything unrecognised.
- **What is hidden:**
  - `BDC /OC` marked content up to its `EMC`, with the properties named in `/Properties` or given inline. Nesting is tracked per content stream, and an unbalanced section ends with its stream.
  - XObjects (forms and images) whose dictionary has a hidden `/OC`.
  - Annotations whose `/OC` is hidden.
- **Hidden means not painted.** Graphics state, clipping (`W n` inside hidden content still clips, as in pdf.js) and text positioning still apply. Paths, text, shadings, images and inline images aren't drawn, and a hidden `Do` is skipped.
- **Gate:** the two known entries are gone. Both files are compared as image pages at 0.004%. An `optional-content` fixture covers on and off groups, nesting, a form's `/OC`, `/P`, `/VE` and a clip set inside hidden content: 0.000% from pdf.js. A unit test also checks `/BaseState /OFF` and a document with nothing off. On tier C one page changes, closer to pdf.js (0000489 p1, 0.653% → 0.342%), and every other result is identical.
- **Size:** WASM 2,020,968 → 2,028,566 bytes (+7.6 KB).
- **Not yet:** choosing a configuration or switching groups from the API, `/AS` (print and export states), and `/OC` on a soft mask's group form (it is drawn regardless).

## D96 — Generated check boxes and radio buttons; NoRotate (#122)
Decided 2026-11-27. Extends D91 and D94.
- **Buttons, as pdf.js generates them:**
  - **When:** a check box gets a generated appearance when it has no usable one (no `/AP`, or none for its state), and always under `/NeedAppearances true`.
  - **Check box state:** on when `/AS`, else the field's `/V`, isn't `Off`.
  - **Radio buttons:** they need an `/AP /N` dictionary to name their on state, and pdf.js draws none without one. A radio is on when `/AS` or the field's `/V` names that state.
  - **Drawing:** the `/MK` background and border come first (border width from `/BS`, default 1; round for a radio with the default dot). When on, a ZapfDingbats mark follows: `/MK /CA`'s first character when ZapfDingbats has it, else `3` (✓) for check boxes and `l` (●) for radio buttons. The mark is centred at the `/DA` size or 0.8 of the smaller side, in the `/DA` colour (black without one), with pdf.js's vertical metric of 0.705 em. Widths come from the standard-14 ZapfDingbats metrics already in the crate.
  - **Fonts:** the mark needs a dingbats substitute (D66) to be drawn, as other text in fonts that aren't embedded does. The background and border don't.
- **NoRotate (`/F` bit 5):** on a page with `/Rotate`, the appearance is turned back by the page's rotation about its rectangle's upper-left corner (`x0`, `y1`), so it shows upright (§12.5.3). Both drawn and generated appearances are turned.
  - pdf.js's page renderer doesn't apply NoRotate (it gives such annotations their own canvas in its viewer). MuPDF does, so it is the reference here. On `cropped-rotated-scaled.pdf`, whose Text annotations have flags 28, the 90°, 180° and 270° pages are 1.20%, 1.07% and 0.98% from MuPDF at 2× (pixels more than 40 levels apart). With NoRotate ignored they are 2.11%, 1.94% and 1.72%. The unrotated page is 1.05%. Against pdf.js those pages rise from 0.16% to 1.27% and 1.09%, under the annotation stage's 2%.
- **Gate:** a `generated-buttons` fixture (checked box with a `/DA` colour, unchecked box, a `/MK /CA` cross, and a radio whose on-state appearance is missing) is 0.37% from pdf.js, against 9.0% with no buttons drawn. The rest is glyph design: Foxit's dingbats in pdf.js, Noto Sans Symbols 2 in Quire.
- **Tier C:** every page's result is unchanged.
- **Changed test:** D94's `generated_field_appearances` expected a check box without `/AP` to draw nothing; it now draws its background.
- **Size:** WASM 2,028,566 → 2,038,516 bytes (+9.9 KB).
- **Not yet:** NoZoom (bit 4), which needs the zoom factor the page is shown at, and push buttons' captions and icons.

## D97 — Five tier-C reduction pages checked against MuPDF
Decided 2026-11-27.
- **What:** since D90, five tier-C pages were over the render gate's 2% image limit against pdf.js: 0000930 p3, 0000964 p1–2, 0000970 p1 and 0000992 p2 (2.1–4.1%). Each draws large JPEGs at about half their size (factor 2.08), so D90 decodes them at 1/2 through the DCT.
- **Against MuPDF** (PyMuPDF 1.28.6 at 2×, pixels more than 40 levels apart):

  | Page | Quire–MuPDF | pdf.js–MuPDF | Quire–pdf.js |
  |---|---|---|---|
  | 0000930 p3 | 1.76% | 3.05% | 1.33% |
  | 0000964 p1 | 4.39% | 5.31% | 2.07% |
  | 0000964 p2 | 3.67% | 4.59% | 1.85% |
  | 0000970 p1 | 0.00% | 1.11% | 0.92% |
  | 0000992 p2 | 4.12% | 6.49% | 2.00% |

  Quire is closer to MuPDF than pdf.js is on every page. The three renderers resample differently; a crop of 0000992 p2 shows sharp text in all three, with no block or ringing artefacts.
- **Decision:** they join 0000916 on the gate's known list as resampling differences. The tier-C gate then has no failures.

## D98 — Structured text extraction (#126)
Decided 2026-11-27. Builds on D46 (content walk), D47 (glyph geometry) and #125 (Unicode mapping).
- **API:** `Document::page_text(index, &TextOptions) -> TextPage`, with blocks → lines → characters. Each character has a quad, origin, size, font (name and bold/italic/mono/serif style) and colour, and `synthetic` for inserted spaces. `TextPage::text()` gives plain text: a newline after each line and a blank line after each block. `to_json(chars)` gives JSON with spans (runs of one font, size and colour). In JS: `pdf.pageText(page, opts)` returns a string, and `pdf.textPage(page, { chars })` returns the parsed JSON. Coordinates are displayed-page coordinates, as `redact` takes them.
- **Characters:** every shown glyph in content order. Text comes from the font's Unicode mapping. If that fails, a printable ASCII code in a simple or Type 3 font stands for itself, as pdf.js does; anything else is U+FFFD. `/ActualText` replaces the glyphs it covers, inline or through `/Properties`. Invisible text (`3 Tr`, OCR layers) is kept. Glyphs entirely off the crop box are dropped.
- **Unicode additions (#125):** TeX math glyph names that the AGL lacks (Computer Modern symbol, math italic and extension, AMS), written from their Unicode code points. Sized extension variants (`parenleftBig`, `summationdisplay`) map to their base name.
- **Layout:**
  1. **Fake bold:** a glyph within ⅛ size of an earlier one with the same text and size is dropped (`dedupe: false` keeps it).
  2. **Lines:** a character joins the previous line if it has the same direction, its baseline is within ½ size (1 size for accents), and it moves forward. Forward means it starts no more than ½ size before the line's end, or ⅒ size after the previous character's start; the second test is for fonts whose widths are wrong. A line isn't split at any forward gap: tab stops and table cells stay on one line, as in pdf.js.
  3. **Out-of-order pieces:** pieces of one baseline drawn out of order are joined when they follow within 0.8 size (LaTeX's column gutter is 1 size), or when one piece's characters sit in the other's gaps.
  4. **Spaces:** a gap over 0.1 size between characters becomes a space. This was tuned on the gate: 0.15 passed 17 fewer pages.
  5. **Accents and ligatures:** an accent whose centre is over the next or previous letter becomes a combining mark after that letter (TeX's `\tilde a` → `ã`). Ligatures U+FB00–FB06 are spelled out and share the ligature's box (`ligatures: true` keeps them).
  6. **Blocks:** a line joins the previous block if its baseline steps down by at most 2 sizes, its size is within 0.8–1.25×, and it overlaps the block along the line.
  7. **Reading order:** an XY-cut per writing direction, in a frame where lines run left to right and blocks top to bottom (so vertical writing reads its columns right to left). Columns are cut first when whitespace separates paragraphs (blocks of 2+ lines) on at least two sides. Otherwise the top band is peeled off and the rest cut again, so table rows read across. `readingOrder: false` keeps content order.
- **Gate:** `tests/harness/text.mjs` compares each page's plain text with pdf.js `getTextContent`. It scores the multiset of non-whitespace characters (the mapping) and the multiset of words (where spaces and breaks fall) as F1 after NFKC. A page passes at chars ≥ 0.98 and words ≥ 0.9.
  - **Tiers A + B:** 1,110 pages; 1,069 pass and 41 are known (`tests/corpus/text-known.json`, each with its reason); mean chars 0.989, words 0.977. In most known pages pdf.js prints codes as ASCII where Quire maps names (TeX math, ZapfDingbats, Type 3 glyphs named `square`), or gives shifted ASCII for fonts with no encoding. The rest are damaged files and test files that draw text over text. One is a real gap: VerticalText needs Adobe-Japan1 CID → Unicode.
  - **Tier C (`--tier c`, not a gate):** 14,814 pages; 13,982 pass (94.4%); mean chars 0.989, words 0.975. 593 of the 832 others differ only in words. With MuPDF 1.28.6 as a second reference on those 832 pages, Quire's words are closer to MuPDF on 556 and pdf.js's on 263. pdf.js's characters are closer on 221 (Quire's on 55). 125 of those 221 are 0000535, where pdf.js and MuPDF both print shifted ASCII for an unencoded font and Quire prints U+FFFD; most of the rest are CJK fonts that need the collection data.
  - Over tier C, 148 pages (1%, 11 files) are mostly U+FFFD.
- **Speed** (open + text of every page, best of 3 per file, 997 tier-C files): Quire as WASM in Node takes 37.4 s and MuPDF 1.28.6 (PyMuPDF `get_text`) 36.2 s, a ratio of 1.03 in total and 0.59 geometric mean. Quire is faster on 755 files; MuPDF leads on the long documents (0000563, 1,080 pages: 3.3 s against 2.4 s). Profiling found two fixes that went in. `page_text` took one page from the cached tree instead of cloning all of them (`pages()`), which had made all-pages extraction quadratic. Block extents are kept incrementally.
- **WASM size:** the first build was 2,165,221 bytes, 68 KB over D6's 2 MiB. Monomorphised standard sorts were about 60 KB of that, so every ordering now goes through one small heapsort on `(key, index)` pairs. One more `HashMap` type went, and JSON numbers are written with integer arithmetic instead of float formatting. Result: 2,038,516 → 2,094,153 bytes (+55.6 KB), about 3 KB under 2 MiB. #127 (search, HTML) and the CJK collection data (#125) won't fit as they are. The data could ship in an optional package, as the CJK fonts do (D66); the budget itself is a decision for D70's options.
- **Not yet:** CID → Unicode for the Adobe CJK collections (Identity encodings without `/ToUnicode`, and predefined CMaps other than UCS-2/UTF-16), #125. Bidi reordering of right-to-left text. Dehyphenation of extracted text (search already treats line-end hyphens as optional, D99). Search and HTML export: *done in D99*.

## D99 — Search and HTML export (#127); room made by sharing one sort
Decided 2026-11-28. Follows D98, which left the WASM about 3 KB under D6's 2 MiB.
- **Search:** `TextPage::search(query, &SearchOptions)` in Rust, and `pdf.search(query, { page?, caseSensitive? })` in JS, which returns `[{ page, quads }]`.
  - **Matching:** over the page's characters in reading order (D98). It's case-insensitive by default (Unicode lowercase). Whitespace runs in the query and on the page match one space, and a line break is a space.
  - **Hyphens:** a hyphen (`-`, soft hyphen, U+2010) that ends a line inside a block may be skipped or matched, so `exam-` / `ple` is found by "example" and by "exam-ple".
  - **Result:** each match is one quad per line it touches, spanning its characters there, in displayed-page coordinates. Matches don't overlap, and an empty query finds nothing.
- **HTML:** `TextPage::to_html()`, and `pageText(page, { format: "html" })` in JS.
  - **Layout:** a `<div class="page">` the size of the displayed page. Each block is an absolutely placed `<div>`, and each line a `<p>` placed within its block, in points with `white-space: pre`.
  - **Spans:** each span (one font, size and colour) is a `<span>` with the font's name, then a generic family from its style (monospace, serif, sans-serif), its size, bold, italic and colour.
  - **Safety:** text is escaped (`& < > "`). Font names lose quotes, backslashes and markup characters. Nothing else from the PDF reaches the markup.
  - JSON came with D98 (`textPage`, `to_json`). Plain text, HTML and JSON make up #127's output formats.
- **Size:** search and HTML cost 11.2 KB, which took the WASM to 2,105,393 bytes, 8.2 KB over D6. D70's remaining idea (panic and format strings) was measured first: source-path strings are 6 KB and the rest are real error messages, so it isn't worth a nightly-only `build-std`.
  - **Where the room came from:** the standard sorts are instantiated per element type and comparator, about 116 KB before `wasm-opt`. D98's heapsort on `(key, index)` pairs is now `sortkey::order_of`, shared by the crate. Three sorts off the hot paths moved to it, or to something smaller:
    - SASLprep's canonical ordering, over runs of a few combining marks: now an insertion sort. Its 27,770 reference cases pass.
    - The Huffman code-length order in `deflate_small`: by weight, then symbol, as before.
    - The order of image jobs (`image_jobs`): by object number and generation, as before.
  - **Result:** 2,094,153 → 2,079,834 bytes (−14.3 KB) with #127 included, about 17 KB under 2 MiB.
- **Benchmark** (`tests/harness/bench.mjs`, WASM in Node 22, 280 files, 5 rounds, against `master`): every operation's output is byte-identical (open, save, compress with and without subsetting, split, redact, whole-corpus merge). Medians are within D70's noise: open +4.0%, save −2.0%, compress −4.4%, compress with subsetting −1.8%, split +0.4%, redact +1.8%, merge −8.7%. `bench.mjs` now loads substitute fonts only when `render` is among the ops.
- **Not taken:** the other sorts and the `BTreeMap` instantiations (about 159 KB before `wasm-opt`). They are on the merge, writer and render paths that #85 and D72 tuned, so they wait for a measured need.

## D100 — Links: read, add, delete; named destinations (#130)
Decided 2026-11-28. Builds on D60 (outline targets).
- **API:** `Document::links(page) -> Vec<Link>`, `add_link(page, rect, &target) -> ObjId`, `delete_link(page, id)` and `named_destination(name) -> Option<(page, View)>`. In JS: `pdf.links(page)`, `pdf.addLink(page, { rect, uri } | { rect, page, view? })` (returns the new `id`), `pdf.deleteLink(page, id)` and `pdf.destination(name)`. Pages are 0-based.
- **Targets are the outline's** (`OutlineTarget`, D60): `page` and `view`, `uri`, `other` (remote file, launch, named, JavaScript, or a destination naming no page here) or none. `/Dest` and `/A` (`GoTo`, `URI`) are read by the outline's reader, so a named destination (name tree or catalog `/Dests`) is resolved to its page, and a page number in place of a page reference (D56) works. New links and outline items are written by one shared function.
- **Rectangles** are in default user space, normalised, as `add_annotation` takes them (D32), not the displayed-page coordinates of text (D98): a link is an annotation, and its `/Rect` round-trips exactly. `pageInfo` gives the frame for a viewer to convert.
- **Write:** a new link is `/Subtype /Link` with `/Border [0 0 0]` (no border, as most producers write them), `/F 4` (print) and `/P`. A URI is written as 7-bit ASCII, other characters percent-encoded as UTF-8 (as for outline items). An indirect `/Annots` array is edited in place, so other references to it stay valid.
- **Delete** finds the link by object number (one live object per number), so JS passes only the number. Only links in `/Annots` as references have an `id`; an inline link dictionary can't be deleted by id. The object itself is left to the writer, which drops it if nothing else refers to it. Ids change when a file is saved and reopened.
- **URIs are given as written.** A URI's bytes are read as UTF-8 when they are valid UTF-8 (pdf.js maps each byte to one character). A relative URI isn't resolved against the catalog's `/URI /Base`; pdf.js resolves it.
- **Gate:** `tests/harness/links.mjs` compares each page's links with pdf.js `getAnnotations()`: count, rectangle, destination page and URI. It then deletes a link on page 1, adds a URI link and a page link, and checks pdf.js reads back the edited list after full and incremental save. It allows pdf.js's URL fix-ups (`new URL` normalisation, `http://` added to a bare host, bytes as Latin-1, `/Base` resolution).
  - **Tiers A + B:** 12 files with links, 710 links on 141 pages, all match; 12/12 full and incremental saves read back. In CI.
  - **Tier C (`--tier c`):** 324 files, 9,023 links on 7,423 pages, all match; full saves 324/324, incremental 320/320 (4 files can't be saved incrementally). Before the fix-ups were allowed, 3 pages differed, all from pdf.js URL normalisation.
- **Speed** (open + links of every page, best of 3 per file, 996 tier-C files): Quire as WASM in Node takes 0.73 s, MuPDF 1.28.6 (PyMuPDF 2.2 `get_links`) 1.20 s and pdf.js 6.5 (`getAnnotations`) 29.6 s. Quire's ratio to MuPDF is 0.61 in total and 0.47 geometric mean, and Quire is faster on 798 files. On the 324 files with links it's 0.44 (0.40 geometric mean, faster on 282); 0000376, with 1,450 links, takes 38 ms against 165 ms. MuPDF leads mostly where opening dominates: 0000333 is a 130 MB one-page file (23.5 ms against 0.2 ms) whose bytes are copied into WASM memory first.
  - **Counts:** Quire and pdf.js find the same 9,023 links. MuPDF finds 8,916; the 107 it leaves out, in 4 files, are 105 `other` links and 2 with no target.
  - **Other operations** (`bench.mjs`, 280 files, against `master`): output is byte-identical for open, save, compress with and without subsetting, split, redact and whole-corpus merge. Medians over 5 rounds were −12% to +11%; at 20 rounds, open −1.2%, save −8.7%, split +0.3% and merge −2.0%, with minimums within 4%. None of these paths changed, so this is D70's noise.
- **Fuzz:** the document target deletes every link with an id that it reads on page 1, and that must succeed.
- **WASM size:** +11.6 KB, 2,078,592 → 2,090,214 bytes (this build of master, binaryen 133), about 6.9 KB under D6's 2 MiB. The first build was +16.0 KB. The rest came off by not using `str::replacen` (its substring searcher was 1.2 KB), building the link dictionary in one loop instead of seven inlined `Dict::insert` searches, sharing the target writer and page-id list with the outline, and keeping the shared helpers out of line. What remains is spread over the four exports, with no large monomorph left (binaryen function metrics against master).
- **Not yet:** link quads (`/QuadPoints`), border and highlight style, actions other than `GoTo` and `URI` on write, and editing a link in place (delete and add; #135 covers editing annotations).

## D101 — 67 KB of WASM back from cold-path sorts
Decided 2026-11-28. Follows D99, which left the other standard sorts and the `BTreeMap` collects alone until there was a measured need. With links (D100), the WASM was 6.9 KB under D6's 2 MiB. That's too little for attachments, page labels and annotation editing (#131, #132, #135).
- **Why they cost so much:** collecting into a `BTreeMap` or `BTreeSet` sorts the items first, so each key/value type got its own stable sort: a quicksort, a driftsort, a small-sort network and a bulk build, 5–7 KB after `wasm-opt`. Binaryen's function metrics put standard sorts at 82 KB in all.
- **Changes**, all on paths where the sort isn't what's slow:
  - **Collects become `extend`:** inserting one item at a time needs no sort. Outline page index and source items, `delete_pages`' set, merge's shared-stream map, kept pages and copied objects, merged field names, and a TrueType font's glyph text.
  - **`object_ids`** merges the xref's and the overlay's numbers, both already in order, instead of building a map.
  - **`sortkey::sort_by`**, a stable heapsort over indices behind one `dyn` comparator: compiled once, with a small closure per element type. It sorts DER `SET OF` elements (signing), a list box's selected indices, the font slots, and the glyph names behind substitute-font Unicode lookup. That last one was an unstable sort; it is now stable, and the output is unchanged.
  - **Vendored zune-jpeg** puts extended-XMP segments in order by insertion sort (noted in its `QUIRE.md`).
- **Kept:** the renderer's edge sort, the ICC interpolation sort, the xref slot map built at open, and D98/D99's text sorts. These are on hot paths, or already shared.
- **Result:** 2,090,214 → 2,023,523 bytes (−66.7 KB), about 73.6 KB under 2 MiB.
- **Benchmark** (`bench.mjs`, WASM in Node 22, 280 files, against D100): every operation's output is byte-identical, render included. Over 10 rounds, medians were open +13.9%, save +3.2%, compress −1.3%, compress with subsetting −2.4%, split +1.6%, render −2.9%, redact +6.1% and merge +13.2%, with every minimum within 1.6%. Over 30 rounds the outliers settled at open +3.2%, merge +1.0% and redact −2.5%. Page text over tier C (997 files, best of 2) is identical on every file and +0.3% in time. Gates: the corpus gate passes with CI's qpdf 12.4.2 (203 pass, 77 excluded), and the outline, links and redaction gates pass.

## D102 — Page labels (#131)
Decided 2026-11-28.
- **API:** `Document::page_label_ranges()`, `page_labels()` (every page), `page_label(i)` and `set_page_labels(&ranges)`. A `PageLabelRange` has `start` (0-based page), `style` (`LabelStyle`: `D`, `R`, `r`, `A`, `a`, or `None` for the prefix alone), `prefix` and `first` (`/St`). In JS: the `pdf.pageLabels` getter (`[{ page, style?, prefix?, start }]`), `pdf.pageLabel(i)` and `pdf.setPageLabels(ranges)`.
- **Read:** the catalog's `/PageLabels` number tree, through merge's number-tree reader (loops cut, depth and size capped). Keys come out in order even when a damaged tree has them out of order. Entries that aren't dictionaries, and keys outside the page range, are skipped. A missing or invalid `/St` reads as 1, and an unknown `/S` as no style.
- **Labels:** without `/PageLabels`, the page numbers ("1", "2", …). Pages before the first range have an empty label, as in pdf.js. Letters run A … Z, AA … ZZ, AAA (§12.4.2). Roman numerals use repeated `M` for thousands, as pdf.js does. Repeats are capped at 1,000 letters or `M`s, so a hostile `/St` can't make a huge string.
- **Write:** a new number tree with one `/Nums` array, replacing the old one. Starts must increase, the first must be page 0 (§12.4.2 requires an entry for page 0), every start must name a page of the document, and `first` must be at least 1. Defaults are left out (`/St 1`, an empty `/P`). `[]` removes `/PageLabels`.
- **Gate:** `tests/harness/labels.mjs` compares every page's label with pdf.js `getPageLabels()` (null must mean no ranges). It then sets three ranges (roman, decimal with a prefix and start, and letters from 27) and checks pdf.js reads back the same labels after full and incremental save.
  - **Tiers A + B:** 37 files with labels (747 pages), all match; writes 31/31 full and 22/22 incremental (9 can't be saved incrementally). In CI.
  - **Known:** three qpdf test files whose label tree is damaged on purpose (keys out of order, a value that isn't a dictionary). pdf.js drops the whole tree, and MuPDF loses the subtree whose keys are out of order. Quire reads every usable entry; where MuPDF reads labels, they agree with Quire's.
  - **Tier C:** 101 files with labels (1,772 pages), all match; writes 457/457 full and 442/442 incremental.
- **Speed** (open + every page's label, best of 3, 996 tier-C files): Quire 0.55 s, MuPDF 1.28.6 (PyMuPDF `get_label`) 1.30 s; 0.42 in total, 0.29 geometric mean. `page_label(i)` reads the tree on every call, which still takes 14.6 ms for the 1,080 pages of 0000563 (MuPDF 38.4 ms), so there's no bulk call in JS.
- **WASM size:** +10.9 KB, 2,023,523 → 2,034,427 bytes, about 62.7 KB under 2 MiB. Of that, 5 KB is the number-tree reader, now one function shared with merge.
- **Not yet:** labels follow page indexes, so deleting, reordering or merging pages doesn't move them. Merge doesn't carry `/PageLabels` over.

## D103 — Attachments (#132)
Decided 2026-11-28.
- **API:** `Document::attachments()` lists every attached file as an `Attachment`: `source`, name, file name (`/UF`, else `/F`), description, MIME type (`/Subtype`), size (`/Params /Size`), creation and modification dates (ISO 8601), `/AFRelationship`, and whether the bytes are embedded. Also `attachment_data(&source)`, `add_attachment(name, data, &AttachOptions)` and `remove_attachment(name)`. In JS: the `pdf.attachments` getter, `pdf.attachment(name | entry)` (a `Uint8Array`), `pdf.addAttachment(name, data, { description, mime, modified, relationship })` and `pdf.removeAttachment(name)`.
- **Sources** (`kind` in JS):
  - **Embedded:** the `/Names /EmbeddedFiles` name tree, in key order, through merge's name-tree reader.
  - **Associated:** file specifications in the catalog's `/AF` that the tree doesn't list.
  - **Annotation:** `/FileAttachment` annotations, in page order.

  Annotations and associated files are found by object number, as links are (D100). A file specification that is only a string is a reference to an outside file (`embedded: false`).
- **Write:** an `/EmbeddedFile` stream with `/Params` (`/Size`, an MD5 `/CheckSum`, and `/ModDate` when given), and a `/Filespec` with `/F` (7-bit, other characters as `_`), `/UF` (the real name), `/EF` (both keys), `/Desc` and `/AFRelationship`. The name tree is rewritten whole by merge's writer (one leaf up to 64 entries, else leaves under a root with `/Limits`). A name that is already there is replaced, and the old file leaves `/AF`. With `relationship`, the file is also added to the catalog's `/AF`, as PDF/A-3 asks. Removing the last entry removes `/EmbeddedFiles` (and `/Names`, if nothing else is in it), and an empty `/AF` is removed. Annotations are left alone.
- **Gate:** `tests/harness/attachments.mjs` compares embedded files with pdf.js `getAttachments()` (names, descriptions, and bytes through `getAttachmentContent`) and annotation files with `getAnnotations()`. It then adds a file, removes the first embedded one, and checks pdf.js reads back the edited set after full and incremental save.
  - **Tiers A + B:** 5 files (4 embedded, 33 annotation files), all match, and all writes read back. In CI.
  - **Tier C:** 6 files (5 embedded, 1 annotation), all match, and all writes read back.
  - Neither corpus has `/AF`-only files. The unit tests cover them, and qpdf 12.4.2 checks a written file (`--check`, and `--list-attachments` with a matching checksum).
- **Speed** (open + every attachment's bytes, best of 3, 997 tier-C files): Quire 0.61 s, MuPDF 1.28.6 (PyMuPDF `embfile_get` and annotation `get_file`) 1.18 s. PyMuPDF finds none of the embedded files in 5 of the 6 files, where Quire, pdf.js and qpdf agree on them.
- **WASM size:** +21.2 KB, 2,034,427 → 2,055,632 bytes, about 41.5 KB under 2 MiB. The first build was +28.6 KB. Removing a name went through `BTreeMap::remove`, whose rebalancing code was about 5 KB for this map type; the map is now rebuilt with `extend`. The JS calls also no longer go through the full attachment list to find a name or an object.
- **Not yet:** attachments on pages (`/AF` on pages and annotations other than `/FileAttachment`), adding file attachment annotations, collections (portfolios, `/Collection`), and merge's name renaming applied to `add_attachment`.

## D104 — Existing annotations: list, edit, delete (#135)
Decided 2026-11-28. Builds on D32 (adding annotations).
- **API:** `Document::annotations(page) -> Vec<AnnotInfo>`, `update_annotation(page, id, &Annotation)`, `set_annotation_text(page, id, contents, author, modified)` and `delete_annotation(page, id)`. In JS: `pdf.annotations(page)`, `pdf.updateAnnotation(page, id, changes)` and `pdf.deleteAnnotation(page, id)`.
- **Read:** every annotation held by reference in `/Annots`, in order: object id, subtype, normalised rectangle, `/F`, contents, author (`/T`), `/M` and `/CreationDate` (as ISO 8601), `/Popup` and `/IRT`.
  - **Drawn types:** for the types D32 draws (sticky note, highlight, underline, strike-out, ink, square, circle, line, polygon, polyline, free text), also an `Annotation` built from the dictionary: `/QuadPoints`, `/InkList`, `/L`, `/Vertices`, the rectangle, a free text's contents and `/DA` size, `/C`, `/IC`, `/CA`, and the width from `/BS /W` (else `/Border`).
  - **In JS:** these become `addAnnotation`'s spec fields, so an entry can be edited and handed back. Rust emits flat numbers and JS shapes them, which keeps that code out of the WASM.
- **Update:**
  - **Drawn types:** `update_annotation` rebuilds the dictionary and appearance stream through the same code as `add_annotation`, now split into `build_annotation`. It clears the keys that code writes, then copies the new ones in. Everything else stays (`/NM`, `/Popup`, `/IRT`, `/CreationDate`, `/StructParent`, …), and so do the annotation's `/F`, `/P` and a sticky note's icon (`/Name`). The type can't change.
  - **Any type:** `set_annotation_text` sets `/Contents`, `/T` and `/M` without touching the appearance. JS sends text-only changes there, except for free text, whose contents are drawn.
- **Delete:** the annotation and, transitively, popups whose `/Parent` and replies whose `/IRT` point at something deleted. Form widgets are refused, because they belong to form fields (flatten or the form APIs handle those). `delete_link` (D100) is now a type check over this.
- **Gate:** `tests/harness/annotations.mjs` compares every page's list with pdf.js `getAnnotations()`: subtype, rectangle, contents, author, colour of drawn types, popup and reply target. It then recolours and re-texts one drawn annotation, sets the contents of another, deletes a third (with its popup and replies), and checks Quire and pdf.js read that back after full and incremental save.
  - **Allowed differences:** pdf.js gives a popup its parent's text and author, and draws a sticky note that has no appearance at a 22 pt icon size with a rectangle to match.
  - **Tiers A + B:** 23 files, 1,092 annotations on 111 pages, all match; the 2 files with drawn annotations read back their edits. In CI.
  - **Tier C:** 330 files, 11,807 annotations (968 drawn) on 3,030 pages, all match; 11 edited files read back 11/11 after full save and 9/9 after incremental (2 can't be saved incrementally).
- **WASM size:** the feature took 28.5 KB at first, then 26.0 KB once JS shaped the geometry. It was paid for by more D101-style cuts, about 25.8 KB in all:
  - The object cache's slot map (`BTreeMap<u32, usize>`, built at every open from the xref's ordered keys) is now a sorted `Vec<u32>` with binary search: no map code and no collect sort.
  - `BTreeSet::from([x])` and the remaining collects into `BTreeSet<ObjId>` (merge's blocked set) and `BTreeSet<u16>` (TrueType glyph closure) each pulled in a stable sort for their type. They now use `insert` or `extend`.
  - Net: 2,055,632 → 2,055,833 bytes (+0.2 KB), about 41.3 KB under 2 MiB.
- **Benchmark** (`bench.mjs`, 280 files, 10 rounds, against D103): every operation's output is byte-identical, render included. Medians: open −0.1%, save +0.6%, compress −4.5%, compress with subsetting +0.7%, split −1.1%, render −3.1%, redact +5.6%, merge +5.3%. Every minimum is within 1%. Page text over tier C (1,000 files, best of 2) is identical on every file, +1.2%.
- **Not yet:** other annotation types' appearances (stamps, carets, sounds, redact annotations); `/RD` for squares and circles; editing a popup's open state; moving an annotation between pages.

## D105 — Gates: pdf.js references in parallel, cached, without text extraction
Decided 2026-11-28. The outline, links, page label, attachment and annotation gates (D60, D100, D102–D104) spent nearly all their time in pdf.js: about 220 s over tier C, 120 s of it in the links gate.
- **Where the time went:** profiling showed pdf.js workers building fonts and text content (`createOS2Table`, `buildTextContentItem`). `getAnnotations()` with any visible intent also extracts the page's whole text, to find what links and markup overlay. The gates compare none of that.
  - **`getAnnotationsByType(types)`** returns the same annotation data without it. It can also be limited to links or file attachments, and it lists hidden annotations as Quire does. The links, attachments and annotations extractors use it, and fall back to per-page `getAnnotations` if it returns null.
- **`tests/harness/reference.mjs`:** one place for pdf.js extraction, as plain JSON per kind (`outline`, `links`, `labels`, `attachments`, `annotations`). Attachment bytes are kept as SHA-256 hashes.
  - **`references(kind, paths)`** extracts every input in a pool of worker threads, one per core (`QUIRE_REF_WORKERS`). Results are cached in `tests/corpus/.pdfjs-cache/<pdf.js version>-<hash of reference.mjs>/<kind>/<sha256 of file>.json`, so changing an extractor or pdf.js invalidates them. `QUIRE_REF_CACHE=0` turns the cache off. CI caches the directory.
  - **`readBacks(kind)`** checks saved outputs in worker threads while the gate goes on. A bounded queue keeps outputs from piling up in memory. Outputs aren't cached.
- **Stricter:** each gate now asks pdf.js about every file, including those where Quire finds nothing, and fails if pdf.js finds outline items, links or annotations there. Tier C found none.
- **Result** (4 cores):

  | Gate | Tier C before | Cold cache | Warm cache |
  |---|---|---|---|
  | outline | 12.1 s | 8.2 s | 6.2 s |
  | links | 119.6 s | 10.3 s | 7.6 s |
  | labels | 11.3 s | 11.9 s | 9.9 s |
  | attachments | 40.4 s | 6.3 s | 4.1 s |
  | annotations | 36.6 s | 7.3 s | 5.0 s |

  Coverage and results are the same in every gate. The one extra skip in some gates is a file pdf.js can't open, which those gates didn't load before. The annotations gate's 6 "listed by Quire only" on tiers A + B are now 0, because pdf.js lists hidden annotations too. Tiers A + B take 1.5–3.5 s per gate.
- **Text gate (D98):** pdf.js `getTextContent` comes from `reference.mjs` too (kind `text`; the loader now passes pdf.js's CMaps for every kind). On tiers A + B it went from 35.0 s to 4.8 s cold and 2.5 s warm, with identical results (1,069 pass, 41 known, 43 skipped, same means). Tier C is identical to D98 (13,982 of 14,814 pages pass); its time is now mostly Quire's own best-of-3 timing.
- **Not changed:** the corpus, render and redaction gates (D19, D62, D52). They compare pixels, and caching pdf.js renders would need images on disk. The render gate takes 19 s on tiers A + B.

## D106 — Dehyphenated plain text
Decided 2026-11-29. D98 left dehyphenation out; search (D99) already treats a line-end hyphen as optional.
- **API:** `TextPage::text_dehyphenated()`, and `pdf.pageText(page, { dehyphenate: true })` in JS (plain text only; with `format: "html"` it's an error). It's off by default, so plain text and the text gate are unchanged.
- **Rule:** within a block, a line's last non-space character is checked with the next line's first:
  - **Soft hyphen** (U+00AD): always joined.
  - **Hyphen** (`-`, U+2010): joined when a letter comes before it, the next line starts with a lowercase letter, and the word before it has no `/`, `@` or `:` (a URL, path or address).
  - **Joining** drops the hyphen, the line break and the next line's leading spaces.
- **Only the plain text changes.** Lines, characters, quads, JSON, HTML and search stay as they are, so a hyphen still has its box.
- **Size:** `char::is_lowercase` and `is_alphabetic` brought in Unicode tables nothing else uses: +5 KB. Instead, "lowercase" means ASCII `a`–`z`, or a character below U+2000 (the cased scripts) that lowercases to itself, using the `to_lowercase` table search already has. "A letter" means an ASCII letter or any non-ASCII character. The WASM went from 2,055,833 to 2,058,033 bytes (+2.2 KB).
- **Corpus check** (tier C, 16,248 pages):
  - **Safety:** 2,913 pages change. 16,015 hyphens are removed, and nothing else: every page's non-space characters are the same apart from the hyphens taken out.
  - **Against MuPDF 1.28.6** (`get_text` with `TEXT_DEHYPHENATE`), word F1 on those pages rises from 0.9671 to 0.9862. It's closer to MuPDF on 2,568 pages and further on 345.
  - **The further ones:** mostly compounds broken at their own hyphen (`self-` / `deception`, `non-` / `dominant`), which MuPDF leaves split and Quire joins. 16 words are ones MuPDF writes with the hyphen kept. The `/ @ :` rule came from a URL (`one-` / `way`); it removed 177 joins.
- **Not done:** telling compounds from broken words needs a dictionary per language.
- **Right-to-left reordering (D98's other gap) waits:** only 13 of tier C's 16,248 pages (4 files) have 20 or more Hebrew or Arabic characters. A bidi step (UAX #9 classes and runs) would spend WASM room the CJK data (#125) and later features need, for very few pages. It's worth doing when a user or a corpus needs it.

## D107 — CID → Unicode for the Adobe CJK collections, in a separate package (#125)
Decided 2026-11-29. Amends D66's "Not yet" on CJK text without `/ToUnicode`.
- **Problem, measured on tier C first:** composite fonts in an Adobe collection with an Identity encoding and no `/ToUnicode` (all embedded CFF, Adobe-Japan1 and one CNS1) gave 21,765 U+FFFD in 11 files (102 font-pages). That's half of all composite-font U+FFFD in tier C (43,829).
  - **The other half isn't this:** 18,682 are one file (0000535) whose TrueType font has an empty `/ToUnicode` and no usable `cmap`. pdf.js and MuPDF print glyph IDs as ASCII there (`6FKRODUVKLSV` for "Scholarships"), which is a guess, so Quire keeps U+FFFD. The rest, about 1,100 characters, are scattered gaps in other fonts' `/ToUnicode`.
  - **Not in tier C at all:** predefined code → CID CMaps such as `90ms-RKSJ-H`, and embedded CMap streams without `/ToUnicode`. Neither is supported yet; their codes still give U+FFFD.
- **Data:** Adobe's ToUnicode mapping resources for PDF (`mapping-resources-pdf`, BSD-3-Clause): `Adobe-Japan1-UCS2`, `-GB1-`, `-CNS1-`, `-Korea1-` and `-KR-UCS2`, unmodified. They are ordinary ToUnicode CMaps, so Quire's existing parser reads them; no new decoder.
- **Packaging:** a new optional npm package, `@sahilfruitwala/quire-cmaps` (`fonts/cmaps`, 1.1 MB, gzips well), built by `scripts/build-fonts.py` from files pinned by commit and SHA-256 (also with `--latin-only`). It carries Adobe's licence as `LICENSE.txt`.
  - *Rejected:* compiling them into the WASM. Even packed (delta-coded and deflated), the five come to about 95 KB, and Japan1 alone to 24 KB, against about 38 KB of room under D6.
  - *Rejected:* adding them to `quire-fonts-cjk`, as D66 suggested. That package is OFL-only and 23 MB, and text extraction (on a server, say) shouldn't need 23 MB of fonts for 1.1 MB of tables.
- **API:** Rust `CidMaps` (cheap to clone) with `add(&[u8])`, which returns the collection from `/CMapName` (`Adobe-Japan1-UCS2` → `Adobe-Japan1`) and replaces an earlier map for it, on the new `OpenOptions::cid_maps` (empty by default). JS: `registerCidMap(bytes)` (returns the collection), `registerCidMaps(list)` and `clearCidMaps()`, for every document opened later in that WASM instance. The package's `loadCidMaps({ collections })` resolves to what `registerCidMaps` takes.
  - **Per document, fixed at open:** fonts are loaded and cached per document, so a map registered later doesn't reach a document already open.
  - **Parsed on first use:** `add` checks the name and that there are `bfchar`/`bfrange` entries, and keeps the bytes. Parsing all five up front took 38 ms; registering them now takes under 2 ms, and a map is parsed once, when a font of its collection first needs it.
- **Lookup:** a Type 0 font with `Identity-H`/`-V` (CID = code) whose descendant's `/CIDSystemInfo` names a registered collection (`Registry`-`Ordering`) gets that map. Order: the font's `/ToUnicode` where it maps the code, a `Uni…-UCS2` encoding, the collection map, then the embedded TrueType `cmap`. Rendering uses the same mapping, so such fonts can also be drawn with CJK substitutes (D66).
  - **Vertical forms:** pdf.js turns vertical text into presentation forms (`﹁` for `「`). Quire keeps Adobe's base characters, which NFKC treats as the same and which search finds.
  - **Wave dash:** Adobe's current map gives U+301C `〜`, where pdf.js's bundled CMap gives U+FF5E `～`.
- **Vertical spacing (D98 fix, found here):** spaces in vertical lines are now measured from where one glyph's advance ends to the next glyph's origin, not between boxes. A vertical box spans the font's ascent to descent, which can be much shorter than the advance: pdf-differences VerticalText has `/DW2 [880 -1600]`, so every character got a space. Horizontal lines are unchanged.
- **Results** (maps registered; the text gate passes `target/fonts/quire-cmaps` to `text_page --cid-maps`):
  - **Survey:** the 21,765 U+FFFD above go to 0.
  - **Tiers A + B:** 1,070 pass, 40 known (VerticalText now passes and is off the known list), 43 skipped.
  - **Tier C:** 13,988 of 14,814 pages pass (was 13,982); mean chars 0.989 → 0.990, words 0.975 → 0.976.
  - **The 98 affected tier-C pages:** chars 0.860 → 0.996, words 0.846 → 0.961, 6 more pass. The 19 still failing are failing on words: CJK has no spaces, and the engines break runs differently. Repeated lines also count, since pdf.js keeps them and Quire's dedupe (D98) doesn't.
- **Against MuPDF 1.29.0** (PyMuPDF 1.28.0, black box, D7), on the 22 tier-C pages whose text changed, scored as the text gate scores pdf.js: chars 0.361 → 0.991 and words 0.306 → 0.744, where pdf.js scores 0.999 and 0.755. The character gap is Adobe's current map against older JIS mappings (73 × `−` U+2212 and `〜` U+301C, where MuPDF and pdf.js give `-` and `~`) and repeated lines (D98's dedupe). pdf.js's words are closer to MuPDF's on 13 pages, Quire's on 6.
- **Vertical letter-spacing:** in tier C only 0000935 changes without maps. Its letter-spaced vertical names (wide `Tc`) now get spaces (`旭 電 工 株 式 会 社`), as pdf.js gives them. Before, its font's tall boxes hid the spacing.
- **Speed** (`text_page`, open + every page, best of 3 per run, interleaved with master, median of rounds; ±5% is noise per D70):
  | Corpus | master | no maps | maps registered |
  |---|---|---|---|
  | Tier A (25 files, 5 rounds) | 8.9 ms | +0.4% | −1.6% |
  | Tier B (255 files, 5 rounds) | 518 ms | +2.4% | +1.9% |
  | Tier C (1,000 files, 3 rounds) | 37.3 s | +0.3% | +2.6% (same minimum) |

  Outputs match master except VerticalText, 0000935 and, with maps, the 11 CJK files. `bench.mjs` (WASM, 280 files, 15 rounds, no maps): open +1.3%, render +0.3%, redact +0.8%, byte-identical output.
- **Fuzzing:** the `text` target registers a small Japan1 map for its second and third passes, and its input as a map for the third. Seeded with tier A, VerticalText and `Adobe-Japan1-UCS2`, it ran 4,410 times over 120 s, reaching 8.9k edges, with no crashes.
- **Size:** built here with binaryen 132, WASM 2,059,331 → 2,065,106 bytes (+5.8 KB: the registry, lookup and binding, and the vertical-gap change), about 32 KB under D6's 2 MiB. An `Arc::make_mut` registry, a JSON listing of collections and two error strings cost about 3 KB more and were cut.

## D108 — 8-bit DeviceCMYK images skip the general conversion on a cache miss (#174)
Decided 2026-11-29. The CMYK step left open by D87 and #174.
- **Found by** callgrind on the 51 tier-C files with DeviceCMYK images (pages 1–3, 1.5×, 153 pages, native): converting colours (`Conv::rgb`) was 13.7% of instructions. Of that, 8.3% was the cache-miss path (`to_rgb8`), where pdf.js's polynomial itself (D71) was 4.7%. The rest of the miss went on a second cache probe, the `last` entry (a `Vec` cleared and refilled), a zeroed 32-float buffer, range arithmetic and the `to_device`/`to_srgb` dispatch. JPEG decoding was about 27% and drawing images 15%.
- **Change:** `Conv::Space` notes 8-bit DeviceCMYK with the default `/Decode` (`cmyk8`). On a miss, `rgb8` calls the polynomial on `v/255` and rounds as `to_rgb8` does, then fills the cache. That is exactly the general path's arithmetic: `0 + v·(1 − 0)/255` is `v/255` in f64, DeviceCMYK's `to_device` passes components on, and `to_srgb`'s clamp leaves values in 0–1 unchanged. Other `/Decode` arrays, bit depths and spaces keep the general path.
- **Pixels:** byte-identical on all 2,570 pages of tiers A + B + C (pages 1–3) at 1.5× and 0.25×. A unit test checks the direct path against the general one for every value of each component, at six levels of the others, and 20,000 pseudo-random pixels, on the miss and on the cached hit.
- **Result:**
  - Native, the 153 CMYK pages at 1.5× (median of 5, builds interleaved): 10,729 → 9,883 ms (−7.9%).
  - WASM, Node 24, the same pages (median of 5, interleaved): 1.5× 13,334 → 12,505 ms (−6.2%); 0.25× 4,834 → 4,775 ms (−1.2%).
  - `bench.mjs` render, tiers A + B (15 rounds): −0.2%, output identical.
- **Rejected:** a 16,384-entry cache instead of 4,096. On the CMYK pages it was about 4% faster at 1.5× but 4.5% slower at 0.25×, where clearing the larger cache for each small image costs more than the extra hits save.
- **What's left in #174:** the polynomial must stay as it is for the same bytes. On these pages the remaining costs are JPEG decoding, drawing images (`draw_raster`, already fixed-point, D76) and Flate decoding.
- **Size:** WASM 2,065,106 → 2,065,642 bytes (+536).

## D109 — Fixed-size copies of the scaled IDCT (#174)
Decided 2026-11-30. Follows D90 and D108.
- **Found by** the profile behind D108 (the 51 tier-C files with DeviceCMYK images, pages 1–3, 1.5×): `idct_scaled`, D90's reduced IDCT in the vendored zune-jpeg, was 5.0% of instructions, and range-iterator code inside it another 2.1%. Its loops took the block size at run time, so they kept their bounds checks and didn't unroll.
- **Change:** one body, `#[inline(always)]`, called with literal sizes for 2×2, 4×4, 4×2 and 2×4 (the scales and 4:2:2 chroma give these), and with the run-time sizes otherwise. The arithmetic and its order are the same in every copy, and Rust doesn't reorder floating point, so the samples are identical. 1×1 (DC only) and 8×8 (zune's own IDCT) are unchanged. Listed in `vendor/zune-jpeg/QUIRE.md`.
- **Pixels:** byte-identical on all 2,570 pages of tiers A + B + C (pages 1–3) at 1.5× and 0.25×; zune-jpeg's tests and Quire's JPEG tests (D90's scaled-decode checks included) pass.
- **Result** (instructions from callgrind, so without timing noise; native):
  - 1.5×: `idct_scaled` 9.37 G → 2.54 G instructions (−73%); all instructions on the 153 pages −6.4%.
  - 0.25×: `idct_scaled` 1.05 G → 0.57 G (−45%); all instructions −1.2% (most thumbnails decode at 1/8, which is DC only).
  - WASM, Node 24, the same pages: 1.5× −3.2% (median of 5); 0.25× −2.8% (median of 11, against ±1.5% for the same package run twice). `bench.mjs` render, tiers A + B: −0.6%, output identical.
- **Size:** WASM 2,065,642 → 2,069,646 bytes (+4.0 KB), about 27 KB under D6's 2 MiB.

## D110 — CCITT fax images decoded and drawn (#118)
Decided 2026-11-30. The first of #118's three codecs.
- **Why CCITT first:** it's the most used. Byte scans find `CCITTFaxDecode` in 71 of tier C's 1,000 files, `JPXDecode` in 19 and `JBIG2Decode` in 15. It's also the smallest: T.4/T.6 run-length coding, whose code tables the Group 4 encoder (D36) already has.
- **Decoder** (`ccitt::decode`, written from ITU-T T.4 and T.6 and ISO 32000-1 Table 11):
  - **Codings:** Group 3 one-dimensional (`/K 0`), Group 3 mixed one- and two-dimensional rows (`/K > 0`, a tag bit after each EOL), and Group 4 (`/K < 0`).
  - **Parameters:** `/Columns` (default 1728), `/Rows` (default the image's height), `/EncodedByteAlign` and `/BlackIs1`.
  - **EOLs:** an EOL is eleven or more zeros then a 1, so fill bits are allowed. Two in a row (EOFB, RTC) end the data, whatever `/EndOfLine` and `/EndOfBlock` say.
  - **Code lookup:** run codes are looked up in a 13-bit table per colour, built per image; bits are read four bytes at a time.
  - **Short or damaged data:** rows already decoded are kept and the rest are white (pdf.js draws missing rows white too). An unknown mode code (uncompressed-mode extensions) ends decoding the same way.
  - `/DamagedRowsBeforeError` isn't used.
- **Where:** in the renderer's image path only, as a trailing codec the way `DCTDecode` is: earlier filters are decoded first, and the result is 1-bit, 1-component samples. The generic filter decoder still refuses CCITT, so redaction, compress and image extraction behave as before.
- **Checks:**
  - **Group 4 round trips** through the D36 encoder: random images 1 to 5,000 pixels wide, runs over 2,560.
  - **Group 3 one-dimensional** with and without EOLs and byte alignment, and `K > 0` with tags.
  - **`/BlackIs1`**, EOFB with more rows than coded, and truncated and junk data.
  - **libtiff:** 360 vectors written by libtiff through Pillow (black box, D7) decode exactly: 120 each of Group 3 1-D, Group 3 2-D (T4Options bit 0) and Group 4. That's an ignored test, `QUIRE_FAX_IN`. Pillow writes BlackIsZero TIFFs, so these are PDF's `/BlackIs1 true`.
- **Render gate:** pages with CCITT images are compared now. Only JPX and JBIG2 still exclude a file.
  - **Tiers A + B pass:** 51 image pages, max 1.23%.
  - **Tier C, the CCITT files' pages:** 133 compared; 117 under 2% (median 0.058%) and 16 at 2.0–5.3%. The worst page (0000527 p1, 5.3%) is the same table in both renderers, with the same share of dark pixels (4.38% and 4.42%) and a mean difference of 3.4 levels. Pixels more than 40 levels apart are 0.5%, all on glyph edges: it's how a 1-bit scan is anti-aliased when reduced, not decoding. Every other tier-C page over its limit is one of these; no other page changed.
- **Fuzzing:** the `render` target files its input as CCITT data three ways: Group 4; Group 3 one-dimensional with byte alignment and `/BlackIs1`; Group 3 two-dimensional as a stencil. Seeded with tier A and 40 libtiff vectors, it ran 1,952 times over 180 s, reaching 10.6k edges, with no crashes.
- **Speed:** the 71 CCITT files' pages 1–3 at 1.5× take 8.6 s natively, against 4.6 s in MuPDF 1.29.0 (black box). The decoder is 1.6% of that time. Most of it is large 1-bit images in the general path: unpacking bits one sample at a time, a colour lookup per pixel, and box filtering at 8 bits a sample. A bilevel fast path is the next step for scanned pages (#174).
- **Size:** WASM 2,069,646 → 2,074,988 bytes (+5.3 KB), about 22 KB under D6's 2 MiB.
- **Not yet:** JPX and JBIG2 (#118). JBIG2's generic regions use MMR, which is this decoder's Group 4 coding, so a JBIG2 decoder can reuse it.

## D111 — 1-bit images: whole-byte unpacking and set-bit block sums (#174)
Decided 2026-11-30. Follows D110, which found scanned 1-bit pages at 1.9× MuPDF's time with the CCITT decoder at 1.6% of it.
- **Found by** callgrind on a quarter of the 71 CCITT files (pages 1–3, 1.5×): loading images was 57% of instructions and drawing them 31%. Unpacking sub-byte samples did a division and a remainder per sample (5.3% exclusive), reduced 1-bit rows were summed a sample at a time through `u16` values, and unreduced one-component images took `Conv::rgb`'s dispatch per pixel (6.4%).
- **Changes** (each gives the same values by construction):
  - `unpack` reads 1-, 2- and 4-bit samples a byte at a time.
  - A reduced one-component 1-bit image without a mask sums each block as its count of set bits (`add_bits`): by whole bytes when the block width is a multiple of 8, by bit groups when it divides 8. The bits past the row's width are masked. Other widths keep the general path; reduction picks powers of two, except where a block covers the whole row.
  - Unreduced one-component images of up to 8 bits map samples straight through their `Conv::Table`.
- **Pixels:** byte-identical on all 2,570 pages of tiers A + B + C (pages 1–3) at 1.5× and 0.25×, against D110's build. A unit test checks `add_bits` against the per-sample sums for widths 1–257 and block widths 1–64, the row width itself and 3 (declined).
- **Result:**
  - Native, the 71 CCITT files' pages 1–3 (median of 5, interleaved): 1.5× 8,770 → 6,878 ms (−21.6%); 0.25× 3,876 → 2,542 ms (−34%). Against MuPDF 1.29.0's 4.6 s at 1.5× (D110), 1.9× → 1.5× its time.
  - WASM, the same pages (median of 5; the build before also lacked the CCITT reader's four-byte peek, which is a small share of this): 1.5× −19.5%, 0.25× −46%.
  - `bench.mjs` (tiers A + B, 10 rounds): render −5.0%, redact −4.2%, output identical.
- **What's left on these pages:** drawing the reduced raster (`draw_raster`) and stencil masks (`fill_image_mask`, which converts each sample through `/Decode` in f64).
- **Size:** WASM 2,074,988 → 2,076,423 bytes (+1.4 KB, with the CCITT peek), about 20.7 KB under D6's 2 MiB.

## D112 — JBIG2 images decoded, in the optional codecs module (#118)
Decided 2026-11-30. The second of #118's three codecs, on D68's split. Written from ITU-T T.88 (2000) and ISO 32000-1 §7.4.7.
- **What the files use, measured first:** the 15 tier-C files with `JBIG2Decode` hold 378 streams (`pdfimages -jbig2`). None is MMR-coded. 252 are arithmetic generic regions (template 0), 87 more with typical prediction, and 6 files (115 dictionaries, 115 text regions) use symbol dictionaries and text regions, mostly with refinement and 23 with aggregate symbols. Two files have regions of unknown length, one striped pages. So starting with the MMR mode (D110's note) would have drawn none of them; the decoder covers what's used.
- **Decoder** (`jbig2::decode`, behind the `jbig2` Cargo feature):
  - **Segments:** the embedded organisation (Annex D.3), `/JBIG2Globals` first. Page information (default pixel, unknown height grown by end-of-stripe segments), end of page and file, and immediate generic and text regions combined with their operator. Profiles, tables and extensions are skipped.
  - **MQ arithmetic decoder** (Annex E) and integer and symbol-ID decoding (Annex A).
  - **Generic regions:** arithmetic templates 0–3 with adaptive pixels and typical prediction (TPGDON); MMR through D110's T.6 decoder. Unknown data length ends at the `0xFF 0xAC` (or `0x00 0x00`) marker and its row count (§7.2.7).
  - **Symbol dictionaries and text regions**, arithmetic-coded: height classes, refinement (templates 0 and 1), aggregate symbols (one instance refined, several as a text region), exported runs, all four reference corners, transposition, strips, `SBDSOFFSET`.
  - **Not yet** (data using them gives no image, as today): Huffman-coded dictionaries and text regions (and so table segments), pattern dictionaries and halftone regions, refinement regions, intermediate regions, `EXTTEMPLATE`, and dictionaries that reuse an earlier dictionary's contexts. None appears in tier C.
  - **Damage:** sizes are checked before allocating (2²⁸ pixels a bitmap, 2²⁴ a symbol, a region at most 4× its page's area plus 65,536 pixels), a decoder that has read 256 bytes past its data stops and keeps what it decoded, and the pixel operations the sizes call for are capped at 2²⁸ an image, about 4 times what tier C's heaviest stream needs (63 million). That cap, not running out of data, is what bounds damaged sizes: arithmetic coding can spend up to 32,768 decisions per renormalisation, so a few kilobytes can describe hundreds of millions of blank pixels. The fuzzer found a symbol dictionary that decoded for minutes in its sanitizer build under the first cap, 2³². A region far larger than its page is refused because arithmetic-coded blank rows cost almost no data: a damaged width made a 16-million-pixel-wide region decode for seconds.
  - **Fast path:** template 0 with the nominal adaptive pixels (every generic region in tier C) reads the two rows above through 32-bit windows a byte at a time and writes a byte at a time; −37% on full pages, identical output.
- **Output:** the page as 1-bit DeviceGray samples, black 0 (JBIG2's 1 is black, PDF's sample 1 white, §7.4.7). The renderer treats them like CCITT's: `/Decode`, `/ImageMask` and colour spaces apply as for any 1-bit image, and JBIG2 data can be a `/Mask` or `/SMask`.
- **API, as D68 planned:**
  - **Rust:** `RenderOptions::codecs: Codecs`. The default is what's built in: JBIG2 with the `jbig2` feature, which is on by default. `Codecs::none()` draws no JBIG2, `with_jbig2(f)` uses the caller's decoder (bytes and globals in, `Bilevel` out). Default `Codecs` share one decoder, so they compare equal.
  - **WASM core:** built without the feature; it calls a decoder registered from JS through an import (`codecs-hook.js`), synchronously (D9). JS: `registerCodecs(codecs)` and `clearCodecs()`, per WASM instance. Without them nothing changes. Image-job workers (compress) don't render, so they need nothing.
  - **Codecs module:** `crates/codecs`, the npm package `@sahilfruitwala/quire-codecs`. Its `loadCodecs()` (Node: from the file; browsers: fetched next to the module, or from a given URL) resolves to `{ jbig2(data, globals) }`, which returns `[width, height]` (u32 LE) and the rows. It's the core crate with only `jbig2` exported; link-time optimisation drops the rest. Released with the core at the same version (`scripts/version.mjs`, `version.yml`), since the two call each other.
  - **Caching:** decoded images stay on the document (D73) whatever decoder made them, so a render with other codecs may reuse them.
- **Checks:**
  - **Against poppler** (`pdfimages`, black box, D7): all 378 tier-C streams decode bit for bit, 95 directly and 283 inverted. `pdfimages` writes those inverted because it applies their `/Decode [1 0]` or mask polarity. An ignored test (`QUIRE_JBIG2_IN`) compares a directory of `pdfimages -jbig2` streams with `pdfimages` pages.
  - **Unit tests:** the MQ decoder against a test copy of the Annex E encoder over every state; generic regions in all four templates, with and without TPGDON, nominal and moved adaptive pixels, through whole streams (encoded by the test encoder); the fast path against context-by-context decoding; a hand-written MMR region on a black page combined by XOR at an offset; unknown page height and region length; truncated, mutated and oversized data. Symbol dictionaries and text regions are checked by the poppler comparison only: the tests have no encoder for them.
  - **Render:** a PDF with an MMR region draws through `[/AHx /JBIG2Decode]`; `Codecs::none()` leaves it blank; a caller's decoder gets the data and the decoded `/JBIG2Globals`. The WASM binding test renders it before, with and after `registerCodecs`.
- **Render gate:** with the codecs module registered, files with JBIG2 data are compared now; only JPX still excludes a file. Tiers A + B have no JBIG2 and pass as in D110 (51 image pages, max 1.231%). Tier C, the 15 JBIG2 files' pages 1–3: 37 pages render, none throws. The 3 files that also hold JPX (JBIG2 masks over JPX images, which still draw nothing) stay excluded. The others give 30 comparisons (23 image, 3 transparency, 2 text, 1 substitute, 1 annotation): median 0.041%, max 1.052% (0000057 p1), none over its limit. Ink matches poppler's (`pdftoppm`, black box) on the pages checked by hand, such as 0000231 p1 (a dark cover: 96.2% and 96.3% of pixels dark).
- **Fuzzing:** the `render` target builds JBIG2 streams around its input (generic regions in each template, with TPGDON, and MMR; a symbol dictionary, plain and with aggregation, with a text region using it), decodes its input with itself as globals, and draws it as two JBIG2 images. Seeded with 40 tier-C streams and then with tier A's generated files and 60 stream heads, it ran 87 times over 180 s and about 1,150 times over 3 × 180 s, reaching 8.9k edges, with no crashes; its one slow input was a symbol 0 pixels wide and billions of rows high, which passed the size checks with no area while its rows were still visited: sizes and work now count each side as at least 1. The slowest input left takes about 2 minutes in the sanitizer build, decoding up to the work cap: a few seconds natively.
- **Speed** (native, the 378 streams, decode only): 17.3 s for 2,424 megapixels, 7.1 ns a pixel; median 48 ms a page, at most 127 ms. A 3872 × 3284 page takes 157 ms here and about 0.3 s in poppler 24 (`pdfimages -png`, which also writes the PNG).
- **Size** (binaryen 133): core WASM 2,076,423 → 2,076,846 bytes (+423 for the hook and registration), about 20.3 KB under D6's 2 MiB. The codecs module is 45,758 bytes, near D68's estimate of 40 KB for JBIG2.
- **Not yet:** JPX (#118), in the same codecs module (done in D113). Redaction still removes JBIG2 images under a redaction whole (D49's fail-safe), as it does CCITT ones: painting them exactly is a later step (*done in D115*).

## D113 — JPEG 2000 images decoded with `hayro-jpeg2000`, in the codecs module (#118)
Decided 2026-11-30. The last of #118's three codecs, on D68's split and D112's plumbing.
- **What tier C uses:** 19 files have `JPXDecode`. Pages 1–3 hold 82 JPX images: 30 with an ICC profile, 25 RGB, 16 Indexed (the PDF's palette) and 11 gray, all 8-bit. Three of them are mixed raster content: JPX colour images under JBIG2 or CCITT masks, which D112 left blank.
- **Decoder: a dependency, not our own.** JPEG 2000 Part 1 means codestream and tile-part parsing, tag trees, EBCOT block decoding, both wavelets, colour transforms and JP2 boxes: several thousand lines, against about 1,000 for D112's JBIG2. `hayro-jpeg2000` 0.5.0 (`=0.5.0`) is a pure-Rust, memory-safe decoder under MIT OR Apache-2.0, both on the clean-room allowlist. Its author tested it on 20,000+ JPX images from PDFs and on much of OpenJPEG's suite. Built without default features (`std` only), it has no dependencies. Listed in `THIRD_PARTY_NOTICES`; `cargo deny` passes.
  - *Rejected:* `jpeg2k` (OpenJPEG through C bindings), which needs a C toolchain for WASM, and writing a decoder now, whose cost isn't justified when a permissive, well-tested one exists.
  - **No-panic rule (D14):** the crate uses `unwrap` and indexing in places. Natively a panic is caught (`catch_unwind`) and the image isn't drawn. In WASM the codecs module aborts on panic, so the core's JS hook catches the trap and stops calling that decoder, whose module is left in an unknown state, until codecs are registered again. It warns once. The fuzzer still reports a panic as a crash, which would be a bug to report upstream.
- **Rust:** `quire_pdf::jpx::decode(data, &JpxOptions)` behind the `jpx` Cargo feature (on by default), giving a `JpxImage`: size, colour channels, alpha, the JP2 colour space (gray, RGB, CMYK, an ICC profile or unknown) and 8-bit interleaved samples. `Codecs` gains `with_jpx`, `without_jpx` and `has_jpx`; the built-in default uses it. Limit: 2²⁸ samples an image.
- **WASM:** `registerCodecs` turns JPX on when the module has a `jpx` function. The image crosses as bytes (`JpxImage::to_bytes` / `from_bytes`: size, channels, alpha, space, the profile, the samples), checked on the way back.
- **PDF rules** (ISO 32000-1 §7.4.9, §8.9.5.2):
  - **Colour space:** the dictionary's when given, else the data's own. An embedded ICC profile becomes an ICCBased space (D71's colour management) with the alternate by component count; a profile that doesn't parse, or an unknown space, falls back to the component count.
  - **Indexed:** when the dictionary gives an Indexed space, the image's own palette isn't applied and the raw indices are used, unscaled.
  - **`/SMaskInData` 1 or 2:** the alpha channel is the soft mask, unless there's an `/SMask`. With 0 or none, alpha is ignored.
  - **`/Decode`** is ignored unless the image is a stencil mask.
  - JPX data can be a soft or stencil mask like any other image.
- **Checks:**
  - **Against OpenJPEG** (via poppler's `pdfimages`, black box, D7): the 66 comparable images from tier C's pages 1–3 match within 2 levels, 8 of them exactly. The differences are the rounding of lossy wavelets. 16 CMYK images aren't compared, because `jpx_decode` writes only gray and RGB.
  - **Tests:** three lossless fixtures written by Pillow with OpenJPEG (`tests/data/jpx-*`: RGB, RGBA, a bare codestream of indices) cover the JP2 colour space, an ignored `/Decode`, `/SMaskInData` on and off, Indexed lookup, damaged data, `Codecs::none()`, a caller's decoder, and the byte format both ways. The WASM binding test renders the RGB fixture before and with `registerCodecs`.
- **Render gate:** with every codec decoded, no file is excluded for its images any more. Tier C, the 19 JPX files' pages 1–3: 50 pages render, none throws. 48 comparisons are within their limits (median 0.088%, max 1.232%). Two are over 2%: 0000574 p1 (2.6%, a 300 dpi JPX scan) and 0000785 p1 (4.8%, a 300 dpi JBIG2 text mask over a small JPX image). Both look identical to pdf.js, with mean colours within 0.1 levels. The difference is on glyph edges where a 300 dpi image is reduced about 2× to the gate's scale, as on D110's scanned CCITT pages. Tier C isn't gated in CI.
  - **Tiers A + B:** their JPX files are compared for the first time. One page fails, `balloon_a1b_jp2k.pdf` p1 (10.7%, and the same at scale 1, so not enlargement). Quire's drawing equals the decoded image, and that matches OpenJPEG's full decode (poppler) within 1 level. pdf.js decodes this 10-megapixel image at reduced resolution and enlarges it: 56% of its 2 × 2 pixel blocks are uniform, against none of Quire's. It's listed as a known difference with that reason. Everything else passes: 53 image pages compared (max 1.231%), the rest as before.
- **Fuzzing:** the `render` target draws its input as JPEG 2000 data with `/SMaskInData` and under an Indexed space, and decodes it directly with and without the palette. Seeded with the three fixtures and the heads of 30 tier-C JPX streams, it ran 2,735 times over 3 × 240 s, reaching 11.8k edges, with no crashes.
- **Speed** (native, the 82 images, decode only): 4.9 s for 56.4 megapixels, about 88 ns a pixel; median 8.5 ms, at most 602 ms (a 2448 × 3498 scan). That page renders in 0.46 s, against 0.40 s for poppler 24 (`pdftoppm`). Decoding at reduced resolution for thumbnails, as D90 does for JPEG, is the obvious next speed-up: the crate supports a target resolution.
- **Size** (binaryen 133): core WASM 2,076,846 → 2,081,014 bytes (+4.2 KB: the colour space, alpha split and byte format), about 16 KB under D6's 2 MiB. The codecs module grows from 45,758 to 256,922 bytes. That's more than D68's 60–150 KB estimate for JPX, but only callers who register the module download it.
- **Not yet:** reduced-resolution decoding (*done in D114*); JPX images under redaction are still removed whole (D49), as JBIG2 and CCITT ones are (*painted since D115*).

## D114 — JPEG 2000 images decoded at reduced resolution (#118)
Decided 2026-11-30. D90's speed-up for JPEG, applied to D113's JPX images.
- **Change:** a JPX image that the reduction (D75) would shrink by k in both directions (a power of two, at most 8) is decoded at about 1/k, by skipping the wavelet's finest resolution levels. `JpxOptions` gains `scale` (1, 2, 4 or 8; `JpxOptions::FULL` is 1, palette on). The built-in decoder passes `hayro-jpeg2000`'s `target_resolution`, which skips as many levels as the image has, so the result may be larger than asked for. The renderer draws whatever size comes back over the image's area, as before.
  - **Palette indices** aren't averaged: when the PDF's Indexed space looks them up, the decode is always full size. The crate also declines on its own when the JP2 header has a palette.
  - **WASM:** the codecs module's `jpx(data, palette, scale?)` takes an optional third argument. An older codecs module ignores it and decodes at full size, which is still drawn correctly.
- **Checks:**
  - **Tests:** the RGB fixture decoded at scale 2 is 8 × 4 with the right colours; the index fixture with the PDF's palette stays 16 × 8; a caller's decoder is asked for 8 when a 1600 × 800 image is drawn 100 × 50, and for 1 at about its own size. The WASM binding test decodes at scale 2.
  - **Pixels:** `balloon_a1b_jp2k.pdf` p1 at 0.25×: no offset (a one-pixel shift in any direction is worse), the same overall brightness (ratio 0.9999), and a mean difference of 7.1 levels per pixel that falls to 1.9 over 4 × 4 blocks. The wavelet's low-pass keeps more fine detail than a box average, so engraving and small text come out slightly sharper. As in D90, that's resampling, not error. Tier C, the 19 JPX files' pages 1–3: 40 of 69 pages change at 0.25×, 9 at 1.5×, at most 1.0 levels mean at 1.5×.
  - **Render gate:** unchanged; it renders at full size, where scale is 1. Binding tests, smoke and the WASM build pass.
- **Speed** (native, `render_file`, best of 3): `balloon_a1b_jp2k.pdf` p1 at 0.1× 0.23 → 0.04 s, at 0.25× 0.35 → 0.18 s; at 0.5× and 1× unchanged. Tier C, the 19 JPX files' pages 1–3: thumbnails (0.25×) 2.53 → 0.86 s in total (−66%), previews (1.5×) 7.53 → 6.95 s (−8%).
- **Size:** core WASM 2,081,014 → 2,081,169 bytes (+155 bytes); the codecs module unchanged.

## D115 — CCITT, JBIG2 and JPEG 2000 images painted under redaction (#118)
Decided 2026-11-30. D49's fail-safe removed these images whole when a redaction covered any part of them; with D110, D112 and D113 they can be decoded, so they're painted like any other image.
- **How:** `redact::codec` decodes the image to plain samples (earlier filters first) and rewrites its dictionary to describe them: no filters, the size the data decodes to, 1 or 8 bits. The existing painting code then treats it as an unfiltered image, and the painted copy is saved Flate encoded. JBIG2 and JPX use the decoders built into the crate (`Codecs::builtin`), so the core WASM package, which has neither, still removes those images whole. CCITT is always available.
  - **JPEG 2000:** `/Decode` is dropped (ignored for JPX colour images, §8.9.5.2) and so is `/SMaskInData`. The colour space is the dictionary's when its component count matches, else the data's own, as the renderer does: Device spaces by name, an embedded ICC profile as a new `/ICCBased` stream. Under an Indexed space the raw indices are kept. An alpha channel that `/SMaskInData` makes the soft mask becomes an 8-bit `/SMask`, made opaque under the rects so the black shows. A JPX stencil mask is still removed.
  - **Size from the data:** the renderer draws CCITT and JBIG2 data at the size it decodes to, over the image's area, whatever the dictionary says. Regions are therefore mapped through the matrix at the decoded size, not the dictionary's and then scaled. Tier-C 0000231 has JBIG2 masks whose dictionaries claim 1 × 1 over 1962 × 2924 data. Scaling a 1 × 1 region would have covered the whole image.
  - Soft masks with CCITT or JBIG2 data are painted the same way.
- **Box placement (a separate fix):** the page's content now runs inside `q … Q` before the black boxes. Tier-C 0000773 starts with `0.36 0 0 0.36 0 0 cm` and never restores it, so its box was drawn at 0.36× in the bottom-left corner, over content that wasn't redacted. The pixels under the rect were already painted correctly, so nothing leaked, but the visible box was wrong. Found by the gate once the page was pixel-gated (before, its CCITT image was removed whole, which leaves a page ungated).
- **Tests:** a Group 4 CCITT image (XObject, and inline with `/BlackIs1` behind `/AHx`); a JBIG2 image, one away from the rect left untouched, and one whose dictionary claims 1 × 1; the JPX RGB fixture with no colour space and an ignored `/Decode`; the RGBA fixture's alpha as the new soft mask; undecodable JPX data still removed. The box test checks the `q … Q` wrapper. The `render` fuzz target now redacts each of its image pages and renders again.
- **Results** (native `redact_file`, the 40–60% band on every page):
  - Tier C's 98 files with CCITT, JBIG2 or JPX data (4,210 pages): images removed whole 2,532 → 777, images painted 3,767 → 5,522. Of the 777 left, 579 are one CMYK JPEG with a `/Matte` soft mask drawn on every page of 0000364 (D49's rule, unchanged), and 23 are 0000337's JPX images under JBIG2 stencil `/Mask`s (a stencil `/Mask` is still refused).
  - **Redaction gate, tiers A + B:** 248 pass, 0 fail. `balloon_a1b_jp2k.pdf` is pixel-gated for the first time and differs outside the band in pdf.js only, because pdf.js decodes the original 10-megapixel JPX at reduced resolution and the painted RGB copy at full (D113). Quire's own renders at 1× match outside the band exactly (0 of 4.0 M pixels differ). The gate now has a list for such files: their text and qpdf checks still apply, and a pixel difference is reported as known.
  - **Tier C** (not gated in CI): 970 pass, 26 fail → 986 pass, 10 fail. Pages pixel-gated go from 8,056 to 9,315, and pages with whole-object removals from 8,192 to 6,933. 17 files are fixed, most by the box placement. One fails that didn't: 0000231 p3, where a 1 × 1 white image stretched over the page is painted black. Its JBIG2 mask used to be removed whole, which left the page ungated; the 1 × 1 image was blackened before this change too. 0000522 p4 (which already failed, on p374) shows the same thing with a 1 × 1 image under its title.
- **Size:** core WASM 2,081,169 → 2,092,869 bytes (+11.7 KB: the decode step about 5.5 KB, the soft-mask, ICC and region changes the rest), about 4.2 KB under D6's 2 MiB. Leaving the JBIG2 and JPX branches out of builds without those features saved 129 bytes, so they're compiled in. The next core feature will need room found elsewhere.
- **Not yet:** a stencil `/Mask` (MRC pages such as 0000337 still lose the colour image); JPX stencil masks; very coarse images (a 1 × 1 image over a whole page) are painted per pixel, so a band over any part of it blackens all of it, as before this change.

## D116 — Redacted originals dropped from the page's resources (security)
Decided 2026-11-30. Found while comparing redaction with MuPDF (black box, D7).
- **The leak:** redaction draws a painted image or a copied form under a new `/QRedactN` name and removes the operator that drew the original, but left the original's entry in the page's own `/Resources`. Anything a page's resources name is saved, so the unredacted image, or the form's unredacted text, stayed in the file, extractable with any PDF tool. It has been there since D49 (images) and D51 (forms), and it covered images removed whole, too. MuPDF replaces the image in place, so its output holds only the painted copy.
- **Fix:** when a redaction changes a stream, `Target::drop_unused` drops the `/XObject` entries it no longer draws (`Do`) and the `/Shading` entries it no longer paints (`sh`).
  - **Inherited resources:** a form with no `/Resources` of its own uses its parent's (§7.8.3), so names drawn inside such forms count as used. Tier-C 0000539 draws four images only from such a form; a first version that counted the page's own operators alone dropped them (the page lost its images, though nothing leaked). Only the innermost form is checked, so an inheriting form nested in one with its own resources can keep a name it needn't: the safe direction.
  - **Type 3 fonts:** glyph procedures of a font without resources of its own also use the page's (§9.6.5), so the names they draw count as used. A first version skipped such pages entirely and left tier-C 0000167, 0000283 and 0000770's originals in place; the gate caught it. The resources are already the stream's own copy (the page's, or a copied form's, D49), so another page or draw that uses the same object keeps it, and the object is saved only while something still names it. `redact_page`, `redact_images` and `redact_line_art` all do this; `redact_line_art` now writes the page's resources as the others do.
- **Gate:** `redact_file` reports `undrawn` per page, the `/XObject` resources the redacted page lists without drawing them, beyond those the plain save already has, and `redact.mjs` fails on any. With the fix turned off, 41 of tiers A + B's 248 passing files fail it, so ordinary files leaked, not only codec ones; with it on, none do.
- **Tests:** a page with an image, a form and a shading, each used only there and all under the rect: after `redact_page` and a save, no object in the file holds the image's samples, the form's text or the shading. The same for `redact_images` alone. A page whose form inherits its resources keeps the image the form draws, and one whose Type 3 glyph draws an image keeps that image while its painted original still goes. Each test fails without its part of the fix.
- **Results:** redaction gate tiers A + B: 248 pass, 0 fail (unchanged). Tier C: 986 pass, 10 fail, the same 10 as before, none for the new check. Tier C's 98 codec files, redacted output 750 → 539 MB (input 298 MB): about 211 MB of unredacted originals were being saved.
- **Size:** core WASM 2,092,869 → 2,096,067 bytes (+3.2 KB), about 1.1 KB under D6's 2 MiB. A `HashSet` of names cost 3.9 KB; a plain list and a crate-private `Dict::retain` brought it down. The budget is now nearly spent: the next core feature needs room found first.
- **Not yet:** other resource kinds a redaction can orphan (a pattern whose only use was a removed path, an ExtGState soft mask) still stay; they hold no page text or image pixels of their own unless a soft-mask form draws them.

## D117 — 36 KB of WASM back from the JPEG encoder's image types
Decided 2026-11-30. D116 left the core WASM about 1.1 KB under D6's 2 MiB.
- **Found by** binaryen's function metrics on a build with symbols (`CARGO_PROFILE_WASM_RELEASE_STRIP=none`, then `wasm-opt -O3 -g`): `jpeg_encoder` was compiled for nine image types (RGB, BGR, RGBA, BGRA, YCbCr, gray, CMYK, CMYK as YCCK, YCCK), about 6.5 KB each. `Encoder::encode` matches on a runtime colour type, so every type it can name is instantiated. Quire only encodes gray, RGB and CMYK (`images::encode_jpeg`: lossy recompression, D23, and painted DCT images under redaction, D49).
- **Change:** `encode_jpeg` calls `Encoder::encode_image` with its own `JpegSamples<N>` (`N` = 1, 3 or 4), so three types are compiled. The output is the same as `encode` with `Luma`, `Rgb` or `Cmyk`, except that CMYK samples are stored as given; before, Quire inverted them into a copy so the crate's 255 − v would undo it. The length check `encode` made is kept.
  - *Measured on the way:* one type with a runtime component count saved 52.7 KB but was 14% slower natively, because the encoder's loops depend on the colour type being a constant. Making `N` a const generic fixed that only in part: RGB was still 15% slower until it converted 16 pixels at a time into local arrays, as the crate's RGB image does, which the compiler vectorises.
- **Checks:** a test encodes gray, RGB and CMYK images of five sizes (1 × 1 to 100 × 37) at three qualities and requires the bytes `Encoder::encode` gives (CMYK through the old inverted copy). Lossy save (quality 75, no downsampling, 120 tier-C files with images, best of 3, native): 2.86 → 2.83 s, same output hash. `bench.mjs` (WASM in Node, 280 files, 10 rounds, against D116's build): open, save, compress, compress with subsetting and redact give byte-identical output, medians −0.1% to +0.3%.
- **Size:** core WASM 2,096,067 → 2,059,627 bytes (−36.4 KB), about 37.5 KB under 2 MiB.
- **Next, if more is needed:** the metrics also show 29 `hashbrown` table instantiations (27 KB), `BTreeMap` code (24 KB, D99's list) and `merge_with` at 64 KB as one function.

## D118 — Encrypt on save (#140)
Decided 2026-12-01. Amends D21. Written from ISO 32000-2 §7.6 (Algorithms 2, 3, 5, 8, 9 and 10); checked with qpdf and pdf.js as black boxes.
- **API:** `SaveOptions.encrypt: Option<Encryption>` (`method`, `user_password`, `owner_password`, `permissions`, `seed`); JS `save({ encrypt: { userPassword, ownerPassword, method, permissions } })`, also in `saveTo`, `saveAsync` and the one-shot `merge` and `imagesToPdf`. An empty user password opens the file without a prompt, with the permissions applied; the owner password defaults to the user password. Encrypting can't be combined with `incremental` (`invalid-argument`).
- **Methods:** AES-256 (`/V 5 /R 6`, `AESV3`, PDF 2.0), the default, and AES-128 (`/V 4 /R 4`, `AESV2`, PDF 1.6) for readers without AES-256. Both use one crypt filter, `/StdCF`, for strings and streams, and encrypt metadata.
  - *Rejected:* RC4 (40- or 128-bit). It is broken and PDF 2.0 deprecates it, while AES-128 has been in the format since PDF 1.6. MuPDF still offers it; it can be added if a real reader turns out to need it.
  - *Not done:* `/EncryptMetadata false` (XMP left readable for indexers). No use case so far needs it, and leaving it out keeps one crypt filter for everything.
- **Passwords:** AES-256 passwords go through SASLprep and UTF-8, at most 127 bytes, as when opening (D30). AES-128 passwords are Latin-1; any other character throws `invalid-argument` rather than being replaced with `?` as opening does, so a file can't be locked with a password nobody can type. Only the first 32 bytes of an AES-128 password count (§7.6.4.3.2).
- **Permissions:** the eight Table 22 bits, all allowed by default; JS `print`, `printHighQuality`, `modify`, `copy`, `annotate`, `fillForms`, `accessibility`, `assemble`. Reserved bits are set as §7.6.4.2 requires. Readers enforce them, not the file; Quire still doesn't enforce them when opening (D21).
- **Randomness:** the core crate has no random source, and `getrandom` on `wasm32-unknown-unknown` needs JS glue of its own. So the caller passes a 32-byte `seed`, and every file key, salt, IV and padding byte comes from SHA-256 in counter mode over it. The JS binding fills the seed from `crypto.getRandomValues` on every save, so two saves never give the same bytes; Rust callers must do the same. With a fixed seed the output is byte-for-byte reproducible, which the tests and the `encrypt_file` example use. `Encryption`'s `Debug` leaves out the passwords and the seed.
- **Writer:** each object is encrypted as it is written, under its output number: its strings, and for a stream its data with `/Length` updated. Objects packed into object streams are written plain inside the stream, which is then encrypted whole (§7.6.2). Never encrypted: the `/Encrypt` dictionary (written last, before the cross-reference data), the xref stream, and the `/Contents` of a dictionary with `/ByteRange` (a signature). A first `/ID` element is needed before writing, since AES-128 keys depend on it: the input's if it has one, else 16 bytes from the seed. The header is raised to 2.0 for AES-256 and 1.6 for AES-128.
- **Gate:** `tests/harness/encrypt.mjs` (CI, after the annotations gate). Every tier-A and tier-B file Quire opens is saved plain, as AES-256 with an xref stream, and as AES-128 with a classic table. Each output must refuse no password and a wrong one; open with the user and owner passwords with the same page count, and with the same text on every page in Quire; pass `qpdf --check` with either password wherever the plain save does, and be refused by qpdf without one; and give pdf.js, opened with the user password, the same text on every page as the plain save. 259 files, 518 outputs, 0 fail; 21 skipped because Quire can't open or save them, as the corpus gate reports. A wrong AES-128 key salt planted for a check failed 453 of the 518.
  - `reference.mjs` passes a password through to pdf.js. Its hash keys the reference cache (D105), so this change rebuilds the cache once.
- **Tests:** round trips of five corpus files with both methods, both xref forms and compress (both passwords give the original content; no password and a wrong one throw `password`); literal strings are absent from the output; `/P` holds the chosen bits; the owner password defaults to the user's; the same seed gives the same bytes and a different one doesn't; Unicode passwords with SASLprep; Latin-1 enforced for AES-128; no incremental encryption. The JS tests cover both methods, option errors, fresh keys on each save, and `saveTo`, `saveAsync` and `merge`. qpdf `--show-encryption` reports the user and owner passwords as such, and the permissions as set.
- **Speed** (WASM in Node, 251 tier-A and tier-B files, best of 3): plain save 91 ms in total, AES-128 294 ms, AES-256 6,259 ms. AES-256's cost is almost all the four Algorithm 2.B hashes the file key needs (about 24 ms a save); the specification makes that hash slow on purpose, and opening such a file already pays it once or twice. Output grows 1.2–1.7% (IVs and padding).
- **Size:** core WASM 2,059,627 → 2,076,822 bytes (+17.2 KB), about 20.3 KB under D6's 2 MiB. A first version was +24.9 KB: `md5::digest` was inlined at every call (its rounds are `#[inline(always)]`), and the `/Encrypt` dictionary was built with a separate `insert` per key in one function, which compiled to 13.7 KB. `#[inline(never)]` on the digest and the shared key derivations, and building the dictionary from a list, took 7.7 KB back.

## D119 — Insert blank pages; copy pages between and within documents (#133)
Decided 2026-12-01. Extends D42 and D56 (page edits through the overlay, a rebuilt page tree, destinations pinned to page objects).
- **API:** `Document::insert_blank_page(at, size)`, `insert_pages_from(at, src, pages)` and `copy_pages(at, pages)`, with `at` the 0-based index the first new page gets (`0..=count`). JS `insertBlankPage(at, { width, height }?)` and `insertPages(at, source, pages?)`, with `at` 1-based like the other page operations (`pageCount + 1` appends); `source` may be the same Pdf, which routes to `copy_pages`. Pages may repeat in a selection.
- **Blank pages:** a `/MediaBox` and empty `/Resources`. Without a size, the page takes the displayed size of the page it goes before (the last when appending), so it matches in a viewer whatever that page's rotation or `/UserUnit`; in a document without pages, US Letter as merge uses for a page without a box. Sides must be 3–14,400 points (ISO 32000-1 Annex C).
- **From another document:** merge's `Copier` (D15, D16, D24), writing into this document instead of a fresh one. Everything the pages reach is copied once per call and shared by the copies. Only pages come over: the source's outline, named destinations (links to them become explicit destinations, D24), attachments and structure tree stay behind. Links to pages not copied are dropped (`dropped-links`); so are form widgets (`dropped-acroform`), since their fields would need merging into this document's `/AcroForm` with name clashes resolved, which is what `merge` is for. `/StructParent(s)` keys are removed from the copies, since they would index this document's parent tree at someone else's entries. When the copies use optional-content groups, the source's `/OCProperties` is folded into this catalog's by merge's rule (D16), so layers hidden in the source stay hidden.
- **Within one document:** the copies' dictionaries share the originals' content, resources and appearance streams by reference. Each copy gets new annotation objects (an annotation belongs to one page, `/P`), with popups, replies and parents among them pointing at each other's copies. Widgets aren't copied (a field lists each of its widgets; a copy would be a widget of no field), with a warning.
- **Page list first:** each operation takes the page list before adding anything. A document whose page tree yields only stand-ins for missing pages is read by scanning for `/Type /Page` objects (D14), and that scan would also find the new pages; the gate caught it on qpdf's `bad34.pdf`, where the blank page took the stand-in's place.
- **Merge fix found on the way:** a page selected twice in one merge input (`pages: [1, 1]`) shared one set of annotation objects between its copies, each with `/P` naming the first. Each copy now gets its own annotations (`Copier::forget_markup` before a repeated page) and `/P` is pointed at the page that holds them. Widgets stay shared, as before, since their field lists them once.
- **Gate:** `tests/harness/pages.mjs` (CI, after the encryption gate). For every tier-A and tier-B file F that Quire opens, with tier A's `classic.pdf` as C: F's pages go into C after C1, a blank page before them, and F's first page is copied again at the end; and into F go a blank first page and C1 at the end. Quire, after a save and reopen, and pdf.js must give each page the text of the page it came from (pdf.js text of the plain saves), and qpdf `--check` must find no error F's plain save doesn't have. 259 files, 518 outputs, 0 fail; 2 known, on `xref-compressed-in-compressed.pdf`, a damaged input whose page tree lists a page twice, so pdf.js reads Quire's plain save of it differently from Quire (the copies, with a fresh tree, agree with Quire). Pages pdf.js can't read in the plain save aren't compared.
- **Tests:** blank pages at the start, middle and end with full and incremental saves, sizes and the default; errors leave the page count alone; pages from another document in order with repeats, with copies sharing content; links between copied pages follow them, others are dropped with a warning, URIs stay; widgets aren't copied; each copy of a repeated page owns its annotations; copies within a document share content and own annotations; the merge fix.
- **Size:** core WASM 2,076,822 → 2,096,914 bytes (+20.1 KB), 238 bytes under D6's 2 MiB. A first version was 2,103,955 (6.8 KB over): `BTreeMap::retain` for this key type pulled in about 6 KB of node-rebalancing code, replaced by rebuilding the map with `extend`, whose code was already there; one formatting site for the out-of-range errors and the warnings saved the rest. **The budget is spent:** #134 (resize, N-up) and #138 (text with fonts) need room found first, or a decision on the budget (D70's options).

## D120 — 111 KB of WASM back: dictionary lookups and `Name::from` out of line
Decided 2026-12-01. D119 left the core WASM 238 bytes under D6's 2 MiB, with #134 and #138 next. Chosen over D70's other options (an optional module, a whole-build `"s"`, a larger budget): shrink without touching speed.
- **Found by** trying the smallest, most-called helpers first. With fat LTO, `Dict::get`, `get_mut`, `insert`, `remove` (a linear key search, plus a push or a `Vec::remove`) and `Name::from(&str)` (an allocation and a copy) were inlined at every call site, and there are thousands: every `dict.insert(Name::from("Type"), …)` carried a copy of both.
- **Change:** `#[cfg_attr(target_arch = "wasm32", inline(never))]` on those five. Native builds keep inlining them, so native speed is unchanged.
- **Size:** core WASM 2,096,914 → 1,985,770 bytes (−111.1 KB), about 111 KB under 2 MiB. Three of them (`insert`, `remove`, `Name::from`) gave −64.4 KB; `get` and `get_mut` −46.7 KB more.
- **Speed** (`bench.mjs`, WASM in Node 24, 280 files, 10 rounds, builds interleaved): every operation's output is byte-identical to D119's build. Medians against it, three-helper and five-helper builds: open +1.2% / +1.2%, save +0.2% / +0.4%, compress +0.7% / +0.2%, compress with subsetting −1.0% / +0.9%, split +1.6% / +0.7%, render +4.9% / −2.7%, redact −0.1% / −0.3%, whole-corpus merge +0.5% / +0.4%, all inside the ±5% D70 measured for a build against itself. The lookups are short loops over a few keys, so a call costs little next to the search.
- **Checks:** fmt, clippy and the workspace tests; the WASM binding tests and every corpus gate pass unchanged (`scripts/ci-local.sh rust wasm`).
- **Next, if more is needed:** the same test on other small hot helpers (`Object::as_*`, `Document::get_key`, `resolve`), then D117's list (hash table instantiations, `merge_with`).

## D121 — Page boxes, resizing and N-up (#134)
Decided 2026-12-01. Builds on D42 (page edits through the overlay) and D119; room from D120.
- **Boxes:** `Document::set_page_box(pages, PageBox, Option<Rect>)`, JS `setPageBox(pages, "media" | "crop" | "bleed" | "trim" | "art", [x0, y0, x1, y1] | null)`, in default user space as `pageInfo` reports. The media box can't be removed. A page can't drop a key it inherits, so a removed crop box that the page would still inherit is set to the media box, which shows the same.
- **Resize:** `Document::resize_pages(pages, Resize::To(w, h) | Resize::Scale(f))`, JS `resizePages(pages, { width, height } | { scale })`. Sizes are as shown (after `/Rotate`); content is scaled uniformly to fit and centred. The page gets a media box of the new size and no crop box, and `/UserUnit` is folded into the scale (pdf.js ignores `/UserUnit`, so its sizes differ on such pages). Annotations move with the content: `/Rect`, `/QuadPoints`, `/Vertices`, `/L`, `/CL` and `/InkList` are transformed and `/RD` scaled; appearance streams are mapped onto `/Rect` and follow. Bleed, trim and art boxes are transformed and clipped to the new media box. Destinations keep their old coordinates on the page.
  - **The content is drawn through a form XObject** (`/QPage`, the page's resources, the crop box as `/BBox`; one content stream copied still encoded, several decoded and joined), not wrapped in `q … cm … Q`. Patterns are placed in the default space of the stream that uses them (§8.7.3), so a `cm` around the page's own content left them at their old size; the gate caught it on `PatternTextInsideText.pdf`. A form's patterns follow the form, and a stray `Q` in the content can't undo the scale. Content that can't be decoded falls back to the wrapper.
- **N-up:** `layout::impose(src, pages, &ImposeOptions { cols, rows, sheet, margin, gap })`, JS `Pdf.impose(pdf, { cols, rows, width?, height?, margin?, gap?, pages? })`, returns a new document, as merge does. The selected pages are merged first (D16's handling of fonts, images and optional content), then each becomes a form XObject in its cell, in reading order, scaled uniformly to fit as shown (`/Rotate` and `/UserUnit` included) and centred. Without a sheet size, each cell is the first page's displayed size. Explicit destinations that led to a page lead to its sheet (`/Fit`). Annotations, form fields and tagging aren't carried, since a form XObject can't hold them: `/AcroForm`, `/StructTreeRoot` and `/MarkInfo` are removed, and the new notice warning `dropped-annotations` counts the annotations. A page whose content can't be decoded is drawn empty, with an `unreadable-object` warning. Up to 16 × 16 per sheet.
- **Gate:** `tests/harness/layout.mjs` (CI, after the page insertion gate). For every tier-A and tier-B file: every page resized by 0.5, after which Quire gives each page the same text, pdf.js shows each at half the plain save's size and draws page 1 like the plain save's page 1 drawn at half the scale (pixelmatch, under 1% of pixels, a 1-pixel border left out because a page side that isn't a whole number of pixels leaves a half-covered edge drawn differently at the two scales), and qpdf finds no new error; and the file imposed 2 × 2, after which pdf.js counts the sheets, each sheet's text holds every character of its pages' text (pdf.js extracts text outside a form's `/BBox`, so a sheet may hold more), and qpdf finds no new error. 259 files, 252 pages pixel-checked, 259 imposed, 0 fail; 4 known (three damaged inputs, and `/UserUnit 10` on `LineCap-Degenerate.pdf`); 4 imagemagick files with 3.84-point pages skip the resize, since half is under the 3-point minimum. A 5% scaling error planted for a check failed 94 files (the rest draw little on page 1).
- **Tests:** boxes set, read back and removed, with the errors; a page halved renders like the original at half scale (Quire's renderer, under 1% of pixels) with the same text, and its annotation moved and halved; a rotated page resized to a size is fitted and centred as shown; resize errors; 2-up sheets whose halves render as their pages; 2 × 2 on a set sheet with margins, with the outline retargeted, and option errors; the annotation warning. JS tests for all three. The `merge` fuzz target resizes and imposes too.
- **Size:** core WASM 1,985,770 → 2,010,606 bytes (+24.8 KB), about 86.5 KB under 2 MiB.

## D122 — Writing text with standard and embedded TrueType fonts (#138)
Decided 2026-12-01. Builds on D41 (the TrueType table reader) and D53 (displayed-page coordinates).
- **API:** `Document::add_font(data, index) -> FontId` embeds a TrueType font (`.ttf`, a TrueType-flavoured `.otf`, or member `index` of a `.ttc`). `Document::draw_text(page, text, rect, &DrawTextOptions { font, size, color, align, line_height, opacity }) -> DrawTextLayout { lines, fits, missing }`. JS: `addFont(bytes, { index? })` returns a handle, and `drawText(page, text, rect, { font?, size?, color?, align?, lineHeight?, opacity? })`. `font` is a handle or a standard font name, default Helvetica. The rect is in displayed-page coordinates, as for `placeImage`, and text is upright as shown. Text wraps to the rect's width from its top, and `\n` starts a line. Lines that don't fit the height are left out (`fits: false`) rather than clipped, so the caller can retry with a bigger box or smaller size. Text is drawn into the page content. A FreeText annotation in an embedded font is left to the drawing API (#139) and forms work.
- **Standard fonts:** the 12 Latin standard fonts (not Symbol or ZapfDingbats), unembedded, `WinAnsiEncoding`, with widths from the standard-14 metrics (#94). Characters outside WinAnsi become `?` and count as `missing`.
- **Embedded fonts:** a Type 0 font, `Identity-H`, over a `CIDFontType2` with `CIDToGIDMap /Identity`, a `/W` array, a `/ToUnicode` CMap, and a FontDescriptor from `head`, `hhea`, `post` and `OS/2`. `BaseFont` is a subset tag plus the PostScript name.
  - **Glyphs are renumbered in the order first drawn.** CID n is glyph n of the written subset, so a CID never changes once content uses it. The full program stays in memory, and every `draw_text` rewrites the font's five objects for all glyphs drawn so far. Text added in several calls, on several pages, shares one font object and the file holds one subset. Components of composite glyphs are appended after the drawn glyphs and composite references are rewritten. The subset keeps `glyf`, `loca`, `head`, `hhea`, `hmtx`, `maxp`, `name`, `OS/2` and the hinting tables (`cvt `, `fpgm`, `prep`, `gasp`), with `post` as format 3 and an empty `cmap`, since the PDF maps codes to glyphs. Every other table is dropped.
  - **Rejected: D41's subsetter, which keeps glyph IDs.** It is right for fonts already in a file, whose content refers to glyph IDs. For a new font it keeps the whole `cmap`, `hmtx`, `loca` and `post`: 30 Japanese characters in IPA Gothic (6.2 MB, 12,728 glyphs) made a 247 KB PDF. Renumbered, the same file is 8.8 KB, and a line of Latin, Greek and Cyrillic in full DejaVu Sans is 11.6 KB.
  - **Shaping** is one glyph per character through the font's Unicode `cmap` ((3,10), the platform-0 subtables, then (3,1)), in logical order. That covers Latin, Greek, Cyrillic, CJK, Hangul syllables and supplementary-plane characters. Kerning, ligatures, right-to-left and complex scripts need GSUB/GPOS shaping and are not done. A character with no glyph is drawn as `.notdef` and counted in `missing`.
  - **Rejected fonts (`unsupported`):** CFF outlines (`OTTO`), which would need a CFF subsetter, left for later; `OS/2` `fsType` restricted-licence embedding (0x0002) or bitmap-only embedding (0x0200); fonts without a Unicode `cmap`; and fonts the strict D41 reader rejects. The `ttf` reader gained collection members (`ttcf`).
- **Line breaking:** at spaces, and between CJK characters (CJK ideographs, kana, Hangul, fullwidth forms and CJK punctuation). Breaks follow the usual kinsoku rules: no break before closing punctuation, small kana or the prolonged sound mark, and none after opening brackets. A word wider than the box breaks anywhere. Trailing spaces don't count toward alignment.
- **Gate:** `tests/harness/write-text.mjs` (CI, after the layout gate). For every tier-A and tier-B file whose first page is at least 220 × 130 points as displayed, it writes three boxes at the top of page 1: Latin, Greek and Cyrillic in an embedded font; CJK and a supplementary-plane ideograph in a collection member; Latin-1 in Helvetica. Every string must fit with no missing glyphs. Quire (reopened) and pdf.js must both extract each string. pdf.js must draw page 1 like the plain save outside the boxes (under 0.1% of pixels) and draw ink in each box, and qpdf must find no new error. 259 files, 233 written and pixel-checked, 0 fail; 1 known (`bad34.pdf`, a damaged input whose page object isn't a dictionary, which `drawText` refuses); 25 with a smaller first page, 21 Quire can't open or save. The gate's first run caught a real bug, with 37 failures in 7 files: text appended after content that sets a `cm` or clip outside any `q` (Google Docs, pdfkit, the habibi files) was moved or hidden. The page's content is now wrapped in `q … Q` before the text is appended.
- **Tests:** Latin, Greek and Cyrillic extract after a strict reopen, with one subset much smaller than the font and its layout tables gone; two draws share one font object and one subset; CJK and supplementary-plane text extracts and renders inside its box only; CJK wraps three to a line with `。` kept off a line start; Helvetica right-aligned lines end at the box edge, with overflow and `?` reported; text on a page with `/Rotate 90` is upright in the displayed box; collection members, `.notdef` counting, and each subset a standalone font; the rejected fonts (CFF, damaged, out-of-range index, restricted licence) and arguments; colour and opacity; an incremental save of an existing file; a `cm` left open by the page content doesn't move the text; composite glyphs bring their components and render whole; and the subsetter keeps a slot for an out-of-range glyph ID. JS tests cover both calls and their errors. A new `font` fuzz target feeds untrusted font files through `add_font`, `draw_text`, save and a strict reopen, seeded with the test fonts. The test fonts come from `scripts/gen-text-fonts.py`: a DejaVu Sans subset, and a synthetic CJK font of box glyphs, so no CJK font's licence is involved.
- **Size:** core WASM 2,010,606 → 2,063,870 bytes (+53.3 KB), about 33.3 KB under 2 MiB. That is more than the feature should need, and worth winning back before the drawing API (#139).

## D123 — Placed images survive a `cm` or clip the page leaves open
Decided 2026-12-01. Amends D53; the same bug and fix as drawn text (#138, D122).
- **Problem:** `place_image` in `content` mode appended its `q cm Do Q` after the page's content, closing only open `q` levels and text objects (`content::closers`). Content that sets a `cm` or clipping path at the top level, outside any `q`, as Google Docs and pdfkit write, still applied to the image, so it was moved, scaled or clipped away.
- **Fix:** the page's content is wrapped as `q`, the content, its closers, `Q`, and the image is drawn after it. `closers` comes first so an unbalanced `q` can't pop the wrapper.
- **Other places that append to page content:** `redact_page`'s boxes already wrap the content this way (fixed earlier). Flattening, and `draw_annotation`, which flattens, wrap at the stream level (a `q` stream before, a stream starting with `Q` after), so a top-level `cm` or clip is undone. But they don't close a `q` the content leaves open, so `… cm q` still moved the drawing; D124 fixes that. N-up and resizing draw decodable pages through a form XObject; the wrapper they fall back to for content that can't be decoded has the same limit, and there's nothing to decode.
- **Gate:** `tests/harness/place-image.mjs`, since renamed `overlays.mjs` (D124) (CI, after the text writing gate). For every tier-A and tier-B file whose first page is at least 140 × 100 points as displayed, an opaque black PNG is placed with `fit: "fill"` into page 1's content at displayed `[20, 15, 120, 75]`. Quire must reopen the result. pdf.js must draw page 1 like the plain save outside the box (under 0.1% of pixels) and draw at least 98% of the box dark, leaving out pixels under an annotation, which is drawn above the content (`cropped-rotated-scaled.pdf` has three there). qpdf must find no new error. 259 files, 245 placed and pixel-checked, 0 fail; 2 known (`placeImage` refuses `UnknownFilter-PageContentStream.pdf` and `bad34.pdf`); 12 with a smaller first page, 21 Quire can't open or save. Without the fix, the gate reports 15 failures, among them `google-doc-document.pdf`, `pdfkit.pdf`, the habibi files and `cmyk-image.pdf`.
- **Tests:** rendered with Quire's renderer, an image placed over content that leaves a bare `cm`, a bare clip, or an unbalanced `q` with an open `BT` fills the requested box and draws nothing outside it. All three fail without the fix. The unit test of the content's operators checks the wrapper.
- **Size:** core WASM 2,010,606 → 2,011,101 bytes (+495 bytes).

## D124 — Flattened annotations survive a `q` the page leaves open
Decided 2026-12-01. Amends D31 and D61; follows D123.
- **Problem:** flattening (D31), and `draw_annotation` (D61's content mode), which flattens, wrap the page's content at the stream level: a new first stream `q`, the original streams, then a last stream that starts with `Q` and holds the `q cm /QFlatN Do Q` draws. That undoes a `cm` or clip the content sets outside any `q`. But when the content also leaves a `q` open (`… cm q`), the `Q` pops that `q` instead of the wrapper, so the transform or clip still applied to the draws.
- **Fix:** when a page is first wrapped, the original streams are decoded and their `content::closers` (`ET`, then a `Q` per open level) are written at the start of the last stream, before the wrapper's `Q`. A stream that can't be decoded gives no closers. Plain `flatten` accepts such content, as before; `draw_annotation` already refuses it. The streams are copied as they were, not rewritten. A later flatten still reuses the wrap: `flattened_tail` accepts the closers before the `Q`.
- **Also:** the wrapped `/Contents` array keeps only entries that are streams. In damaged files whose content object is missing (`bad25`–`bad27`, `bad32`), the array held a reference to a non-stream, which readers skip and qpdf reports. The extended gate found this; it predates D124.
- **Gate:** D123's `place-image.mjs` is now `tests/harness/overlays.mjs`, the content overlay gate. On every file it also adds a filled black square to page 1 in two copies, once as an annotation and once drawn into the content. Quire must reopen the content copy, and qpdf must find no new error. pdf.js must draw page 1 of both copies alike (under 0.1% of pixels, leaving out pixels under an existing annotation, which a content drawing sits below), and the annotation copy must differ from the plain save. 259 files, 245 images placed and 245 squares drawn, all pixel-checked, 0 fail; 4 known (both calls refuse `UnknownFilter-PageContentStream.pdf` and `bad34.pdf`). No corpus page leaves a `q` open after a top-level `cm`, so the comparison finds nothing for the closers to fix. With the wrapper's `Q` dropped for a check, it failed 10 files, among them `google-doc-document.pdf`, `pdfkit.pdf` and the habibi files.
- **Tests:** rendered with Quire's renderer, two squares drawn into content that leaves a bare `cm`, an unclosed `q` and an open `BT` both land in their rects, with nothing drawn outside them, and the second joins the first's wrap (three streams). It fails without the fix. The flatten test with an unbalanced `q` now checks that no `q` is open when the appearance is drawn. Before, it checked the old output, where the wrapper's `Q` closed the page's `q` instead.
- **Size:** core WASM 2,011,101 → 2,012,224 bytes (+1.1 KB).

## D125 — Appended drawings close marked content the page leaves open
Decided 2026-12-01. Follows D123 and D124.
- **Problem:** `content::closers`, which placed images (D123), redaction boxes and flattened annotations (D124) use to start from a clean state, closed open `q` levels and a text object but not marked content. A `BMC`/`BDC` left without its `EMC` kept everything appended after it inside the sequence. When that is `/OC … BDC`, the drawing became part of an optional content group and was hidden whenever the group is off.
- **Fix:** `closers` tracks `q` and marked-content levels on one stack and closes them innermost first (`ET`, then `Q`s and `EMC`s), so the two kinds stay nested. A `Q` removes only its own `q`, not marked content opened inside it, because marked content isn't part of the graphics state; an `EMC` likewise removes only its own sequence. Stray `Q`s and `EMC`s are ignored, as readers do. `flattened_tail` accepts an `EMC` before the wrapper's `Q`, so a later flatten still reuses the wrap.
- **Tests:** a unit test of `closers` (nesting, interleaving, stray closers). Rendered with Quire's renderer (which applies optional content, D95), a page that opens `/OC` marked content for a group that is off and fills itself inside it (drawing nothing) shows an image placed on it, and a square drawn into it, in their boxes only. Both fail without the fix.
- **Gate:** the content overlay gate (D124) passes unchanged: 259 files, 245 images placed and 245 squares drawn, all pixel-checked, 0 fail, 4 known. Every other gate passes too (`scripts/ci-local.sh rust wasm`).
- **Size:** core WASM 2,012,224 → 2,012,526 bytes (+302 bytes).

## D126 — Overlays and text writing: benchmarks and a MuPDF comparison
Decided 2026-12-02. Measures D122–D125. MuPDF runs outside this repo (D18).
- **Speed** (`bench.mjs`, WASM in Node 24, 280 files, 10 rounds, builds interleaved). New ops, each on page 1 then a save: `placeImage` (a 64 × 48 PNG), `drawText` (Latin in an embedded font and Helvetica), `drawAnnotation` (a filled square in content mode) and `flatten` (every annotation and widget). The build against a copy of itself varies from −1.1% to +2.7% on medians.
  - **v1.19.0 against D123–D125:** save −1.5%, `placeImage` −4.3%, `drawAnnotation` −2.1%, `flatten` +0.6%, `redact` +2.3%, all within noise. The extra work (decoding the content once when flatten first wraps a page) doesn't show.
  - **Before and after merging D123–D125 into D122:** `drawText` +2.2%, within noise.
  - **Output:** `redact` and `drawText` are byte-identical (no corpus file leaves marked content open, so D125's `closers` gives the same operators). `placeImage` differs on all 248 files it succeeds on, as intended: the page's content is now wrapped. `drawAnnotation` (249) and `flatten` (11, the files with annotations) differ only in the closing stream, which lost a leading newline (`Q` instead of `\nQ`); what is drawn is the same.
- **MuPDF 1.28.6 (PyMuPDF 2.2)**, same jobs on page 1 of every tier-A/B file that both engines and pdf.js read, with page 1 unrotated and at least 310 × 100 points (208 files). pdf.js judges both engines' output by the gates' criteria. Image: the box at least 98% dark, nothing outside it changed. Text: pdf.js extracts both strings, ink in each box, nothing outside changed.

  | | Quire | MuPDF |
  |---|---|---|
  | Image placed correctly | 207 of 207 | 207 of 208 |
  | Text written correctly | 207 of 207 | 1 of 208 (206 without `€`) |
  | Image: median time, open + place + save | 0.19 ms | 1.79 ms |
  | Text: median time, open + write + save | 1.45 ms | 14.70 ms (15.85 ms with `subset_fonts`) |
  | Text: median growth over a plain save | 8.0 KB | 84.7 KB whole font, 23.1 KB with `subset_fonts` |

  - **Not like for like:** Quire is WASM in Node; MuPDF is native code called through Python. Each engine's time is the best of 3 for each file.
  - **What failed:** Quire refuses `bad34.pdf` (a damaged page that isn't a dictionary), so it has 207 files.
    - MuPDF's image changes the page outside the box on `CompactedPDFSyntaxTest.pdf` (damaged).
    - MuPDF's built-in Helvetica can't encode `€` and writes `?` on every file. Quire writes WinAnsi, which has `€`.
    - Without that check, MuPDF's text fails `CompactedPDFSyntaxTest.pdf` and `LineCap-Degenerate.pdf`, where its text doesn't show in pdf.js. That file has `/UserUnit 10`, which pdf.js ignores.
  - **Content that leaves state set:** MuPDF handles a top-level `cm` on the Google Docs, pdfkit and habibi files, like Quire since D123.
  - **Synthetic pages** (300 × 200 points, a black image in `[20, 15, 120, 75]`, checked with pdf.js and with MuPDF's own renderer):
    - **Bare `cm`, and `cm` with an unclosed `q`:** both engines place the image correctly.
    - **A hidden `/OC` layer opened and never closed:** MuPDF puts the image inside the layer, so neither renderer shows it. Quire, with D125, shows it.

## D127 — 16.7 KB of D122's WASM back: no new generic containers
Decided 2026-12-02. D122 grew the core WASM by 53.0 KB (v1.19.1's 2,012,526 → 2,065,551 bytes), with the drawing API (#139) next. Found with twiggy on the pre-`wasm-opt` builds, names stripped of their crate hashes so the two builds line up.
- **Where it went:** `write_font` 16.4 KB (with `subset_renumbered` inlined), `draw_text` 8.7 KB, `add_font` 5.6 KB. About 12 KB was instantiations that D122 alone used: `BTreeMap<u16, u16>`, `BTreeMap<u16, char>` (insert, entry, clone, drop) and `BTreeMap<[u8; 4], Vec<u8>>`. Another 3 KB was two copies of the per-paragraph glyph closure and `str::replace` twice.
- **Changes**, none affecting output:
  - The embedded font's glyph → CID map is a sorted `Vec<(u16, u16)>` (binary search, insert in place), and the text per CID is a `Vec<char>` indexed by CID.
  - `subset_renumbered`'s old → new glyph map is a `Vec<Option<u16>>` indexed by glyph.
  - `write_sfnt` takes a `Vec` of tables and sorts it with an insertion sort. There are a dozen tables, and `sort_unstable` cost 4.4 KB for this element type.
  - Dictionaries are built through `Dict::of(Vec<(&str, Object)>)` (out of line on WASM, as in D120), which `encrypt.rs` already had as a local helper.
  - One `paragraphs(text, &dyn Fn(char) -> Glyph)` serves both font kinds and splits `\n`, `\r\n` and `\r` in one pass. The PostScript name keeps only printable ASCII, so it no longer decodes UTF-16 first.
- **Size:** core WASM 2,065,551 → 2,048,846 bytes (−16.7 KB), so D122 now costs 36.3 KB and the build is about 48.3 KB under 2 MiB. Most of what is left is the subsetter and the font objects.
- **Speed** (`bench.mjs`, WASM in Node 24, 280 files, 10 rounds, against D126's build): `drawText` −1.0%, save +1.6%, both within noise, with byte-identical output.
- **Checks:** fmt, clippy and the workspace tests; the WASM binding tests and every corpus gate pass (`scripts/ci-local.sh rust wasm`): write-text 233 written, 0 fail; overlays 245 and 245, 0 fail.

## D128 — Drawing API: paths, state, images and text into page content (#139)
Decided 2026-12-02. Builds on D122 (text writing), D123 (wrapping the page's content) and D53 (displayed-page coordinates).
- **API:** Rust `Drawing` records commands, and `Document::draw(page, &drawing, DrawMode) -> DrawResult { missing }` writes them. JS: a chainable `Drawing` class and `pdf.draw(page, drawing, { mode })`, plus `Pdf.create()` for a document with no pages (add them with `insertBlankPage`).
  - **Paths:** `move_to`, `line_to`, `curve_to` (cubic), `close`, `rect`; painted with `fill`, `stroke` and `fill_stroke` (non-zero or even-odd), or made a clip with `clip` (`W n`).
  - **State:** `save`/`restore`, `transform` (a `cm`), fill and stroke colour (gray, RGB or CMYK), line width, cap, join, miter limit, dash, fill and stroke opacity and the 16 blend modes. Opacity and blend modes become ExtGState resources, with identical ones shared.
  - **Images:** `image(bytes, rect, fit)`, decoded and stored once as for `placeImage` (D27, #172), upright with EXIF orientation applied.
  - **Text:** `text(x, y, text, font, size)` writes one line from its baseline in the current fill colour, through D122's shaping and encoding: standard fonts in WinAnsi, or embedded TrueType fonts whose subsets grow as glyphs are drawn. `missing` counts characters the font has no glyph for. Line breaks become spaces. Wrapped text in a box stays with `drawText`.
  - **Modes:** `Append` (after the content, which is first wrapped in `q … Q` with D125's closers, as D122 does), `Behind` (before the content, as a background or watermark that opaque content hides) and `Replace` (instead of the content). The page keeps its resources, and new ones are added beside them.
- **Coordinates:** displayed-page points, origin at the top left of the page as shown, y down, the same as `placeImage`, `drawText` and `redact`. The drawing starts with a `cm` from that space to user space, worked out from three points through `DisplayFrame`, so a drawing is upright on rotated and cropped pages. Images get a flipped unit-square matrix and text a `Tm` of `[1 0 0 −1 x y]`, so both are upright in the y-down space.
- **Validation, all or nothing:** `draw` runs over the commands twice. The first pass checks everything that doesn't need the document changed: the path structure (no paint or clip without a path; no state, text or image while a path is open; nothing left inside a path; no `line_to` before a `move_to`), numbers finite and at most 1e9, colours and opacities 0–1, caps and joins 0–2, miter limit ≥ 1, dashes not negative and not all zero, known blend modes, `restore` matching a `save`, at most 28 saves deep, text sizes, and fonts. Only the second pass adds resources. Saves left open are closed at the end. An image that fails to decode in the second pass can leave an unreferenced image object, which isn't saved, so a refused drawing saves byte-identically to before it.
- **Not done:** writing a display list back as PDF through the render `Device` (D62), which this issue also names. The `Device` trait is crate-internal and its images, fonts and shadings are decoded render handles. Writing them back means re-encoding images and fonts, which is a separate project, best done with SVG output (#144), which needs the same device shape. Also not done: shadings, patterns, Type 3 fonts, transparency groups and soft masks as drawing commands, and SVG path strings in the JS API.
- **Size:** core WASM 2,048,846 → 2,076,615 bytes (+27.8 KB), about 20.5 KB under 2 MiB. That covers `Drawing`, `draw`, the binding's command decoder and `Pdf.create`. It is the smallest margin since D119, so the next feature should start by finding room.
- **Checks:** Rust tests in `tests/draw.rs`, rendered with Quire's renderer: y-down placement, upright on a `/Rotate 90` page, a `cm` the page leaves open, the three modes, stroke style, clip, even-odd, curves and transforms, opacity and blend states (shared when identical), text in a standard and an embedded font (extracted after a strict reopen, upright), `missing`, images upright and stored once, open saves closed, and 18 refused drawings that leave the save unchanged. `draw_text` and `place_image` now share D122's shaping, encoding and appending, and their tests pass unchanged. A JS binding test covers every `Drawing` method, the modes, `Pdf.create` and the errors. The `overlays.mjs` gate draws a black rectangle over its box on every tier-A and tier-B file and requires pdf.js to draw page 1 like the `placeImage` copy, with Quire reopening it and no new qpdf error. A new `draw` fuzz target turns its input into commands on a rotated page in each mode: a refused drawing must leave the document unchanged, and an accepted one must save, reopen strictly and render.

## D129 — CI runs on master only, after merge
Decided 2026-12-02, at the owner's request. Amends D19's "per-PR gate" and its marker rule.
- **No workflow runs on pull requests.** `ci.yml` runs on pushes to `master`/`main` (each merge) and by hand (`workflow_dispatch`). *Amended by D144:* `ci.yml` now runs by hand only. `skeleton/**` pushes no longer trigger it. The nightly tier-C run is unchanged.
- **Before opening a PR,** run `scripts/ci-local.sh rust wasm` (fmt, clippy, tests, deny, the WASM build and size gate, binding tests and every corpus gate). The fuzz smoke runs locally with `scripts/ci-local.sh fuzz` (or by hand in CI, D144).
- **Version markers:** `version.yml` no longer checks the PR body before merge. On merge it reads the marker as before, but a missing or conflicting one bumps the patch version with a workflow warning instead of failing, so a merge always releases.
- **Trade-off:** a broken change is found after it lands on `master`, not before. Fix forward with a new PR.

## D130 — WASM budget raised to 2.5 MiB
Decided 2026-12-02. Amends D6's bundle goal (2 MiB), which D68 and D70 kept. After D128 the core WASM is 2,076,615 bytes, about 20.5 KB under 2 MiB, and the passes that found room (D70, D101, D117, D120, D127) have used up the cheap wins. What's left is mostly real error messages and the two inflaters D86 keeps on purpose.
- **Chosen:** the size gate in `scripts/build-wasm.sh` is now 2,621,440 bytes (2.5 MiB). That leaves about 535 KB, still about a quarter of MuPDF-WASM's size.
- **Weighed and rejected:**
  - **Moving merge and signing to a second module:** the only features with a bytes-in, bytes-out boundary (D68's rule). It frees about 110 KB, but `merge()` and `sign()` would need a second package loaded first, an API break and a major version, for features most users use.
  - **Light and full builds (D68's option 4):** every feature built, gated and tested twice, and callers choose a build up front. Still the best structure if download size becomes a real complaint later, and nothing here rules it out.
  - **`opt-level = "s"`:** about 255 KB back, but compress about 15% slower, undoing #85.
- **Unchanged:** each feature still reports its size in its decision, and the codecs module stays separate (D68).

## D131 — Creating form fields, reset and calculation order
Decided 2026-12-02. Closes #137. `Document::add_field(page, &NewField)` (JS `pdf.addField(page, spec)`) makes text, check box, radio, combo, list, push-button and signature fields. `reset_fields` (JS `resetFields`) and `calculation_order` (JS `calculationOrder`) complete the form API. The core WASM grows from 2,076,615 to 2,118,562 bytes (+41.9 KB), within D130's 2.5 MiB.
- **Placement:** rects are in displayed-page coordinates (D53), as for `draw` and `redact`. On a rotated page the widget gets `/MK /R` and its appearances get a `/Matrix`, so the field reads upright as shown (and stays upright when a viewer regenerates it).
- **One appearance generator:** new widgets use the generator that `set_field` uses (D28, D94, D96), so a created field looks the same before and after it's filled. Check boxes get `/AP /N` with `Yes` and `Off`, radio buttons get their option name and `Off`, and both use ZapfDingbats marks from `/MK /CA` (check `4`, circle `l`).
- **The form:** `/AcroForm` is created as its own object when missing, with `/DR` fonts `Helv` (WinAnsi) and `ZaDb` and a default `/DA`. Existing `/DR` fonts are kept. Field and widget are one dictionary, except a radio group, which is a parent with one widget per option. `/F` is 4 (print).
- **Defaults:** the initial value is written as both `/V` and `/DV`, so `reset_fields` restores it. A field without `/DV` resets to empty (text, choice) or `Off` (buttons). Push buttons and signature fields aren't reset. Unknown names throw `invalid-argument`.
- **Validation:** names must be non-empty, contain no `.`, and not clash with an existing field or its parent (`a` vs `a.b`). Radio option names must be unique, non-empty and not `Off`. Combo values must be options unless editable. Comb fields need `maxLength` and can't be multiline or a password. Colours are 0–1. A rect needs positive width and height.
- **No JavaScript:** Quire doesn't run `/AA` or calculation scripts (D45 puts running PDF JavaScript out of scope). `calculation_order` reports `/CO` as field names, a `/CO` entry pointing at a widget merged with its field included, so callers can recalculate in the viewer's order themselves. Actions on new push buttons are left for callers to add.
- **Fixed along the way:** field-attribute inheritance (`/FT`, `/Ff`, `/DA`, `/V`, `/DV` from a parent) read a missing key as null and stopped. It now walks up `/Parent` as the spec says (null and absent are the same). This affected filling and listing hierarchical forms whose kids don't repeat inherited keys.
- **List boxes:** a new list box gets `/TI` (top index) set to its first selected option, so the selection shows in a short box. The generator's auto size for lists (all fills, not only new fields) is now 12 pt or less, so that one row fits instead of being clipped.
- **Benchmark (black box, D7; MuPDF 1.28.6 via PyMuPDF 2.2, outside this repo per D18; median of 9, Quire WASM in Node 24 against native MuPDF):** one 612 × 792 page, the same work through each tool's public API, then save to bytes.
  - **Forms:** 100 text fields, 50 check boxes, 10 combo boxes, 10 list boxes and 5 radio groups of 4. Quire takes 18 ms against MuPDF's 229 ms (0.08×), and its file is 69,850 bytes against 132,296 (0.53×).
  - **Reset:** open, set the 100 text fields, reset every field, save. Quire takes 15 ms against MuPDF's 132 ms (0.11×).
  - **Drawing (D128):** 5,000 filled rects in their own colours, 1,000 dashed Bézier strokes and 200 lines of Helvetica text. Quire takes 24 ms against MuPDF's 184 ms (0.13×), and its file is 57,290 bytes against 53,326 (1.07×).
  - **Interop:** MuPDF reads Quire's output with no warnings: all 190 widgets, with the right kinds, values and radio state. Its render of Quire's form matches Quire's own (0.7% of pixels differ by more than 32, all at anti-aliased edges). Quire reads MuPDF's output with every field and value. Both extract all 200 text lines from Quire's drawing, and the two renders look the same; 8% of pixels differ at anti-aliased edges of the 0.5 pt dashes and overlapping 9 pt text.
- **Weighed and rejected:** separate field and widget dictionaries for every field. That's more objects and no gain for single-widget fields; viewers and our own reader treat merged dictionaries the same.

## D132 — Priorities: compression reaches filemite's level before more breadth
Decided 2026-12-02, at the owner's request. Amends D45's order. D45 kept the goal of being a processor and compressor, then widened it to a full MuPDF replacement. Since then nearly all work has gone to breadth (rendering, text, document data, writing, forms: D62–D131). The compress tasks filed with D45 (#104–#109) haven't been started, even though they are what filemite's compressor already does through MuPDF and #108's blocker (#93) closed the same day.
- **First: compression at filemite's level, in this order.** #108 (trim vector precision; unblocked), then #104 (grayscale) and #107 (black-and-white scans to 1-bit), then #105 (JPEG quality by SSIM target) and #106 (palette reduction), then #109 (fit a target size, built on the others). Each still gets a decision, a corpus gate and a MuPDF comparison (D6).
- **Rendering: finish, don't widen.** Render work is limited to #174 and the speed goal that keeps #124 open, plus fixes. Stage 2 items in #118–#121 wait unless they block #124.
- **Paused until #104–#109 are closed:** #136 (more annotation types), #139's remaining part (display lists written back as PDF), #141 (clean and sanitize), #142 (object API), #143 (CBZ and images as documents), #144 (SVG and text output), #145 (C ABI) and #146 (Python). Fixes to shipped features are not paused.
- **Unchanged:** D45's goal and scope, D130's 2.5 MiB budget (which the compress features need room in too) and D129's CI.
- **Afterwards:** #147 resumes, starting with #141, which shares the content rewriter with #108.

## D133 — Trimming vector precision (#108)
Decided 2026-12-02. The first compress task in D132's order. `SaveOptions::trim_vectors` (JS `trimVectors`, on `save`, `compress`, `compressAsync` and `merge`) rounds numbers in page content streams to the fewest decimals that keep what they position within 0.01 pt on the page (`vectors::DEFAULT_TOLERANCE`; a tenth of a pixel at 600 dpi). Off by default; it can't be combined with `incremental`.
- **Measured through the page:** the allowed error is converted to user space through the CTM (and, for text, the text matrix and font size), using each matrix's largest stretch, and `/UserUnit`, so a page drawn at 10× keeps one more decimal. Each number moves what it positions by at most half the tolerance. A number that would need more than 9 decimals, or is 10¹⁵ or larger, is kept.
- **Trimmed:** path construction (`m l c v y re`); line widths (`w`, never rounded to 0, which means the thinnest line a device can draw); the translation of `Tm`. Relative moves carry their rounding error into the next number they round: `Td` and `TD` against the line matrix (so a column of 200 lines stays within one rounding), and the numbers in `TJ` along the line (reset by `BT`, `Tm`, `Td`, `TD`, `T*`, `'` and `"`). `TD`'s y operand stays exact because it also sets the leading.
- **Left as written:** `cm` (chains would add up their errors), dash arrays (an error repeats every dash), `Tc`, `Tw`, `TL`, `Tz`, `Tf` and `Ts` (applied per glyph or line), colours, and inline images.
- **Strokes:** a path is held until its painting operator. Fills and clips are rounded freely. A stroked path is kept exact when a dash pattern is active, or when any segment (control-polygon legs for curves) would turn by more than 1° or become or stop being zero length, because caps, joins and miters follow segment directions. Found by the gate on the PDF Association's `Dashing-EndBeforeBend.pdf`: a corner at `79.99999` rounded to `80` lost a round cap.
- **Which streams:** page content streams only, each rewritten on its own. Skipped: a stream used by another page or twice on one page; a page with a stream that can't be decoded, that ends inside an operation, or that is direct; a page whose numbers all have two decimals or fewer (nothing to trim at ordinary scales, and parsing costs as much as the rest of a compress). A path still open at the end of a stream isn't rounded when stroked. Form XObjects, annotation appearances, patterns and Type 3 glyphs are left alone, because they can be drawn at scales a page walk doesn't see; on tier B they hold about 20% of content bytes (page content 4.1 MB, forms 1.0 MB).
- **Never larger:** a rewritten stream is kept only when it is shorter decoded and, Flate-encoded at the save's level, shorter than what the save would otherwise write (an input deflated at level 9 can beat a level-6 rewrite). On tier C no file grows.
- **Tolerance chosen:** on tier C, 0.001 pt saved 0.34% of all bytes, 0.01 pt 1.11% and 0.05 pt 1.49%. 0.01 pt takes most of the gain while staying well below what any render shows.
- **Gate:** `tests/harness/vectors.mjs` saves every file compressed, then compressed and trimmed (`examples/vector_trim.rs`), and renders both with pdf.js at scale 2. Text must be identical apart from whitespace: pdf.js inserts a space where a gap crosses a threshold, and a 0.0012 pt shift flipped one in GeoTopo. At most 0.1% of a page's pixels may differ by more than 64 in a channel (glyph edges land on another subpixel step), and no 3 × 3 block may differ by more than 128 throughout, which catches a changed area such as Dashing's lost cap (284 such pixels; 420 changed pixels alone stayed under the 0.1%). A page over either limit is rendered again at 2.3 and fails only if it is over there too: canvas text snaps baselines to whole pixels, so lines on a half pixel all jump a pixel for any shift at all (found on tier C: substitute CJK fonts whose lines, 15 pt apart, sat at device y 137.5058 and moved to 137.496).
  - **Tier A/B:** 251 pass, 0 fail, 29 skipped; 19 files trimmed, 0.54% smaller.
  - **Tier C:** 997 pass, 0 fail, 3 skipped; 652 files trimmed; 120 pages within the limits only at scale 2.3; 763 pages where pdf.js put a space elsewhere.
- **Size (tier C, 997 web PDFs):** 652 files trimmed; 1,256.5 MB → 1,242.4 MB in total (−1.12%, most of tier C's bytes are images). Per trimmed file: median −0.30%, 90th percentile −5.45%, best −29.4%; 76 files save 5% or more and 28 save 10% or more. GeoTopo (pdfLaTeX, tier B) saves 3.2%.
- **MuPDF-WASM (D6):** mupdf 1.28.6 from npm as a black box (D7, D18; the harness lives outside this repo), against the Quire WASM build, both in Node 24, from bytes to bytes. Per file and setting: best of 3 runs (1 when a run takes over 3 s), two files at a time on 4 cores, each file's settings run back to back in one process. MuPDF ran each file in a fresh process: run in one long process, its WASM heap fills up after a few hundred files and every later save fails. MuPDF settings: `garbage=deduplicate,compress,objstms` (compress), plus `clean`, plus `sanitize`. Every output reopens in the other engine with the input's page count. The exception is 0000300.pdf: it's encrypted, Quire won't open it without the password, so it can't check MuPDF's output. Quire can't open 3 files (0000300, 0000819 and 0000920); MuPDF doesn't accept 0000819 or 0000920 as PDFs either, and its `clean` overflows the stack on 0000525.

  | tier C, 995 files (0000333 left out, below), input 1,188.6 MB | output | vs input | time, total | median |
  |---|---|---|---|---|
  | Quire compress | 1,073.9 MB | −9.65% | 16.1 s | 2.0 ms |
  | Quire compress, `trimVectors` | 1,060.5 MB | −10.78% | 54.5 s | 6.2 ms |
  | MuPDF compress | 1,142.2 MB | −3.90% | 33.2 s | 3.4 ms |
  | MuPDF compress, `clean` | 1,134.0 MB | −4.59% | 95.2 s | 14.7 ms |
  | MuPDF compress, `sanitize` | 1,136.8 MB | −4.36% | 111.7 s | 17.6 ms |

  Trimmed, Quire is 6.7% smaller than MuPDF's sanitize in total, and smaller on 930 of 995 files. On the 650 files trimming changes, it is 8.2% smaller, and smaller on 621. Trimming saves 1.74% there, while sanitize saves MuPDF 0.74% over its plain compress. 0000333.pdf is the exception: sanitize takes it from 123.5 MB to 55.5 MB, where Quire keeps 123.5 MB. Smaller files show the same pattern (0000258: 1.2 MB → 0.7 MB; 0000010: 1.4 MB → 1.0 MB). The likely cause is that sanitize drops resources the pages never draw (not yet checked). That would be cleaning (#141), not precision.
  - *Speed, plain compress (D6's goal), measured again 2026-12-02:* the first figures recorded here (totals 15.8 s and 15.7 s, Quire slower on 189 files) came from the run above, where each process ran several settings, and their file set wasn't recorded. This check times only open + compress save, on the 997 files both engines open (tier C less 0000300, 0000819 and 0000920), with the same method otherwise (best of 3, two files at a time on 4 cores, MuPDF in a fresh process per file), run twice. MuPDF's total is dominated by 0000376 (14.0 s against Quire's 0.6 s); without it:

    | 996 files, two runs | total | vs MuPDF: total / geomean | slower than MuPDF | over 2× | 50 ms or more |
    |---|---|---|---|---|---|
    | Quire compress | 12.7 s, 13.2 s | 0.97–1.01× / 0.58–0.61× | 98, 114 files | 51, 52 | 13, 15 |
    | Quire, `recompressFlate: false` | 6.0 s, 6.4 s | 0.46–0.49× / 0.48–0.51× | 40, 56 files | 5, 5 | 0, 0 |
    | MuPDF compress | 13.1 s, 13.1 s | | | | |

    **D6's goal (no slower than MuPDF, per file and in total) is missed with the default settings.** The totals tie, and 13–15 files are 50 ms or more slower. They are image-heavy files whose Flate streams Quire recompresses while MuPDF copies them (0000062: 1.4 s against 62 ms; 0000355: 1.3 s against 30 ms; 0000902: 0.5 s against 5 ms). That is D93's trade. With `recompressFlate: false` Quire takes under half MuPDF's time in total, but it is still slower on some files: all are small, the largest gap is 0000563 (100 ms against 88 ms) and the largest ratio 0000517 (16.5 ms against 5.7 ms). As D93 found, that time goes on Flate-encoding unfiltered streams and merging duplicates. Most files take 1–3 ms, where noise decides which engine is faster, so the count of slower files moves between runs; the 50 ms column doesn't.
- **Time:** trimming parses and rewrites every page's content, which plain compress copies untouched, so it costs time: on tier C (native, best of 3) compress takes 12.1 s and compress with trimming 46.4 s (+282%). Most of it is in a few vector-heavy files (an Illustrator export with 38.5 MB of page content: 0.02 s → 4.0 s natively, where MuPDF's sanitize takes 5.4 s). In WASM, on the 650 files trimming changes, compress takes 14.3 s, compress with trimming 51.2 s and MuPDF's sanitize 79.9 s. That Illustrator file takes 4.7 s in Quire and 4.9 s in MuPDF. It is off by default and D6's compress-speed goal is for lossless compress, which is unchanged. Profile: Flate encoding 26%, the lexer 7%, number formatting 5%.
- **WASM:** the core grows from 2,118,562 to 2,136,225 bytes (+17.7 KB), within D130's 2.5 MiB.
- **Checks:** Rust tests in `tests/vectors.rs` (rounding through the CTM and `/UserUnit`, curves and rectangles, `w` never 0, colours, dashes and text state untouched, `Td` and `TJ` carries over 200 moves, `TD`'s leading, `Tm`, dashed and turning strokes kept, shared and split streams, nothing to trim gives the same bytes, incremental refused); a JS binding test; a `vectors` fuzz target (any content saves, reopens strictly, and keeps its operators and non-number operands; 4,944 runs in a 120 s local run, no failures). `scripts/ci-local.sh rust wasm` and `fuzz` pass.

## D134 — Grayscale images (#104)
Decided 2026-12-02. Second in D132's compress order. `ImageOptions::grayscale` (JS `images: { grayscale: true }`, so also on `compress`, `compressAsync`, `merge` and `saveAsync`) turns the colour images the lossy pass (D23, D36) handles into DeviceGray. Off by default.
- **Which images:** the RGB, CMYK and Indexed images the lossy pass already takes: 8-bit direct samples or 1/2/4/8-bit indices, one DCT or Flate filter, device, Cal or ICC-based spaces, drawn on a page. Left in colour, as the lossy pass leaves them: images with a colour-key `/Mask` (it names colours) or an `/SMask` with `/Matte`; other filters (including unfiltered, LZW, JPX and JBIG2 data); 16-bit samples; Lab, Separation and DeviceN; images drawn only by annotations, patterns or Type 3 glyphs. Text and vector colours aren't changed: that is the content-stream part #104 left for later, and is what the measurements below say matters most.
- **Gray value:** Rec. 601 luma (0.299 R + 0.587 G + 0.114 B), the weights a JPEG's Y channel uses, so an RGB JPEG's gray is its Y channel, decoded without colour conversion. ICC-based and Cal RGB are taken as sRGB. CMYK (device or ICC-based) goes through the renderer's DeviceCMYK conversion (D71) after its `/Decode`, so the gray matches how Quire draws it; the `/Decode` is then dropped. Converted before resampling, because CMYK's conversion isn't linear.
- **Encoding:** every converted image is written gray, so a document comes out with no colour images left of the kinds above, even where gray isn't smaller.
  - JPEG sources become gray JPEGs with optimised Huffman tables. At the source's own size, each luminance table entry is the coarser of the source's and the standard table at `quality`: where the source's is coarser, its coefficients carry over almost unchanged instead of being quantized a second time. A copy resized for `max_dpi` (at `quality`) is kept only when smaller than that same-size copy, as the colour pass keeps a resize only when it pays.
  - Flate sources write the smaller of a gray JPEG and lossless gray Flate (level 6).
  - Line art (the D23 guard: Flate data under 15% of its samples) is never JPEG'd or resampled. It becomes lossless gray Flate.
  - Indexed line art keeps its index data byte for byte and gets a gray lookup table (`[/Indexed /DeviceGray hival <…>]`). An Indexed photo becomes the smaller of a gray JPEG and that palette version.
- **Found by measuring:**
  - Re-encoding JPEGs at their own size at quality 75 made 54 tier-C files larger than the colour save: requantization noise, and sources at lower quality or with optimised Huffman tables. Reusing the source's table where it is coarser leaves 12, none more than 2.8% larger.
  - The source's table alone isn't a safe choice: for a quality-100 source (luminance table all 1s), the gray copy was 2.5× the colour pass's quality-75 re-encode. Hence the coarser of the two.
  - Capping a resized copy's quality at the source's (estimated from its table) was tried and dropped. On a quality-31 source it gave a second low-quality generation on a new block grid, a mean luma difference of 6.03 (0000095.pdf), where the same-size copy is nearly exact and smaller.
  - A conversion cache keyed by the CMYK sample returned black for (255, 255, 255, 255), which matched its empty slots. Slots now start as sample 0 with its real gray.
- **Workers (D43):** the job wire format is `QJ2`: Pixels carry the gray, lossless, `/Decode` and table fields, and there are palette jobs and Flate and palette outcomes.
- **Gate:** the corpus harness (`run.mjs`) also saves each file with `{ compress: true, images: { grayscale: true } }`. The file must pass qpdf, open in pdf.js with the same page count and per-page text, and each page's mean luma difference from the original must be at most 6 (D23's limit, on luma because colours turn gray).
  - **Tier A/B:** 203 pass, 0 fail. 16 files change, 890,040 → 704,876 bytes against the colour lossy save (−20.8%), none larger; the CMYK sample goes from 225 KB to 100 KB.
  - **Tier C** (the same checks, first 30 pages, scale 1, by hand): 555 files change and pass, 0 fail; worst page per file median 0.12, 99th percentile 4.19, largest 5.71. The 3 files Quire can't open are left out.
- **Size, tier C (WASM, Node 24):** grayscale changes 555 files. Against the colour lossy save (`images: true`), they go from 637.6 MB to 585.9 MB (−8.1%); median −5.6%, and a tenth of them save 20% or more. 12 grow, by 2.8% at most (0000948.pdf: 199 KB → 205 KB). Time over those files: colour 108.0 s, gray 90.4 s (a resized JPEG is encoded twice).
- **MuPDF (1.23.10, black box, D7, D18; outside this repo):** its WASM build has no grayscale conversion, so `mutool recolor -c gray` then `clean -gggg -z` stands in. It converts everything: text, vectors, shadings and images.
  - **Colour left** (share of pixels whose channels differ by more than 16, first 3 pages at 36 dpi, all rendered by `mutool draw`): of 519 tier-C files with more than 1% colourful pixels, MuPDF leaves none colourful; Quire leaves 420. The median file keeps 69% of its colourful pixels, because most colour in web PDFs is text and vector art (0000387.pdf, an Illustrator poster of 20 shaded gradients, has no images at all).
  - **Size:** `recolor` rewrites JPEGs as lossless gray Flate, so its output is 2,085.3 MB against the input's 1,311.3 MB (+59%), more than doubling 160 files. Quire's grayscale output is 820.8 MB in total and smaller on 891 of 996 files. `recolor` and `clean` took 576 s over all files.
  - **So:** for images, Quire's conversion is far smaller than MuPDF's; for a document that reads as gray, content colours must be converted too. That needs a follow-up (colour operators in page content, forms, annotations and shadings), which #141's content rewriter would share.
- **WASM:** the core grows from 2,136,225 to 2,149,091 bytes (+12.9 KB), within D130's 2.5 MiB.
- **Checks:** six Rust tests in `tests/images.rs` (an RGB photo to a gray JPEG within a mean error of 4 of the averaged luma; a JPEG converted without a saving; CMYK with an inverting `/Decode`; line art exact and unresampled; Indexed to a gray palette with the data kept, and to a gray JPEG; gray and colour-keyed images unchanged); unit tests for the CMYK conversion and its cache, reading and reusing source tables, and the wire format; a JS binding test (no colour pixels in a render, smaller than colour, workers give the same bytes); and a grayscale save in the `save` fuzz target.

## D135 — Black-and-white scans to 1-bit (#107)
Decided 2026-12-03. Third in D132's compress order. `ImageOptions::bilevel: Option<u32>` (JS `images: { bilevel: true | dpi }`; `true` means 300, so also on `compress`, `compressAsync`, `merge` and `saveAsync`) stores gray and colour images that are really black and white, such as scanned text and line drawings, as 1-bit CCITT G4 at no more than that resolution. Off by default, and separate from `max_dpi`: a scan wants a higher 1-bit resolution than a photo needs in JPEG.
- **Which images:** those the lossy pass (D23, D36, D134) takes: 8-bit gray, RGB and CMYK samples, or Indexed indices, DCT or Flate, drawn on a page. In addition, an image must be drawn at 200 dpi or more (rounded, so 1700 pixels across 8.5 inches counts) and have at least 250,000 pixels: below that, a 1-bit copy loses the strokes' anti-aliasing where it shows. Flate line art (D23's guard), which the lossy pass leaves alone, may become 1-bit too, but nothing else. Images that are already 1-bit keep their own G4 path.
- **Detection:** conservative. A false positive turns a photo, logo or shaded figure into blotches; a missed scan only costs bytes. The image is converted to gray (D134's luma; CMYK through the renderer's conversion after its `/Decode`). It is 1-bit if all of these hold:
  - **Neutral:** at most 0.2% of pixels have chroma (max − min channel) above 48. This allows scanner fringes and a stamp, but not colour artwork.
  - **Two levels:** Otsu's threshold splits the histogram. The most common gray below it (ink) is at most 64, and the most common gray above it (paper) is at least 160.
  - **Little in between:** at most 8% of pixels lie strictly inside the middle half between ink and paper.
  - **Local check:** in every full 32×32 tile, at most 16% of pixels are "off-level": further than an eighth of the ink–paper span from both levels, and not within 2 pixels of both an ink pixel and a paper pixel (a stroke's anti-aliased edge is). This is what rejects a gray fill, a gradient or a shaded photo in one corner of an otherwise clean page. Global statistics average those away.
- **Found by prototyping** (Python, over every tier-C image): contrast, global mid-gray share, block error after thresholding, and "smooth" pixel counts were each tried and dropped. Every one either let through logos with gray parts, gradients, shaded photos and light-gray fills, or rejected real scans with heavy edges. The tile rule separates them. With it, the prototype accepted 120 images in 33 files with no visible false positives, and the near-misses it rejected were real scans with 10–16% off-level tiles. The 16% limit admits those. The Rust rule matches the prototype's decisions except for 5 float-rounding cases at exactly 200 dpi, settled by the rounding above.
- **Output:**
  - The image is thresholded at Otsu's cut, after area-averaging down to the target dpi when it is sharper than dpi × 1.25 (D23's resample rule). Width and height change accordingly.
  - It is encoded with the existing G4 encoder (`K -1`, 1 = white) and kept only if under 90% of the source's bytes.
  - Ink and paper keep their grays, so a page on gray paper stays as bright. Plain `/DeviceGray` is used when they are 0 and 255; otherwise a two-entry palette, `[/Indexed /DeviceGray 1 <ink paper>]`.
  - **Not `/Decode [ink paper]`:** that was the first version. MuPDF and Quire draw it correctly, but pdf.js treats any non-default `/Decode` on 1-bit gray as `[1 0]` and draws the image inverted (tier-C pages off by up to 244 of 255). The tier-C check below caught it; the A/B gate couldn't, because bilevel changes no A/B file. The Rust tests now reject `/Decode` on the output.
- **With grayscale:** an image that becomes 1-bit is 1-bit. Any other image comes out exactly as grayscale alone would make it. A colour JPEG is decoded in colour to test it, then converted again without the 1-bit target if it fails.
- **Workers (D43):** the job wire format is `QJ3`. Pixels carry the 1-bit target (size and byte limit), and there is a 1-bit outcome holding the size, both levels and the G4 data.
- **Gate:** the corpus harness (`run.mjs`) also saves each file with `{ compress: true, images: { bilevel: true } }`. The file must not be larger than the lossy save, must pass qpdf, must open in pdf.js with the same page count and per-page text, and each page's mean difference from the original must be at most 6 (D23's limit).
  - **Tier A/B:** 203 pass, 0 fail. No file changes: the A/B corpus has no scans drawn at 200 dpi or more.
  - **Tier C** (the same checks, first 30 pages, scale 1, rendered by pdf.js, by hand): 36 files change, 118 images become 1-bit, and all 36 files (411 pages) pass. The worst page differs by 5.6 (0000462.pdf). All of that is the lossy pass: bilevel adds 0.0 to it. On the worst page among files where bilevel is the main change (0000916.pdf p2), the 1-bit page is 3.9 from the original and 4.8 from the lossy save.
- **Size, tier C (WASM, Node 24):** none of the 997 files grows. The 36 changed files go from 96.31 MB with the lossy save (`images: true`) to 90.10 MB (−6.5%). Per file: median −11.8%, best −87.3% (0000189.pdf), then −86.1% (0000254.pdf) and −78.0% (0000815.pdf). Against the input, they go from 187.56 MB to 90.10 MB (−52.0%). With `grayscale` as well, 34 files change against grayscale alone, from 67.95 MB to 63.09 MB (−7.2%), none larger. Time over all files: lossy 91.3 s, bilevel 96.6 s (+6%; early exits in the tile check took it down from +32%). Every figure here comes from saving a freshly opened document. Repeated saves of one open document share its `max_total_decoded` budget, so a later save of an image-heavy file can find its images undecodable and keep them unconverted (0000376.pdf: 13.8 MB lossy on the first save, 15.8 MB after four others). That predates this decision and is tracked in #209.
- **MuPDF (1.28.6, npm WASM build, black box, D6, D7):** it has no 1-bit conversion or lossy image pass, so `garbage=deduplicate,compress,objstms` is what it offers. On the 36 changed files it goes from 187.56 MB to 184.39 MB (−1.7%). Quire with bilevel is smaller on all 36, by 51.1% in total. This is not like for like: most of Quire's saving here is the lossy pass, and bilevel adds the last 6.5%.
- **WASM:** the core grows from 2,149,091 to 2,157,590 bytes (+8.5 KB); codecs unchanged at 257,387. Within D130's 2.5 MiB.
- **Checks:**
  - Unit tests: the detection statistics (text accepted at several noise levels; gray areas, photos, ramps and light-gray pages rejected); the neutral check allowing a few colourful pixels; and the wire format with a 1-bit job and outcome.
  - Six Rust tests in `tests/images.rs`: gray, RGB and JPEG scans to 1-bit G4 at a third or less of the lossy size, rendering within 2; resampling to the requested dpi; clean Flate line art; photos, colour, small and low-resolution images left alone; grayscale output unchanged for other images; and workers giving the same bytes.
  - A JS binding test: `true` is 300, `compress`, `save` and workers agree, a dpi of 150 halves the size, and the option is validated.
  - A grayscale + bilevel save in the `save` fuzz target.

## D136 — JPEG quality by SSIM target (#105)
Decided 2026-12-03. Fourth in D132's compress order. `ImageOptions::min_ssim: Option<u16>` (thousandths) and `min_quality: u8` (JS `images: { minSsim, minQuality }`, so also on `compress`, `compressAsync`, `merge` and `saveAsync`) give each JPEG its own quality: the lowest from `min_quality` (default 30) up to `quality` whose mean SSIM against the image it encodes reaches `min_ssim`. Off by default; without it every JPEG is encoded at `quality`, byte for byte as before.
- **Why:** one fixed quality is too high for flat images and soft photos, and can be too low for detailed ones. filemite (the author's app, through MuPDF) already picks quality per image this way. Its presets are the reference: light 0.975 over 60–92, balanced 0.955 over 45–85, strong 0.93 over 35–75. Only those numbers and the idea were taken. filemite's MuPDF compress layer wasn't read (CLEAN_ROOM).
- **Similarity:** mean SSIM over non-overlapping 8×8 blocks of luma (Rec. 601, as D134), with the constants of Wang, Bovik, Sheikh and Simoncelli, "Image quality assessment: from error visibility to structural similarity" (IEEE TIP, 2004): K1 0.01, K2 0.03, L 255, and sample variances.
  - It is measured against the pixels being encoded: after any downsampling (`max_dpi`) and gray conversion, so it judges the JPEG step alone.
  - The candidate is decoded and compared with that reference. Colour JPEGs are compared by their Y channel and CMYK through D134's conversion.
  - An image without a full 8×8 block counts as 0, so it keeps `quality`.
- **Search:** bisection between `min_quality` and `quality`. It stops when the range is 3 or narrower and takes its top, which is known to pass, so it may pick up to 3 steps above the true minimum. That is about four encodes over a range of 40, each also decoded once. If no probe passes, the image is encoded at `quality`. `min_quality` above `quality` leaves only `quality`.
  - Every JPEG this pass writes goes through it: colour and gray, Flate and JPEG sources, and D134's same-size gray copy with the source's table (made coarser at each probe's quality).
  - The result then meets the same keep rules as before (D23's 10% for a same-size JPEG re-encode, D134's lossless comparison).
- **Workers (D43):** job wire format `QJ4`. Pixels carry `min_quality` and the target. A gray JPEG job now carries the source's own luminance table, made coarser in the worker at each quality tried.
- **Gate:** `run.mjs` also saves each file with filemite's balanced setting, `{ compress: true, images: { quality: 85, minQuality: 45, minSsim: 0.955 } }`. The file must pass qpdf, open in pdf.js with the same page count and text, have every page within D23's mean difference of 6, and be no larger than lossless compress.
  - **Tier A/B:** 203 pass, 0 fail. 11 files differ from the default lossy save. Ten are smaller (0.1–29.5%); one is 66.9% larger, because its detailed images need quality up to 85 to reach 0.955.
  - **Tier C** (the same checks, first 30 pages, scale 1, by hand): all 470 changed files (3,838 pages) pass. Worst page per file: median 0.44, 99th percentile 5.70, largest 5.96 (0000095.pdf, D134's quality-31 source, 3.74 at fixed 75). Fixed quality 75 gives median 0.19, largest 5.78. The search spends what the target allows, so mean differences rise while staying in D23's limit. On 30 files it is more than 1 worse than fixed 75; on none is it more than 1 better.
- **Size, tier C (WASM, Node 24, a fresh document per save, #209):**

  | 997 files | total | time |
  |---|---|---|
  | fixed 75 (`images: true`) | 918.6 MB | 92.6 s |
  | fixed 85 | 951.3 MB | 89.9 s |
  | balanced (0.955, 45–85) | 882.4 MB | 177.0 s |
  | fixed 75 at 100 dpi | 851.0 MB | 83.2 s |
  | strong (0.93, 35–75, 100 dpi) | 809.8 MB | 128.6 s |

  - Balanced against fixed 75: 470 files change, 600.0 → 563.9 MB (−6.0%), median −3.4%. 20 grow (largest +30.6%), where 0.955 needs more than 75.
  - Against fixed 85, its own top quality: −10.9%, none larger. Strong against fixed 75 at the same 100 dpi: −7.6%, none larger.
- **Time:** each probe encodes and decodes, so balanced takes 1.9× fixed 75 over tier C (strong 1.5×, its images being smaller). Workers spread it. On 0000849.pdf (1,478 images): fixed 75 takes 7.9 s, or 3.2 s on 4 workers; balanced takes 23.6 s, or 7.1 s on 4 workers. On 0000826.pdf: 1.5 s / 1.1 s, and 2.4 s / 1.4 s.
- **MuPDF (1.28.6, npm WASM build, black box, D6, D7):** it has no per-image quality or lossy image pass. `garbage=deduplicate,compress,objstms` gives 1,328.8 MB on the 997 files (input 1,378.6 MB) in 24.4 s. Quire is smaller in total: 30.9% at fixed 75 (smaller on 947 files), 33.6% balanced (950) and 39.1% strong (952). Not like for like: the gap is the lossy pass, and this option adds 3–6 points.
- **WASM:** the core grows from 2,157,590 to 2,161,327 bytes (+3.7 KB), within D130's 2.5 MiB.
- **Checks:**
  - Unit tests: SSIM is 1 for equal images, falls with noise, and is 0 for mismatched sizes and images without a full block. The search tries at most 6 qualities inside its range, picks one of them that reaches the target, and makes one encode without a target. The wire format round-trips the new fields.
  - Three Rust tests in `tests/images.rs`: an independent SSIM of the saved JPEG reaches 0.955, a smooth photo comes out under 60% of fixed quality 90's size, and noise keeps relatively more. A target of 1.000, or `min_quality` above `quality`, gives exactly the fixed-quality bytes. Colour and gray JPEG sources, resized and not, are smaller than fixed 90, and the worker path gives the same bytes.
  - A JS binding test: smaller than fixed 90 and within a mean difference of 6; one-shot `compress`, `save` and workers agree; validation.
  - A balanced save in the `save` fuzz target.

## D137 — Palettes of up to 256 colours (#106)
Decided 2026-12-03. Fifth in D132's compress order. `ImageOptions::min_palette_psnr: Option<u16>` (tenths of a dB; JS `images: { minPalettePsnr }` in dB, so also on `compress`, `compressAsync`, `merge` and `saveAsync`) offers each image the lossy pass encodes a palette: its colours cut to at most 256 and stored as `/Indexed` over its own colour space, with Flate data. Off by default; without it saves are byte for byte as before.
- **Why:** charts, diagrams, screenshots and logos have few colours and sharp edges. JPEG spends bits on those edges and rings around them; a palette stores them exactly or nearly. filemite (the author's app, through MuPDF) tries a palette when the PSNR stays above a threshold and prefers it to a JPEG that is only slightly smaller. Its thresholds are the reference: 45 dB (light), 40 (balanced), 36 (strong). Only those numbers and the idea were taken; filemite's MuPDF compress layer wasn't read (CLEAN_ROOM).
- **Which images:** those the lossy pass already encodes (D23, D36, D136): gray, RGB and CMYK samples and Indexed indices, Flate or DCT, after any downsampling. Also colour line art (D23's guard: Flate data under 15% of its samples), which the lossy pass otherwise keeps; it is offered only an exact palette, at its own size. Not with `grayscale` (D134 already chooses between a gray JPEG and lossless gray), not over a `/Decode` (on `/Indexed` it maps indices), and Indexed line art keeps its own palette.
- **The palette** (`palette.rs`):
  - An image with 256 colours or fewer gets exactly those, at the fewest bits per index (1, 2, 4 or 8).
  - Otherwise the distinct colours (radix-sorted, with counts) are split into 256 boxes: always the box with the largest squared error, along its channel of largest variance, between the two values that leave the least error on both sides, found from 256 per-value sums so each split is one pass. That is a greedy variance cut in the spirit of Wu, "Efficient statistical computations for optimal color quantization" (Graphics Gems II, 1991), on the exact colours rather than a histogram. Each box becomes its rounded mean.
  - Its PSNR is computed exactly, over all samples, against the pixels being encoded; below the target there is no palette. No dithering: it adds noise that Flate can't compress and that the target would have to pay for.
- **Choice:**
  - A palette replaces the JPEG when it is at most 10% larger (`PALETTE_SLACK`), and is always within the keep rules (D23's 10% saving on a same-size JPEG source).
  - Line art becomes an exact palette only when that is smaller than its data.
  - In the writer, a palette is kept only when its object (dictionary, lookup table included, and data) is smaller than the original's as the save writes it. Compress may deflate the original harder than its input was, and harder than the palette's level 6. Found on tier C: comparing with the input's size let 36 files grow, and comparing stream data alone let 4 grow by the hex lookup table (up to 1.5 KB). The table is now a literal string, about half that.
- **Speed:** the JPEG is made first, so the palette has a byte budget. An image 256 rows or taller is first tried on every 8th band of 16 rows; if the palette misses the target there, or its size scaled up from there is over 1.25 × the budget, no full palette is made. Before that, colour scans (2 megapixels, 256 colours at 40 dB, palettes 2–3 × the JPEG) spent about 150 ms each in cutting and deflating: compress at fixed quality 75 took 3.5 × as long. A box split that sorted its colours was replaced by the per-value sums for the same reason (greedy splits on skewed scans re-sorted one large box hundreds of times).
- **Workers (D43):** job wire format `QJ5`. Pixels carry the target and the line-art flag, and there is an Indexed outcome (size, bits, lookup table, data).
- **Gate:** `run.mjs` also saves each file with filemite's balanced setting and palettes, `{ compress: true, images: { quality: 85, minQuality: 45, minSsim: 0.955, minPalettePsnr: 40 } }`. The file must pass qpdf, open in pdf.js with the same page count and text, have every page within D23's mean difference of 6, and be no larger than lossless compress.
  - **Tier A/B:** 203 pass, 0 fail. 4 files differ from the balanced save without palettes, all smaller (−4.6% over the 4; two UTF text samples −25%).
  - **Tier C** (the same checks, first 30 pages, scale 1, by hand, on every file the palette changes): balanced, 155 files (1,768 pages), and strong with 36 dB, 159 files (1,822 pages), all pass. 0000540.pdf fails qpdf's check with and without palettes, as its input does (a direct kid in a name tree); its pages pass. Worst page per file: balanced median 0.29, 99th percentile 3.52, largest 5.79 (0000462.pdf, the same as without palettes). On no file does the palette raise the worst page by more than 0.03: exact palettes change nothing, and 36–40 dB is well inside D23's limit.
- **Size, tier C (WASM, Node 24, a fresh document per save, #209):**

  | 997 files | without palettes | with palettes | files changed | change on those |
  |---|---|---|---|---|
  | fixed 75 (40 dB) | 918.6 MB | 914.2 MB | 177 | −1.41% |
  | balanced (0.955, 45–85, 40 dB) | 882.4 MB | 878.4 MB | 155 | −1.43% |
  | strong (0.93, 35–75, 100 dpi, 36 dB) | 809.8 MB | 805.8 MB | 158 | −1.44% |

  - Balanced, per changed file: median −0.5%, best −41.2% (0000409.pdf), then −40.7% (0000641.pdf) and −33.2% (0000902.pdf); 9 files save 10% or more. 6 grow, by at most 0.1%: the slack over a JPEG. None is larger than lossless compress. Over all of tier C, balanced with palettes is 4.4% smaller than fixed quality 75.
  - Most of the saving is exact palettes for colour line art, the rest palettes in place of JPEGs. Counted natively at fixed 75 on the changed files, before the writer's check below: 1,689 line-art images saved 9.9 MB of stream data against their input, and 1,251 palettes replaced JPEGs (in 0000466.pdf, a 1299 × 1681 JPEG source: 46.0 KB re-encoded, 12.9 KB as a palette).
- **Time:** four processes on 4 cores, so totals are higher than D136's single-process ones; the ratios are what matter. Fixed 75 takes 1.47 × as long (123.3 s → 181.7 s), balanced 1.23 × (242.8 s → 297.8 s), strong 1.29 × (176.9 s → 228.2 s). On 0000849.pdf (1,478 images), balanced takes 34.2 s → 38.5 s on one worker and 10.0 s → 11.2 s on 4. On 0000826.pdf: 3.4 s → 5.0 s, and 2.0 s → 2.5 s.
- **MuPDF (1.28.6, npm WASM build, black box, D6, D7):** it has no palette reduction or lossy image pass; D136's run of `garbage=deduplicate,compress,objstms` on the same 997 files gave 1,328.8 MB. Balanced with palettes is 33.9% smaller in total (D136: 33.6% without). Not like for like: the gap is the lossy pass, and palettes add 0.3 points.
- **WASM:** the core grows from 2,161,327 to 2,177,792 bytes (+16.5 KB), within D130's 2.5 MiB.
- **Weighed and rejected:**
  - **Dithering:** see above.
  - **A k-means refinement** (each colour to its nearest entry, then new means), not tried: it would raise PSNR a little, but costs colours × 256 per pass, a large share of the time on photos with 100,000 colours, which mostly lose to their JPEG anyway.
  - **PNG predictors on the indices**, not tried: indices are labels, so differences between neighbours carry no meaning.
  - **No slack** (a palette only when smaller than the JPEG): measured natively at fixed 75 before the writer's check, it saved about the same (−1.24% against −1.22% on the 184 files then changed). The slack follows filemite: a palette has no artefacts, so a few percent are worth it, and it costs at most 0.1% on a balanced file.
- **Checks:**
  - Unit tests: few colours kept exactly at the fewest bits (2 to 256 colours; gray and CMYK); a banded gradient cut within 40 dB and noise refused at 40 dB but cut at a loose target, its error measured; determinism and short input; the radix sort; the wire format with the new fields and outcome, and a bad bit depth refused.
  - Five Rust tests in `tests/images.rs`: a quality-95 JPEG of a chart becomes a palette within 36 dB and smaller than the JPEG, and an unreachable target gives the JPEG's bytes; a photo is unchanged, it is off by default, and with `grayscale` it changes nothing; RGB line art becomes an exact 4-bit palette at its own size, Indexed line art is left alone; CMYK line art and the chart come out Indexed over their own space, and workers give the same bytes.
  - A JS binding test: line art exactly as before in a render, smaller; `compress`, `save` and workers agree; `null` is off; validation.
  - A palette save (36 dB, 100 dpi) in the `save` fuzz target.

## D138 — Tier C runs by hand
Decided 2026-12-03, at the owner's request. Amends D129 ("the nightly tier-C run is unchanged").
- **The tier-C workflow no longer runs on a schedule**, only by hand (`workflow_dispatch`). It had never finished: 17 of 21 daily runs were not started because the account's Actions quota was used up, and the 4 that started took 68 to 90 minutes before pdf.js ran out of memory on 0000849.pdf. A daily run alone needs more minutes than a private repository's free quota.
- **Run it locally** (`node tests/harness/run.mjs --tier c`) before releasing a change to merge, compress or images, as D136 and D137 did.
- **Fixed with it:**
  - The harness clears pdf.js's per-document caches once its heap passes 512 MB. `page.cleanup()` leaves decoded images in them, and they filled the 2 GB heap on 0000849.pdf.
  - Merges that report `cleared-signatures` are compared without annotations, as with `dropped-acroform`: D33 removes the signed appearance on purpose (5 files).
  - A G4 or bilevel image is kept only when its whole object, dictionary included, is smaller than the original as the save writes it, as D137 does for palettes. On small image masks `/DecodeParms` outweighed the bytes G4 saved: 0000347.pdf came out 345 bytes larger than lossless compress.
  - Lossy pages are compared on renders averaged over 3x3 pixels (mean at most 6), and the raw mean must stay at most 10. Full-page text scans downsampled to 150 dpi alias differently at the harness's 0.5 scale: 0000101.pdf measured 7.65 raw, 3.6 averaged and 4.0 raw at scale 2, with no shift (5 files). The raw limit still fails a 1-pixel shift, which measures 13.5 on that page.

## D139 — Split of tagged files: structure index
Decided 2026-12-03. Amends D34 (how pruning runs, not what it keeps).
- **Problem:** splitting page by page (one `merge` per page, the documented way) walked a tagged source's whole structure tree and read its whole `/ParentTree` on every call. On tier C, split took 3.35 × MuPDF 1.28.6's time in total (20.7 s against 6.2 s on 984 files of up to 200 pages), and the ten worst files, all tagged, made up 62% of the gap: 0000174.pdf (136 pages, 18,831 elements, about 30 kept per page) took 2,823 ms against 38 ms.
- **Index:** on a document's second merge, one walk records, for each structure element, every `/Pg` in its subtree and whether the pruner may keep it as weak (an empty `/K`, or a `/K` that is one such element), and reads the `/ParentTree`. It is cached on the document beside the page tree and cleared with it on every edit. The first merge doesn't build it: a single merge (extract, odd pages) would pay for the walk twice.
- **Skipping:** with the index, the pruner returns "dropped" for an element without visiting it when none of its pages is kept, it can't be weak, and the page it inherits isn't kept. Every page check under it would fail, so D34's rules drop it anyway. Skipped elements are not memoised; the copier turns a reference to any indexed element the pruner didn't see into null, as it did for pruned ones.
- **Fallback:** if the walk meets a cycle, the depth limit or the element limit, page sets may be incomplete, and nothing is skipped.
- **Results** (WASM, Node 22, Linux; old and new builds interleaved in one process):
  - Split on tier C: 19.7 s → 9.2 s (0.47 ×). Against MuPDF it goes from 3.35 × to about 1.4 × in total, median 1.12 × per file. 0000174.pdf: 2,823 → 228 ms; natively its merges take 3,133 → about 140 ms.
  - Extract (through `deletePages` and through one `merge`): unchanged within noise (0.99 ×).
  - What is left on the worst files is mostly copying the kept elements and saving. On 0000459.pdf it is a 233 KB malformed `/Info` (an unterminated string) that every page carries; MuPDF's repair drops it.
- **Output is unchanged:** every one-page split, first-half merge and whole-document merge of tier B, the generated corpus and tier C (1,280 files) is byte-identical to before.
- **WASM:** the core grows from 2,180,384 to 2,195,639 bytes (+15.3 KB), within D130's 2.5 MiB.
- **Weighed and rejected:**
  - **A dedicated split API** that walks the document once: a new API for what `merge` can do, and other per-page callers (extract each chapter) would not gain.
  - **`HashMap` for the index:** the sorted list and binary search do the same job without hashing code in the WASM, as for the object cache in `Document`.
- **Check:** a Rust test splits a tagged document page by page twice (first merge without the index, later ones with it). Each page keeps only its own elements and a content-free one beside them, and an annotation's reference to another page's element becomes null. It passes on the old code too.

## D140 — Decode budget per operation (#209)
Decided 2026-12-03, at the owner's request. Amends D10 and D14 for `max_total_decoded` (JS `maxDecodedPerDocument`).
- **Problem:** the budget (1 GiB by default) was counted over a document's whole life and never given back. A few lossy saves of one open image-heavy document used it up. Later saves then kept images unconverted, without an error, so the same options gave a larger file (tier-C 0000376.pdf: 13.8 MB, later 15.8 MB). D141's search saves one document up to four times, so it needs this fixed.
- **Chosen:** each operation gets the whole budget. A save (with its image work), a batch of image jobs, a render and a text extraction each start one: `Document::operation()` resets the count when no operation is running, and nested ones share the outer one's budget. It still bounds what one operation can decode, which is the guard against decompression bombs. Decodes outside these operations (opening, object streams, other reads) still add up, and the next operation starts afresh.
- **Rejected:** not counting the image pass's decodes during a save. It fixes only saves, and renders and extractions on a large document would still fail after enough work.
- **Unchanged:** the limit's name, its default and its error code (`limit:decoded-per-document`). The error message now says "operation". Repeated saves of one document now give the same bytes (`repeated_saves_of_one_document_give_the_same_output`).
- **Not rechecked:** D134's tier-C size figures, which #209 suspected were measured on one document per setting.

## D141 — Saving to a target size (#109)
Decided 2026-12-03. The last compress task in D132's order. `Document::save_to_target` (JS `pdf.saveToTarget(target, opts)`, `saveToTargetAsync`, and one-shot `compressToTarget` and `compressToTargetAsync`) saves with the gentlest compress settings whose output is at most `target` bytes. It returns the bytes, whether they fit, the step and the number of saves.
- **Ladder (`TARGET_LADDER`, JS `targetLadder()`):** lossless compress (step 0), then five lossy steps. Steps 1 to 3 are filemite's light, balanced and strong presets. Steps 4 and 5 are its two steps beyond strong. Only filemite's numbers were taken; its MuPDF layer wasn't read.

  | step | max dpi | SSIM target | JPEG quality | palette PSNR | bilevel | trim vectors |
  |---|---|---|---|---|---|---|
  | 1 | 200 | 0.975 | 60–92 | 45 dB | off | no |
  | 2 | 150 | 0.955 | 45–85 | 40 dB | 300 dpi | yes |
  | 3 | 100 | 0.93 | 35–75 | 36 dB | 200 dpi | yes |
  | 4 | 72 | 0.91 | 30–65 | 34 dB | 200 dpi | yes |
  | 5 | 50 | 0.88 | 25–55 | 32 dB | 150 dpi | yes |

- **Search:** step 0 first, since many files fit losslessly and it costs little. Then the lossy steps are bisected, assuming each is no larger than the one before: at most four saves in all. The gentlest output that fits is returned, or the smallest one when none fits. `grayscale` converts images in every try (D134), and step 0 is skipped because lossless can't convert them. `xref`, font subsetting, vector trimming, the zlib level, `recompress_flate` and encryption apply to every try. `incremental` is refused.
- **No re-parsing:** the document is opened once and each try is a save of it. That relies on D140, since each save now gets the whole decode budget. Decoded images aren't kept between tries: they would hold up to the decode budget in memory. The JS search runs in JS (one generator for the sync and async versions), over `save` and `saveAsync`, with the ladder from the core.
- **Gate:** `tests/harness/run.mjs` saves every file to half its lossless size. The output must pass qpdf and pdf.js with the same pages and text, stay within D23's mean difference, be at most the target when it says it fits, and be no larger than lossless compress when nothing fits. Text is compared apart from whitespace when the step trims vectors, as in D133's gate. On GeoTopo, step 3 moved a gap across pdf.js's space threshold on page 99; the same step without trimming gives identical text.
- **Tier C (997 files, `examples/target_sweep.rs`, each step saved once):** in total, lossless gives 1,256.5 MB and steps 1–5 give 961.8, 860.2, 789.1, 754.1 and 733.5 MB.
  - Lossy steps are monotone on 995 files. On 0000873 and 0000444, one step is up to 0.3 KB larger than the one before.
  - Replaying the search from these sizes over 3,765 targets (every step size of every file), it always returns the gentlest step that fits.
  - Target half the lossless size: 210 files fit (steps 1–5: 63, 60, 51, 18, 18), with 3.9 saves on average. Most tier-C files have few images to give up. 1 MB, for the 204 files larger than that lossless: 69 fit.
  - Time: about 2.4× one balanced save (608 s against 250 s of save time at half size, on 4 cores).
- **MuPDF:** it has no target-size save, so there's nothing to compare. Each step's settings are compared with MuPDF in D136 and D137.
- **WASM core:** +2.3 KB (2,194,161 → 2,196,436 bytes), within D130's 2.5 MiB.

## Open — Package license
Deferred. Until decided: repo stays private, no outside contributions accepted (keeps 100% copyright ownership so any license remains possible).

## D142 — Clean: sanitized page content and unused resources dropped (#141)
Decided 2026-12-03. The first task D132 resumes after the compress list. `SaveOptions::clean` (JS `clean`, on `save`, `compress`, `compressAsync`, `merge`, `imagesToPdf` and the target-size functions) rewrites page content and drops resources nothing draws, like MuPDF's `clean` and `sanitize` options. Off by default; it can't be combined with `incremental`.
- **Content (pages only):** a page's content streams are parsed together and written back as one stream. Dropped, as readers skip them: unknown operators outside `BX`/`EX`, operators with too few operands or operands of the wrong kind, leftover operands, and `Q`, `ET`, `EMC`, `EX` and nested `BT` that close or open nothing. With too many operands the last ones are kept, as readers use them. Whatever the content leaves open is closed at its end. Also dropped, as redundant: empty `q Q` and `BT ET`, paths ended with `n` that set no clip, and `Tf` where no text is shown in the font it sets. The font is followed through `q` and `Q`, and isn't reset by `BT` or `ET` (found on tier C: 0000380 sets fonts in `BT /F2 10 Tf ET` and never shows text in them). A page is left as it is when another page uses one of its streams or when one can't be decoded whole. Forms aren't rewritten.
- **When written:** a sanitized page (something fixed) or several streams combined (when Flate-encoded smaller than the streams as stored) is always written. Otherwise the rewrite is kept only when it is smaller as written, dictionary included. That last part also changes D133's comparison, which counted data only: a rewrite gains `/Filter /FlateDecode`, so on small streams stored plain it lost (found on tier C: 0000008 grew by 147 bytes over 10 pages).
- **Resources:** the names content uses are collected from `Tf`, `Do`, `gs`, `cs`/`CS`, a pattern named in `scn`/`SCN`, `sh`, the properties of `BDC`/`DP` and an inline image's colour space. They come from pages, the forms, tiling patterns, soft masks and Type 3 fonts they draw, and annotation appearances. Content without its own `/Resources` counts towards the resources it inherits; one with its own is pruned on its own. Images aren't parsed (a first version parsed every image drawn as if it were a form: 0000360 took 4.6 s instead of 36 ms). A resource dictionary, or a category dictionary such as `/Font`, keeps the names any of its users draws. An indirect one is changed in place, and only when every reference to it from objects the save writes comes from a scanned object whose content was all read. So an AcroForm `/DR` that is also a page's resources keeps everything. A page inheriting a direct dictionary from the page tree has it pruned on the node, for all pages below.
- **Always kept:** `DefaultGray`, `DefaultRGB` and `DefaultCMYK`, which replace device colour spaces without being named, and content in hidden optional content groups, which a viewer's layers panel can show. MuPDF's `sanitize` drops both. 0000333 is the hidden-layer case: MuPDF goes from 129.5 MB to 58.2 MB by dropping the images in a layer marked `/Visible false`. 0000010 is the `DefaultCMYK` case.
- **Not done:** pretty-printed output, rewriting forms, Type 3 glyphs and appearances, and merging repeated state operators.
- **Gate:** `tests/harness/clean.mjs` saves each file compressed, then compressed and cleaned (`examples/clean.rs`), and compares them in pdf.js with D133's limits, with text compared exactly. A file whose plain save pdf.js can't render is skipped (`Dialect-DictIsStream.pdf`: its page object is a stream).
  - **Tier A/B:** 250 pass, 0 fail, 30 skipped; 98 files changed, 0.14% smaller; no pixel differs on any page. With `--trim` (clean and D133 together): 250 pass, 0 fail; 0.65% smaller; 2 pages where pdf.js put a space elsewhere.
  - **Tier C:** 997 pass, 0 fail, 3 skipped; 693 files changed; no pixel differs on any page.
- **Against MuPDF-WASM (D6):** mupdf 1.28.6 from npm as a black box, in a fresh Node 24 process per file, against the Quire WASM build, also one process per file. Bytes to bytes, best of 3 (1 when a run takes over 3 s), two files at a time on 4 cores. MuPDF settings as D133. On the 996 tier C files both engines save:

  | tier C, 996 files, input 1,377.0 MB | output | vs input | time, total | median |
  |---|---|---|---|---|
  | Quire compress | 1,255.6 MB | −8.81% | 18.4 s | 4.1 ms |
  | Quire compress, `clean` | 1,251.3 MB | −9.13% | 53.8 s | 10.4 ms |
  | MuPDF compress | 1,327.2 MB | −3.61% | 34.2 s | 4.9 ms |
  | MuPDF compress, `clean` | 1,318.6 MB | −4.24% | 95.9 s | 17.3 ms |
  | MuPDF compress, `sanitize` | 1,250.2 MB | −9.21% | 114.0 s | 19.8 ms |

  In total, Quire's clean is 0.09% larger than MuPDF's sanitize, all of it 0000333's hidden layer. Without that file it is 5.9% smaller (1,121.8 MB against 1,192.0 MB), and it is smaller on 910 of 996 files. It takes under half the time in total. It is slower on 155 files, mostly small ones (0000062, an image-heavy file whose Flate streams D93 recompresses, takes 1.9 s against 0.6 s). Of the other files where MuPDF is well ahead, 0000010 is the `DefaultCMYK` case; 0000258 (−43%), 0000459, 0000319 and 0000578 (−25% to −28%) weren't examined.
- **Size (tier C):** 689 files changed. Per changed file: median −0.15%, 10th percentile −3.0%, best −95.3% (0000380); 37 files save 5% or more and 12 save 10% or more. 17 files grow, by 2.2 KB in total. 0000719 grows by 1,873 bytes after one colour space is dropped and every later object is renumbered; the cause wasn't pinned down further.
- **Time (native, tier C):** compress takes 14.6 s in total, compress with `clean` 84.4 s before images were skipped. Most of what is left is parsing large content: 0000943 (forms with 2.9 MB of compressed content) takes 3.1 s against 40 ms, 0000888 (910 pages of 8 streams each) 1.9 s against 32 ms. It is off by default, and D6's goal is for lossless compress, which is unchanged.
- **WASM:** the core grows from 2,196,431 to 2,249,148 bytes (+52.7 KB), within D130's 2.5 MiB. That is three times D133's cost and worth shrinking (D120, D127).
- **Checks:** Rust unit tests for sanitizing (dropped operators, balancing, redundant operations, `BX`/`EX`, colour operands, unused `Tf`) and `tests/clean.rs` (shared resources keep their union, a dictionary also used as `/DR` kept whole, shared category dictionaries pruned in place, forms with and without resources, inherited resources pruned on the node, Type 3 fonts, patterns, soft masks, appearances and `DefaultRGB`, unreadable content keeps everything, streams combined and sanitized, shared streams kept while resources still prune, nothing to clean gives the same bytes, clean with trimming, incremental refused); a JS binding test. `scripts/ci-local.sh rust wasm` passes.
- **Fuzzing (added 2026-12-03):** a `clean` fuzz target saves its input as page content with `clean`, requires the result to reopen strictly, balanced (no stray `Q`, `ET`, `EMC` or `EX`, no nested `BT`, nothing left open) and unchanged by a second clean; and saves its input as a file with `clean` (alone, with compress, with trimming), requiring a reopen without reconstruction, the same page count and balanced rewritten pages. Its first run found compress dropping pages (amended in D22), which the `save` target now also checks. The `save` target then found `/Columns 4000000000` on a PNG predictor allocating 4 GB before reading the data; the row buffer is now sized by the data. Local runs after the fixes: `clean` 61,000 runs in 300 s on 3 workers, `save` 14,800 runs in 300 s, no failures.

## D143 — Object API in the JS binding (#142)
Decided 2026-12-03, at the owner's request, after a proposal the owner accepted with its recommended answers: copies rather than live handles, integral reals written back as integers, plain JS strings as text strings, and a budget of 20 KB. The next task after D142 and before #145 (C ABI) and #146 (Python), which can expose the same model. Rust already had the operations (`Document::get`, `resolve`, `raw`, `decoded`, `set`, `add`, `trailer`); #142 brings them to JS.
- **Copies, not live handles.** Reading an object returns a plain JS value, a copy taken at that moment. To change one, the caller writes the whole object back with `setObject`, or adds a new one with `addObject`, as Rust's `set` and `add` do. #142 asked for "typed wrappers with lifetime rules matching the Rust API". Rust's rule is that a borrowed `&Object` lives only until the next edit, which JS can't enforce, so a live handle would either dangle or need a lookup on every access. Copies need neither, and they match the rest of the binding: `annotations`, `links` and `attachments` return copies keyed by object number. A copy stays usable after `free`, a save or an edit; it only goes out of date.
- **Values:**

  | PDF | JS |
  |---|---|
  | null, boolean | `null`, `boolean` |
  | integer | `number`; `bigint` outside ±(2⁵³ − 1) |
  | real | `number` |
  | name | `PdfName`, interned: `PdfName.of("Page") === PdfName.of("Page")` |
  | string | `PdfString`: `bytes`, `hex`, and `text` decoded from UTF-16 or UTF-8 with a byte-order mark, else PDFDocEncoding |
  | array | `Array` |
  | dictionary | a plain object with a null prototype |
  | stream | `PdfStream` with `dict` only; the data is read and written separately |
  | indirect reference | `PdfRef`: `num`, `gen`, `equals()` |

  - **Names and keys:** a name is spelled in UTF-8 where its bytes are valid UTF-8. `#xx` stands for `#`, whitespace and control bytes, and for every byte past 0x7f when the bytes aren't valid UTF-8, so the spelling maps back to the bytes exactly. `PdfName.of` canonicalizes, so `PdfName.of("#41") === PdfName.of("A")`. Dictionary keys use the same spelling. Interned names are held through `WeakRef`, so a long-running process reading untrusted files doesn't keep every name it ever saw.
  - **Numbers:** a safe integer writes as an integer, and any other finite number as a real. An integral real therefore writes back as an integer, which §7.3.3 allows. In practice it changes nothing, because the writer already prints `2.0` as `2`.
  - **Text:** a plain JS string writes as a text string, encoded as `fill::text_string` encodes text: PDFDocEncoding when it fits, otherwise UTF-16BE with a byte-order mark.
  - **Refused when writing:** `NaN` and infinities; bigints outside 64 bits; functions and symbols; `undefined` inside arrays (it is left out of dictionaries); byte arrays, which are ambiguous here (use `new PdfString(bytes)`); objects that aren't plain, such as a `Map`; and values nested more than 1000 deep, which also catches cyclic values.
- **Reading:**
  - `object(ref)` returns one level: references stay `PdfRef`, so a read can't loop. A plain number means generation 0.
  - `resolve(value)` follows references and throws `reference-cycle` on a loop or after 100 steps.
  - `trailer`, `catalogRef` and `pageRef(page)` give the starting points, and `objectRefs()` lists every object in the file and the edits.
  - Missing objects and object 0 read as `null`. Files do contain `0 0 R`: the `wire` fuzz target found that the codec refused them, so such files couldn't be written back. A reference whose generation doesn't match reads as it does in Rust, the object with a `generation-mismatch` warning (an error in strict mode). The proposal had said `null` here.
- **Stream data:** `streamData(ref, { decoded })` returns a copy, raw by default. Decoding is its own operation with the whole D140 budget (`Document::decoded_alone`), so reading many streams never uses up the per-document limit. Image codecs are refused with `unsupported`, as in `filters::decode`.
- **Writing:**
  - `setObject(ref, value)` needs an object that exists with that generation (`Document::generation`). Anything else is refused, as is object 0. New objects come from `addObject`.
  - `setStream(ref, dict, data?, { encode })` and `addStream(dict, data, { encode })` write streams, because a stream must be an indirect object (§7.3.8). `data` is stored as given, under the dictionary's `/Filter`. With `encode`, `data` is given decoded and is deflated at save time, and the dictionary may not name a filter. Leaving `data` out of `setStream` keeps the existing data, so a read and write-back of a stream copies nothing. `/Length` is always set by the writer.
  - `setTrailerEntry` sets `/Root` and `/Info` (references) and `/ID` (two strings), and `null` removes `/Info` or `/ID`. The other keys belong to the writer and are refused.
  - Nothing is checked beyond syntax: a caller can break a page tree, as with MuPDF's object API. Every other call sees the edit at once, because `Document::set` already clears the page tree and the font and image caches; the binding test checks that `pageInfo` sees a changed `/Rotate`. A pending `merge` or `saveAsync` refuses edits, as it refuses other edits.
  - A full save drops objects nothing refers to and renumbers the rest (D15). An added object therefore has to be referenced from something the document uses. The guide says so, and an incremental save keeps the numbers.
- **Across the boundary:** a binary form, `quire_pdf::wire`, in place of the tagged JSON the proposal named. It is faster, carries name and string bytes exactly without escaping or base64, and needs no JSON parser in Rust. Each value is a tag byte and a little-endian payload (the table is in the module). `wire::decode` treats its input as untrusted:
  - it checks every length and count against the bytes left before allocating;
  - it caps nesting at the document's `max_nesting_depth`;
  - it refuses non-finite reals, generations past 65535, stream tags and trailing bytes.
  
  #145 and #146 can use the same form.
- **Size and speed:**
  - **Size:** the WASM core grows from 2,251,792 to 2,269,797 bytes (+17.6 KiB), inside the 20 KB budget.
  - **Speed:** on tiers A and B, reading every object and writing it back takes 20 µs per object in total (11,289 objects in 228 ms, Node 24).
- **Not done:** typed wrappers (`Page`, `Font` and so on); live handles; deleting objects (write `null`, or stop referring to them); image decoding in `streamData`; a batched `objects(refs)`, which can follow if a benchmark needs it.
- **Gate:** `tests/harness/objects.mjs` reads every object of every tier A/B file, writes each back (streams with `setStream`, keeping the data) and saves. The save must give the same bytes as a plain save. If it doesn't, the output must reopen strictly with the same page count and text. Result: 251 files, all byte-identical; 29 files skipped because they don't open or save.
- **Checks:**
  - **Rust:** unit tests for `wire` (every type round trips, including non-UTF-8 name bytes and `0 0 R`; 11 kinds of bad input are refused; nesting is capped exactly).
  - **JS:** `crates/wasm/test/objects.test.mjs`, 12 tests covering:
    - names interned and canonical;
    - text encoding and PDFDocEncoding;
    - trailer, catalog, pages and missing objects;
    - every object of the generated files written back byte-identically;
    - all value types through a compress save;
    - edits seen by `metadata` and `pageInfo` and kept by full, incremental and compress saves;
    - streams raw, decoded, encoded and kept;
    - 10 refused values plus refused writes and trailer keys, leaving the save unchanged;
    - `__proto__` and `constructor` keys as plain data;
    - reference cycles;
    - copies outliving `free`;
    - a pending `saveAsync`.
  - **Fuzzing:** a `wire` fuzz target decodes arbitrary bytes, and anything accepted must round trip. It also encodes and decodes every object of the input as a file. About 131,000 runs in 240 s on 4 workers, with no failures after the object 0 fix.

## D144 — A merge runs only the version bump and the package build
Decided 2026-12-03, at the owner's request. Amends D129.
- **On a merge to `master`/`main`:** only `version.yml` runs. It bumps the version from the PR body's marker, tags, builds the WASM package (with `scripts/build-wasm.sh`'s 2.5 MiB size gate), publishes it to GitHub Packages and attaches it to a release. The package job no longer runs the smoke test or the binding tests.
- **`ci.yml`:** runs by hand only (`workflow_dispatch`), with every job as before: Rust checks, the WASM build, binding tests, corpus gates and the fuzz smoke. The nightly tier-C run was already started by hand.
- **Tests run before the PR:** `scripts/ci-local.sh rust wasm` (and `fuzz`), as D129 already asks. Nothing on GitHub checks a change any more, so a PR that skipped the local run can release broken code; fix forward with a new PR.

## D145 — CBZ, CBT and image files as documents (#143)
Decided 2026-12-03, at the owner's request: WebP through `image-webp`, built first and recorded after, then WebP moved to the optional codecs module once its size was measured. It completes the input side of #147, which lists PDF, CBZ and images as inputs.
- **API:**
  - Rust: `quire_pdf::formats::{detect, open, open_as, Format}`. `Document::open` stays PDF only.
  - JS: `Pdf.open(data, { format })`, with format `"auto"` (default), `"pdf"`, `"cbz"`, `"cbt"` or `"image"`, and `detectFormat(bytes)`.
  - The result is an ordinary document, built as `images_to_pdf` builds one (D27, default options): one page per image, the image's size at its resolution, 96 dpi when it states none. It renders, extracts, edits and saves like any other.
- **Detection:** `%PDF-` in the first 1024 bytes (`looks_like_pdf`) always means PDF, so a PDF with a stray signature in front still opens as PDF. Otherwise `PK\x03\x04` or an empty-archive end record is ZIP, a known image signature is an image, a 512-byte header with a valid checksum is TAR, and anything else goes to the lenient PDF reader as before.
- **Archives:**
  - **ZIP:** the central directory (with ZIP64 sizes and offsets), stored and deflated members. Encrypted members and other methods are unreadable members.
  - **TAR:** ustar and old headers, GNU long names, pax `path`.
  - **Members:** only names ending in an image extension count. Hidden files and `__MACOSX/` are left out. Order is by name with case ignored and digit runs compared as numbers (`P1`, `p2`, `p10`).
  - **Unreadable members:** a member that doesn't decode is skipped with warning `unreadable-image`. Strict mode makes it an error, which keeps its code, as D14's escalation does. An archive with no readable image fails with `syntax`.
  - **Limits:** each member is held to `max_stream_decoded`, and all members together to `max_total_decoded`. Hitting a limit fails the open instead of skipping the member.
  - **Not read:** CBR/RAR and 7z (no permissive decoder worth its size), ComicInfo.xml page order and metadata.
- **Images:** `images_to_pdf` takes the same formats, so `fromImages` gains them too.
  - **BMP:** core, info, V4 and V5 headers. 1, 4 and 8 bits through a palette (also RLE4 and RLE8), and 16, 24 and 32 bits with bit fields. Alpha only where a mask names it and isn't all zero. Bottom-up and top-down.
  - **GIF:** the first image, on the logical screen. The transparent index and the area outside the image become a soft mask. Interlaced images too. An animation shows its first frame, as image viewers that print do.
  - **TIFF:** every image in the IFD chain; reduced-resolution copies (thumbnails) are skipped, and loops in the chain are caught.
    - Compression: none, CCITT (modified Huffman, Group 3, Group 4), LZW, JPEG (TIFF 6.0 with `JPEGTables`), Deflate and PackBits.
    - Layout: strips or tiles, chunky or planar, fill order 2, and predictor 2 for 8- and 16-bit samples.
    - Colour: bilevel and gray (`WhiteIsZero` inverted), RGB, palette, CMYK, and YCbCr through JPEG. An extra sample marked as alpha becomes a soft mask. 16-bit samples keep their high byte, as D27 does for PNG.
    - Passed through: a single-strip Group 4 image as `CCITTFaxDecode` (`BlackIs1` for `BlackIsZero`, since fax data codes white runs as 0 bits, as in libtiff) and a single-strip JPEG image as `DCTDecode`.
    - Not read: BigTIFF, old-style JPEG, floating-point samples, CIE Lab and uncompressed YCbCr.
  - **WebP:** `image-webp` 0.2.5 (MIT or Apache-2.0, `forbid(unsafe_code)`, two small dependencies) decodes lossy, lossless and the first frame of an animation. Alpha becomes a soft mask, and the EXIF orientation (read by Quire from the `EXIF` chunk) is applied as for JPEG. Its memory limit is set to `max_stream_decoded`.
  - **Where WebP lives:** as JBIG2 and JPEG 2000 do (D68, D112, D113). The decoder is a `Codecs` slot (`with_webp`, `without_webp`), built in behind the `webp` feature (on by default), and `OpenOptions` gains `codecs` to carry it, since WebP is decoded when a document is opened, not when it's drawn. The WASM core leaves the feature out. `registerCodecs` with the codecs module's `webp` turns it on; without it, WebP files fail with `unsupported`, and WebP members of an archive are unreadable members.
- **LZW fix (found here):** `LZWDecode` widened its codes one step late: `>` where the encoder's table, one entry ahead of the decoder's, calls for `>=`. Every stream past 511 table entries went wrong: an LZW PDF written by ImageMagick stopped after 290 of 2,553 bytes, and so did every LZW TIFF. The spec's example is too short to reach the switch, and the corpus gates passed before and after the fix (tier A/B: 203 pass, 0 fail). `tests/data/images/lzw.pdf` is the regression test.
- **Size:**
  - **Built into the core first:** 2,459,586 bytes, +189,789 over D143's 2,269,797. `image-webp` was 132,932 of that, which left 161,854 bytes under D130's 2.5 MiB.
  - **After the move:** the core is 2,329,388 bytes (+59,591 over D143; 292,052 to spare) for the readers, archives and detection. The codecs module grows from 257,376 to 399,779 bytes (+142,403) for WebP.
- **Checks:**
  - **Fixtures:** `scripts/gen-image-fixtures.py` writes 31 images and two archives with Pillow and ImageMagick as black-box encoders, each image next to the pixels Pillow decodes from it.
  - **Unit tests:** every fixture matches Pillow, exactly for lossless files and within a tolerance for JPEG and lossy WebP (`formats::fixtures`). Also: the passed-through filters, an RLE4 bitmap built by hand, the limit, BigTIFF and truncated files refused without panics, LZW past 511 entries, natural order, member filtering and detection.
  - **Integration (`tests/formats.rs`):** detection, CBZ reading order and its `unreadable-image` warning, CBT with a long name, strict mode, image documents rendering and saving to files that reopen strictly, a PDF opening the same through `formats::open`, per-image and total limits, and empty archives.
  - **Decoders:** WebP refused without a decoder (and an archive member skipped), and a caller's decoder used and its output checked.
  - **JS (`formats.test.mjs`):** WebP refused before `registerCodecs` and after `clearCodecs`, read in between; `detectFormat`, CBZ open, render and save, every format's page count, forced formats, and `imagesToPdf` with the new formats.
  - `scripts/ci-local.sh rust wasm` passes, with the clean gate (D142) now in it and in `ci.yml`.
- **Fuzzing:** a `formats` target opens its input as ZIP, TAR and image. A document that opens must have pages, save, and reopen strictly with the same page count. Its first run found a TIFF of zero height reaching `clamp(1, 0)`, which now fails as `syntax` (`fuzz-zero-height.tif`). After the fix: about 694,000 runs in 600 s on 4 workers, no failures. The fuzz seeds now include the image fixtures.

## D146 — Grayscale content (#207)
Decided 2026-12-03, at the owner's request: a separate option, as recommended, with a shorthand for the whole document. It completes D134, which turned images gray and left text and vector colours as written.
- **API:**
  - Rust: `SaveOptions::grayscale_content` (default false). `TargetOptions::grayscale` (D141) sets it with D134's image option.
  - JS: `grayscaleContent: true`, and `grayscale: true` as the shorthand for `grayscaleContent` plus `images: { grayscale: true }` (passing `images.grayscale: false` with it throws). Both are taken by `save`, `saveAsync`, `merge`, `compress`, `compressAsync`, `imagesToPdf` and the target functions. The WASM content flag is 4.
  - Incremental saves refuse both, as they refuse `compress` (D23).
- **Gray value:** Rec. 601 luma of the colour as Quire draws it, the same as D134's images, so images and vectors agree. ICC-based colours go through their profile, unlike D134's images, which take ICC-based samples as their alternate: a tier C file has an ICC profile on a Lab connection space, whose raw values are not RGB. Levels are written with 4 decimals.
- **CMYK black (decided by the owner's go-ahead, 2026-12-04):** the renderer draws 100% K as ink on paper, a dark gray (46/255, D71), and taken as is that becomes DeviceGray 0.18: black text turns into an 82% halftone on a printer, the usual complaint about grayscale conversions. CMYK is therefore converted with black-point compensation (`render::colour::cmyk_gray`): the luma as drawn, scaled in linear light so that 100% K is 0 and white stays 1, as colour management does it. Darker colours (rich black) become 0 as well. Mid-tones move little: K 50% goes from 156 to 152 in 8-bit gray, cyan from 136 to 130, magenta from 121 to 114. A CMYK ICC profile is compensated by its own 100% K. D134's CMYK images use the same conversion, so images and vectors still agree.
  - **Rejected:** the spec's DeviceCMYK to DeviceGray formula, 1 − min(1, 0.3c + 0.59m + 0.11y + k) (black is 0, but cyan becomes 178 where it is drawn as 136, and K 50% 128), and (1 − k) times the luma of the CMY part (K 50% becomes 128).
- **Where:** page content, form XObjects, coloured (PaintType 1) tiling patterns, Type 3 glyph procedures and annotation appearances, found from the pages and annotations (`Do`, `scn`, `Tf`). Clean's pages (D142) are recoloured inside clean's content pass; other pages start from trimmed content (D133), so the three combine.
- **Content:** `rg`/`RG`, `k`/`K` and `sc`/`scn` in any named colour space (Indexed, Separation, DeviceN, Lab, CalRGB, CalGray, ICC-based) become `g`/`G`, with the stroke and fill spaces tracked through `q`/`Q`; `cs`/`CS` to a converted space becomes DeviceGray with its initial colour. Content drawn from another context (forms, patterns, glyphs) starts with unknown spaces, and reads `sc` operands by their count. Gray spaces are kept, and so are `/Pattern` spaces with their `scn` (the pattern itself converts: a coloured tiling pattern's content, a shading pattern's shading). A stream drawn in contexts that would rewrite it differently is left as written.
- **Shadings:** the colour space becomes DeviceGray and the function is rewritten. Type 2 and 3 functions over DeviceRGB and CalRGB convert exactly (luma is linear). Other one-input functions are sampled, 128 points per stitched part, into stitched linear segments within 1/765 of the converted colour. Two-input (type 1) functions become a 33 × 33 sampled function, only when no other object uses the function. Mesh shadings (types 4–7) have each vertex colour rewritten in the bit stream, with the renderer's layout (types 4 and 5 byte-aligned per vertex). `/Background` converts too.
- **Annotations and forms:** `/C`, `/IC`, `/MK` `/BC` and `/BG`, and the colour operators in `/DA` strings of annotations, fields and the AcroForm (also a direct one in the catalog).
- **Split operations:** a page whose content streams split one operation is read as one, and written as one stream in place of the first, with `/Contents` pointing to it, when the streams are the page's own. On tier C this kept 29 files from staying in colour.
- **Left as written:** soft-mask groups (they carry alpha only), uncoloured tiling patterns' paint (set by their user), inline images (D134 doesn't take them), colour spaces whose colorants are all `/None` (they paint nothing), and blend modes other than Normal, which don't commute with gray: the luma of a blend isn't the blend of the lumas, so such pages come out close but not exact.
- **Gate (`tests/harness/gray.mjs`, `examples/gray.rs`):** every tier A and B file saved with lossless compression, and again with gray content, then compared in pdf.js: page count and text identical; luma, as drawn or with CMYK's compensation (or for anti-aliased edges, which blend in sRGB, the straight stretch from 46 to 0), at most 0.1% of pixels more than 24 apart, no 3 × 3 block more than 48 apart throughout, and a page mean at most 1 (D134's 6 with `--all`). A page over those limits gets D134's (mean at most 6) when its file composites in a way gray doesn't commute with: blend modes other than Normal, and CMYK under constant alpha below 1 or a soft mask, since CMYK's compensation isn't linear; a 92% navy on tier C comes out near black, as it should, but no pixel rule predicts it). Such pages are counted. Gray follows how Quire draws a colour, and pdf.js draws some colours differently (Separation and DeviceN through Lab or ICC alternates), so a page over the limits is checked again with Quire's renderer on both sides. `--all` adds D134's images, `--clean` adds D142 and D133. In CI after the clean gate, and in `scripts/ci-local.sh`.
- **Results, tier A/B** (250 checked, 30 skipped as Quire or pdf.js can't open them): all pass in all three modes.
  - Content only: 83 files changed (6 with blend modes or CMYK under transparency, 1 page within only D134's limits), worst page mean 2.12. 46 files had over 1% colourful pixels; 20 kept some colour, all of it in images. Size −0.72%; save time 273 → 529 ms.
  - `--all`: 93 changed, 13 keep some colour, −11.42%.
  - `--clean`: 124 changed, −1.28%.
- **Results, tier C** (first 30 pages, by hand): all 997 files that open pass, 3 skipped. 788 changed; 275 are flagged for blend modes or CMYK under transparency, and 16 of their pages pass only on D134's limits. The worst page mean in pdf.js is 6.80 (0000355.pdf page 18): pdf.js draws that page's ICC-based RGB colour 6.67 away from Quire in the original, apparently from the raw values, and the two agree on the gray output (0.29). In Quire the page differs by 0.36. 2 pages pass only on the re-check with Quire's renderer. Without it, 0000096.pdf (mean 1.15) and 0000651.pdf failed: pdf.js and Quire disagree on their PANTONE Separation colours, and in Quire their pages differ by at most 0.083 on average. Before the fallback, 0000225.pdf (a 92% CMYK navy, mean 2.23) and 0000861.pdf (1.11) failed on CMYK under transparency. 440 files had over 1% colourful pixels; 377 keep some colour in this mode (median share left 51.8%; the MuPDF comparison below shows what is left with images converted too). Size 1,256,523,272 → 1,251,448,074 bytes (−0.40%); save time 12.8 s → 45.5 s.
- **Against MuPDF** (rerun after CMYK's compensation, with the same results apart from time; `recolor(1)` then `garbage=4`, deflate, PyMuPDF 1.28.6; black box, D7): over the 996 tier C files both open, colour measured by MuPDF on the first 3 pages at 36 dpi.
  - Size: input 1,377.6 MB; MuPDF 2,278.7 MB (165 files more than doubled, as its recolor decompresses images); Quire `grayscale` 859.2 MB, smaller than MuPDF's on 956 files; Quire `grayscaleContent` 1,251.4 MB against 1,256.5 MB for compress alone.
  - Time (4 workers, a quiet machine): MuPDF 326.7 s, Quire `grayscale` 93.4 s, Quire `grayscaleContent` 44.8 s. A first run alongside CI took about twice as long for each, in the same ratio.
  - Colour left, of 518 files over 1% colourful: MuPDF on 2. Quire `grayscale` on 151 (median share left 0, 90th percentile 59.7%): 147 keep colour images D134 doesn't convert (JPEG 2000, DCT with `/DecodeParms`), 2 inline images, 2 pages that are only images. No colour text or vector art was left.
- **Size of the save:** content only changed 787 tier C files; 175 grew, most by +5.18% (0000296.pdf: sampled shadings), and the total fell 0.40% (median −0.09%).
- **WASM:** the core grows from 2,329,388 to 2,384,636 bytes (+55,248), 236,804 under D130's 2.5 MiB.
- **Checks:** unit tests (operators, named spaces, `q`/`Q`, inherited spaces, `/DA`, segment fitting, bit streams); `tests/recolor.rs` (luma kept for every colour kind, annotation and field colours, exact RGB gradients, a form drawn under different spaces left alone, a function shading sampled in place, with clean and trimming, gray documents unchanged, incremental refused, split streams combined); a JS binding test (counts colourful pixels, the shorthand equals both options, workers, validation); the `save` fuzz target saves with gray content, with and without clean and trimming, and reopens. The corpus, redaction, vectors and clean gates pass.
- **Follow-ups:** uncoloured tiling patterns' paint, inline images, and the images D134 leaves in colour (JPEG 2000, DCT with `/DecodeParms`).

## D148 — C ABI (#145)
Decided 2026-12-04, at the owner's request: #145 as the next task, on its own branch from master, while #207's grayscale follow-ups run in parallel (they share no files). It is the C ABI D3 and D11 planned, and the base #146 (Python) will build on. This first slice covers opening, page edits, merge, save, render and text; the rest of the JS API follows in later slices (below).
- **Crate:** `crates/ffi`, package `quire-ffi`, library `quire` (`libquire.so`, `libquire.dylib`, `quire.dll`, and `libquire.a`). Native builds take every decoder (JBIG2, JPEG 2000, WebP): the WASM codecs split (D68) is only about download size. Not published; built from the workspace.
- **Header:** `crates/ffi/include/quire.h`, generated by cbindgen 0.29.2 from `src/lib.rs` (`cbindgen.toml`) and committed, so callers need no Rust tools. `scripts/ffi-test.sh` fails when it is out of date; `--update` regenerates it. C99, and compiles as C++ (`extern "C"`).
- **Conventions:**
  - **Handles:** `QuireDoc` is opaque. `quire_open`, `quire_create` and `quire_merge` make one, and `quire_free` releases it (NULL is a no-op). A handle may move between threads but must not be used by two at once, the contract of a Rust `Send` but not `Sync` value. The document is `Send`. Its render cache (D74) is not, as it holds `Rc`s, but each of them lives only inside the cache (the document, the fonts and the returned pixmap are `Send`, asserted at compile time), so moving the handle moves every clone together; `RenderCell` states this as an `unsafe impl Send`. This matters for #146, where Python threads hand objects around.
  - **Status:** fallible calls return `QuireStatus`: 0 is `QUIRE_STATUS_OK`, then one value per `ErrorKind` (syntax, xref, unsupported, encrypted, password, limit, invalid argument, internal). `quire_last_error_code` and `quire_last_error_message` describe the last failure on the calling thread until the next one, as `errno` does (NULL during thread teardown, when the thread's storage is gone); the code is the JS API's `QuireError.code` (D17: `password`, `limit:objects`, or a warning code under strict mode). Outputs are cleared before any work, so a failed call leaves NULL, 0 or an empty buffer, never a stale value.
  - **Buffers:** engine bytes come back as `QuireBuffer { data, len }`, released with `quire_buffer_free`, which resets it to `{NULL, 0}` so a second free is a no-op. An empty result is `{NULL, 0}` too, never Rust's dangling pointer for an empty allocation, which C may not pass even to `memcpy` with length 0. Input bytes are borrowed for the call and copied where kept (`quire_open`), so the caller may free them at once.
  - **Arguments:** NULL handles, outputs or data with a non-zero length are `invalid-argument` errors, not crashes. Pages are 1-based, as in the JS API. Strings are NUL-terminated UTF-8. Text output is UTF-8 and not NUL-terminated.
  - **Option structs** (`QuireSaveOptions`, `QuireRenderOptions`) start with `struct_size`, set by their `_init` function. The engine starts from its defaults and copies in only the caller's `struct_size` bytes, so a caller built against an older header keeps the defaults for fields added later. Structs only grow at the end, and a new field starts at or past the old size, so an older caller's trailing padding is never read as a field. NULL means all defaults.
  - **Panics:** every call runs under `catch_unwind`; a panic (none should happen, D14) becomes `QUIRE_STATUS_INTERNAL`. The crate denies `unwrap`, `expect`, indexing and `panic` as the core does, and every `unsafe` block carries a safety comment (`undocumented_unsafe_blocks`).
- **Functions (22):**
  - **Library:** `quire_version`, `quire_last_error_code`, `quire_last_error_message`, `quire_buffer_free`.
  - **Fonts:** `quire_register_font(slot, data, len)` and `quire_clear_fonts`, process-wide (a `Mutex`), as `registerFont` is per WASM instance. The static always holds one set, cloned for each render: render caches are keyed on the set's identity (D74), so making a fresh empty set per render would empty every cache. Without them, text in fonts that aren't embedded isn't drawn (#116); the font files ship in the `quire-fonts` packages, not in the library.
  - **Documents:** `quire_open(data, len, password, &doc)` (PDF, CBZ, CBT or an image, detected as `formats::open` does, D145), `quire_create`, `quire_free`, `quire_page_count`, `quire_page_size` (displayed size in points, `PageInfo::width`/`height`), `quire_warnings_json` (the JS `warnings` array as JSON, inherited through merges as D17 does).
  - **Pages:** `quire_rotate_pages`, `quire_delete_pages`, `quire_reorder_pages`, each with a page list.
  - **Merge:** `quire_merge(docs, count, bookmarks, &out)`, every page of each input (D16, D58). Inputs are unchanged.
  - **Save:** `quire_save(doc, opts, &buf)`. Options: `compress_level` (0 off, 1–9: D22's lossless compression at that zlib level), `classic_xref` (a classic table and no object streams; otherwise object streams are written whatever the compression), `image_quality` (0 off, 1–100), `max_dpi` (default 150, 0 keeps resolution), `grayscale_images` (needs `image_quality`), `grayscale_content`, `clean`, `subset_fonts` (needs `compress_level`, as the core subsets only when compressing), `incremental`. An option that would silently do nothing is an `invalid-argument` error. Defaults are `SaveOptions::default()`: a full rewrite with nothing compressed.
  - **Render:** `quire_render_page` into a `QuirePixmap` (pixels, width, height, stride, channels) and `quire_render_page_png`. Options: `scale` (checked by the engine only when it applies), `dpi`, `width`/`height` to fit, `format` (`QUIRE_PIXELS_RGBA`, `_RGB`, `_GRAY`, `_GRAY_ALPHA`, plain integers so a bad value from C is an error rather than an invalid Rust enum), `background`, `transparent`, `annotations`. The handle keeps the render cache between pages.
  - **Text:** `quire_page_text`, plain text in reading order with the default `TextOptions`.
- **Not in this slice** (each a later slice on the same conventions): open options (strict, limits, format), page selections in merge, insertion and copying, metadata, outline, links, labels, attachments, annotations and forms, flatten, redact, drawing and text writing, signatures, encryption on save, target size (D141), `saveAsync`'s parallel image work, structured text and search, JPEG output, CID maps (D107), and the object API (D143).
- **Size:** the release `libquire.so` (x86-64 Linux) is 4,532,216 bytes, 3,806,056 stripped, exporting only the 22 `quire_*` symbols; `libquire.a` is 34.7 MB before linking. No size gate: D130's limit is about the WASM download.
- **Checks:**
  - **Rust (`src/tests.rs`, 16 tests):** open, count, size and text; errors with their status, code and message, NULL arguments, 1-based pages, cleared outputs; passwords; edits saved and reopened; option validation, NULL options and a too-small `struct_size`; an older, smaller options struct keeping later defaults; render to pixels and PNG; font slot checks; merge with inherited warnings; create and NULL frees; empty results as NULL buffers; an output cleared when its partner is NULL; a fit width with an unused `scale` of 0; the render cache kept from a page with an embedded font through a blank page, with no fonts registered and another font set alive (read from `RenderCache`'s `Debug` count; it fails 3 of 3 runs with a fresh empty set per render); a compile-time check that a handle is `Send`.
  - **C (`tests/c/smoke.c`, `scripts/ffi-test.sh`):** the header is current and compiles as C99 with `-Wall -Wextra -Wpedantic -Werror` and as C++11; the smoke test opens, edits, saves with options, reopens, renders, merges, reads warnings, and checks errors and passwords. It runs linked statically under AddressSanitizer, LeakSanitizer and UBSan, then against the shared library. In `ci.yml`'s rust job and `scripts/ci-local.sh rust`.

## D149 — Python package over the C ABI (#146)
Decided 2026-12-04, at the owner's request: #146 next, on a branch stacked on D148's. D3 and D11 planned native Python bindings in `crates/python`. This amends the plan: a pure-Python package in `python/` that calls `libquire` (D148) through `ctypes`, rather than a PyO3 extension.
- **Why ctypes over libquire, not PyO3:**
  - **One native surface:** each C ABI slice reaches Python with a thin wrapper and no second binding to keep in step. A PyO3 extension would bind `quire-pdf` again, with its own conversions, errors and threading rules, beside D148's.
  - **The C ABI is tested twice:** the Python tests drive `libquire`'s exported functions, as any C caller would.
  - **No build step for the package:** no Rust toolchain, maturin or per-Python-version builds. One `libquire` per platform serves every Python 3.9+, since ctypes depends on no Python ABI.
  - **Cost:** measured on x86-64 Linux with a release build, a bare ctypes call takes 0.48 µs and `page_count` through the wrapper (lock included) 0.81 µs, against 22 ms to render a Letter page to PNG at 72 dpi. Results are copied out of engine buffers once into `bytes`. PyO3 could hand out buffers without the copy; a later slice can add a zero-copy render if profiles ask for it.
  - **Rejected for now: PyO3.** Revisit if the Python API needs things the C ABI shouldn't carry, such as Python callbacks inside the engine.
- **Layout:** `python/quire/__init__.py` (the API), `python/quire/_lib.py` (`ctypes` declarations), `python/tests/`, and `python/pyproject.toml` (setuptools; package data includes the library). The version is `python/quire/_version.py`, bumped with the workspace by `scripts/version.mjs`.
- **Finding the library:** `QUIRE_LIBRARY`, else a copy next to the package (as a wheel will ship it), else the system search path. Loading checks the option structs' sizes against the library's own (their `_init` functions write the library's `sizeof`) and fails with an `ImportError` on a mismatch. A test checks that every function in `quire.h` is declared in `_lib.FUNCTIONS` and nothing else is.
- **API** (Pythonic names over D148's 22 functions):
  - `quire.open(path_or_bytes, password=None)`, `Document.create()`, `quire.merge(docs, bookmarks=False)`, `quire.version()`, `quire.register_font(slot, data)`, `quire.clear_fonts()`.
  - `Document`: `page_count` and `len()`, `page_size(page)`, `warnings` (a list of dicts, from the JSON), `text(page)`, `rotate(pages, degrees)`, `delete_pages(pages)`, `reorder(order)`, `save(**options)` returning `bytes` (keyword options named as in `QuireSaveOptions`), `render(page, **options)` returning a frozen `Pixmap` (`width`, `height`, `stride`, `channels`, `format`, `samples`), and `render_png(page, **options)`.
  - Errors raise `QuireError` with `status` (the C status name), `code` (the JS API's code, D17) and `message`. Values the C struct can't hold (a page or level out of range) and unknown formats raise `QuireError` with `invalid-argument` before the call.
  - Lifetime: `close()` (repeatable), `with` blocks, and `__del__` for documents dropped without one. A closed document raises `ValueError`.
- **Threads:** ctypes releases the GIL during each call, so different documents work in parallel. One document is used by one thread at a time (D148's contract), so each `Document` holds a lock around its calls, and `merge` takes its inputs' locks once each, in a fixed order. Without the lock, 8 threads rendering one document failed 701 of 1,600 calls: the render cache's `RefCell` caught the overlap as a panic, which D148's boundary turned into `internal`.
- **Not in this slice:** wheels with `libquire` inside, built per platform in CI and published (to GitHub Packages, as the npm package is, or a private index), and everything D148 leaves for later slices. New C functions are added to `_lib.FUNCTIONS` and wrapped in `Document`.
- **Checks:** `scripts/python-test.sh` builds `libquire`, copies it into the package and runs `python/tests/test_quire.py` (15 tests): header and binding lists match; version; open from a path, bytes and a memoryview; errors with status, code and message; passwords; edits saved and reopened; save option checks; render to pixels, fitted, and PNG (size read from IHDR); embedded text drawn; font slot checks; merge with inherited warnings and repeated inputs; create, close twice, use after close, and garbage collection; empty text; 4 threads sharing one document (identical PNGs, no errors); 4 threads rendering 4 documents. In `ci.yml`'s rust job (pytest 9.1.1) and `scripts/ci-local.sh rust` (pytest in the `.tools` venv).
