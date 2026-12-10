# @sahil_fruitwala/quire-pdf-cmaps

Adobe's CID → Unicode maps for [`@sahil_fruitwala/quire-pdf`](https://www.npmjs.com/package/@sahil_fruitwala/quire-pdf). Japanese, Chinese and Korean PDFs often use fonts with no `/ToUnicode` map, and their text can only be extracted or searched with these tables.

> **Not on npm yet.** Until it is published, build it from the [repository](https://github.com/SahilFruitwala/quire) with `python3 scripts/build-fonts.py` (needs `fonttools` and `dpkg-deb`), then `npm install ./target/fonts/quire-cmaps`.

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

## Licence

BSD-3-Clause (Adobe). See `LICENSE.txt` and `NOTICE.txt` in the package.
