# @sahil_fruitwala/quire-pdf-fonts

Substitute fonts for rendering with [`@sahil_fruitwala/quire-pdf`](https://www.npmjs.com/package/@sahil_fruitwala/quire-pdf). PDFs often use Helvetica, Times or Courier without embedding them; without a substitute, Quire leaves that text out of the render.

Contains Liberation Sans, Serif and Mono and Courier Prime (metric-compatible with Helvetica, Times and Courier) plus Noto symbol fonts.

```sh
npm install @sahil_fruitwala/quire-pdf-fonts
```

## Use

```js
import { Pdf, registerFonts } from "@sahil_fruitwala/quire-pdf";
import { loadFonts } from "@sahil_fruitwala/quire-pdf-fonts";

registerFonts(await loadFonts());          // once per WASM instance

using pdf = Pdf.open(bytes);
const page = pdf.renderPage(0, { scale: 2 });
```

`loadFonts({ slots: ["sans", "serif"] })` loads only those slots.

Or let Quire ask for only what a page turns out to need: `await pdf.loadMissingFonts(loadFonts)` after a render, then render again ([guide](https://github.com/SahilFruitwala/quire/blob/master/docs/GUIDE.md#render)).

## Bundlers

The browser entry names each file with `new URL("./File", import.meta.url)`. Vite and webpack 5 follow this (Rollup needs a plugin such as `@web/rollup-plugin-import-meta-assets`): a build emits every file, and `loadFonts` fetches only the ones you ask for.

The dev server of Vite before version 8 moves dependencies while pre-bundling them, which breaks those URLs, so exclude this package there:

```js
// vite.config.js
export default { optimizeDeps: { exclude: ["@sahil_fruitwala/quire-pdf-fonts"] } };
```

## Licence

OFL-1.1. See `OFL.txt` and `NOTICE.txt` in the package.
