// Browser and bundler entry: fetch and instantiate the codecs module.
import rawInit, { jbig2, jpx, webp } from "./quire_codecs.js";

let pending;

/**
 * Load the codecs module once; resolves to the decoders, ready for
 * `registerCodecs` from @sahil_fruitwala/quire-pdf. `input` is where to fetch
 * the `.wasm` from (default: next to this file).
 */
export function loadCodecs(input) {
  pending ??= rawInit(input === undefined ? undefined : { module_or_path: input }).then(() => ({ jbig2, jpx, webp }));
  return pending;
}
