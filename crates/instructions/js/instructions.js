// Browser and bundler entry: fetch and instantiate the instructions module.
import rawInit, { open } from "./quire_instructions.js";

let pending;

/**
 * Load the TrueType instructions module once; resolves to it, ready for
 * `registerFontInstructions` from @sahil_fruitwala/quire-pdf. `input` is where
 * to fetch the `.wasm` from (default: next to this file).
 */
export function loadFontInstructions(input) {
  pending ??= rawInit(input === undefined ? undefined : { module_or_path: input }).then(() => ({ open }));
  return pending;
}
