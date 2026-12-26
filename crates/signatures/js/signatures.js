// Browser and bundler entry: fetch and instantiate the signatures module.
import rawInit, { verifySignatures } from "./quire_signatures.js";
import { wrap } from "./signatures-common.js";

let pending;

/**
 * Load the signatures module once; resolves to `{ verifySignatures }`.
 * `input` is where to fetch the `.wasm` from (default: next to this file).
 */
export function loadSignatures(input) {
  pending ??= rawInit(input === undefined ? undefined : { module_or_path: input })
    .then(() => ({ verifySignatures: wrap(verifySignatures) }));
  return pending;
}
