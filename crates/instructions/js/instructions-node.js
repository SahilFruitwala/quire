// Node entry: read the instructions module next to this file.
import { readFileSync } from "node:fs";
import { initSync, open } from "./quire_instructions.js";

let instructions;

/** Load the TrueType instructions module once; resolves to it, ready for `registerFontInstructions` from @sahil_fruitwala/quire-pdf. */
export async function loadFontInstructions() {
  if (!instructions) {
    initSync({ module: readFileSync(new URL("./quire_instructions_bg.wasm", import.meta.url)) });
    instructions = { open };
  }
  return instructions;
}
