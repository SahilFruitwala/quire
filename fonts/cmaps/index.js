// Browser and bundler entry: fetch the CMap files next to this module.
import { load } from "./load.js";

export { encodings, manifest } from "./manifest.js";

// One literal `new URL(…, import.meta.url)` per file in manifest.js: bundlers
// (Vite, webpack, Rollup) emit the files they can read here, and can't follow
// a computed name.
const urls = {
  "Adobe-Japan1-UCS2": new URL("./Adobe-Japan1-UCS2", import.meta.url),
  "Adobe-GB1-UCS2": new URL("./Adobe-GB1-UCS2", import.meta.url),
  "Adobe-CNS1-UCS2": new URL("./Adobe-CNS1-UCS2", import.meta.url),
  "Adobe-Korea1-UCS2": new URL("./Adobe-Korea1-UCS2", import.meta.url),
  "Adobe-KR-UCS2": new URL("./Adobe-KR-UCS2", import.meta.url),
  "Adobe-Japan1-encodings": new URL("./Adobe-Japan1-encodings", import.meta.url),
  "Adobe-GB1-encodings": new URL("./Adobe-GB1-encodings", import.meta.url),
  "Adobe-CNS1-encodings": new URL("./Adobe-CNS1-encodings", import.meta.url),
  "Adobe-Korea1-encodings": new URL("./Adobe-Korea1-encodings", import.meta.url),
};

async function read(f) {
  const r = await fetch(urls[f]);
  if (!r.ok) throw new Error(`could not fetch ${f}: ${r.status}`);
  return new Uint8Array(await r.arrayBuffer());
}

/**
 * Load the CMaps as `Uint8Array[]`, ready for `registerCidMaps` from
 * @sahil_fruitwala/quire-pdf. `collections` limits which are fetched.
 */
export async function loadCidMaps({ collections } = {}) {
  return load(read, collections);
}
