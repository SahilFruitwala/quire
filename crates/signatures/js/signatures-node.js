// Node entry: read the signatures module next to this file.
import { readFileSync } from "node:fs";
import { initSync, verifySignatures } from "./quire_signatures.js";
import { wrap } from "./signatures-common.js";

let signatures;

/** Load the signatures module once; resolves to `{ verifySignatures }`. */
export async function loadSignatures() {
  if (!signatures) {
    initSync({ module: readFileSync(new URL("./quire_signatures_bg.wasm", import.meta.url)) });
    signatures = { verifySignatures: wrap(verifySignatures) };
  }
  return signatures;
}
