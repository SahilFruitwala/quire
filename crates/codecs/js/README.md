# @sahil_fruitwala/quire-pdf-codecs

Optional parts of [`@sahil_fruitwala/quire-pdf`](https://www.npmjs.com/package/@sahil_fruitwala/quire-pdf): image decoders for **JBIG2**, **JPEG 2000** and **WebP**, a **text shaper** for Arabic, Hebrew, Indic, Thai and other such scripts, [TrueType instructions](#truetype-instructions) for fonts that need them, [signature verification](#verify-signatures), [barcodes](#barcodes), and [PDF to Word](#word-documents). They are separate WASM modules so the main package stays small.

You need this when:

- rendering scanned or archival PDFs that use JBIG2 or JPEG 2000 images (without it those images are left blank)
- opening WebP files, or WebP pages inside a CBZ/CBT archive
- redacting part of a JBIG2 or JPEG 2000 image (without it `redact` removes the whole image)
- writing right-to-left or complex-script text with an embedded font (the shaper, below)
- rendering PDFs whose text has strokes missing or misplaced, as with DFKaiShu and MingLiU ([TrueType instructions](#truetype-instructions))

## Install

Use the same version as the main package.

```sh
npm install @sahil_fruitwala/quire-pdf @sahil_fruitwala/quire-pdf-codecs
```

## Use

Register once, before opening the documents that need it:

```js
import { readFile, writeFile } from "node:fs/promises";
import { Pdf, registerCodecs } from "@sahil_fruitwala/quire-pdf";
import { loadCodecs } from "@sahil_fruitwala/quire-pdf-codecs";

registerCodecs(await loadCodecs());

using pdf = Pdf.open(await readFile("scan.pdf"));
const png = pdf.renderPageImage(0, { scale: 2 });
await writeFile("page1.png", png.data);
```

In browsers, call the main package's `init()` first. `loadCodecs(url)` takes where to fetch `quire_codecs_bg.wasm` from if it isn't next to the module:

```js
import init, { registerCodecs } from "@sahil_fruitwala/quire-pdf";
import { loadCodecs } from "@sahil_fruitwala/quire-pdf-codecs";
import codecsUrl from "@sahil_fruitwala/quire-pdf-codecs/quire_codecs_bg.wasm?url"; // Vite syntax

await init();
registerCodecs(await loadCodecs(codecsUrl));
```

With `RenderPool`, pass the package name so each worker loads it: `RenderPool.open(bytes, { codecs: "@sahil_fruitwala/quire-pdf-codecs" })`.

`clearCodecs()` from the main package unregisters them.

## Text shaping

The shaper is its own module, loaded only if you ask for it. With it, `drawText` and `Drawing.text` join Arabic letters, form Indic conjuncts, place vowel and tone marks and lay right-to-left text out right to left:

```js
import { Pdf, registerShaper } from "@sahil_fruitwala/quire-pdf";
import { loadShaper } from "@sahil_fruitwala/quire-pdf-codecs/shaping";

registerShaper(await loadShaper());

using pdf = Pdf.create();
pdf.insertBlankPage(1);
const font = pdf.addFont(await readFile("NotoNaskhArabic-Regular.ttf"));
pdf.drawText(0, "مرحبا بالعالم", [40, 40, 400, 100], { font, size: 24, align: "right" });
```

In browsers, `loadShaper(url)` takes where to fetch `quire_shaping_bg.wasm` from (`@sahil_fruitwala/quire-pdf-codecs/quire_shaping_bg.wasm`) if it isn't next to the module. Without a shaper such text is written one character after another, unjoined and left to right, with one console warning. `clearShaper()` unregisters it.

Quire extracts shaped text as written, except that lines mixing directions may come in another word order, and Nastaliq fonts, which stack letters diagonally, may get spaces or line breaks inside words; bidi controls and U+200B are not kept. Other readers may split or reorder Arabic and Hebrew words, as they do for PDFs printed from Chrome (measured with Noto Naskh Arabic, Noto Sans Arabic, Noto Nastaliq Urdu and Noto Sans Hebrew in pdf.js, Poppler and MuPDF); Hindi and Thai came out exact in all of them.

The font must be a TrueType font that covers the script. Thai, Lao, Khmer and Myanmar text has no spaces between words and no dictionary is used, so lines break only at spaces and zero-width spaces (U+200B): add those where a line may break. Latin-only paragraphs are written as before, without kerning or ligatures.

## TrueType instructions

Some TrueType fonts (DFKaiShu, MingLiU and such) are only drawn right by running their instructions, which put the parts of glyphs in place. A module of its own does that:

```js
import { registerFontInstructions } from "@sahil_fruitwala/quire-pdf";
import { loadFontInstructions } from "@sahil_fruitwala/quire-pdf-codecs/instructions";

registerFontInstructions(await loadFontInstructions());
```

In browsers, `loadFontInstructions(url)` takes where to fetch `quire_instructions_bg.wasm` from (`@sahil_fruitwala/quire-pdf-codecs/quire_instructions_bg.wasm`) if it isn't next to the module. With `RenderPool`, pass `fontInstructions: "@sahil_fruitwala/quire-pdf-codecs/instructions"`. Without it such fonts are drawn as they are stored, with no warning. `clearFontInstructions()` unregisters it. Instructions run for the glyphs drawn, and a font gets 2 seconds of them each time it is loaded: after that its glyphs are drawn as stored, so what a crafted font draws can depend on the machine's speed.

## Verify signatures

The package also holds signature verification, as a separate WASM file that only `./signatures` loads:

```js
import { readFile } from "node:fs/promises";
import { loadSignatures } from "@sahil_fruitwala/quire-pdf-codecs/signatures";

const { verifySignatures } = await loadSignatures();
const reports = verifySignatures(await readFile("signed.pdf"), {
  trustedRoots: await readFile("root.pem", "utf8"), // Quire ships none
});
for (const r of reports) console.log(r.field, r.integrity.status, r.laterChanges.kind, r.trust.status);
```

In browsers, `loadSignatures(url)` takes where to fetch `quire_signatures_bg.wasm` from if it isn't next to the module (`@sahil_fruitwala/quire-pdf-codecs/quire_signatures_bg.wasm`). It doesn't need the main package.

An intact signature is not a trusted one, and revocation is never checked: read [Verify signatures](https://github.com/SahilFruitwala/quire/blob/master/docs/GUIDE.md#verify-signatures) before acting on a report.

## Barcodes

Making and reading barcodes is in a separate WASM file too, loaded only by `./barcodes`:

```js
import { readFile, writeFile } from "node:fs/promises";
import { Pdf, Drawing } from "@sahil_fruitwala/quire-pdf";
import { loadBarcodes } from "@sahil_fruitwala/quire-pdf-codecs/barcodes";

const { createBarcode, readPageBarcodes } = await loadBarcodes();
using pdf = Pdf.open(await readFile("label.pdf"));
const code = createBarcode("qrcode", "https://example.com");
pdf.draw(0, code.drawOn(new Drawing(), [40, 40, 140, 140])); // points, from the top left
for (const b of readPageBarcodes(pdf, 0)) console.log(b.kind, b.text, b.rect);
await writeFile("out.pdf", pdf.save());
```

In browsers, `loadBarcodes(url)` takes where to fetch `quire_barcodes_bg.wasm` from if it isn't next to the module (`@sahil_fruitwala/quire-pdf-codecs/quire_barcodes_bg.wasm`). Only `drawOn` and `readPageBarcodes` need the main package: `readBarcodes({ data, width, height })` reads a gray image, one byte per pixel.

`databar`, `databarexpanded`, `maxicode`, `microqrcode` and `rmqrcode` are read but not made. No background is painted, so draw on a light part of the page.

## Word documents

Converting a PDF to `.docx` is in a separate WASM file too, loaded only by `./word`:

```js
import { Pdf } from "@sahil_fruitwala/quire-pdf";
import { loadWord } from "@sahil_fruitwala/quire-pdf-codecs/word";

const { toDocx } = await loadWord();
using pdf = Pdf.open(bytes);
const { data, warnings } = toDocx(pdf);   // options: pages (from 1), mode, pageBreaks, headers, …
```

In browsers, `loadWord(url)` takes where to fetch `quire_word_bg.wasm` from if it isn't next to the module (`@sahil_fruitwala/quire-pdf-codecs/quire_word_bg.wasm`). Use the same version as the main package. A scanned page becomes a picture: run OCR first. [What becomes what](https://github.com/SahilFruitwala/quire/blob/master/docs/GUIDE.md#word-documents).

## Limits

JBIG2 data that uses the extended generic template, or Huffman-coded text regions with refinement or custom tables (both unconfirmed by any reference decoder), isn't decoded; everything else is, arithmetic, MMR or Huffman coded.

## Licence

Quire Attribution License (see `LICENSE`). Third-party notices ship in the package.
