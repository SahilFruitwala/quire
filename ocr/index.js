// Browser and bundler entry: Web Workers, and the engine and model fetched
// from next to this module.
import { open } from "./ocr.js";

export { Ocr } from "./ocr.js";

const env = {
  // Literal `new URL(…, import.meta.url)`s, which bundlers follow.
  wasmUrl: new URL("./tesseract-core.wasm", import.meta.url),
  modelUrl: new URL("./eng.traineddata", import.meta.url),

  async read(url) {
    const r = await fetch(url);
    if (!r.ok) throw new Error(`could not fetch ${url}: ${r.status}`);
    return new Uint8Array(await r.arrayBuffer());
  },

  thread(message, error) {
    const worker = new Worker(new URL("./worker.js", import.meta.url), { type: "module" });
    worker.addEventListener("message", (e) => message(e.data));
    worker.addEventListener("error", (e) => error(new Error(`the OCR worker failed${e.message ? `: ${e.message}` : ""}`)));
    worker.addEventListener("messageerror", () => error(new Error("the OCR worker sent an unreadable message")));
    return { post: (m, transfer) => worker.postMessage(m, transfer), terminate: () => worker.terminate() };
  },
};

/**
 * Load the engine and the models of `language` (default "eng"; "eng+ara" for
 * two) and start `workers` workers (1 by default). `tessdata` is where the
 * `.traineddata` files are: a folder, or an object from language name to URL
 * or bytes; only English is bundled. `wasmUrl` says where else to fetch the
 * engine from.
 */
export function loadOcr(opts) {
  return open(env, opts);
}
