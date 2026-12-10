// Node entry: read the CMap files next to this module.
import { readFile } from "node:fs/promises";
import { manifest } from "./manifest.js";

export { manifest };

/**
 * Load the CMaps as `Uint8Array[]`, ready for `registerCidMaps` from
 * @sahil_fruitwala/quire-pdf. `collections` limits which are read.
 */
export async function loadCidMaps({ collections } = {}) {
  return Promise.all(Object.entries(manifest)
    .filter(([c]) => !collections || collections.includes(c))
    .map(async ([, f]) => new Uint8Array(await readFile(new URL(f, import.meta.url)))));
}
