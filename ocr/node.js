// Node entry: worker_threads, and the engine and model read from next to
// this module.
import { readFile } from "node:fs/promises";
import { Worker } from "node:worker_threads";
import { open } from "./ocr.js";

export { Ocr } from "./ocr.js";

const env = {
  wasmUrl: new URL("./tesseract-core.wasm", import.meta.url),
  modelUrl: new URL("./eng.traineddata", import.meta.url),

  /** A file path, or a file:, http(s): or data: URL. */
  async read(url) {
    const s = String(url);
    if (!/^(https?|data):/i.test(s)) return new Uint8Array(await readFile(/^file:/i.test(s) ? new URL(s) : s));
    const r = await fetch(s);
    if (!r.ok) throw new Error(`could not fetch ${s}: ${r.status}`);
    return new Uint8Array(await r.arrayBuffer());
  },

  thread(message, error) {
    const worker = new Worker(new URL("./worker.js", import.meta.url));
    worker.on("message", message);
    worker.on("error", error);
    // A worker that runs out of memory, say, exits with no error.
    worker.on("exit", () => error(new Error("the OCR worker exited")));
    return { post: (m, transfer) => worker.postMessage(m, transfer), terminate: () => worker.terminate() };
  },
};

/**
 * Load the engine and the models of `language` (default "eng"; "eng+ara" for
 * two) and start `workers` workers (1 by default). `tessdata` is where the
 * `.traineddata` files are: a folder, or an object from language name to path,
 * URL or bytes; only English is bundled. `wasmUrl` says where else to read the
 * engine from. Call `close()` when done, or the workers keep the process
 * running.
 */
export function loadOcr(opts) {
  return open(env, opts);
}
