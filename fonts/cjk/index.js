// Browser and bundler entry: fetch the font files next to this module.
import { manifest } from "./manifest.js";

export { manifest };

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
        const r = await fetch(new URL(f, import.meta.url));
        if (!r.ok) throw new Error(`could not fetch ${f}: ${r.status}`);
        return new Uint8Array(await r.arrayBuffer());
      }));
    }));
  return out;
}
