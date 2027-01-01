// Browser and bundler entry: fetch and instantiate the word module.
import rawInit, { Writer, parsePages, pictureWindow } from "./quire_word.js";
import { wrap } from "./word-common.js";

let pending;

/**
 * Load the word module once; resolves to the converter. `input` is where to
 * fetch the `.wasm` from (default: next to this file).
 */
export function loadWord(input) {
  pending ??= rawInit(input === undefined ? undefined : { module_or_path: input })
    .then(() => wrap({ Writer, parsePages, pictureWindow }));
  return pending;
}
