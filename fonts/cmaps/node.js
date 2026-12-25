// Node entry: read the CMap files next to this module.
import { readFile } from "node:fs/promises";
import { load } from "./load.js";

export { encodings, manifest } from "./manifest.js";

const read = async (f) => new Uint8Array(await readFile(new URL(f, import.meta.url)));

/**
 * Load the CMaps as `Uint8Array[]`, ready for `registerCidMaps` from
 * @sahil_fruitwala/quire-pdf. `collections` limits which are read.
 */
export async function loadCidMaps({ collections } = {}) {
  return load(read, collections);
}
