# @sahil_fruitwala/quire-pdf-codecs

Optional image decoders for [`@sahil_fruitwala/quire-pdf`](https://www.npmjs.com/package/@sahil_fruitwala/quire-pdf): **JBIG2**, **JPEG 2000** and **WebP**, and, as a module of its own, [signature verification](#verify-signatures). They are separate WASM modules so the main package stays small.

You need this when:

- rendering scanned or archival PDFs that use JBIG2 or JPEG 2000 images (without it those images are left blank)
- opening WebP files, or WebP pages inside a CBZ/CBT archive
- redacting part of a JBIG2 or JPEG 2000 image (without it `redact` removes the whole image)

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

## Limits

JBIG2 data that uses the extended generic template, or Huffman-coded text regions with refinement or custom tables (both unconfirmed by any reference decoder), isn't decoded; everything else is, arithmetic, MMR or Huffman coded.

## Licence

Quire Attribution License (see `LICENSE`). Third-party notices ship in the package.
