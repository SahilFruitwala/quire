# @sahil_fruitwala/quire-pdf-cmaps

Adobe's CMaps for [`@sahil_fruitwala/quire-pdf`](https://www.npmjs.com/package/@sahil_fruitwala/quire-pdf). Japanese, Chinese and Korean PDFs often use fonts with no `/ToUnicode` map, and their text can only be extracted or searched with these tables: the CID → Unicode maps of the five character collections, and the predefined encodings that older PDFs name, such as `90ms-RKSJ-H`, `GBK-EUC-H`, `ETen-B5-H` and `KSCms-UHC-H`.

Version 2.x needs `@sahil_fruitwala/quire-pdf` 1.42 or later: earlier releases refuse the encoding maps.

```sh
npm install @sahil_fruitwala/quire-pdf-cmaps
```

## Use

Register before opening the documents that need them:

```js
import { Pdf, registerCidMaps } from "@sahil_fruitwala/quire-pdf";
import { loadCidMaps } from "@sahil_fruitwala/quire-pdf-cmaps";

registerCidMaps(await loadCidMaps());      // or { collections: ["Adobe-Japan1"] }

using pdf = Pdf.open(bytes);
console.log(pdf.pageText(0));
```

Collections: `Adobe-Japan1`, `Adobe-GB1`, `Adobe-CNS1`, `Adobe-Korea1`, `Adobe-KR`.

`loadCidMaps` gives each chosen collection's CID → Unicode map and every one of its encodings (`Adobe-KR` has none). The encodings ship as one file per collection (`manifest` lists the Unicode maps, `encodings` these files), so a browser makes at most nine requests.

## Bundlers

The browser entry names each file with `new URL("./File", import.meta.url)`. Vite and webpack 5 follow this (Rollup needs a plugin such as `@web/rollup-plugin-import-meta-assets`): a build emits every file, and `loadCidMaps` fetches only the ones you ask for.

The dev server of Vite before version 8 moves dependencies while pre-bundling them, which breaks those URLs, so exclude this package there:

```js
// vite.config.js
export default { optimizeDeps: { exclude: ["@sahil_fruitwala/quire-pdf-cmaps"] } };
```

## Licence

BSD-3-Clause (Adobe). See `LICENSE.txt`, `LICENSE-cmap-resources.txt` and `NOTICE.txt` in the package.
