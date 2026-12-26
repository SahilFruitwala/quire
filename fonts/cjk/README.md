# @sahil_fruitwala/quire-pdf-fonts-cjk

Chinese, Japanese and Korean substitute fonts for rendering with [`@sahil_fruitwala/quire-pdf`](https://www.npmjs.com/package/@sahil_fruitwala/quire-pdf): Noto Sans JP, KR, SC and TC (regular). Needed only when a PDF uses a CJK font without embedding it.

```sh
npm install @sahil_fruitwala/quire-pdf-fonts-cjk
```

## Use

The fonts are large, so load only the scripts you need:

```js
import { registerFonts } from "@sahil_fruitwala/quire-pdf";
import { loadFonts } from "@sahil_fruitwala/quire-pdf-fonts-cjk";

registerFonts(await loadFonts({ slots: ["cjk-japanese"] }));
```

Slots: `cjk-japanese`, `cjk-korean`, `cjk-simplified`, `cjk-traditional`.

Or let Quire ask for only what a page turns out to need: `await pdf.loadMissingFonts(loadFonts)` after a render, then render again ([guide](https://github.com/SahilFruitwala/quire/blob/master/docs/GUIDE.md#render)).

## Bundlers

The browser entry names each file with `new URL("./File", import.meta.url)`. Vite and webpack 5 follow this (Rollup needs a plugin such as `@web/rollup-plugin-import-meta-assets`): a build emits every file, and `loadFonts` fetches only the ones you ask for.

The dev server of Vite before version 8 moves dependencies while pre-bundling them, which breaks those URLs, so exclude this package there:

```js
// vite.config.js
export default { optimizeDeps: { exclude: ["@sahil_fruitwala/quire-pdf-fonts-cjk"] } };
```

## Licence

OFL-1.1. See `OFL.txt` and `NOTICE.txt` in the package.
