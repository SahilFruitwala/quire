// Browser and bundler entry: fetch and instantiate the barcodes module.
import rawInit, { createBarcode, readBarcodes } from "./quire_barcodes.js";
import { wrap } from "./barcodes-common.js";

let pending;

/**
 * Load the barcodes module once; resolves to the barcode functions.
 * `input` is where to fetch the `.wasm` from (default: next to this file).
 */
export function loadBarcodes(input) {
  pending ??= rawInit(input === undefined ? undefined : { module_or_path: input })
    .then(() => wrap({ createBarcode, readBarcodes }));
  return pending;
}
