// Browser and bundler entry: fetch the CMap files next to this module.
import { manifest } from "./manifest.js";

export { manifest };

/**
 * Load the CMaps as `Uint8Array[]`, ready for `registerCidMaps` from
 * @sahil_fruitwala/quire-pdf. `collections` limits which are fetched.
 */
export async function loadCidMaps({ collections } = {}) {
  return Promise.all(Object.entries(manifest)
    .filter(([c]) => !collections || collections.includes(c))
    .map(async ([, f]) => {
      const r = await fetch(new URL(f, import.meta.url));
      if (!r.ok) throw new Error(`could not fetch ${f}: ${r.status}`);
      return new Uint8Array(await r.arrayBuffer());
    }));
}
