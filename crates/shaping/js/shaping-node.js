// Node entry: read the shaping module next to this file.
import { readFileSync } from "node:fs";
import { initSync, shape } from "./quire_shaping.js";

let shaper;

/** Load the shaping module once; resolves to the shaper, ready for `registerShaper` from @sahil_fruitwala/quire-pdf. */
export async function loadShaper() {
  if (!shaper) {
    initSync({ module: readFileSync(new URL("./quire_shaping_bg.wasm", import.meta.url)) });
    shaper = { shape };
  }
  return shaper;
}
