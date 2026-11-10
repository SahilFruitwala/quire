import "./dispose-polyfill.js";
import { readFileSync } from "node:fs";
import { initSync } from "./quire.js";

initSync({ module: readFileSync(new URL("./quire_bg.wasm", import.meta.url)) });

export * from "./quire.js";
/** No-op in Node: the module is initialised synchronously at import. */
export default async function init() {}
