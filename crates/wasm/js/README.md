# @sahil_fruitwala/quire-pdf

A PDF engine written from scratch in Rust and shipped as WebAssembly. Merge, split, edit, fill, sign, redact, compress, render and extract text, in Node and in the browser, with no native dependencies.

- Permissive licence (credit required unless waived), no copyleft code in the tree
- About 2.6 MiB of WASM (under 1 MB compressed)
- TypeScript types included, ESM only
- Needs WebAssembly SIMD: every current browser, and Node 16.4 or newer

```sh
npm install @sahil_fruitwala/quire-pdf
```

## Node

Nothing to initialise:

```js
import { readFile, writeFile } from "node:fs/promises";
import { Pdf } from "@sahil_fruitwala/quire-pdf";

const pdf = Pdf.open(await readFile("in.pdf"));
try {
  pdf.rotate([1], 90);                              // pages are 1-based here
  await writeFile("out.pdf", pdf.save({ compress: true }));
} finally {
  pdf.free();                                       // releases WASM memory
}
```

With TypeScript 5.2+ or a runtime that has `using`, write `using pdf = Pdf.open(bytes)` and skip `free()`.

## Browser and bundlers

Call `init()` once before anything else:

```js
import init, { Pdf } from "@sahil_fruitwala/quire-pdf";
import wasmUrl from "@sahil_fruitwala/quire-pdf/quire_bg.wasm?url"; // Vite syntax

await init(wasmUrl);                                // or await init()

const bytes = new Uint8Array(await file.arrayBuffer());
using pdf = Pdf.open(bytes);
const blob = new Blob([pdf.save({ compress: true })], { type: "application/pdf" });
```

Run it in a Web Worker for large files so the page stays responsive.

## Show pages while a file downloads

```js
import { PdfDownload } from "@sahil_fruitwala/quire-pdf";   // after init() in browsers

using download = await PdfDownload.open("/files/big.pdf");
const image = await download.renderPageImage(0, { width: 800 });
using pdf = await download.document();   // the rest, as an ordinary Pdf
```

