# @sahil_fruitwala/quire-pdf-ocr

Makes scanned PDFs searchable: reads the text on a page with
[Tesseract](https://github.com/tesseract-ocr/tesseract) compiled to
WebAssembly, and adds it to the page as invisible text that can be selected,
searched and extracted. For browsers and Node, with
[`@sahil_fruitwala/quire-pdf`](https://www.npmjs.com/package/@sahil_fruitwala/quire-pdf).
Nothing leaves the machine.

```sh
npm install @sahil_fruitwala/quire-pdf @sahil_fruitwala/quire-pdf-ocr
```

```js
import init, { Pdf } from "@sahil_fruitwala/quire-pdf";
import { loadOcr } from "@sahil_fruitwala/quire-pdf-ocr";

await init();
const pdf = Pdf.open(bytes);
const ocr = await loadOcr({ workers: 2 });
const pages = await ocr.addTextLayer(pdf, {
  onPage: ({ page, words, skipped }) => console.log(page + 1, skipped ?? `${words} words`),
});
const searchable = pdf.save();
await ocr.close();
pdf.free();
```

Pages that already have text are left alone (`force: true` reads them too).
Every page is read before any is changed, so an abort (`signal`) or an error
leaves the document as it was. To get the text without changing the document:

```js
const { text, lines, confidence } = await ocr.recognize(pdf, 0);
```

Positions are in points on the page as shown (from its top left, after
`/Rotate` and the CropBox), as for `pdf.draw`.

## Languages

English comes with the package. For any other language, get its model, a
`.traineddata` file, from
[tessdata_fast](https://github.com/tesseract-ocr/tessdata_fast) (small and
fast), [tessdata_best](https://github.com/tesseract-ocr/tessdata_best) or your
own training, and name it as the file is named:

```js
// From a folder: a URL, or in Node also a path. It must have every language named.
await loadOcr({ language: "deu", tessdata: "/models" });
// Or one by one, as a URL, a path or bytes. "eng" may be left out.
await loadOcr({ language: "eng+ara", tessdata: { ara: new URL("./ara.traineddata", import.meta.url) } });
```

- `+` reads several languages at once: each reads the page, and each word is
  taken from the one surest of it. That takes as many times as long.
- `script/Latin` and the like, models for all languages of a script, work too.
- Vertical Japanese and Chinese need the `_vert` models (`jpn_vert`); the
  page's `angle` is then 90.
- Chinese, Japanese and Thai words have no space between them, in `text` as on
  the page; `space` on each word says so.
- Korean pages in several columns may be read across the columns.

## Scans Quire can't decode by itself

Scans are often JBIG2 or JPEG 2000. Register
[`@sahil_fruitwala/quire-pdf-codecs`](https://www.npmjs.com/package/@sahil_fruitwala/quire-pdf-codecs)
first, or those pages render empty and are reported as `skipped: "blank"`:

```js
import { registerCodecs } from "@sahil_fruitwala/quire-pdf";
import { loadCodecs } from "@sahil_fruitwala/quire-pdf-codecs";

registerCodecs(await loadCodecs());
```

## What to expect

- Printed text, scanned or photographed, at 150 dpi or better. Handwriting is
  not read.
- Pages turned by quarter turns and tilted by up to 5° are straightened for
  reading (`straighten: false` skips that). Which way up a page is can't
  always be told from very little text, or from capitals and digits alone;
  such a page is usually read as it lies.
- A page takes from a second to several, by how much text it has; a turned page
  about twice as long, or more. Each worker holds its own copy of the engine
  and model for each language, about 60 MB, and up to a couple
  of hundred after a full page at 300 dpi.

## Loading

The engine (`tesseract-core.wasm`, about 1.8 MB) and the model
(`eng.traineddata`, about 4.1 MB) load when `loadOcr` is called, from next to
the package's modules; `wasmUrl` and
`tessdata` point elsewhere. The engine
runs only in workers and needs WebAssembly SIMD, as Quire does. With Vite, set
`worker: { format: "es" }` and add the package to `optimizeDeps.exclude`.

In browsers those are module workers, which Firefox has since version 114. It
is tested in Chromium, in Firefox 115 and later, and in Safari 17 and later.

## Licences

Quire's code is under the Quire Attribution License. The engine and model are
under BSD-2-Clause and Apache-2.0; see `NOTICE.txt`.
