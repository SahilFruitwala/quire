# Using `@sahil_fruitwala/quire-pdf`

A task-oriented guide to the JavaScript / TypeScript package. The complete, typed reference is [`crates/wasm/js/api.d.ts`](../crates/wasm/js/api.d.ts); your editor shows it as you type. Design rationale lives in [`DECISIONS.md`](DECISIONS.md).

- [Install](#install)
- [Setup: Node and browsers](#setup-node-and-browsers)
- [Core concepts](#core-concepts)
- [Recipes](#recipes)
  - [Open and save](#open-and-save) · [Show pages while a file downloads](#show-pages-while-a-file-downloads) · [Page operations](#page-operations) · [Merge, split, extract](#merge-split-extract) · [Images to PDF](#images-to-pdf) · [Comic books and images](#comic-books-and-images) · [Compress](#compress) · [Forms](#forms) · [Annotations](#annotations) · [Place images](#place-images) · [Write text](#write-text) · [Draw](#draw) · [Barcodes](#barcodes) · [Redact](#redact) · [Sign](#sign) · [Verify signatures](#verify-signatures) · [Metadata and outline](#metadata-and-outline) · [Links](#links) · [Page labels](#page-labels) · [Attachments](#attachments) · [Encrypted files](#encrypted-files) · [Render](#render) · [Layers](#layers) · [Text](#text) · [Tables and Markdown](#tables-and-markdown) · [Word documents](#word-documents) · [Objects](#objects-low-level)
- [Errors, warnings and limits](#errors-warnings-and-limits)
- [Performance](#performance)
- [Gotchas](#gotchas)

## Install

```sh
npm install @sahil_fruitwala/quire-pdf
# optional image decoders: JBIG2 and JPEG 2000 (see "Render"), WebP (see "Comic books and images");
# also signature verification (see "Verify signatures")
npm install @sahil_fruitwala/quire-pdf-codecs
```

The package is ESM only and ships its own types. There are no native dependencies.

Three more optional packages hold data: the substitute fonts for rendering ([`quire-pdf-fonts`](../fonts/latin/README.md), [`-fonts-cjk`](../fonts/cjk/README.md); see [Render](#render)) and the CID maps for CJK text ([`quire-pdf-cmaps`](../fonts/cmaps/README.md); see [Text](#text)).

[`quire-pdf-ocr`](../ocr/README.md) reads scanned pages; see [OCR](#ocr).

Using another language? See the READMEs for [Python](../python/README.md), [Rust](../crates/core/README.md) and [C](../crates/ffi/README.md), or the [command-line tool](../crates/cli/README.md).

## Setup: Node and browsers

The core module uses WebAssembly SIMD (D158), as does the codecs module (D170). Every current browser has it (Chrome and Firefox since 2021, Safari since 16.4), as does Node since 16.4. Where it is missing, the modules fail to load.

**Node** loads the WASM synchronously, so there is nothing to initialise:

```js
import { Pdf } from "@sahil_fruitwala/quire-pdf";
```

**Browsers and bundlers** must initialise once before any other call. `init()` is idempotent, so calling it from several places is fine:

```js
import init, { Pdf } from "@sahil_fruitwala/quire-pdf";
import wasmUrl from "@sahil_fruitwala/quire-pdf/quire_bg.wasm?url"; // Vite; use your bundler's asset syntax

await init(wasmUrl);   // or await init() to let the package locate the file
const pdf = Pdf.open(bytes);
```

Calling the API before `init()` throws `QuireError` with code `not-initialized`.

## Core concepts

**`Pdf` is a handle into WASM memory.** Free it when done, either explicitly or with `using` (TypeScript 5.2+ / modern runtimes):

```js
using pdf = Pdf.open(bytes);          // freed at end of scope
// or
const pdf = Pdf.open(bytes); try { /* … */ } finally { pdf.free(); }
```

Using a `Pdf` after `free()` throws code `freed`.

**Input is bytes.** `Uint8Array` or `ArrayBuffer`. Quire does no file or network I/O; you read and write the bytes (`fs`, `fetch`, `File.arrayBuffer()`, …). `looksLikePdf(bytes)` is a cheap header check.

**Pdf objects are mutable.** Edit methods change the document in place; `save()` serialises it. `sign()` is the exception: it returns a new file and leaves the `Pdf` unchanged.

**Page numbers differ by method.** This is the most common source of off-by-one bugs:

| Convention | Methods |
|---|---|
| **1-based** (`PageSelection`: `"1-3,7"` or `[1, 2, 3, 7]`) | `rotate`, `deletePages`, `reorder`, and `pages` in `merge` and `renderCbz` |
| **0-based** (single index) | `renderPage`, `pageInfo`, `pageTables`, `pageMarkdown`, `placeImage`, `drawText`, `draw`, `redact`, `addAnnotation`, `links`, `addLink`, `deleteLink`, `sign({ page })`, and the `page` of outline items, links and destinations |

**Coordinates.** `redact`, `placeImage`, `drawText` and `draw` use *displayed-page* coordinates: points, origin top-left, y down, after rotation (like a pdf.js viewport at scale 1). `addAnnotation`, `links` and `addLink` use *PDF user space*: origin bottom-left of the media box, before rotation. `sign({ rect })` is in points (see `api.d.ts`). Use `pdf.pageInfo(i)` to get boxes, rotation and displayed size.

## Recipes

### Open and save

```js
import { readFile, writeFile } from "node:fs/promises";
import { Pdf } from "@sahil_fruitwala/quire-pdf";

using pdf = Pdf.open(await readFile("in.pdf"));
console.log(pdf.pageCount, pdf.warnings);
await writeFile("out.pdf", pdf.save());
```

`save(opts)` options:

| Option | Meaning |
|---|---|
| `xref: "stream" \| "classic"` | Cross-reference format. Default is a stream with object streams (PDF 1.5+); `"classic"` for old readers |
| `compress` | Lossless recompression and duplicate-object merging |
| `subsetFonts` | With `compress`: subset embedded TrueType fonts |
| `images` | Lossy image recompression (see [Compress](#compress)) |
| `trimVectors` | Round page content numbers to what can be seen (see [Compress](#compress)) |
| `clean` | Sanitize and combine page content, and drop resources nothing draws (see [Compress](#compress)) |
| `grayscaleContent` | Turn text, vector, shading and annotation colours gray (see [Compress](#compress)) |
| `grayscale` | `grayscaleContent` plus `images: { grayscale: true }`: the whole document in gray |
| `stripHidden` | Leave out editor data and previews nothing shows: `/PieceInfo` of the catalog and pages, page thumbnails, and `/Metadata`, `/PieceInfo`, `/Alternates` and `/OPI` of images and form XObjects. The document's own XMP metadata stays |
| `incremental` | Append changes and keep the original bytes (keeps existing signatures valid). Cannot combine with `compress`, `images`, `trimVectors`, `clean`, `grayscaleContent`, `grayscale` or `stripHidden` |

To write without building the whole file in memory, use `saveTo` with a synchronous sink; it returns the size:

```js
import { openSync, writeSync, closeSync } from "node:fs";
const fd = openSync("out.pdf", "w");
pdf.saveTo({ write: (chunk) => writeSync(fd, chunk) });
closeSync(fd);
```

Chunks are views into engine memory and are valid only during the `write` call; copy them if you keep them.

### Show pages while a file downloads

`PdfDownload` reads pages of a PDF before all of it has arrived, for a viewer of large or remote files.

```js
import { PdfDownload } from "@sahil_fruitwala/quire-pdf";   // browsers: `await init()` first

using download = await PdfDownload.open("https://example.com/big.pdf", {
  onProgress: ({ loaded, total }) => console.log(loaded, total),
});
const count = await download.pageCount();
const image = await download.renderPageImage(0, { width: 800 });
const text = await download.pageText(0);

using pdf = await download.document();   // fetches the rest: links, search, edits, save
```

The source is a URL, or `{ size, read(start, end, signal) }` for anything else that can give a part of a file (`end` is not included). A `Response` is not accepted. The options are `Pdf.open`'s (`password`, `strict`, `limits`, `format`), `headers`, `credentials` and `fetch` for URLs, `signal` (aborts everything) and `onProgress`.

**What the server needs.** Support for `Range` requests. Cross-origin, it must also send `Access-Control-Expose-Headers: Content-Range`. A change of `ETag` or `Last-Modified` part way is reported only where the headers are visible; a change of length always is. Without ranges (`download.ranges` is false) the file is read as it streams in: a linearized ("fast web view") file shows its first page early, and every other page waits for the end. Without a `Content-Length`, or with a `Content-Encoding`, so does the first.

**What can be read early.** Only `pageCount`, `pageInfo`, `renderPage`, `renderPageImage`, `pageText`, `textPage` and `loadMissingFonts`, with the same results as `Pdf.open` on the whole file. For everything else, `await download.document()`: it fetches what is left and resolves to an ordinary `Pdf`, the same promise every time. That `Pdf` is yours to free. The page methods read from it afterwards, so they throw `freed` once you have freed it; `download.free()` does not free it.

Until the whole file is here, pages are counted as the file itself states. A damaged file usually shows only once it has all arrived and been repaired, and can then have other pages than it stated. CBZ, CBT and image files always wait for the end.

A request that fails rejects the reads waiting for it with code `download`, and the next call tries again. A stream that fails, when there are no ranges, fails every later call. In Rust, the same engine support is `Document::open_partial`, with `supply`, `prepare_page` and `take_missing`.

### Page operations

```js
pdf.rotate("1-2", 90);        // clockwise, added to current rotation; negative = counter-clockwise
pdf.deletePages([3, 5]);      // at least one page must remain
pdf.reorder("3-1");           // must name every page exactly once: also [3, 1, 2]
const info = pdf.pageInfo(0); // { mediaBox, cropBox, rotate, width, height, userUnit, … }

pdf.insertBlankPage(1, { width: 595, height: 842 }); // becomes page 1; without a size, it copies the neighbour's
pdf.insertPages(pdf.pageCount + 1, other);           // all of another Pdf's pages at the end
pdf.insertPages(2, other, "3-4");                    // its pages 3-4 as pages 2-3
pdf.insertPages(1, pdf, [5]);                        // duplicate page 5 as the new page 1
```

Reordering keeps page identity, so outline entries, links, named destinations and form widgets still point at the right pages.

```js
pdf.setPageBox("1-3", "crop", [36, 36, 576, 756]); // default user space, as pageInfo reports; null removes
pdf.resizePages("1-3", { width: 595, height: 842 }); // as shown; content scaled to fit and centred
pdf.resizePages([4], { scale: 0.5 });
using sheets = Pdf.impose(pdf, { cols: 2, rows: 2, width: 842, height: 595, margin: 18, gap: 9 }); // 4-up on A4 landscape
```

`resizePages` moves annotations and the bleed, trim and art boxes with the content, drops the crop box and folds `/UserUnit` into the new size; destinations keep their old coordinates. `Pdf.impose` returns a new Pdf with each page drawn as a form XObject in its cell, scaled to fit as shown; outline entries and links lead to the sheet, and annotations, form fields and tagging aren't carried (`dropped-annotations` counts the annotations).

`insertPages` copies pages, not documents: content, fonts and images come over once per call, and each copy gets its own annotations. The other document's outline, named destinations, attachments and tagging stay behind. Links to pages you didn't copy and form widgets are left out, with a warning (use `Pdf.merge` to combine forms). Duplicating pages within one Pdf shares their content instead of copying it.

### Merge, split, extract

There is no separate split API; `merge` with a page selection does all three.

```js
// Merge whole files, or parts of them, in order
using a = Pdf.open(await readFile("a.pdf"));
using b = Pdf.open(await readFile("b.pdf"));
using out = Pdf.merge([a, { pdf: b, pages: "2-4,9", title: "Appendix" }], { bookmarks: true });
await writeFile("merged.pdf", out.save());

// Extract pages 5-8
using one = Pdf.open(bytes);
using part = Pdf.merge([{ pdf: one, pages: "5-8" }]);

// Split into one file per page
for (let p = 1; p <= one.pageCount; p++) {
  using single = Pdf.merge([{ pdf: one, pages: [p] }]);
  await writeFile(`page-${p}.pdf`, single.save());
}
```

What survives a merge: outlines, named destinations and internal links (re-pointed at the copied pages; those whose page was dropped are removed with a warning), form fields with a widget on a kept page, attachments, and the tagging structure. Clashing field or attachment names are renamed `name_2`, `name_3`, … Signed signature fields are kept empty, since merging invalidates signatures. Document JavaScript and XFA data are dropped. Each of these emits a notice in `warnings`. `bookmarks: true` adds one top-level outline item per input. `dropStructureTree: true` leaves the tagging out, as if every input were untagged: the output has no `/StructTreeRoot` and no structure keys on pages, annotations or XObjects (marked content in the pages stays). It is faster on tagged files and the output is smaller, but it is no longer tagged, and no notice is issued. The default keeps the tree.

One-shot form that opens, merges, saves and frees for you:

```js
import { merge } from "@sahil_fruitwala/quire-pdf";
const { bytes, warnings } = merge([
  await readFile("a.pdf"),
  { data: await readFile("b.pdf"), pages: "1-2", password: "secret" },
]);
```

After a split or extraction, add `compress: true, subsetFonts: true` to `save()` to drop what the removed pages used.

### Comic books and images

`Pdf.open` also opens comic book archives and images (#143, D145). It tells the format from the bytes: anything with `%PDF-` in its first 1024 bytes is a PDF, a ZIP is a CBZ, a TAR is a CBT, and JPEG, PNG, BMP, GIF, TIFF and WebP files are images. `detectFormat(bytes)` says which it will use, and `format` forces one.

```js
import { Pdf, detectFormat } from "@sahil_fruitwala/quire-pdf";

using comic = Pdf.open(await readFile("vol1.cbz"));    // a page per image
using scan = Pdf.open(await readFile("fax.tif"));      // a page per TIFF image
using forced = Pdf.open(bytes, { format: "cbz" });     // "auto" | "pdf" | "cbz" | "cbt" | "image"
detectFormat(bytes);                                    // "pdf" | "cbz" | "cbt" | "image"
await writeFile("vol1.pdf", comic.save());
```

Pages are sized as `fromImages` sizes them (the image at its resolution, 96 dpi when it states none). Archive members are taken in name order with case ignored and numbers compared as numbers (`p2` before `p10`); only image files count, and hidden files and `__MACOSX` are skipped. A member that isn't a readable image is skipped with warning `unreadable-image` (an error with `strict`). A GIF or animated WebP gives its first frame. The result is an ordinary document: render it, extract it, edit it and save it as PDF.

WebP needs the optional codecs module, which also draws JBIG2 and JPEG 2000 images: `registerCodecs(await loadCodecs())` with `loadCodecs` from `@sahil_fruitwala/quire-pdf-codecs`. Without it, WebP files throw `unsupported`, and WebP pages of an archive are skipped with `unreadable-image`.

To go the other way, `pdf.renderCbz` renders pages into a CBZ for comic and image viewers (D294):

```js
await writeFile("vol1.cbz", pdf.renderCbz({ dpi: 150 }));                        // every page, PNG
const some = pdf.renderCbz({ pages: "1-3", type: "jpeg", quality: 80, dpi: 150 }); // chosen pages, JPEG
```

The archive holds one PNG or JPEG a page, named by position (`0001.png`). Each image records its resolution, so its pages open at their original size. The default `scale` of 1 is 72 dpi, so give `dpi` for a readable archive. `renderCbz` takes a render's options except `region`, and JPEG can't be `transparent`. An archive holds at most 65,535 pages and 4 GiB. In C it's `quire_render_cbz`, in Python `render_cbz` and in Rust `Document::render_cbz`.

### Images to PDF

JPEGs are embedded as-is (EXIF orientation honoured); PNG alpha becomes a soft mask. BMP, GIF (first frame), TIFF (a page per image; single-strip JPEG and Group 4 TIFFs embedded as-is) and WebP (first frame, with the codecs module) are decoded, with alpha as a soft mask.

```js
const pdf = Pdf.fromImages([await readFile("1.jpg"), await readFile("2.png")], {
  pageSize: "a4",   // "image" (default), a paper name, or [widthPt, heightPt]
  margin: 36,       // points
  dpi: 96,          // for images that don't state a resolution
});
await writeFile("album.pdf", pdf.save());

// One-shot:
import { imagesToPdf } from "@sahil_fruitwala/quire-pdf";
const { bytes } = imagesToPdf(images, { pageSize: "letter" });
```

### Compress

```js
// Lossless: Flate recompressed at zlib level 6, duplicates merged, images untouched
pdf.save({ compress: true });
pdf.save({ compress: { level: 9 } });   // 1 (fastest) to 9 (smallest); one-shot: compress(input, { level: 9 })
pdf.save({ compress: { recompressFlate: false } });   // keep Flate streams as they are: fastest, larger

// Lossy images: downsample above maxDpi, re-encode photos as JPEG when smaller
pdf.save({ compress: true, images: { quality: 75, maxDpi: 150 } });
pdf.save({ compress: true, images: true });   // same defaults
pdf.save({ compress: true, images: { grayscale: true } });   // colour images to gray
pdf.save({ compress: true, grayscaleContent: true });         // text and vector colours to gray
pdf.save({ compress: true, grayscale: true });                // both: the whole document in gray
pdf.save({ compress: true, images: { bilevel: true } });     // black-and-white scans to 1-bit, 300 dpi
pdf.save({ compress: true, images: { minSsim: 0.955, minQuality: 45, quality: 85 } });   // quality per image by similarity
pdf.save({ compress: true, images: { minPalettePsnr: 40 } });   // few-colour images as palettes

// Fit a size: the gentlest settings whose output is at most 1 MB
const { bytes, fit, step } = pdf.saveToTarget(1_000_000);

// Vector precision: round path coordinates and text positions to 0.01 pt
pdf.save({ compress: true, trimVectors: true });

// Hidden data: thumbnails, editors' private data, per-image metadata
pdf.save({ compress: true, stripHidden: true });

// One-shot, from bytes
import { compress, compressAsync, compressToTarget } from "@sahil_fruitwala/quire-pdf";
const { bytes, warnings } = compress(input, { images: true, subsetFonts: true, trimVectors: true });
const small = compressToTarget(input, 500_000, { grayscale: true });

// What a save wrote, for a summary shown to the user
const { report } = compress(input, { images: { bilevel: true, minPalettePsnr: 40 }, subsetFonts: true, trimVectors: true });
// { imagesConsidered: 9, imagesJpeg: 3, imagesPalette: 2, imagesLossless: 0, imagesBilevel: 1,
//   fontsEmbedded: 4, fontsSubset: 4, streamsTrimmed: 12 }
pdf.save({ compress: true, images: true });
pdf.lastSaveReport;   // the same counts for this Pdf's last save; null before any save
```

The level trades time for size. On the tier-C corpus (997 web PDFs), level 9 took 43% longer than level 6 for 0.02% smaller output, and level 1 took 36% less time for 0.6% larger output. `recompressFlate: false` leaves streams that are already Flate-compressed untouched, as MuPDF does. On tier C it took 58% less time than level 6, for 0.6% larger output (still 4.9% smaller than MuPDF's), and it is much faster on files with weakly compressed images.

`trimVectors` rounds numbers in page content streams (path coordinates, line widths, text positions and kerning) to the fewest decimals that keep what they position within 0.01 pt on the page, through the page's transforms. Relative text moves carry their rounding into the next one, so lines and columns don't drift. Dashed strokes, and strokes with a segment short enough to turn when rounded, are kept exact, and so are colours, `cm` and text spacing. Form XObjects and annotations aren't touched. It pays off on documents written with many decimals (charts, CAD exports, some LaTeX and web-to-PDF output): see D133 for measurements.

Image data is only replaced when the result is smaller. Samples stored without a filter, or behind ASCII85, ASCIIHex, LZW or RunLength, are measured against their Flate size, which is what lossless compress would write (D210). 1-bit images and masks are re-encoded losslessly as CCITT G4 and never resampled. JPEG 2000 images are decoded with the codecs the document was opened with: in the browser, register the codecs module (see "Render") before opening, or they are left as they are (D270). With `grayscale` (D134), RGB, CMYK and Indexed images become DeviceGray, and every converted image is written gray even when that isn't smaller. Photos become gray JPEGs. Line art becomes lossless gray. An Indexed image keeps its data and gets a gray palette. Gray follows Rec. 601 luma, and CMYK is converted the way Quire draws it, with 100% K as black (D146). JPEG 2000 images are written as a gray JPEG no larger than the source where a quality down to `minQuality` allows. The conversion also takes images the colour pass leaves alone (D147): RGB images whose soft mask has a `/Matte`, kept at their own size with the mask's `/Matte` turned gray. Text and vector colours are `grayscaleContent`'s (below). Images drawn only in annotations or patterns, Separation and DeviceN images, inline images, and images with a colour-key mask stay in colour.

`grayscaleContent` (D146) turns the colours of text and vector art gray in page content, form XObjects, coloured tiling patterns, Type 3 glyphs and annotation appearances: `rg`, `k` and colours in named colour spaces (Indexed, Separation, DeviceN, Lab, ICC-based, the last through its profile) all become DeviceGray. Shadings and gradient meshes turn gray too, exactly for RGB gradients and otherwise sampled to within a third of a gray level, as do annotation colours and the colours in form field `/DA` strings. The gray is the same as `images.grayscale` gives, so images and vectors agree: Rec. 601 luma, with CMYK converted the way Quire draws it and black-point compensated, so 100% black ink stays black and other colours move by a few levels at most. Uncoloured tiling patterns keep their colour, and so do inline images. Soft masks are left as written, since they only carry alpha. Under blend modes other than Normal gray is close but not exact, since the gray of a blend isn't the blend of the grays. Use `grayscale: true` for both at once, like MuPDF's `recolor`; images are then recompressed with the `images` defaults unless you pass `images`.

With `bilevel` (D135), gray and colour images that are really black and white, such as scanned text, forms and line drawings, become 1-bit CCITT G4 at up to 300 dpi (or the dpi you pass). That is usually several times smaller than a JPEG and keeps text sharp. Only images drawn at 200 dpi or more with at least 250,000 pixels are considered. An image is converted only when it has almost no colour, its grays sit near one ink and one paper level, no part of it is a gray area, gradient or photo, and the result saves at least 10%. The ink and paper grays are kept, so a scan on off-white paper stays off-white. Strokes lose their anti-aliasing. For large image-heavy files, run the image work on a worker pool (see [Performance](#performance)).

With `minSsim` (D136), each JPEG gets its own quality instead of one for all: the lowest from `minQuality` (default 30) up to `quality` whose mean SSIM against the image it encodes reaches `minSsim`, found by bisection in about four encodes. Flat images and soft photos drop to low qualities without visible change, while detailed ones keep more. On tier C, 0.955 over 45–85 was 6% smaller than a fixed quality of 75 on the files it changed, and 11% smaller than a fixed 85. Each probe encodes and decodes the image, so the image work takes about twice as long; workers spread it. A good starting point is `{ minSsim: 0.955, minQuality: 45, quality: 85 }`, or 0.93 over 35–75 for smaller files.

With `minPalettePsnr` (D137), each image is also offered a palette: its colours cut to at most 256 and stored as an Indexed image with Flate data, when its PSNR against the image it encodes stays at or above that many dB. Charts, diagrams, screenshots and logos come out sharper and often smaller than as JPEGs: a palette replaces the JPEG when it is no more than 10% larger. Colour line art, which the lossy pass otherwise keeps, gets an exact palette when it has 256 colours or fewer and that is smaller. A palette is never kept when it would be larger than the original as the save writes it. It isn't used with `grayscale`. On tier C, 40 dB with the balanced settings above made 155 of 997 files 1.4% smaller (up to 41%), and took about a quarter more time. filemite's presets use 45 (light), 40 (balanced) and 36 (strong) dB.

`clean` (D142) rewrites each page's content streams as one, dropping what readers skip anyway: unknown operators outside `BX`/`EX`, operators with missing or wrong operands, and `Q`, `ET` and `EMC` that close nothing. What the content leaves open is closed at its end. Redundant operations go too: empty `q Q` and `BT ET`, paths that are neither painted nor clip, and `Tf` where no text is shown in the font. Then resources nothing draws (fonts, images, forms, graphics states, colour spaces, patterns, shadings, marked-content properties) are dropped from pages, forms and annotation appearances. A resource dictionary that something else in the file also refers to, such as a form's `/DR`, is kept whole. `DefaultGray`, `DefaultRGB` and `DefaultCMYK` are always kept, and so is content in hidden layers, which a viewer can show. Pages render the same. See D142 for measurements.

`report` (D212) says what a save wrote, for a summary such as "3 photos re-encoded, 2 graphics compressed without visible loss, 1 scan converted to black and white". `Pdf.lastSaveReport` is the report of that Pdf's most recent successful `save`, `saveTo` or `saveAsync` (`null` before one; a save that throws leaves it as it was), and `compress`, `compressAsync`, `compressToTarget` and `compressToTargetAsync` return it as `report`, as do `saveToTarget` and `saveToTargetAsync`, whose `report` is the one for the output they return. Every field is a count: `imagesConsidered` (images drawn on a page that the `images` pass looked at, 0 without `images`) and, of those written by it, `imagesJpeg`, `imagesPalette` (written over a palette they did not have), `imagesLossless` (resampled or gray Flate, no loss beyond that) and `imagesBilevel` (1-bit CCITT G4). An image the pass kept, or whose result was not smaller than the original, is in `imagesConsidered` only. `fontsEmbedded` counts embedded font programs and `fontsSubset` those of them written as a subset (`subsetFonts`). `streamsTrimmed` counts content streams written with trimmed numbers (`trimVectors`); content that `clean` or `grayscaleContent` rewrote is not counted. The report describes the output and changes nothing in it.

`saveToTarget(target)` (D141) saves with the gentlest settings whose output is at most `target` bytes. It tries lossless compress first, then five lossy steps, gentlest first: filemite's light, balanced and strong presets, then two steps at 72 and 50 dpi for files that must get very small (`targetLadder()` lists them). The lossy steps are bisected, so it makes at most four saves of the open document; on tier C that took about 2.4 times as long as one balanced save. It returns `{ bytes, fit, step, tries, report }`: the gentlest output that fits, or the smallest one when none does (`fit` is then false). `step` is 0 for lossless, else the position in `targetLadder()` counting from 1. With `grayscale: true` every try converts images and content colours to gray and lossless is skipped. `xref`, `subsetFonts`, `trimVectors`, `level`, `recompressFlate` and `encrypt` apply to every try. `saveToTargetAsync` and `compressToTargetAsync` run the image work on workers. On tier C, with a target of half each file's lossless size, 210 of 997 files fit: most web PDFs have few images to give up. Over 3,765 targets, the search always found the gentlest step that fits.

### Forms

```js
for (const f of pdf.fields) console.log(f.name, f.kind, f.value, f.options);

pdf.setField("email", "ada@example.com");   // text / combo: string
pdf.setField("agree", true);                // checkbox: boolean
pdf.setField("plan", "Pro");                // radio: option name, or false to clear
pdf.setField("langs", ["en", "fr"]);        // list box: string or string[]

pdf.fill({ name: "Ada", agree: true });     // several at once
```

Appearances are regenerated. Unknown names, wrong value types and unknown options throw `invalid-argument`; push buttons and signature fields throw `unsupported`.

To add fields (#137, D131), give rects in displayed-page coordinates as for `redact` (origin top-left). Appearances are generated, and the form is created if the document has none:

```js
pdf.addField(0, { type: "text", name: "email", rect: [72, 72, 300, 92], value: "", tooltip: "Email" });
pdf.addField(0, { type: "text", name: "zip", rect: [72, 100, 172, 120], maxLength: 5, comb: true });
pdf.addField(0, { type: "checkbox", name: "agree", rect: [72, 130, 86, 144], checked: false });
pdf.addField(0, { type: "radio", name: "plan", value: "Free",
  options: [{ value: "Free", rect: [72, 150, 86, 164] }, { value: "Pro", rect: [100, 150, 114, 164] }] });
pdf.addField(0, { type: "combo", name: "country", rect: [72, 170, 200, 190], options: ["FR", "IN", "US"], editable: true });
pdf.addField(0, { type: "list", name: "langs", rect: [72, 200, 200, 260], options: ["en", "fr"], multiSelect: true });
pdf.addField(0, { type: "button", name: "go", rect: [72, 270, 140, 290], caption: "Go", backgroundColor: [0.9, 0.9, 1] });
pdf.addField(0, { type: "signature", name: "signature", rect: [72, 300, 272, 350] });
```

Style options: `fontSize` (0, the default, fits the text), `color`, `borderColor` (`null` for none), `backgroundColor`, `borderWidth`, `align`, `readOnly`, `required`. Names must be new and contain no `.`. A field's initial value is also its default, so `pdf.resetFields()` (or `pdf.resetFields(["email"])`) puts it back. `pdf.calculationOrder` lists the fields in the form's `/CO` order. Quire runs no JavaScript, so calculated fields keep the values they have until a viewer recalculates them.

To make filled values permanent and remove the interactive fields:

```js
pdf.flatten();                                   // all fields
pdf.flatten({ fields: ["name"] });               // only these
pdf.flatten({ annotations: true });              // also flatten annotations
pdf.flatten({ annotations: ["Square", "Ink"] }); // only these subtypes
// → { drawn, removed, annotations: { drawn, removed } }
```

Links and pop-ups are never drawn.

### Annotations

Coordinates are PDF user space (origin bottom-left). Every type accepts `color`, `fill`, `opacity`, `width`, `author`, `contents`, `date` and `mode`.

```js
pdf.addAnnotation(0, { type: "note", at: [72, 700], contents: "Check this", author: "Ada" });
pdf.addAnnotation(0, { type: "highlight", rects: [[72, 600, 300, 620]] });
pdf.addAnnotation(0, { type: "square", rect: [100, 100, 200, 160], color: [1, 0, 0], width: 2 });
pdf.addAnnotation(0, { type: "line", from: [72, 500], to: [300, 520] });
pdf.addAnnotation(0, { type: "ink", paths: [[[10, 10], [40, 60], [80, 20]]] });
pdf.addAnnotation(0, { type: "freetext", rect: [72, 400, 300, 440], text: "Draft", fontSize: 14 });
```

Types: `note`, `highlight`, `underline`, `strikeout`, `squiggly`, `ink`, `square`, `circle`, `line`, `polygon`, `polyline`, `freetext`, `stamp`, `caret`, `popup`, `reply`, `attachment`. With `mode: "content"` the appearance is drawn straight into the page and no annotation object is left (not for pop-ups, replies and attachments, which are annotations by nature). `addAnnotation` returns the new annotation's id (0 in content mode). A key it doesn't know is an `invalid-argument` error; the ones `annotations()` adds to an entry (`id`, `subtype`, `flags`, `modified`, `created`, `popup`) are ignored, so a listed entry can be passed back as a copy.

Squiggly underlines take `quads` or `rects` like the other text markup. `dash` sets a border's dash lengths in points, on and off in turn (`/BS /D`), on squares, circles, lines, polygons, polylines, ink and free text callouts. `[0, 4]` draws dots, and line endings stay solid:

```js
pdf.addAnnotation(0, { type: "squiggly", rects: [[72, 560, 300, 574]], color: [1, 0, 0] });
pdf.addAnnotation(0, { type: "square", rect: [320, 100, 420, 160], width: 2, dash: [6, 3] });
```

In `updateAnnotation`, `dash` is kept unless you change it, and `dash: []` makes the border solid. In C the dash is not a field of `QuireAnnotation`: use `quire_add_annotation_with_dash` and `quire_update_annotation_with_dash` (`quire_update_annotation` draws a solid border).

Stamps, pop-ups, replies, attachments, line endings, callouts, carets and clouds (D186):

```js
// A standard stamp: Approved, Experimental, NotApproved, AsIs, Expired, NotForPublicRelease,
// Confidential, Final, Sold, Departmental, ForComment, TopSecret, Draft or ForPublicRelease.
pdf.addAnnotation(0, { type: "stamp", name: "Approved", rect: [72, 700, 220, 730] });
pdf.addAnnotation(0, { type: "stamp", image: await readFile("seal.png"), rect: [300, 700, 380, 780], fit: "contain" });

// A pop-up and replies belong to an annotation on the same page: add that first.
const note = pdf.addAnnotation(0, { type: "note", at: [72, 650], contents: "Check this", author: "Ada" });
pdf.addAnnotation(0, { type: "popup", parent: note, rect: [100, 560, 300, 660], open: true });
const reply = pdf.addAnnotation(0, { type: "reply", replyTo: note, contents: "Done", author: "Bob" });
pdf.addAnnotation(0, { type: "reply", replyTo: reply, group: true, contents: "Thanks" }); // /RT /Group

// A file attachment: the file is embedded, with an icon (PushPin, GraphPushPin, Paperclip, Tag).
pdf.addAnnotation(0, { type: "attachment", at: [72, 600], file: bytes, fileName: "data.csv", icon: "Paperclip", mime: "text/csv" });

// Line endings on lines and polylines: None, Square, Circle, Diamond, OpenArrow, ClosedArrow,
// Butt, ROpenArrow, RClosedArrow, Slash. Closed ones are filled with `fill`.
pdf.addAnnotation(0, { type: "line", from: [72, 500], to: [300, 520], lineEnds: ["None", "ClosedArrow"], fill: [1, 0, 0] });

// A free text callout: a line from the first point to the text box (2 or 3 points).
pdf.addAnnotation(0, { type: "freetext", rect: [200, 400, 320, 440], text: "Look here", callout: [[100, 300], [160, 420], [200, 420]], lineEnds: ["OpenArrow"] });

pdf.addAnnotation(0, { type: "caret", rect: [150, 360, 165, 375], paragraph: true });
pdf.addAnnotation(0, { type: "square", rect: [72, 200, 220, 280], cloud: 2 });   // cloudy border; also circle, polygon
```

A stamp is a bordered box with its words in Helvetica-Bold, as large as fits (the default colour is red, green or blue by name; `color`, `fill` and `width` change it). A pop-up has no appearance, and neither does a reply: viewers show them in their own comment lists. A cloud's scallops stay inside `rect`. A callout's `rect` is the text box; the annotation's own `/Rect` grows to hold the line, and `/RD` says by how much.

Existing annotations can be listed, changed and deleted:

```js
const list = pdf.annotations(0);                   // [{ id, subtype, rect, contents?, author?, … }]
const hl = list.find((a) => a.type === "highlight");
pdf.updateAnnotation(0, hl.id, { color: [0, 1, 0], contents: "Checked" });   // appearance regenerated
pdf.updateAnnotation(0, list[0].id, { contents: "Reviewed", author: "Bob" }); // text fields: any type
pdf.deleteAnnotation(0, hl.id);                    // with its popup and replies
```

Annotations of the types above carry their `addAnnotation` fields (`type`, geometry, `color`, …), so you can edit an entry and pass the changes back. Standard stamps (with a `/C`) and carets are among them, and so are `lineEnds`, `callout`, `cloud` and `dash`. Other types (image stamps, pop-ups, replies, attachments, links, widgets, …) only have `contents`, `author` and `date` changed. A type can't be changed, and form widgets can't be deleted.

### Place images

```js
pdf.placeImage(0, await readFile("logo.png"), [40, 30, 160, 90], {
  fit: "contain",       // "contain" (keeps aspect, centred) or "fill"
  mode: "content",      // "content" (default) or "annotation" (a Stamp)
  opacity: 0.9,
});
```

The rect is in displayed-page coordinates (top-left origin, y down).

To lay out a page before placing a picture, `imageInfo` gives its size (JPEG and PNG from the header alone; the other formats are decoded):

```js
import { imageInfo } from "@sahil_fruitwala/quire-pdf";
const { width, height, format, orientation } = imageInfo(bytes);   // JPEG, PNG, BMP, GIF, TIFF (first page), and WebP with the codecs module
```

`width` and `height` are the pixels as shown: EXIF orientation is applied, so a phone photo held upright (orientation 6 or 8) is taller than wide. `fit: "contain"` keeps the same proportions unless the file states different horizontal and vertical resolutions, which it then honours. Anything that isn't a JPEG, PNG, BMP, GIF, TIFF (first page), or WebP with the codecs module throws, as `placeImage` does.

### Write text

```js
// A standard font: nothing embedded, Western European (WinAnsi) characters only.
pdf.drawText(0, "Approved", [40, 30, 300, 60], { font: "Helvetica-Bold", size: 18, color: [0, 0.5, 0] });

// Any TrueType or OpenType font (.ttf, .otf): embedded, with only the glyphs you draw.
const noto = pdf.addFont(await readFile("NotoSansJP-Regular.ttf"));   // .ttc: { index: n }
const r = pdf.drawText(0, "請求書 — Invoice №42\nThank you!", [40, 80, 300, 160], {
  font: noto,
  size: 12,
  align: "left",        // "left", "center" or "right"
  lineHeight: 1.2,      // × size
  opacity: 1,
});
// r = { lines: 2, fits: true, missing: 0 }
```

Text wraps to the rect's width from its top, at spaces and between CJK characters, and `\n` starts a new line. Lines that don't fit the rect's height are left out and `fits` is `false`. `missing` counts characters the font has no glyph for. The rect is in displayed-page coordinates, like `placeImage`, and the text is upright as the page is shown.

Text written this way extracts, searches and copies normally. An embedded font is saved as one subset however many calls use it. The handle `addFont` returns only works on that `Pdf`.

**Arabic, Hebrew, Indic scripts, Thai and the like** need the shaper. It joins letters, forms conjuncts, moves and places marks, and orders right-to-left text, in `drawText` and `Drawing.text` with an embedded font that has the script's glyphs and layout tables. In JavaScript it is in the optional codecs package and you must register it: `registerShaper(await loadShaper())`. In Rust (the `shaping` feature, on by default), C and Python it is built in.

```js
import { registerShaper } from "@sahil_fruitwala/quire-pdf";
import { loadShaper } from "@sahil_fruitwala/quire-pdf-codecs/shaping";
registerShaper(await loadShaper());   // once per WASM instance; `clearShaper()` undoes it
const arabic = pdf.addFont(await readFile("NotoNaskhArabic-Regular.ttf"));
pdf.drawText(0, "مرحبا بالعالم", [40, 80, 300, 120], { font: arabic, align: "right" });
```

Without it such text is written one glyph per character, left to right, and a console warning says so once. In browsers, `loadShaper(url)` takes where to fetch `quire_shaping_bg.wasm` from if it isn't next to the module. In Rust, `Codecs::with_shaper` and `without_shaper` replace or drop the shaper.

- **Right-to-left text is not right-aligned by itself:** set `align: "right"`.
- **Thai, Lao, Khmer and Myanmar lines wrap only at spaces and at zero-width spaces (U+200B):** there is no dictionary. To let them wrap between words, add U+200B with `Intl.Segmenter`:

  ```js
  const words = new Intl.Segmenter("th", { granularity: "word" });   // or "lo", "km", "my"
  function breakable(text) {
    let out = "", afterWord = false;
    for (const { segment, isWordLike } of words.segment(text)) {
      out += (afterWord && isWordLike ? "\u200B" : "") + segment;
      afterWord = isWordLike;
    }
    return out;
  }
  pdf.drawText(0, breakable("ที่นี่สวยงามมาก"), [40, 130, 120, 220], { font: thai });
  ```

Quire's own text extraction and search give shaped text back as written, with these exceptions:

- **Lines that mix right-to-left and left-to-right text can come in a different word order** from the one written.
- **Nastaliq fonts, which stack letters diagonally, may get spaces or line breaks inside words.**
- Bidi controls and U+200B are not kept.

Other readers may split or reorder Arabic and Hebrew words, as they do for PDFs printed from Chrome (measured with Noto Naskh Arabic, Noto Sans Arabic, Noto Nastaliq Urdu and Noto Sans Hebrew in pdf.js, Poppler and MuPDF). Hindi and Thai came out exact in all of them.

Limits: fonts whose licence forbids embedding are rejected, as are variable fonts with PostScript outlines (`CFF2`). Latin, Greek, Cyrillic and CJK text has one glyph per character, with no kerning or ligatures. The standard fonts, form fields and FreeText annotations are not shaped, and there is no vertical text.

### Draw

```js
import { Drawing } from "@sahil_fruitwala/quire-pdf";

const d = new Drawing()
  .fillColor([0.95, 0.95, 1]).strokeColor([0, 0, 0.6]).lineWidth(1.5)
  .rect(40, 200, 220, 80).fillStroke()                 // a framed box
  .save().dash([4, 2]).lineCap("round")
  .moveTo(50, 260).lineTo(250, 260).stroke().restore()
  .save().opacity(0.4).blendMode("Multiply")
  .fillColor([1, 0.8, 0]).moveTo(60, 210)
  .curveTo(100, 180, 140, 240, 180, 210).close().fill("evenodd").restore()
  .image(await readFile("logo.png"), [200, 210, 250, 250])   // { fit: "fill" } to stretch
  .fillColor(0).text(50, 230, "Total: €42", { font: "Helvetica-Bold", size: 14 });

pdf.draw(0, d);                         // on top of the page
pdf.draw(0, d, { mode: "behind" });     // under the content
pdf.draw(0, d, { mode: "replace" });    // instead of it

// A new document from nothing:
using doc = Pdf.create();
doc.insertBlankPage(1, { width: 595, height: 842 });
doc.draw(0, d);
```

Coordinates are displayed-page points, like `placeImage` and `drawText`: origin at the top left of the page as shown, y down. A path is built with `moveTo`, `lineTo`, `curveTo`, `close` and `rect`, then painted with `fill`, `stroke` or `fillStroke`, or turned into a clip with `clip`. Colours are gray (a number), `[r, g, b]` or `[c, m, y, k]`. State (colours, line style, opacity, blend mode, `transform`, clip) lasts until the `restore` matching a `save`, and saves left open are closed at the end of the drawing. State can't change while a path is open, and text and images can't be drawn then either. `text` writes one line from its baseline in the fill colour. For wrapped text in a box, use `drawText`. If any command is invalid, `draw` throws and the page is unchanged.

### Barcodes

Making and reading barcodes is in `@sahil_fruitwala/quire-pdf-codecs` (the same version as the main package), as a WASM file of its own that only `./barcodes` loads (1.3 MB, 450 KB compressed).

```js
import { Pdf, Drawing } from "@sahil_fruitwala/quire-pdf";
import { loadBarcodes } from "@sahil_fruitwala/quire-pdf-codecs/barcodes";

const { createBarcode, readBarcodes, readPageBarcodes } = await loadBarcodes();  // browsers: loadBarcodes(wasmUrl)

const code = createBarcode("qrcode", "https://example.com", { correction: "high" });
pdf.draw(0, code.drawOn(new Drawing(), [40, 40, 140, 140]));    // points, from the top left

for (const { kind, text, rect } of readPageBarcodes(pdf, 0)) console.log(kind, text, rect);
readBarcodes({ data: gray, width, height });                    // an image, one byte per pixel
```

| Kinds | Made | Read |
|---|---|---|
| `qrcode`, `datamatrix`, `aztec`, `pdf417` | yes | yes |
| `code128`, `code93`, `code39`, `codabar`, `itf`, `ean13`, `ean8`, `upca`, `upce` | yes | yes |
| `databar`, `databarexpanded`, `maxicode`, `microqrcode`, `rmqrcode` | no | yes |

- A barcode is drawn as vector shapes, in black, with its quiet zone inside the rect and no background: put it on a light part of the page. 2D kinds stay square-moduled and centred; the others fill the rect.
- The digits under an EAN or UPC code aren't drawn: add them with `Drawing.text`, from `code.text`, which has the check digit.
- `readPageBarcodes` renders the page at 200 dpi. Raise `dpi` (up to 600) for very small codes, and pass `kinds` when you know what to expect: it is faster and can't mistake one kind for another. Most pages take under 100 milliseconds, pages full of photos several hundred.
- 2D codes at a slant, blurred photographs, and codes light on dark may be missed. `rect` is approximate.

### Redact

Redaction removes the underlying content, not just covers it: text, image pixels and line art under each rect are stripped from the page and from the form XObjects it draws, and annotations, links and widgets touching the rect are removed. Line art goes whole: a filled path when its bounds touch the rect, a path that is only stroked when the bounds of one of its segments do, so a frame or border around the rect stays.

```js
const report = pdf.redact(0, [[72, 100, 300, 130]], { fill: [0, 0, 0] }); // fill: null for no box
console.log(report.text.glyphs, report.images, report.lineArt);
await writeFile("redacted.pdf", pdf.save({ compress: true }));
```

Rects are displayed-page coordinates (top-left origin). Images that can't be decoded are removed whole. In WebAssembly, JBIG2 and JPEG 2000 images can be decoded only if the codecs module was registered before the document was opened or created (see "Render"); then only the pixels under the rects are painted.

Copies of the removed content go too: the `/ActualText`, `/Alt` and expansion text of marked content that held it, those and the title of the structure elements it belongs to in a tagged PDF (other elements keep theirs), and the page's thumbnail. Save with a full save (not `incremental`) so removed content does not remain in the file. If `redact` throws, for instance with `limit:work`, the page may be partly redacted: don't save the document.

### Undo and redo

Undo is off until you turn it on. From then on each editing call is one step, and edits made earlier can't be undone.

```js
pdf.enableUndo();                 // keeps the last 100 steps; { maxSteps } changes that
pdf.rotate([1], 90);
pdf.fill({ name: "Ada Lovelace", agree: true });   // one step, however many fields
pdf.undo();                       // true: the fields are as before
pdf.redo();                       // true: filled again
console.log(pdf.undoSteps, pdf.redoSteps);         // 2 0

// Several calls as one step. If the function throws, their edits are reverted.
pdf.edit(() => {
  pdf.deletePages([2]);
  pdf.insertBlankPage(2, { width: 595, height: 842 });
});
```

`undo` and `redo` return `false` when there is nothing to do. A new edit forgets the steps that were undone. The function passed to `edit` must be synchronous. An editing call that fails can leave part of its change behind, as it does without undo, and undo removes it too.

A step holds in memory the old values of what it changed, until the step is dropped. A full save writes the document as it is now, never what was undone or replaced. That content stays in memory while its step does, so after a redaction, `pdf.enableUndo({ maxSteps: 0 })` turns undo off and forgets it. Text drawn with an embedded font is the exception: if the font is used again, its subset still has the undone text's glyphs.

`addFont` and `sign` are not steps: a font handle keeps working whatever you undo. Warnings are not undone.

In Rust: `enable_undo`, `checkpoint` (ends a step), `begin_edit` and `end_edit`, `undo` and `redo`. In C the calls start `quire_`; in Python, `edit` is a context manager.

### Sign

PAdES B-B, or B-T with a timestamp, written as an incremental update so earlier signatures stay valid. `sign()` returns the signed bytes; the `Pdf` is not modified. Quire does no networking and holds no keys: you provide the certificate and a `signer` callback.

```js
import { Pdf, webCryptoSigner } from "@sahil_fruitwala/quire-pdf";

const key = await crypto.subtle.importKey("pkcs8", pkcs8Der,
  { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" }, false, ["sign"]);

const signed = await pdf.sign({
  certificate: certPem,                   // PEM string or DER bytes
  chain: [intermediatePem],               // intermediates, not the root
  signer: webCryptoSigner(key),
  digest: "SHA-256",
  reason: "Approved",
  location: "Berlin",
  page: 0,
  rect: [50, 50, 250, 100],               // visible box in points; omit for invisible
  timestamp: async (req) =>               // optional → B-T
    new Uint8Array(await (await fetch(tsaUrl, {
      method: "POST",
      headers: { "Content-Type": "application/timestamp-query" },
      body: req,
    })).arrayBuffer()),
});
await writeFile("signed.pdf", signed);
```

Notes:
- RSA must be PKCS#1 v1.5. ECDSA keys work too (`r || s` or DER).
- To use a non-WebCrypto key (HSM, KMS), write your own `signer(data, { digestAlgorithm, keyType })` returning the raw signature. You hash `data` yourself unless your API hashes for you, as WebCrypto does.
- `field: "Sig1"` signs an existing empty signature field instead of adding one.
- Encrypted or repaired files throw `unsupported`; save a clean copy first.

### Verify signatures

**An intact signature is not a trusted one.** `integrity` says the signed bytes haven't changed, not who signed them. Quire ships no root certificates, so trust is checked only against the ones you pass. Revocation (CRL/OCSP) isn't checked. There is no single "valid" answer: read `integrity`, `laterChanges` and `trust` separately.

Verification is in `@sahil_fruitwala/quire-pdf-codecs` (the same version as the main package), as a WASM file of its own that only `./signatures` loads. It takes the file's bytes, not a `Pdf`, because signatures cover bytes.

```js
import { loadSignatures } from "@sahil_fruitwala/quire-pdf-codecs/signatures";

const { verifySignatures } = await loadSignatures();    // browsers: loadSignatures(wasmUrl)
const reports = verifySignatures(bytes, {
  trustedRoots: rootPem,               // PEM strings or DER/PEM bytes, one or an array
  intermediates: [intermediatePem],    // besides those the signature embeds
  password: "secret",                  // of an encrypted file
  at: new Date(),                      // when certificates must be valid; default now
});

for (const r of reports) {
  // Your policy, not Quire's. Accept "signatures" too if a box that a later
  // signer adds to a page is acceptable.
  const accepted = r.integrity.status === "intact" && !r.weak && r.trust.status === "trusted" &&
    r.laterChanges.kind === "none";
  console.log(r.field, r.signer?.commonName, accepted);
}
```

One report per signed field, in field order; an unsigned file gives `[]`.

| Field | Says |
|---|---|
| `integrity.status` | `intact`, `altered`, `malformed` or `unsupported` |
| `trust.status` | `trusted`, `untrusted` (`reason` says why) or `not-checked` (no roots, or not intact) |
| `coverage.wholeFile` | whether the signed bytes reach the end of the file |
| `laterChanges` | what updates after the signed bytes did (below), the `fields` they filled, repainted or added, and whether the signature's own rules permit it (`permitted`) |
| `signer`, `timestamp` | the certificate, and the signature timestamp if there is one, with its own `weak` |
| `weak` | SHA-1, or an RSA key under 2048 bits |

| `laterChanges.kind` | The greatest change after the signed bytes |
|---|---|
| `none` | nothing |
| `signatures` | intact signatures and document timestamps, validation data |
| `form-filling` | form field values |
| `annotations` | annotations |
| `other` | anything else: page content and whatever else must stay, a signature field that is unsigned or not intact, a read-only field or push button |
| `unknown` | not compared: not intact, reading the file or its updates took guesses, the signed bytes read differently with more after them, a reader that repairs files could see other objects, or a limit was reached |

`unknown` means that Quire can't tell, not that something is wrong. A linearized ("fast web view") file that was signed in one go, as Acrobat can, always gets it once anything is added, because viewers read such a file by another route after it grows.

Know the limits:
- A later signature may add a visible box anywhere on a page, over existing text too, and still counts as `signatures`.
- A signature that an update removed isn't listed.
- A tagged file that another tool signs twice can read `other`.
- `claims` (name, reason, location, time) are what the signer wrote, unverified.
- A document timestamp doesn't extend trust to earlier signatures. A signature timestamp that is intact, trusted and not weak does set the time its own signer's certificate is checked at.
- A certification that allows no changes (DocMDP P1) still permits validation data and document timestamps that can't be seen on a page.

### Metadata and outline

```js
pdf.metadata = { ...pdf.metadata, title: "Report", author: "Ada", modDate: new Date() };
```

Setting `metadata` **replaces every field**; keys you omit are removed. Spread the current value to keep them. Dates are ISO 8601 strings on read and also accept `Date` on write.

The outline (bookmarks) is a tree you read, edit and assign back:

```js
const outline = pdf.outline;                       // OutlineItem[]
outline.push({ title: "Appendix", page: 9, open: false, bold: true, children: [] });
pdf.outline = outline;                             // [] removes the outline
```

Keep each item's `id` when writing back so actions Quire does not model are preserved. `page` is 0-based.

### Links

```js
for (const l of pdf.links(0)) console.log(l.rect, l.uri ?? l.page ?? "other");
const id = pdf.addLink(0, { rect: [72, 700, 200, 714], uri: "https://example.com/" });
pdf.addLink(0, { rect: [72, 680, 200, 694], page: 3, view: { type: "XYZ", left: 0, top: 792 } });
pdf.deleteLink(0, id);
pdf.destination("chapter-2");                      // { page, view } or null
```

A link has the same target fields as an outline item: `page` and `view`, `uri`, or `other: true` for an action Quire does not model (another file, launch, JavaScript). Named destinations are resolved to their page. `rect` is in PDF user space, as `addAnnotation` takes it. New links are drawn without a border. Only links with an `id` can be deleted; the `id` changes when the file is saved and reopened.

### Page labels

```js
pdf.pageLabel(0);                                  // "i" (or "1" without page labels)
pdf.pageLabels;                                    // [{ page: 0, style: "r", start: 1 }, { page: 4, style: "D", start: 1 }]
pdf.setPageLabels([
  { page: 0, style: "r" },                         // i, ii, iii, iv
  { page: 4, style: "D" },                         // 1, 2, …
  { page: 120, style: "A", prefix: "Appendix " },  // Appendix A, Appendix B, …
]);
```

A range runs from its `page` (0-based) to the next range. `style` is `"D"` (1, 2), `"R"` (I, II), `"r"` (i, ii), `"A"` (A … Z, AA) or `"a"`; leave it out for the prefix alone. `start` is the first page's number (default 1). The first range must start at page 0, and `[]` removes the labels. Labels are by page index, so set them again after deleting or reordering pages.

### Attachments

```js
for (const a of pdf.attachments) console.log(a.kind, a.name, a.size);
const bytes = pdf.attachment("invoice.xml");      // Uint8Array; or pass an entry of pdf.attachments
pdf.addAttachment("data.csv", csvBytes, { mime: "text/csv", description: "Raw data", modified: new Date() });
pdf.addAttachment("source.xml", xml, { relationship: "Source" });   // also listed in /AF (PDF/A-3)
pdf.removeAttachment("data.csv");
```

`kind` is `"embedded"` (the document's embedded files, by name), `"annotation"` (a paper-clip annotation on a page: `page` and `id`) or `"associated"` (listed only in the catalog's `/AF`: `id`). `addAttachment` replaces an embedded file of the same name; `removeAttachment` removes embedded files only. `embedded: false` marks a reference to an outside file, which has no bytes to extract.

### Encrypted files

```js
const pdf = Pdf.open(bytes, { password: "secret" });
```

Supports the standard security handler: RC4 40–128-bit, AES-128 and AES-256. A wrong or missing password throws `password`; an unsupported handler throws `encrypted`. With no password, the empty user password is tried. Saved output is **decrypted** unless you encrypt it:

```js
const locked = pdf.save({
  encrypt: {
    userPassword: "open-me",       // "" (the default) opens without a prompt
    ownerPassword: "full-access",  // default: the user password
    method: "aes-256",             // or "aes-128" for older readers (Latin-1 passwords)
    permissions: { print: false, copy: false }, // everything else stays allowed
  },
});
```

Keys come from `crypto.getRandomValues`, so every save gives different bytes. Permissions are honoured by readers, not enforced by the file: anyone who can open it can strip them with other tools. Encryption can't be combined with `incremental`. AES-256 adds about 25 ms to a save, for the password hashing PDF 2.0 requires.

### Render

Rendering is experimental. It draws paths, text, shadings, patterns, images (including inline images), transparency, and annotations and form fields as their appearance streams show them, to a pixel buffer. Text and choice fields without an appearance, or all of them when the form sets `/NeedAppearances`, are drawn from their values. Hidden and no-view annotations and pop-ups aren't drawn; `annotations: false` leaves all annotations out.

Colours are converted to sRGB: CalGray, CalRGB, Lab, ICC-based spaces (through the profile, under the rendering intent set by `ri`, an ExtGState `/RI` or an image's `/Intent`; the default is relative colorimetric, D184), and Separation and DeviceN through their tint transforms. When the catalog has `/OutputIntents` with a `/DestOutputProfile`, DeviceCMYK (and DeviceGray or DeviceRGB, when the profile has that many components and isn't sRGB) is converted through it, so CMYK PDF/X pages render as their profile says. Overprint isn't simulated, and `/DefaultGray`, `/DefaultRGB` and `/DefaultCMYK` are ignored. Knockout groups (`/K true`) are drawn (D196); the graphics state's transfer functions (`/TR`, `/TR2`) are not applied, as in MuPDF.

```js
const page = pdf.renderPage(0, { scale: 2 });       // 72 dpi × 2
// or { dpi: 150 }, { width: 800 }, { height: 600 }
// { format: "rgba" | "rgb" | "gray" | "graya", background: [1, 1, 1], transparent: true }
// { annotations: false } draws the page content alone
```

Result: `{ width, height, stride, format, data }`. Draw it on a canvas:

```js
const img = new ImageData(new Uint8ClampedArray(page.data.buffer, page.data.byteOffset, page.data.length), page.width, page.height);
ctx.putImageData(img, 0, 0);
```

**Without copying** (D159). `renderPage` copies the pixels out of engine memory into an array you own. For a viewer drawing page after page, `renderPageView` skips that copy: `data` is a view of the pixels in engine memory, valid until the next render of the same `Pdf` (`renderPage`, `renderPageView`, `renderPageImage` or `renderCbz`) or `free()`. Reading `data` after that throws a `QuireError` with code `"stale"`. Read `data` where you use it rather than keeping the array across other Quire calls, which can grow engine memory and empty arrays taken earlier.

```js
const v = pdf.renderPageView(0, { scale: 1.5 });
const img = new ImageData(v.width, v.height);  // allocate once, reuse for every page
img.data.set(v.data);                           // the one copy, straight into the canvas buffer
ctx.putImageData(img, 0, 0);
```

**Part of a page** (D174). `region: [x, y, width, height]` draws only that rectangle, in pixels of the whole page at the chosen size from its top left, and returns `width × height` pixels. They are exactly the pixels a render of the whole page has there, so tiles fit together without seams. A viewer zoomed in draws just what is on screen: at 4×, a quarter of the page took 27–58% of the whole page's time on tier C. Parsing the page and loading its fonts and images still cost what they do for the whole page, so splitting a normal-size page into tiles costs more than drawing it once.

```js
const tile = pdf.renderPage(0, { scale: 4, region: [800, 1200, 1024, 768] });  // 1024 × 768
```

In Rust it's `RenderOptions::region`, in C `QuireRenderOptions.region` and in Python `render(..., region=(x, y, width, height))` (D176).

Each `Pdf` keeps one pixel buffer and draws every page into it, so rendering page after page doesn't allocate a new canvas each time (in Rust: `Document::render_page_into`).

Or get an image file directly:

```js
const png = pdf.renderPageImage(0, { scale: 2 });                        // PNG in `format` (rgba by default)
const jpg = pdf.renderPageImage(0, { type: "jpeg", width: 300, quality: 80 });
await writeFile("page1.jpg", jpg.data);                                    // { width, height, type: "image/jpeg", data }
const pnm = pdf.renderPageImage(0, { type: "pnm", format: "gray" });     // PGM; PPM for the colour formats
const pam = pdf.renderPageImage(0, { type: "pam", transparent: true });  // PAM, with alpha
```

PNM and PAM are uncompressed files that command-line image tools read directly (D294). Use them to pipe a page into such a tool without compressing and decompressing it. PNM has no transparency, and PAM keeps it. In C these are `quire_render_page_pnm` and `quire_render_page_pam`, and in Python `render_pnm` and `render_pam`. To put many pages in one file, see `renderCbz` under [Comic books and images](#comic-books-and-images).

**On workers** (D173). `RenderPool` renders pages of one document on Web Workers (`worker_threads` in Node) that stay up, each with its own copy of the document open, so several pages render at once. Results arrive as each page finishes. On 30 multi-page tier-C files at 1.5×, 4 workers that were already up rendered 2.7 times as fast as one thread. Each worker holds the whole document and its caches, so memory grows with `workers`, which defaults to one less than the cores, at most 4. Starting a pool takes about 15 ms, so for a document of a few cheap pages `Pdf` is faster.

```js
await using pool = await RenderPool.open(bytes, { codecs: "@sahil_fruitwala/quire-pdf-codecs", fonts: await loadFonts() });
const first = await pool.renderPage(0, { scale: 1.5 });        // as renderPage; the pixels are yours
for await (const r of pool.render([1, 2, 3, 4], { width: 200, type: "jpeg" })) {
  if (r.error) console.warn(r.page, r.error); else show(r.page, r.data);
}
```

`renderPage` and `render` take `renderPage`'s options, plus `type` (`"pixels"`, the default, or `"png"`, `"jpeg"`, `"pnm"` or `"pam"`, as `renderPageImage`), `quality` and `signal`. Aborting the `signal` drops pages still waiting for a worker; a page being rendered finishes. Leaving a `for await` loop early drops the rest of its pages too. Workers don't share this thread's registrations, so pass `fonts` (or `loadFonts`, to load them as pages need them; see below), `cidMaps`, `codecs` and `fontInstructions` (the URL or package name of the codecs module and of its `./instructions` entry, which each worker imports) to `RenderPool.open`. With `workers: 0`, or where workers can't start, pages render on this thread with the same output, and those four are registered on it. The output is byte-identical to `Pdf.renderPage`. To render an edited `Pdf`, open the pool from its `save()`.

**A viewer: a thumbnail first, then sharp tiles** (plan 3.3). Put a small render on screen at once, stretched to the page's place. When the user zooms, render only the tiles in view at the new scale, with `region` on a `RenderPool`, and draw each one over the stretched thumbnail as it arrives. Abort the tiles still waiting when the zoom changes again.

```js
await using pool = await RenderPool.open(bytes, { codecs: "@sahil_fruitwala/quire-pdf-codecs", fonts: await loadFonts() });
using pdf = Pdf.open(bytes);   // for page sizes only

// The page's size in pixels at `scale`, as renders work it out.
const side = (points, scale) => Math.max(1, Math.ceil(points * scale - 1e-6));

// 1. At once: blurry, but on screen.
const thumb = await pool.renderPage(page, { width: 300 });
drawStretched(thumb);

// 2. When zooming settles: the tiles in `view` (x, y, width, height in pixels at `scale`), sharp.
const TILE = 512;
let zoom;   // the latest zoom's AbortController
async function showSharp(page, scale, view) {
  zoom?.abort();                       // drop the previous zoom's tiles that haven't started
  const ac = (zoom = new AbortController());
  const info = pdf.pageInfo(page);
  const [w, h] = [side(info.width, scale), side(info.height, scale)];
  const tiles = [];
  for (let y = Math.floor(view.y / TILE) * TILE; y < Math.min(view.y + view.height, h); y += TILE) {
    for (let x = Math.floor(view.x / TILE) * TILE; x < Math.min(view.x + view.width, w); x += TILE) {
      const region = [x, y, Math.min(TILE, w - x), Math.min(TILE, h - y)];
      tiles.push(pool.renderPage(page, { scale, region, signal: ac.signal }).then(
        (t) => { if (!ac.signal.aborted) drawTile(t, x, y); },
        (e) => { if (!ac.signal.aborted) throw e; },
      ));
    }
  }
  await Promise.all(tiles);
}
```

Tiles from one grid fit together without seams, because each is exactly that part of the whole page (see **Part of a page**). Keep the grid fixed for each scale, so panning asks for the same tiles again. That makes caching drawn tiles on your side easy, keyed by page, scale and tile. Each worker keeps its own decoded images, fonts and parsed content, and any worker may get any tile. So the first tiles of a page at a new zoom each pay for parsing it and decoding its images on their worker; later tiles and zooms reuse them. For a page whose whole render at the new scale is cheap, one `renderPage` without `region` can beat several tiles.

PNG and PAM keep the pixel format (gray, gray + alpha, RGB, RGBA). JPEG and PNM are gray for the gray formats and RGB otherwise; they have no transparency, so `transparent: true` with `type: "jpeg"` or `"pnm"` throws `invalid-argument`. In Rust: `Pixmap::to_png()`, `Pixmap::to_jpeg(quality)`, `Pixmap::to_pnm()` and `Pixmap::to_pam()`.

**SVG, and pages redrawn as PDF** (D152). The same drawing can be written as vectors instead of pixels:

```js
const svg = pdf.renderPageSvg(0);                    // an SVG document string, sized in points
await writeFile("page1.svg", svg);
using flat = Pdf.pagesToPdf(pdf, { pages: "1-3" });  // a new Pdf; `pdf` is unchanged
await writeFile("flat.pdf", flat.save());
// both take { annotations: false, rasterDpi: 300 }
const page = pdf.renderPageSvg(0, { selectableText: true });  // with text you can select
```

Paths stay vectors, with their fills, strokes, dashes and clips, and colours stay in the device family they resolved to in the PDF output (gray, RGB or CMYK; SVG is sRGB). Text becomes glyph shapes: each glyph is written once and reused. The shapes can't be selected or searched; for an SVG, `selectableText: true` adds the text itself over them, invisible, so it can be selected, copied, searched and read by screen readers (in Rust `VectorOptions::selectable_text`, in C `quire_render_page_svg_selectable`, in Python `render_svg(..., selectable_text=True)`). That text is in reading order, one `<text>` a line and one `<tspan>` a word, and includes OCR text and the text of the annotations drawn, but not text in hidden layers. The drawing is the same with or without it. The PDF output has no such option (extract its source's text with `pageText`). Images are embedded losslessly (PNG in SVG, Flate in PDF), each once however often it's drawn, so a page of JPEG photos grows. Transparency groups, blend modes and opacity carry over. Shadings, soft masks and tiling patterns of more than 4,096 cells become images at `rasterDpi` (default 150). The PDF has each page upright at its displayed size and keeps nothing else: no fonts, annotations (their appearances are drawn unless `annotations: false`), form fields, links, outline or metadata. In Rust: `Document::render_page_svg` and `Document::pages_to_pdf` with `render::VectorOptions`.

**Re-rendering is cheaper.** A `Pdf` keeps what it decoded for earlier renders: images (up to 64 MB per document), reused at any size that decodes them the same way, so zooming in steps decodes an image only when it needs more of its detail (D177); each page's and form's parsed content (up to 32 MB, D178); and fonts with their rasterised glyphs. Rendering the same page again, or more pages of the same document, reuses them. Editing the document or registering fonts makes the next render start afresh, and `free()` releases everything. In Rust, pass one `RenderCache` to every `Document::render_page_with` call for a document.

**Fonts that a PDF doesn't embed** are drawn with registered substitutes; without them that text is skipped, and the render adds a `missing-font` warning naming the font to `pdf.warnings` (D268). The fonts ship separately to keep the WASM small. The simplest way is to load what a page turns out to need, and render it again (D277):

```js
let image;
do image = pdf.renderPageImage(0);
while (await pdf.loadMissingFonts("cdn"));
```

`loadMissingFonts` fetches only the slots the undrawn text needs, registers them, and resolves to `true` when rendering again may draw more; a page that lacks nothing fetches nothing. Most Latin pages need one to four files of 40–420 KB. A Chinese, Japanese or Korean font is 4.5–8 MB. The argument says where the fonts come from:

- `"cdn"` needs no font package. It fetches the published packages' files from jsDelivr, a public CDN, at a fixed version and checked by hash. jsDelivr sees the visitor's IP address and which fonts were asked for, and nothing of the PDF. A Content-Security-Policy must allow `https://cdn.jsdelivr.net` in `connect-src`.
- A function serves the fonts from your own site, or from disk in Node. The packages' `loadFonts` fit as they are. In an array, each slot goes to the first that has it, so `[loadFonts, "cdn"]` fetches only the CJK fonts from jsDelivr:

```js
import { loadFonts } from "@sahil_fruitwala/quire-pdf-fonts";
import { loadFonts as loadCjkFonts } from "@sahil_fruitwala/quire-pdf-fonts-cjk";
await pdf.loadMissingFonts([loadFonts, loadCjkFonts]);
```

`RenderPool.open(bytes, { loadFonts: "cdn" })` takes the same and does it by itself; pages that need no fonts go ahead meanwhile. If a font fails to load, the others are still used: `loadMissingFonts` then rejects and can be called again, and a pool's page resolves with the error as `fontError`.

Loaded fonts stay registered, so what a page draws can depend on the pages before it: Chinese characters in a font of unknown language, say, are drawn with whichever CJK font is there. For the same output every time, register the fonts up front.

Older Chinese, Japanese and Korean files can also need the [CMaps](#text) registered before `Pdf.open` (`cidMaps` for a pool) to know which characters their text is. Fonts alone don't draw those.

To load fonts up front instead:

```js
import { registerFonts } from "@sahil_fruitwala/quire-pdf";
import { loadFonts } from "@sahil_fruitwala/quire-pdf-fonts";
registerFonts(await loadFonts());   // once per WASM instance

// CJK on demand:
const cjk = await import("@sahil_fruitwala/quire-pdf-fonts-cjk");
registerFonts(await cjk.loadFonts({ slots: ["cjk-japanese"] }));
```

Bring your own fonts (`.ttf`, `.otf`, `.pfb`/`.pfa`, bare CFF) with `registerFont(slot, bytes)`. You are responsible for their licences. Slots: `sans`, `serif`, `mono` (each also `-bold`, `-italic`, `-bolditalic`), `symbol`, `dingbats`, `cjk-japanese`, `cjk-korean`, `cjk-simplified`, `cjk-traditional`. A slot may hold several fonts; they are tried in registration order, so register preferred fonts first. `fontSlots()` lists filled slots and `clearFonts()` empties them.

**JBIG2 and JPEG 2000 images** (common in scanned and archival documents) need the optional codecs module, which keeps the main WASM within its size budget. Without it they are left blank:

```js
import { registerCodecs } from "@sahil_fruitwala/quire-pdf";
import { loadCodecs } from "@sahil_fruitwala/quire-pdf-codecs";
registerCodecs(await loadCodecs());   // once per WASM instance; `clearCodecs()` undoes it
```

In browsers, `loadCodecs(url)` takes where to fetch `quire_codecs_bg.wasm` from if it isn't next to the module. The two packages are released together; use the same version of each. In Rust the decoders are built in behind the `jbig2`, `jpx` and `webp` Cargo features, all on by default; `OpenOptions::codecs` chooses the WebP decoder for an open, the JBIG2 and JPEG 2000 decoders for redaction (without one, such an image is removed whole) and the JPEG 2000 decoder for grayscale conversion. `RenderOptions::codecs` chooses the decoders for a render: `Codecs::none()` leaves such images blank, and `Codecs::none().with_jbig2(f)` or `.with_jpx(f)` uses your own. A decoded image is kept with the document, so a later render with other codecs may still draw it.

**Fonts that need their TrueType instructions** (DFKaiShu, MingLiU and such, common in Traditional Chinese documents) put the parts of a glyph in place by running them. In JavaScript that is in the codecs package too, and without it such text is drawn with strokes missing or misplaced, with no warning. In Rust (the `font-instructions` feature, on by default), C and Python it is built in; `Codecs::with_font_instructions` and `without_font_instructions` replace or drop it.

```js
import { registerFontInstructions } from "@sahil_fruitwala/quire-pdf";
import { loadFontInstructions } from "@sahil_fruitwala/quire-pdf-codecs/instructions";
registerFontInstructions(await loadFontInstructions());   // `clearFontInstructions()` undoes it
```

In browsers, `loadFontInstructions(url)` takes where to fetch `quire_instructions_bg.wasm` from if it isn't next to the module. With `RenderPool`, pass `fontInstructions: "@sahil_fruitwala/quire-pdf-codecs/instructions"`. Instructions run only for the glyphs drawn. A font gets 2 seconds of them each time it is loaded, after which its glyphs are drawn as stored; a program already running is finished, so a crafted font can take a few seconds. Such a font is the one case where the machine's speed can change what is drawn. A Rust program built for `wasm32-unknown-unknown` has no clock for this: give `instructions::Placer::with_clock` one.

Known limits: JBIG2 data that uses the extended generic template (EXTTEMPLATE: no reference decoder reads it, so its layout can't be checked; D197), or Huffman-coded text regions with refinement or custom tables (unconfirmed by any reference decoder; D198), isn't decoded (none of the 15 JBIG2 files in our 1,000-file web sample does); halftone and refinement regions, intermediate regions, symbol dictionaries that reuse contexts (D197) and other Huffman-coded data (D198) are.

### Layers

A PDF's layers (optional content groups) are parts of its pages that can be shown or hidden: a drawing's dimensions, a map's labels, one language of several. `pdf.layers` lists them, in the document's own order:

```js
pdf.layers;   // [{ id: 12, name: "Dimensions", visible: true, locked: false }, …]
```

`visible` is how the document opens (its default configuration, `/OCProperties /D`). `locked` layers are ones the file asks viewers not to let the reader switch; Quire doesn't enforce it.

There are two ways to change what is shown, and only one of them touches the document:

```js
// For one render. The document, its caches and what save() writes don't change.
pdf.renderPage(0, { layers: { 12: false, 15: true } });

// The default the file opens with, once saved.
pdf.setDefaultLayers({ 12: false });
await writeFile("out.pdf", pdf.save());
```

Both take `{ [id]: boolean }`; layers not named keep the default. An id that isn't in `pdf.layers` throws `invalid-argument`. In a radio button group, such as one language of three, choosing a layer on turns the others off, unless you named them too. The `layers` option works on `renderPage`, `renderPageView`, `renderPageImage`, `renderCbz`, `renderPageSvg`, `Pdf.pagesToPdf` and `RenderPool`'s `renderPage` and `render`.

A viewer keeps the reader's choices itself and passes them with every render, tiles and thumbnails included:

```js
const choices = Object.fromEntries(pdf.layers.map((l) => [l.id, l.visible]));
for (const layer of pdf.layers) {
  const box = document.createElement("input");
  box.type = "checkbox";
  box.checked = layer.visible;
  box.disabled = layer.locked;
  box.onchange = () => {
    choices[layer.id] = box.checked;
    draw(pdf.renderPage(page, { scale, layers: choices }));
  };
  const label = document.createElement("label");
  label.append(box, layer.name);
  panel.append(label);
}
```

`choices` names every layer from the start, and a group never turns off a layer you name, so this viewer shows exactly what its boxes say. To follow radio button groups it has to clear the other boxes itself, from `/D /RBGroups` (read through the [object API](#objects-low-level)).

`setDefaultLayers` rewrites one object, the configuration (or what holds it), and takes the layers you name out of its `/AS` entries for viewing, which would otherwise override your choice when the file is opened. Printing and export settings stay. Not covered: the other configurations (`/Configs`), the `/Order` tree a viewer shows the layers in, creating or deleting layers, and `pageText` and `search`, which read text in hidden layers too. In Rust: `Document::layers`, `RenderOptions::layers` (after `Document::layer_choices`, which applies the groups) and `Document::set_default_layers`; in C `quire_layers_json`, `quire_set_render_layers` and `quire_set_default_layers`; in Python `doc.layers`, `render(..., layers={12: False})` and `doc.set_default_layers`.

### Text

`pageText` gives a page's text in reading order. `textPage` gives the same text as blocks, lines and spans, with boxes:

```js
const text = pdf.pageText(0);          // "Title\n\nFirst paragraph line one\nline two\n\n…"
const page = pdf.textPage(0);          // { width, height, blocks: [{ bbox, lines: [{ bbox, dir, vertical, text, spans }] }] }
for (const block of page.blocks)
  for (const line of block.lines)
    for (const span of line.spans) console.log(span.font, span.size, span.color, span.bold, span.text);

const detailed = pdf.textPage(0, { chars: true }); // each span also has chars: [{ c, quad, origin, synthetic }]
```

In plain text, each line ends with a newline and each block (a paragraph, a heading, a table row) ends with a blank line. Boxes and quads are in displayed-page coordinates, like `redact`, so a character's box can be passed straight to `redact`. A quad lists the corners bottom-left, bottom-right, top-right, top-left for upright text.

How text is assembled:

- Characters come from the fonts' `/ToUnicode` maps, their encodings and glyph names (Adobe Glyph List plus TeX's math names), Adobe's CID maps when registered (below), or the embedded TrueType `cmap`. A code none of these can map is U+FFFD, except that printable ASCII codes in simple fonts stand for themselves. Marked content with `/ActualText` replaces the glyphs it covers.
- Invisible text (OCR layers) is included. Text entirely off the visible page is not.
- Spaces are inserted where the gap between two characters is more than 0.1 of the font size. Inserted spaces have `synthetic: true`. In vertical writing the gap is measured from the end of one character's advance to the next character's origin.
- Text drawn twice at almost the same place (fake bold) is kept once; `{ dedupe: false }` keeps every copy.
- Ligatures such as ﬁ are spelled out (`f`, `i`, sharing the ligature's box); `{ ligatures: true }` keeps them. Accents that TeX draws over a letter become combining marks after it.
- Blocks are ordered by layout: columns left to right where whitespace separates paragraphs, otherwise top to bottom; vertical writing reads its columns right to left. `{ readingOrder: false }` keeps blocks in the order the content draws them.
- `{ dehyphenate: true }` (plain text only) joins words broken across lines: a line ending in a soft hyphen, or in a hyphen after a letter with the next line starting lowercase, loses the hyphen and its line break (`exam-` / `ple` → `example`). Hyphens in URLs and addresses stay. A compound broken at its own hyphen (`self-` / `deception`) is joined too. Lines, characters and boxes don't change; in Rust it's `TextPage::text_dehyphenated()`.

In Rust: `Document::page_text(index, &TextOptions)` returns a `TextPage`, with `text()` and `to_json(chars)`.

**CJK fonts without `/ToUnicode`.** Japanese, Chinese and Korean PDFs often use CID fonts that carry no `/ToUnicode`, only an Adobe character collection (Adobe-Japan1, -GB1, -CNS1, -Korea1, -KR). Older ones often name an encoding such as `90ms-RKSJ-H` (Shift-JIS), `GBK-EUC-H`, `ETen-B5-H` or `KSCms-UHC-H`. Their text needs Adobe's CID → Unicode and encoding tables, about 1.7 MB, which ship in a separate package rather than in the WASM:

```js
import { registerCidMaps } from "@sahil_fruitwala/quire-pdf";
import { loadCidMaps } from "@sahil_fruitwala/quire-pdf-cmaps";
registerCidMaps(await loadCidMaps());   // or loadCidMaps({ collections: ["Adobe-Japan1"] })
```

Register them before opening the documents that need them: a document uses the maps registered when it was opened, for its text and for drawing such fonts with CJK substitutes. Each map is read the first time a font needs it, so registering all of them costs little. They apply to fonts with an Identity encoding, an embedded CMap, or one of the predefined encodings (these need version 2 of the package, D269); a font's own `/ToUnicode` still wins where it maps a code. `registerCidMap(bytes)` takes one map and returns its collection or encoding name, and `clearCidMaps()` removes them all. In Rust, Python and C the maps are built in; in Rust, `CidMaps::add(bytes)` and `add_encoding(bytes)` add others, passed as `OpenOptions::cid_maps`.

**Search** finds text on every page, or on one with `{ page }`:

```js
for (const { page, quads } of pdf.search("annual report")) {
  // one quad per line the match touches: [x0, y0, x1, y1, x2, y2, x3, y3]
  // (more where a line mixes directions and other text stands between its parts)
}
pdf.search("Quire", { caseSensitive: true, page: 0 });
```

Matching is case-insensitive by default. Runs of spaces and line breaks match one space, and a hyphen that ends a line is optional, so `"example"` finds `exam-` / `ple`. The quads are in the same coordinates as `textPage`, so they can be drawn as highlights or passed to `redact` (take each quad's bounding box).

`search` also takes a regular expression, and `ignoreAccents`:

```js
pdf.search(/invoice (no\.|number) \d+/i);      // a pattern; its i flag sets the case
pdf.search(/^Total: .+$/m);                    // with m, ^ and $ match at lines
pdf.search("cafe", { ignoreAccents: true });   // also finds "Café" and "CAFÉ"
```

```python
import re
doc.search(re.compile(r"total \d+", re.IGNORECASE))
doc.search("cafe", ignore_accents=True)
```

In Rust: `TextPage::search`, `search_ignoring_accents`, and `search_pattern` with a `TextPattern`; in C `quire_search`, and `quire_search_with` for a pattern or accents. Patterns there are in the syntax of the [`regex`](https://docs.rs/regex/latest/regex/#syntax) crate, which has no lookaround or backreferences, and no pattern can take exponential time. Its `\w` also differs a little: it includes combining marks, and not `½` or `²`.

- **A pattern** sees the page's text with hyphenated words joined, as `{ dehyphenate: true }` gives it, and each run of spaces and line breaks as one space. With the `m` flag (`re.MULTILINE`), a run with a line break is one `\n` instead. Another hyphen that ends a line inside a paragraph stays, and without `m` the break after it goes: `555-` / `1234` reads `555-1234` (a dash after a space keeps its space). An inline `(?m:…)` sets `^` and `$` but doesn't keep the breaks. Don't pass `caseSensitive` with a pattern. The `g` and `y` flags are ignored, and matches that are empty or only spaces are skipped.
- **A slow pattern** takes as long as it takes, so in JavaScript and Python don't run patterns from people you don't trust.
- **`ignoreAccents`** drops accent marks from the page and from the query: those of Latin, Greek and Cyrillic, Hebrew points, and Arabic vowel marks, hamza and madda. So `й` matches `и`. Letters such as `ø`, `đ`, `ł` and `ß` have no mark to drop and stay as they are, as do Indic and Thai vowel signs and Japanese voicing marks. In a pattern, a range such as `[à-ö]` also matches its letters without their accents; an escape such as `\u00e9` is left as it is.

**HTML:** `pdf.pageText(0, { format: "html" })` gives an HTML fragment: a `<div class="page">` the size of the page, each block and line placed where it is on the page (in points), and each span styled with its font family, size, weight, style and color. Text is escaped and nothing else from the PDF reaches the markup. In Rust: `TextPage::to_html()`.

Known limits: in the JavaScript package, CJK text in fonts without a `/ToUnicode` map comes out as U+FFFD until Adobe's maps are registered (above). Right-to-left lines are put in reading order from where their glyphs are, without explicit embeddings or isolates, so a line that mixes directions may come in another word order than it was written in.

### OCR

`@sahil_fruitwala/quire-pdf-ocr`, a package of its own, makes scanned pages searchable: it reads their text with Tesseract and adds it over the scan as invisible text. The page looks as before, and `pageText`, `search` and PDF viewers find the words. It runs in workers, on this machine only.

```js
import { loadOcr } from "@sahil_fruitwala/quire-pdf-ocr";

await using ocr = await loadOcr({ workers: 2 });
await ocr.addTextLayer(pdf, { pages: "1-10", onPage: (r) => console.log(r.page, r.words) });
```

- Pages with text are left alone; `force: true` reads them too.
- Scans in JBIG2 or JPEG 2000 need the codecs module registered, or they are reported as `skipped: "blank"`.
- `ocr.recognize(pdf, page)` gives the words, their quads and confidence without changing the document.
- A page takes a few seconds. Turned and slightly tilted pages are set right first. No handwriting.
- English comes with the package. For any other language give Tesseract's name for it and where its [model](https://github.com/tesseract-ocr/tessdata_fast) is; `+` reads several at once:

```js
await using ocr = await loadOcr({ language: "eng+ara", tessdata: { ara: "/models/ara.traineddata" } });
```

To write such a layer from another OCR engine, use `Drawing.text` with `hidden: { width }`: invisible text, stretched to the width of the word on the scan. With a font from `addFont` it takes any script; write right-to-left words as they are shown, last letter first.

### Extract images and fonts

`images` and `fonts` list what a document's pages use. `extractImage` and `extractFont` give each one as a file:

```js
import { writeFileSync } from "node:fs";

for (const image of pdf.images()) {       // or pdf.images(0) for one page
  const { data, ext } = pdf.extractImage(image);
  writeFileSync(`image-${image.ref.num}.${ext}`, data);
}

for (const [i, font] of pdf.fonts().entries()) {
  if (font.format === null) continue;     // not embedded
  const { data, ext } = pdf.extractFont(font);
  writeFileSync(`font-${i}.${ext}`, data);
}
```

Each entry says what it is (`width`, `height`, `colorSpace`, `filter` and `mask` for an image; `name`, `type`, `encoding` and `format` for a font) and which `pages` lead to it, from 0.

A JPEG or JPEG 2000 image comes out as the file stored in the PDF when that file alone shows the picture. Anything else comes out as a PNG of the image's own pixels, with colours converted and transparency as alpha. `{ type: "png" }` always gives a PNG. JBIG2 and JPEG 2000 images need the codecs module to become PNGs ([Render](#render)).

Limits:

- Inline images (written inside page content) aren't listed.
- The lists come from the pages' resources. An image or font listed there may not be drawn.
- A PNG has 8 bits per channel. 16-bit images lose precision.
- An image over 67 million pixels, such as a scanned A0 drawing, needs a larger `maxBytes`: `{ maxBytes: 1_000_000_000 }` allows 250 million. A noisy colour image somewhat under that can need it too.
- A mask finer than its image gives a PNG at the mask's size.
- In a transparent PNG, colours of faint pixels are rounded, and fully transparent pixels are black.
- A PNG doesn't use the document's output intent, so CMYK colours can differ from a rendered page.
- A CMYK JPEG comes out as an RGB PNG. `pdf.streamData(image.ref)` gives the stored data.
- An ICC profile kept in the PDF isn't in a stored JPEG. Use `{ type: "png" }` for colours as drawn.
- Fonts may be subsets, with only the glyphs the document uses. They are subject to their licence.

The same calls in the other languages, with pages from 1 in Python and C:

```python
from pathlib import Path

for image in doc.images():                 # or doc.images(1) for one page
    out = doc.extract_image(image)         # type="png" always gives a PNG
    Path(f"image-{image['ref'].num}.{out['ext']}").write_bytes(out["data"])
for i, font in enumerate(doc.fonts()):
    if font["format"] is not None:
        out = doc.extract_font(font)
        Path(f"font-{i}.{out['ext']}").write_bytes(out["data"])
```

In Rust: `Document::images`, `fonts`, `extract_image` and `extract_font`; in C `quire_images_json`, `quire_fonts_json`, `quire_extract_image` and `quire_extract_font`. They have the JBIG2 and JPEG 2000 decoders built in.

### Tables and Markdown

`pageTables` returns the tables of a page, and `pageMarkdown` writes the page as GitHub Flavored Markdown.

```js
const [table] = pdf.pageTables(0);
table.rows;          // [["Name", "Qty"], ["Apple", "2"]]
table.columnCount;   // 2
table.borders;       // "grid", "rows" or "none"
table.cells;         // [{ row, column, rowSpan, columnSpan, bbox, text }]

const md = pdf.pageMarkdown(0);                        // "# Title\n\nA paragraph.\n\n| Name | Qty |\n…"
pdf.pageTables(0, { borderless: true });               // also tables with no lines
pdf.pageMarkdown(0, { borderless: true, tables: false, readingOrder: false });
```

`rows` is a full matrix: a merged cell's text is at its top left position and `""` in the others. Lines inside a cell are joined by `\n`. Boxes are in displayed-page coordinates, as `textPage` gives them. Tables are found from the lines the page draws and where its text is, so they're a good guess, not something the PDF states.

| Kind of table | Found? |
|---|---|
| Lines around every cell, as lines, boxes or thin filled rectangles | Yes (`grid`) |
| Shaded cells without lines | Yes, when the shaded cells meet or are at most a few points apart |
| Merged cells across rows or columns | Yes, where the line between them is missing and the text runs across that place or stands on one side of it only |
| No outer left or right line | Yes |
| Horizontal rules only (LaTeX `booktabs`) | Yes (`rows`), with at least three rules of the same width; a heading over several columns becomes a merged cell |
| Partly ruled, such as striped tables | Partly. A cell is split at a column line drawn elsewhere in the table when text stands on both sides and nothing runs across it. Rows ruled only between their columns become one row per line when they read as figures: at least four lines, text in three or more columns, mostly numbers after the first. Anything else without a line between it comes out as one cell with several lines |
| No lines at all | Only with `borderless: true` (`none`): at least three rows of short text in aligned columns. Expect misses, and some false finds on forms, maps and diagrams |
| Columns of prose, bulleted lists, a table of contents with two columns | Not tables, by design. With no lines between the columns, a real two-column table with ten or more full lines of prose in one column is read as prose too |
| Inside a scanned page or a picture | No: there are no lines or text to read (an OCR text layer alone can only be found with `borderless`) |
| Text running sideways in a cell | The table is found, but that text may be out of order |
| Continued over two pages | Two tables: each page is read on its own |

A chart or a technical drawing with a grid and labels can come out as a table.

**Markdown** follows the text blocks in reading order:

- **Headings.** The body size is the size with the most characters on the page. Up to three lines (200 characters) of text at least 1.15 times that size are a heading; the largest size on the page is `#`, the next `##`, down to six levels. A bold line of at most 80 characters that stands alone in its block, at body size or above, and doesn't end in `.`, `,` or `;`, is a heading one level below those (at least `##`).
- **Paragraphs** are a block's lines joined by spaces (none between Chinese or Japanese characters). A word broken by a hyphen is joined by the rule `dehyphenate` uses (above). A new paragraph starts where a line was ended on purpose (the next word had room on it, and the next line doesn't start in lowercase), at an indented line after a finished sentence, or after a line with a dot leader and a page number, as in a table of contents.
- **Tables** are pipe tables with the first row as the header, `<br>` between a cell's lines, and merged cells' text in their first position. They stand where their first character was.
- **Lists:** bullets, and `1.`, `1)`, `a)` markers, nested by indent. Markdown has no lettered lists, so `a)` stays as text in a bullet.
- **Code:** lines wholly in a monospaced font become a fenced block, with spacing taken from where the characters are. A page typed all in such a font comes out as code. A font that shows Chinese, Japanese, Korean or fullwidth characters isn't counted as monospaced.
- **Style and links:** `**bold**`, `*italic*`, `` `code` `` and `[text](url)` for `http`, `https` and `mailto` links. Other links stay plain text. Only the first 1,000 such links of a page are kept.
- **Escaping:** characters Markdown or HTML would act on are escaped, so text from the PDF can't add Markdown or HTML markup. GitHub Flavored Markdown viewers still turn bare `www.` and `http://` text and e-mail addresses into links by themselves. Images aren't written.

Both methods draw the page to find its lines, so a page full of large pictures takes longer (up to a few seconds), and `pdf.warnings` may gain warnings from drawing, such as `missing-font`.

In Python: `doc.tables(1, borderless=True)` and `doc.markdown(1, tables=False, reading_order=False)`, with pages from 1 and the same keys. In Rust: `Document::page_tables` and `page_markdown`, with `TableOptions` and `MarkdownOptions`; in C `quire_page_tables_json` and `quire_page_markdown`. These don't encode the page's pictures, so they are several times faster.

### Word documents

A PDF page says where each character goes, not what a paragraph or a table is. Quire works that out and writes a `.docx`, so expect a good draft to edit, not the original file.

In JavaScript the converter is in `@sahil_fruitwala/quire-pdf-codecs` (the same version as the main package), as a WASM file of its own that only `./word` loads (1.8 MB, 700 KB gzipped).

```js
import { Pdf } from "@sahil_fruitwala/quire-pdf";
import { loadWord } from "@sahil_fruitwala/quire-pdf-codecs/word";

const { toDocx } = await loadWord();                     // browsers: loadWord(wasmUrl)
using pdf = Pdf.open(bytes, { password });
const { data, warnings } = toDocx(pdf);                  // data: the .docx file
toDocx(pdf, { pages: "1-3, 7", mode: "fixed" });         // pages from 1; or [1, 2, 3, 7]
toDocx(pdf, { pageBreaks: false, headers: false, borderless: true, pictureDpi: 150, keepFonts: true });
toDocx(pdf, { onProgress: ({ done, total }) => {} });
for (const { code, msg, page } of warnings) console.log(page, code, msg);   // page from 0
```

`toDocx` runs until it is done, so call it in a worker if the page must stay responsive. It doesn't change `pdf`. It also takes `layers`, as a render does.

In Python, with pages from 1:

```python
result = doc.to_docx([1, 2], mode="flow")     # {"data": bytes, "warnings": [...]}
```

In Rust, with the `docx` feature and pages from 0:

```rust
let docx = doc.to_docx(&DocxOptions::default())?;
std::fs::write("out.docx", docx.data)?;
```

In C, `quire_to_docx` with a `QuireDocxOptions` from `quire_docx_options_init` (pages from 1; warnings as JSON). From the command line:

```sh
quire to-docx in.pdf -o out.docx --pages 1-3 --mode auto
```

The options are `--no-page-breaks`, `--no-headers`, `--borderless`, `--keep-fonts` and `--dpi N`.

| Mode | What you get |
|---|---|
| `flow` | Paragraphs, headings, lists, tables and columns: text to edit |
| `fixed` | A picture of all but the text, with the text in boxes at its places: looks like the PDF, harder to edit |
| `auto` (default) | `fixed` for a page laid out freely, such as an advertisement or a slide, or whose text would take clearly more room than it has, else `flow` |

| In the PDF | In the Word document |
|---|---|
| Text, with its size, colour, bold and italic | Text |
| Larger or bold lines that stand alone | Headings |
| Bulleted and numbered lines | Lists |
| [Tables](#tables-and-markdown) | Word tables; `borderless` also finds tables with no lines |
| Text repeated at the top or bottom of pages | Headers and footers (`headers: false` leaves it in the text) |
| Web, mail and page links | Links |
| Images, charts and drawings | Pictures, at `pictureDpi` (36 to 600, default 200) |
| Equations set on their own lines | Pictures |
| Footnotes | Plain text where they stand, not Word footnotes |
| Filled form fields and free text annotations | Their text, as it is shown. Not form fields or comments |
| A font that isn't common on computers | Arial, Times New Roman or Courier New, unless `keepFonts` |
| A scanned page | A picture, with the warning `page-as-picture`. Run [OCR](#ocr) first; then the text is kept and the scan left out |

Warnings say what couldn't be kept, with the page: `page-as-picture`, `unreadable-text` (the font doesn't say what its characters are, so they are kept as a picture), `hidden-text` (a scan's text layer was used) and `page-failed` (the page or one of its pictures couldn't be read).

**Gotchas**

- Line and page breaks can move: Word lays the text out again, with its own fonts.
- The `.docx` is never encrypted, even when the PDF is.
- Hidden layers are left out. Text the page doesn't show is left out too, except an OCR layer.
- No comments or tracked changes are written.
- In the browser, a font the PDF doesn't embed needs no [substitute](#setup-node-and-browsers) for its text to come out. Text inside pictures needs one to be drawn.
- The browser reads positions to 0.001 pt, so a length can differ very slightly from the native converter's.

### Objects (low level)

For anything the functions above don't cover, read and write the PDF's objects directly:

```js
import { PdfName, PdfString, PdfRef } from "@sahil_fruitwala/quire-pdf";

const catalog = pdf.object(pdf.catalogRef);         // a plain object, one level deep
catalog.PageMode = PdfName.of("UseOutlines");       // names are PdfName; plain strings are text
pdf.setObject(pdf.catalogRef, catalog);             // write the whole object back

const page = pdf.object(pdf.pageRef(0));
const resources = pdf.resolve(page.Resources);      // follows PdfRef until a direct object
const content = pdf.streamData(page.Contents, { decoded: true });   // when /Contents is one stream

const xmp = pdf.addStream({ Type: PdfName.of("Metadata"), Subtype: PdfName.of("XML") }, xmlBytes, { encode: true });
catalog.Metadata = xmp;                             // refer to it, or a full save drops it
pdf.setObject(pdf.catalogRef, catalog);
```

Values are **copies**: changing one does nothing until you write it back with `setObject` (or `setStream` for streams, whose data you pass separately; leave the data out to keep it). Dictionaries are plain objects (keys without the slash), arrays are arrays, references are `PdfRef`, strings are `PdfString` (`.text`, `.bytes`), numbers are numbers (`bigint` past ±2⁵³). A whole number writes back as an integer, which readers accept wherever a real is expected; reading and writing back every object of a file gives the same bytes.

`setObject` needs an object that exists, with its generation; `addObject` and `addStream` return new references. A full save drops objects nothing refers to and renumbers the rest, so keep references by finding them again from the catalog or a page. Quire checks syntax, not meaning: a broken page tree saves as broken. `/Size`, `/Prev`, `/XRefStm` and `/Encrypt` belong to the writer; `setTrailerEntry` sets `/Root`, `/Info` and `/ID`.

## Errors, warnings and limits

Failures throw `QuireError` with a stable `code`, and where known `objId` and `offset`:

| Code | Meaning |
|---|---|
| `syntax`, `xref` | Malformed file that could not be recovered |
| `unsupported` | Valid but not supported (e.g. incremental save of an encrypted file) |
| `encrypted`, `password` | Unsupported security handler; wrong or missing password |
| `invalid-argument` | Bad input from your code (page out of range, unknown field, …) |
| `limit:*` | A resource limit was hit (`file-size`, `objects`, `decoded-per-stream`, `decoded-per-document`, `nesting-depth`, `ref-chain-depth`, `xref-sections`, `work`) |
| `freed`, `not-initialized` | Use after `free()`; browser used before `init()` |
| `download` | `PdfDownload` could not get the bytes: a network error (in `cause`), an HTTP status, or a file that changed |
| `internal` | A bug. Please report it |

```js
try { Pdf.open(bytes); }
catch (e) {
  if (e instanceof QuireError && e.code === "password") askForPassword();
  else throw e;
}
```

Quire repairs damaged files where it can and reports what it fixed in `pdf.warnings` (`{ code, msg, objId?, offset? }`), capped per code. `Pdf.open(bytes, { strict: true })` turns warnings into errors.

If a file showed damage as it was read, a full save also writes each damaged page content stream as a valid one holding what can be read of it (D275). When nothing else in the file showed damage, damaged content is copied as it is. So are damaged images and fonts. An `incremental` save keeps the original bytes.

**Limits protect against hostile input.** Override them for trusted large files:

```js
Pdf.open(bytes, { limits: { maxFileSize: 2 ** 30, maxDecodedPerDocument: 4 * 2 ** 30 } });
```

The fields are `maxFileSize`, `maxObjects`, `maxDecodedPerStream`, `maxDecodedPerDocument`, `maxNestingDepth`, `maxRefChainDepth`, `maxXrefSections` and `maxWarningsPerCode`. Despite its name, `maxDecodedPerDocument` counts each operation (a save, render or text extraction) on its own, so repeated saves of one document give the same output.

The work one page can cause is limited too, and so is what all pages of a file cause together, so a file of many crafted pages can't keep Quire busy for long. Past either limit the call fails with `limit:work`. Each page counts once, however often you draw it. These two limits have no option.

## Performance

- **Reuse the `Pdf`** for several edits; opening parses the file each time.
- **Lossy image work is the slow part.** `saveAsync` and `compressAsync` run it on Web Workers (`worker_threads` in Node). `workers` defaults to the core count, up to 8; with `1`, without `images`, or where workers can't start, it runs on the calling thread. The result is byte-identical to `save()`. Edits to the `Pdf` throw until the promise settles.
- **Many pages to render:** `RenderPool` keeps workers up, each with the document open, and renders pages side by side (see [Render](#render)).
- **Large outputs:** `saveTo` streams into a sink instead of holding the file twice.
- **Browsers:** run Quire in a Web Worker so the UI thread stays responsive; each worker needs its own `init()` and its own `registerFonts()`.
- **Binary size** is about 2.6 MiB. Fonts are separate packages loaded only when you render.

## Gotchas

- **Free your `Pdf`.** Prefer `using`. Leaked handles keep their memory.
- **Mind 0- vs 1-based pages** (see [Core concepts](#core-concepts)).
- **Setting `metadata` replaces everything**, so spread the existing value.
- **`incremental` save** keeps the original bytes, including anything you redacted. Use a full save after `redact`.
- **Output is decrypted** when the input was encrypted. Pass `encrypt` to `save` to keep it protected.
- **Merging invalidates signatures**, so signed fields come out empty. Sign after merging.
- **Warnings are not errors.** Check `pdf.warnings` for repairs and dropped features after `open` and `merge`.
