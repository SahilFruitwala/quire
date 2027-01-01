// Node entry: read the word module next to this file.
import { readFileSync } from "node:fs";
import { initSync, Writer, parsePages, pictureWindow } from "./quire_word.js";
import { wrap } from "./word-common.js";

let word;

/** Load the word module once; resolves to the converter. */
export async function loadWord() {
  if (!word) {
    initSync({ module: readFileSync(new URL("./quire_word_bg.wasm", import.meta.url)) });
    word = wrap({ Writer, parsePages, pictureWindow });
  }
  return word;
}
