# @sahil_fruitwala/quire-pdf-fonts

Substitute fonts for rendering with [`@sahil_fruitwala/quire-pdf`](https://www.npmjs.com/package/@sahil_fruitwala/quire-pdf). PDFs often use Helvetica, Times or Courier without embedding them; without a substitute, Quire leaves that text out of the render.

Contains Liberation Sans, Serif and Mono and Courier Prime (metric-compatible with Helvetica, Times and Courier) plus Noto symbol fonts.

> **Not on npm yet.** Until it is published, build it from the [repository](https://github.com/SahilFruitwala/quire) with `python3 scripts/build-fonts.py --latin-only` (needs `fonttools` and `dpkg-deb`), then `npm install ./target/fonts/quire-fonts`.

## Use

```js
import { Pdf, registerFonts } from "@sahil_fruitwala/quire-pdf";
import { loadFonts } from "@sahil_fruitwala/quire-pdf-fonts";

registerFonts(await loadFonts());          // once per WASM instance

using pdf = Pdf.open(bytes);
const page = pdf.renderPage(0, { scale: 2 });
```

`loadFonts({ slots: ["sans", "serif"] })` loads only those slots.

## Licence

OFL-1.1. See `OFL.txt` and `NOTICE.txt` in the package.
