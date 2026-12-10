# @sahil_fruitwala/quire-pdf-fonts-cjk

Chinese, Japanese and Korean substitute fonts for rendering with [`@sahil_fruitwala/quire-pdf`](https://www.npmjs.com/package/@sahil_fruitwala/quire-pdf): Noto Sans JP, KR, SC and TC (regular). Needed only when a PDF uses a CJK font without embedding it.

> **Not on npm yet.** Until it is published, build it from the [repository](https://github.com/SahilFruitwala/quire) with `python3 scripts/build-fonts.py` (needs `fonttools` and `dpkg-deb`), then `npm install ./target/fonts/quire-fonts-cjk`.

## Use

The fonts are large, so load only the scripts you need:

```js
import { registerFonts } from "@sahil_fruitwala/quire-pdf";
import { loadFonts } from "@sahil_fruitwala/quire-pdf-fonts-cjk";

registerFonts(await loadFonts({ slots: ["cjk-japanese"] }));
```

Slots: `cjk-japanese`, `cjk-korean`, `cjk-simplified`, `cjk-traditional`.

## Licence

OFL-1.1. See `OFL.txt` and `NOTICE.txt` in the package.
