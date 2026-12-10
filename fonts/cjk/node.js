// Node entry: read the font files next to this module.
import { readFile } from "node:fs/promises";
import { manifest } from "./manifest.js";

export { manifest };

/**
 * Load the fonts as `{ slot: Uint8Array[] }`, ready for `registerFonts`
 * from @sahil_fruitwala/quire-pdf. `slots` limits which are read.
 */
export async function loadFonts({ slots } = {}) {
  const out = {};
  await Promise.all(Object.entries(manifest)
    .filter(([slot]) => !slots || slots.includes(slot))
    .map(async ([slot, files]) => {
      out[slot] = await Promise.all(files.map(async (f) => new Uint8Array(await readFile(new URL(f, import.meta.url)))));
    }));
  return out;
}