Only the bytes a page needs are fetched when the server supports `Range` requests (cross-origin, it must also expose `Content-Range`). See the [guide](https://github.com/SahilFruitwala/quire/blob/master/docs/GUIDE.md#show-pages-while-a-file-downloads).

## Page numbers

| 1-based | 0-based |
|---|---|
| `rotate`, `deletePages`, `reorder`, `merge` and `renderCbz` page selections | `renderPage`, `pageText`, `pageInfo`, `drawText`, `redact`, `addAnnotation`, `links` |

## Common tasks

```js
// Merge, with a page selection from the second file
using merged = Pdf.merge([a, { pdf: b, pages: "2-4,9" }], { bookmarks: true });

// Merge without the tagging (structure tree): faster on tagged files, output not tagged
using untagged = Pdf.merge([a, b], { dropStructureTree: true });

// Extract pages 5-8 (there is no separate split call)
using part = Pdf.merge([{ pdf, pages: "5-8" }]);

// Fill a form, then make the values permanent
pdf.fill({ name: "Ada Lovelace", agree: true });
pdf.flatten();

// Undo and redo (opt-in): one step per call, or per edit()
pdf.enableUndo();
pdf.edit(() => { pdf.rotate([1], 90); pdf.deletePages([2]); });
pdf.undo();  pdf.redo();

// Compress: lossless, lossy, or to a size limit
pdf.save({ compress: true });
pdf.save({ compress: true, images: { quality: 75, maxDpi: 150 } });
pdf.save({ compress: true, stripHidden: true });   // also drop thumbnails and editors' data
const { bytes, fit } = pdf.saveToTarget(1_000_000);

// Text and search
const text = pdf.pageText(0);
const hits = pdf.search("annual report");          // [{ page, quads }]
pdf.search(/total \d+/i);  pdf.search("cafe", { ignoreAccents: true });   // a RegExp; "cafe" finds "Café"

// Images and fonts as files
for (const image of pdf.images()) { const { data, ext } = pdf.extractImage(image); }
for (const font of pdf.fonts()) if (font.format) { const { data, ext } = pdf.extractFont(font); }

// Tables and Markdown
const tables = pdf.pageTables(0);                  // [{ rows, cells, bbox, … }]
const md = pdf.pageMarkdown(0);

// Render the first page
const { width, height, data } = pdf.renderPage(0, { scale: 2 });   // RGBA pixels
const jpg = pdf.renderPageImage(0, { type: "jpeg", width: 300 });  // jpg.data
const pam = pdf.renderPageImage(0, { type: "pam" });               // uncompressed; also "pnm"
const cbz = pdf.renderCbz({ dpi: 150 });                           // every page as a comic book archive

// Images to PDF, or a picture's size before placing it (EXIF orientation applied)
const { width, height } = imageInfo(jpegBytes);
using album = Pdf.fromImages([jpegBytes, pngBytes], { pageSize: "a4", margin: 36 });

// Passwords
using locked = Pdf.open(bytes, { password: "secret" });
locked.save({ encrypt: { userPassword: "new-secret" } });   // saves are decrypted unless you ask

// Remove content for good (not just cover it)
pdf.redact(0, [[72, 100, 300, 130]]);
```

PNM and PAM are uncompressed image files that command-line image tools read directly. PNM has no transparency, and PAM keeps it. A CBZ holds one PNG or JPEG (`type: "jpeg"`) a page and records each image's resolution, so its pages open at their original size. The default `scale` of 1 is 72 dpi, so give `dpi` for a readable archive.

## Errors

Failures throw `QuireError` with a stable `code` (`syntax`, `xref`, `password`, `encrypted`, `unsupported`, `invalid-argument`, `limit:*`, …). Problems Quire repaired are listed in `pdf.warnings`; `Pdf.open(bytes, { strict: true })` makes them errors.

## Optional extras

JBIG2, JPEG 2000 and WebP images need [`@sahil_fruitwala/quire-pdf-codecs`](https://www.npmjs.com/package/@sahil_fruitwala/quire-pdf-codecs), at the same version as this package:

```js
import { registerCodecs } from "@sahil_fruitwala/quire-pdf";
import { loadCodecs } from "@sahil_fruitwala/quire-pdf-codecs";
registerCodecs(await loadCodecs());
```

The same package verifies signatures, from a WASM file of its own: `loadSignatures` from `@sahil_fruitwala/quire-pdf-codecs/signatures` resolves to `{ verifySignatures }`. It makes and reads barcodes too, with `loadBarcodes` from `./barcodes`, and converts PDF to Word, with `loadWord` from `./word` (see [its README](https://www.npmjs.com/package/@sahil_fruitwala/quire-pdf-codecs)).

Register before `Pdf.open` if you redact: without the module, `redact` removes a JBIG2 or JPEG 2000 image under a rect whole instead of painting the pixels under it.

Writing Arabic, Hebrew, Indic or Thai text with `drawText` or `Drawing.text` needs the shaper, a second module of the same package. Without it such text is written unshaped, left to right:

```js
import { registerShaper } from "@sahil_fruitwala/quire-pdf";
import { loadShaper } from "@sahil_fruitwala/quire-pdf-codecs/shaping";
registerShaper(await loadShaper());
```

Some TrueType fonts (DFKaiShu, MingLiU and such) are only drawn right with their instructions run, by a third module of the package: `registerFontInstructions(await loadFontInstructions())`, with `loadFontInstructions` from `@sahil_fruitwala/quire-pdf-codecs/instructions`.

When rendering, text in fonts a PDF doesn't embed is skipped until there is a substitute. `loadMissingFonts` fetches only the ones a page needs, Chinese, Japanese and Korean included:

```js
let image;
do image = pdf.renderPageImage(0);
while (await pdf.loadMissingFonts("cdn"));   // from the public CDN jsDelivr
```

To serve them yourself, pass `loadFonts` from [`quire-pdf-fonts`](https://www.npmjs.com/package/@sahil_fruitwala/quire-pdf-fonts) and [`quire-pdf-fonts-cjk`](https://www.npmjs.com/package/@sahil_fruitwala/quire-pdf-fonts-cjk) instead: `pdf.loadMissingFonts([loadFonts, loadCjkFonts])`. `RenderPool.open` takes either as `loadFonts`, and `registerFont` adds your own.

## More

- [Usage guide](https://github.com/SahilFruitwala/quire/blob/master/docs/GUIDE.md): every task in detail
- [API types](https://github.com/SahilFruitwala/quire/blob/master/crates/wasm/js/api.d.ts)
- [Benchmarks against MuPDF](https://quire.simplystupidapps.com/)
- [Source and issues](https://github.com/SahilFruitwala/quire)

## Licence

Quire Attribution License (see `LICENSE`). Third-party notices ship in the package.
