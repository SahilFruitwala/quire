// Node entry: read the codecs module next to this file.
import { readFileSync } from "node:fs";
import { initSync, jbig2, jpx, webp } from "./quire_codecs.js";

let codecs;

/** Load the codecs module once; resolves to the decoders, ready for `registerCodecs` from @sahil_fruitwala/quire-pdf. */
export async function loadCodecs() {
  if (!codecs) {
    initSync({ module: readFileSync(new URL("./quire_codecs_bg.wasm", import.meta.url)) });
    codecs = { jbig2, jpx, webp };
  }
  return codecs;
}
