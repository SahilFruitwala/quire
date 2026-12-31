// Worker for Pdf.saveAsync (#54) and RenderPool (D173). A message that is
// bytes is one encoded image job from the engine, and the reply is its
// encoded result. Any other message is a RenderPool request ({ op }), and
// the reply is { ok } or { error }. A Web Worker (module type) in browsers,
// a worker_threads Worker in Node.
//
// Bundlers follow every import here into a browser build. So it has no
// top-level await, which Vite's default worker format can't hold, and
// webpack is told to leave Node's own modules alone.
import init from "./index.js";
import { runImageJob } from "./quire.js";
import { poolWorkerMessage } from "./api.js";

const node = typeof process !== "undefined" && !!process.versions?.node && typeof WorkerGlobalScope === "undefined";

// The open document of a RenderPool.
const state = { pdf: null };

async function reply(m) {
  if (m instanceof Uint8Array) {
    const out = runImageJob(m);
    return [out, [out.buffer]];
  }
  return poolWorkerMessage(state, m);
}

async function start() {
  if (node) {
    const { readFile } = await import(/* webpackIgnore: true */ "node:fs/promises");
    const { parentPort } = await import(/* webpackIgnore: true */ "node:worker_threads");
    await init(await readFile(new URL("./quire_bg.wasm", import.meta.url)));
    parentPort.on("message", async (m) => {
      const [out, transfer] = await reply(m);
      parentPort.postMessage(out, transfer);
    });
    parentPort.postMessage("ready");
  } else {
    await init();
    self.onmessage = async (e) => {
      const [out, transfer] = await reply(e.data);
      self.postMessage(out, transfer);
    };
    self.postMessage("ready");
  }
}

// Thrown from a task, as a rejected promise in a Web Worker sends its page
// no `error` event, and the page would wait for "ready" for ever.
start().catch((e) => setTimeout(() => { throw e; }));
