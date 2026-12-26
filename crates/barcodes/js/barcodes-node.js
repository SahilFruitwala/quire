// Node entry: read the barcodes module next to this file.
import { readFileSync } from "node:fs";
import { initSync, createBarcode, readBarcodes } from "./quire_barcodes.js";
import { wrap } from "./barcodes-common.js";

let barcodes;

/** Load the barcodes module once; resolves to the barcode functions. */
export async function loadBarcodes() {
  if (!barcodes) {
    initSync({ module: readFileSync(new URL("./quire_barcodes_bg.wasm", import.meta.url)) });
    barcodes = wrap({ createBarcode, readBarcodes });
  }
  return barcodes;
}
