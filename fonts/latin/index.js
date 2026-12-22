// Browser and bundler entry: fetch the font files next to this module.
import { manifest } from "./manifest.js";

export { manifest };

// One literal `new URL(…, import.meta.url)` per file in manifest.js: bundlers
// (Vite, webpack, Rollup) emit the files they can read here, and can't follow
// a computed name.
const urls = {
  "LiberationSans-Regular.ttf": new URL("./LiberationSans-Regular.ttf", import.meta.url),
  "LiberationSans-Bold.ttf": new URL("./LiberationSans-Bold.ttf", import.meta.url),
  "LiberationSans-Italic.ttf": new URL("./LiberationSans-Italic.ttf", import.meta.url),
  "LiberationSans-BoldItalic.ttf": new URL("./LiberationSans-BoldItalic.ttf", import.meta.url),
  "LiberationSerif-Regular.ttf": new URL("./LiberationSerif-Regular.ttf", import.meta.url),
  "LiberationSerif-Bold.ttf": new URL("./LiberationSerif-Bold.ttf", import.meta.url),
  "LiberationSerif-Italic.ttf": new URL("./LiberationSerif-Italic.ttf", import.meta.url),
  "LiberationSerif-BoldItalic.ttf": new URL("./LiberationSerif-BoldItalic.ttf", import.meta.url),
  "CourierPrime-Regular.otf": new URL("./CourierPrime-Regular.otf", import.meta.url),
  "LiberationMono-Regular.ttf": new URL("./LiberationMono-Regular.ttf", import.meta.url),
  "CourierPrime-Bold.otf": new URL("./CourierPrime-Bold.otf", import.meta.url),
  "LiberationMono-Bold.ttf": new URL("./LiberationMono-Bold.ttf", import.meta.url),
  "CourierPrime-Italic.otf": new URL("./CourierPrime-Italic.otf", import.meta.url),
  "LiberationMono-Italic.ttf": new URL("./LiberationMono-Italic.ttf", import.meta.url),
  "CourierPrime-BoldItalic.otf": new URL("./CourierPrime-BoldItalic.otf", import.meta.url),
  "LiberationMono-BoldItalic.ttf": new URL("./LiberationMono-BoldItalic.ttf", import.meta.url),
  "NotoSansMath-Regular.subset.ttf": new URL("./NotoSansMath-Regular.subset.ttf", import.meta.url),
  "NotoSansSymbols-Regular.subset.ttf": new URL("./NotoSansSymbols-Regular.subset.ttf", import.meta.url),
  "NotoSansSymbols2-Regular.subset.ttf": new URL("./NotoSansSymbols2-Regular.subset.ttf", import.meta.url),
};

/**
 * Load the fonts as `{ slot: Uint8Array[] }`, ready for `registerFonts`
 * from @sahil_fruitwala/quire-pdf. `slots` limits which are fetched.
 */
export async function loadFonts({ slots } = {}) {
  const out = {};
  await Promise.all(Object.entries(manifest)
    .filter(([slot]) => !slots || slots.includes(slot))
    .map(async ([slot, files]) => {
      out[slot] = await Promise.all(files.map(async (f) => {
        const r = await fetch(urls[f]);
        if (!r.ok) throw new Error(`could not fetch ${f}: ${r.status}`);
        return new Uint8Array(await r.arrayBuffer());
      }));
    }));
  return out;
}
