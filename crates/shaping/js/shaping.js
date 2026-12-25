// Browser and bundler entry: fetch and instantiate the shaping module.
import rawInit, { shape } from "./quire_shaping.js";

let pending;

/**
 * Load the shaping module once; resolves to the shaper, ready for
 * `registerShaper` from @sahil_fruitwala/quire-pdf. `input` is where to fetch
 * the `.wasm` from (default: next to this file).
 */
export function loadShaper(input) {
  pending ??= rawInit(input === undefined ? undefined : { module_or_path: input }).then(() => ({ shape }));
  return pending;
}
