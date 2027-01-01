# Quire

A from-scratch PDF engine written in Rust and shipped to JavaScript and TypeScript as WebAssembly. It parses, edits, signs, compresses and renders PDFs in Node and in the browser, with no native dependencies and no copyleft code anywhere in the tree.

- **Small:** the WASM binary stays under a hard 2.625 MiB gate (`scripts/build-wasm.sh` fails above it).
- **Safe on hostile input:** every parse runs under resource limits, malformed files produce typed errors or warnings, and the engine is fuzzed.
- **Permissive-only:** the dependency tree is gated to permissive licences (`cargo deny`), and the engine is written clean-room (`docs/CLEAN_ROOM.md`).
- **Needs WebAssembly SIMD:** every current browser has it (Chrome and Firefox since 2021, Safari since 16.4), as does Node since 16.4; older ones can't load the package (D158).
- **Semver:** the JS API follows semver (D44). Releases are tagged `vX.Y.Z` and published to npm as `@sahil_fruitwala/quire-pdf`.

## What it does

| Area | Capabilities |
|---|---|
| Formats | Opens PDF, comic book archives (CBZ, CBT) and images (JPEG, PNG, BMP, GIF, TIFF, and WebP with the optional codecs module) as documents, one page per image, which render, extract and save as PDF |
| Structure | Merge (keeps outlines, named destinations, links, forms, attachments, tagging), split and extract (via `merge` with page selections), rotate, delete and reorder pages, insert blank pages, copy pages in from another document or within one, set page boxes, resize pages with their content, N-up |
| Writing | Images → PDF (JPEG, PNG, BMP, GIF, TIFF, WebP), place images, write text (standard fonts, or embedded TrueType and OpenType fonts subset to the glyphs used; Latin, Greek, Cyrillic, CJK, and Arabic, Hebrew, Indic and Thai with the shaper), draw paths, images and text with clipping and transparency, on existing or new pages, create, fill and reset form fields, add, list, edit and delete annotations, list, add and delete links, list, extract, add and remove attachments, flatten, digital signatures (PAdES B-B and B-T, with Web Crypto signers) |
| Verification | Check signatures: whether the signed bytes are intact, what changed afterwards, and whether the signer chains to a root you supply (revocation isn't checked); in JavaScript with the optional `@sahil_fruitwala/quire-pdf-codecs/signatures`, and in Rust, C and Python |
| Word documents | Convert PDF to `.docx` with paragraphs, headings, lists, tables, columns, headers, footers, links and pictures, or with each page as it looks; in JavaScript with the optional `@sahil_fruitwala/quire-pdf-codecs/word`, and in Rust, C, Python and the command line. Scanned pages need OCR first |
| Barcodes | Make 13 kinds as vector drawings (QR, Data Matrix, Aztec, PDF417, Code 128, EAN and others) and find 18 kinds on pages and in images, several to a page; in JavaScript with the optional `@sahil_fruitwala/quire-pdf-codecs/barcodes`, and in Rust, C and Python |
| Optimise | Lossless and lossy compression, object streams, incremental or full save, parallel `saveAsync` |
| Security | Open encrypted documents (RC4, AES-128, AES-256), encrypt on save (AES-256 or AES-128, with permissions), true redaction that removes the underlying content |
| Undo | Opt-in undo and redo of edits, one step per editing call, with several calls groupable into one |
| Metadata | Read and write `/Info` and XMP, edit the outline (bookmarks) as a tree, read and set page labels |
| Extraction | List a document's images and fonts, and extract them as files (`images`, `extractImage`, `fonts`, `extractFont`) |
| Rendering | `renderPage` draws text, paths, shading, images and inline images, transparency and annotations to RGBA/RGB/gray pixels, or `renderPageImage` to a PNG, JPEG, PNM or PAM file; `renderCbz` writes pages as a comic book archive (CBZ), `renderPageSvg` writes a page as SVG, and `Pdf.pagesToPdf` redraws pages as a new PDF of plain drawing commands (experimental) |
| Text | `pageText` extracts a page's text in reading order, as plain text or HTML; `textPage` gives blocks, lines and spans with fonts, sizes, colours and boxes, and optionally every character's quad; `search` finds text, a regular expression, or text ignoring accents, and returns its quads; `pageTables` returns a page's tables and `pageMarkdown` writes the page as Markdown. CJK fonts without `/ToUnicode` need Adobe's CMaps from the optional `@sahil_fruitwala/quire-pdf-cmaps` (`registerCidMaps`, D107, D269) |
| OCR | Read the text on scanned pages, in English or any language with a Tesseract model, and add it as invisible text that can be selected and searched, turning and straightening pages as needed; in JavaScript with the optional `@sahil_fruitwala/quire-pdf-ocr` |

**Docs:** [`docs/GUIDE.md`](docs/GUIDE.md) is the usage guide (setup, recipes, errors, performance). The typed reference is `crates/wasm/js/api.d.ts`.

Design decisions are recorded in `docs/DECISIONS.md` and terms in `docs/GLOSSARY.md`.

## Packages

| Package | For | Get it | Docs |
|---|---|---|---|
| `@sahil_fruitwala/quire-pdf` | JavaScript and TypeScript, Node and browsers | [npm](https://www.npmjs.com/package/@sahil_fruitwala/quire-pdf) | [README](crates/wasm/js/README.md), [guide](docs/GUIDE.md) |
| `@sahil_fruitwala/quire-pdf-codecs` | JBIG2, JPEG 2000 and WebP images; text shaping (`/shaping`); TrueType instructions for fonts such as DFKaiShu and MingLiU (`/instructions`); signature verification (`/signatures`); barcodes (`/barcodes`); PDF to Word (`/word`) | [npm](https://www.npmjs.com/package/@sahil_fruitwala/quire-pdf-codecs) | [README](crates/codecs/js/README.md) |
| `@sahil_fruitwala/quire-pdf-fonts`, `-fonts-cjk` | Substitute fonts for rendering | npm | [Latin](fonts/latin/README.md), [CJK](fonts/cjk/README.md) |
| `@sahil_fruitwala/quire-pdf-cmaps` | Text from CJK fonts without `/ToUnicode` | npm | [README](fonts/cmaps/README.md) |
| `@sahil_fruitwala/quire-pdf-ocr` | OCR: makes scanned pages searchable | npm | [README](ocr/README.md) |
| Python (`import quire`) | Python 3.9+ | PyPI: [`quire-pdf-engine`](https://pypi.org/project/quire-pdf-engine/) | [README](python/README.md) |
| `quire-pdf` | Rust | git dependency; not on crates.io | [README](crates/core/README.md) |
| `quire` | The command line, on macOS, Linux and Windows | [download](crates/cli/README.md#install) | [README](crates/cli/README.md) |
| `libquire` | C and anything with a C FFI | build from source | [README](crates/ffi/README.md) |

How it compares with MuPDF, measured: <https://quire.simplystupidapps.com/>

## Install

```sh
npm install @sahil_fruitwala/quire-pdf
```

## Quick start

```js
import { readFile, writeFile } from "node:fs/promises";
import { Pdf } from "@sahil_fruitwala/quire-pdf";

// Open, edit, save
const pdf = Pdf.open(await readFile("in.pdf"));
pdf.rotate([1], 90);
pdf.deletePages([3]);
pdf.fill({ name: "Ada Lovelace", agree: true });
await writeFile("out.pdf", pdf.save());

// Merge selected pages of several documents
const a = Pdf.open(await readFile("a.pdf"));
const b = Pdf.open(await readFile("b.pdf"));
const merged = Pdf.merge([a, { pdf: b, pages: [1, 2] }]);
await writeFile("merged.pdf", merged.save());

// Images to PDF
const album = Pdf.fromImages([await readFile("1.jpg"), await readFile("2.png")]);

// Render page 1 to pixels (render and text calls count pages from 0)
const { width, height, data } = pdf.renderPage(0, { scale: 2 });

// …or to a PNG / JPEG file
const thumb = pdf.renderPageImage(0, { type: "jpeg", width: 200, quality: 80 });

// …or every page into a comic book archive (CBZ), one PNG a page
const cbz = pdf.renderCbz({ dpi: 150 });

for (const doc of [pdf, a, b, merged, album]) doc.free();
```

In browsers, call `await init()` once first; see the [guide](docs/GUIDE.md#setup-node-and-browsers).

A viewer doesn't have to wait for the whole file: `PdfDownload.open(url)` renders and reads pages while a PDF [downloads](docs/GUIDE.md#show-pages-while-a-file-downloads), fetching only what they need from a server that supports `Range` requests.

`Pdf` implements `Disposable`, so `using pdf = Pdf.open(bytes)` frees it automatically. Errors are `QuireError` with a stable `code` (`syntax`, `xref`, `password`, `encrypted`, `limit:*`, …). Non-fatal problems are collected as warnings, and `strict: true` turns them into errors. See [`docs/GUIDE.md`](docs/GUIDE.md) for every task; the full API is typed in `crates/wasm/js/api.d.ts`.

## Layout

| Path | What |
|---|---|
| `crates/core` | `quire-pdf`, the engine |
| `crates/wasm` | `quire-pdf-wasm`, the npm binding (`@sahil_fruitwala/quire-pdf`); `js/` holds the hand-written entries |
| `crates/ffi` | `quire-ffi`, the C ABI (`libquire`, `include/quire.h`; D148) |
| `crates/cli` | `quire-cli`, the `quire` command-line tool (D295) |
| `python` | the `quire` Python package over the C ABI (D149) |
| `fonts` | optional substitute-font packages for rendering (`@sahil_fruitwala/quire-pdf-fonts`, `-cjk`; D66) |
| `fuzz` | `cargo fuzz` targets (nightly, outside the workspace) |
| `deny.toml` | license gate: permissive licences only |

## Rendering

`pdf.renderPage(page, opts)` draws a page to pixels (experimental, D62–D74). Vector paths, text, images, shadings, patterns, transparency (D78) and annotations' appearances (D91; `annotations: false` leaves them out) are drawn; ICC profiles are applied and unprofiled CMYK converts as in pdf.js (D71); optional content (`/OC`, layers) is applied with the document's default configuration (D95). `pdf.layers` lists the layers, the `layers` render option chooses them for one render, and `pdf.setDefaultLayers` saves a new default (D283). A `Pdf` keeps decoded images, fonts and glyphs between renders, so re-rendering is faster (D73, D74). `region: [x, y, width, height]` draws only that part of the page, with exactly the pixels of the whole page there (D174). A render may use 256 MiB for its pixels and layers; `maxBytes` raises or lowers that (D205). `pdf.renderPageView(page, opts)` returns the same pixels without copying them out of engine memory, valid until the next render of that `Pdf` (D159). `pdf.renderPageImage(page, { type, quality, ...opts })` returns the same page as a PNG (default, in the chosen `format`), JPEG, PNM or PAM file (D84, D294). PNM and PAM are uncompressed files that command-line image tools read directly; PNM has no transparency, and PAM keeps it. `pdf.renderCbz(opts)` renders pages into a CBZ with one PNG or JPEG a page. Each image records its resolution, so the pages open at their original size. The default `scale` of 1 is 72 dpi, so give `dpi` for a readable archive. `RenderPool.open(bytes, { workers })` renders pages of one document on workers that stay up, each with its own copy open, and yields each page as it finishes (D173). `pdf.renderPageSvg(page)` writes the page as an SVG document instead, and `Pdf.pagesToPdf(pdf, { pages })` redraws pages into a new PDF of plain paths, images and glyph shapes, with no fonts or other structure (D152). Fonts that a PDF doesn't embed need substitutes, which ship separately to keep the WASM small (D66):

```js
import { Pdf, registerFonts } from "@sahil_fruitwala/quire-pdf";
import { loadFonts } from "@sahil_fruitwala/quire-pdf-fonts";       // Latin, symbols
registerFonts(await loadFonts());                             // once per WASM instance
// CJK: registerFonts(await (await import("@sahil_fruitwala/quire-pdf-fonts-cjk")).loadFonts({ slots: ["cjk-japanese"] }));
```

The packages hold OFL fonts only: Liberation, Courier Prime, Noto. To match the original fonts more closely, register your own instead of them or ahead of them, for example system fonts, licensed Adobe fonts, or pdf.js's Foxit fonts. Accepted formats are `.ttf`, `.otf`, `.pfb`/`.pfa` and bare CFF. You decide whether each font's licence suits your product:

```js
registerFont("serif", await readFile("FoxitSerif.pfb"));       // tried before anything registered later
registerFont("mono", await readFile("/usr/share/fonts/…/cour.ttf"));
```

Slots: `sans`, `serif`, `mono` (each also `-bold`, `-italic`, `-bolditalic`), `symbol`, `dingbats`, `cjk-japanese`, `cjk-korean`, `cjk-simplified`, `cjk-traditional`. Several fonts in one slot are tried in the order registered.

## Command line

`crates/cli` builds `quire`, a command-line tool over the engine (D295): `info`, `text`, `search`, `render`, `merge`, `extract`, `split`, `delete`, `rotate`, `compress`, `encrypt`, `decrypt`, `redact`, `verify`, `fields`, `fill`, `from-images` and `repair`. Every release has [downloads](crates/cli/README.md#install) for macOS, Linux and Windows. See its [README](crates/cli/README.md).

```sh
quire merge a.pdf b.pdf:1-3 -o out.pdf
quire redact in.pdf --text "Ada Lovelace" -o out.pdf
```

## C

`crates/ffi` builds `libquire` (shared and static) with the header `crates/ffi/include/quire.h` (D148, D151, D152). It opens documents (with strict mode, limits and a format), edits, inserts and copies pages, merges page selections, saves, renders to pixels, PNG, JPEG, PNM, PAM or SVG, renders pages into a CBZ or redraws them as a new PDF, reads and writes metadata, the outline, links, page labels and attachments, lists and chooses layers, extracts text as plain text, HTML or structured JSON, with search (plain, by pattern or ignoring accents), finds tables and writes Markdown, converts to Word, extracts images and fonts, handles forms and annotations, makes and reads barcodes, checks signatures, undoes and redoes edits, redacts, and encrypts on save.

```c
#include "quire.h"

QuireDoc *doc = NULL;
if (quire_open(bytes, len, NULL, &doc) != QUIRE_STATUS_OK) {
  fprintf(stderr, "%s: %s\n", quire_last_error_code(), quire_last_error_message());
  return 1;
}
uint32_t first[] = {1};
quire_rotate_pages(doc, first, 1, 90);

QuireSaveOptions opts;
quire_save_options_init(&opts);
opts.compress_level = 6;
QuireBuffer out = {NULL, 0};
if (quire_save(doc, &opts, &out) == QUIRE_STATUS_OK) {
  fwrite(out.data, 1, out.len, stdout);
  quire_buffer_free(&out);
}
quire_free(doc);
```

Build with `cargo build --release -p quire-ffi`, then link `target/release/libquire.so` (or `libquire.a` plus `-lpthread -ldl -lm`). Pages are 1-based (in JSON results too), failed calls set a per-thread error code and message, and every buffer the engine returns is freed with `quire_buffer_free`. `scripts/ffi-test.sh` checks that the header is current and runs `crates/ffi/tests/c/smoke.c` under the sanitizers.

## Python

`python/` is the `quire` module (D149): Python over `libquire` through `ctypes`. `pip install quire-pdf-engine` gets a wheel with the library inside. Or build the library and point `QUIRE_LIBRARY` at it (see [`python/README.md`](python/README.md)):

```python
import quire  # QUIRE_LIBRARY=target/release/libquire.so

with quire.open("in.pdf") as doc:
    doc.rotate([1], 90)
    doc.delete_pages([3])
    open("out.pdf", "wb").write(doc.save(compress_level=6))
    png = doc.render_png(1, dpi=150)
    svg = doc.render_svg(1)
    cbz = doc.render_cbz(dpi=150)       # every page; also render_pnm, render_pam
    print(doc.text(1))

    doc.metadata = {**doc.metadata, "title": "Report"}
    doc.outline = [{"title": "Intro", "page": 1}, {"title": "Results", "page": 2}]
    hits = doc.search("total")          # [{"page": 2, "quads": [...]}]

# Pages 1-3 of one document, then all of another, with a bookmark each.
merged = quire.merge([{"doc": first, "pages": "1-3"}, second], bookmarks=True)
```

Errors raise `quire.QuireError` with the JS API's `code`. Calls release the GIL, so separate documents render in parallel threads; each document serialises its own calls. `scripts/python-test.sh` builds the library and runs the tests.

## Development

```sh
cargo test                      # unit tests
cargo clippy --workspace -- -D warnings
cargo deny check                # license / ban / advisory gate
./scripts/build-wasm.sh         # builds crates/wasm/pkg, fails above 2.625 MiB
./scripts/ffi-test.sh           # C ABI: header current, C smoke test (--update regenerates quire.h)
./scripts/python-test.sh        # Python package tests (needs pytest)
./scripts/build-cli.sh          # the command-line tool as a download, in dist/ (--macos: both Mac ones, from Linux)
python3 scripts/build-fonts.py  # builds the font packages into target/fonts (needs fonttools, dpkg-deb); the Publish fonts workflow publishes them
node scripts/smoke.mjs          # Node calls into the built package
(cd tests/harness && node content.mjs)   # content rewriter gate: pdf.js text + pixels (D46)
(cd tests/harness && node outline.mjs)   # outline gate: read and edit vs pdf.js (D60)
(cd tests/harness && node glyphs.mjs)    # glyph geometry gate: positions vs pdf.js (D47)
(cd tests/harness && node text.mjs)      # text extraction gate: characters and words vs pdf.js (D98)
(cd fuzz && cargo fuzz run parse_object -- -max_total_time=60)
(cd fuzz && cargo fuzz run xref ../tests/corpus/generated -- -max_total_time=60)
python3 scripts/gen-corpus.py   # regenerate tests/corpus/generated (needs qpdf)
python3 scripts/gen-std14.py <afm-dir>   # regenerate standard-14 metrics (needs fonttools)
cargo run --release -p quire-pdf --example xref_dump -- f.pdf   # diff with qpdf --show-xref
```

Tools: Rust 1.99.1 with `wasm32-unknown-unknown` (pinned in `rust-toolchain.toml`), nightly for fuzzing, `wasm-bindgen-cli` 0.2.130 (must match the crate pin), Binaryen `wasm-opt`, `cargo-deny`, `cargo-fuzz`, `cbindgen` 0.29.2 and a C compiler for the C ABI.

## Licence

Licensed under the Quire Attribution License ([`LICENSE`](LICENSE)): use, modify and distribute as you like, provided you give credit (keep the copyright notice), unless Sahil Fruitwala has given you permission to omit it. Third-party code and data keep their own licences; see [`THIRD_PARTY_NOTICES`](THIRD_PARTY_NOTICES). The optional font packages are OFL-1.1 and the CMap package is BSD-3-Clause.

This software is provided as is, with no warranty. Like any codec or crypto library it may implement techniques covered by third-party patents.

### Contribution

See [`CONTRIBUTING.md`](CONTRIBUTING.md) (it includes the clean-room rule) and report vulnerabilities privately as described in [`SECURITY.md`](SECURITY.md). Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in Quire by you is licensed under the same terms, without any additional terms or conditions.
