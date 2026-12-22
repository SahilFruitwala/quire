// Browser and bundler entry: fetch the font files next to this module.
import { manifest } from "./manifest.js";

export { manifest };

// One literal `new URL(…, import.meta.url)` per file in manifest.js: bundlers
// (Vite, webpack, Rollup) emit the files they can read here, and can't follow
// a computed name.
const urls = {
  "NotoSansJP-Regular.otf": new URL("./NotoSansJP-Regular.otf", import.meta.url),
  "NotoSansKR-Regular.otf": new URL("./NotoSansKR-Regular.otf", import.meta.url),
  "NotoSansSC-Regular.otf": new URL("./NotoSansSC-Regular.otf", import.meta.url),
  "NotoSansTC-Regular.otf": new URL("./NotoSansTC-Regular.otf", import.meta.url),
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
