// Worker for Pdf.saveAsync (#54) and RenderPool (D173). A message that is
// bytes is one encoded image job from the engine, and the reply is its
// encoded result. Any other message is a RenderPool request ({ op }), and
// the reply is { ok } or { error }. A Web Worker (module type) in browsers,
// a worker_threads Worker in Node.
const node = typeof process !== "undefined" && !!process.versions?.node && typeof WorkerGlobalScope === "undefined";

if (node) {
  await import("./node.js"); // initialises the module synchronously
} else {
  const { default: init } = await import("./index.js");
  await init();
}
const { runImageJob } = await import("./quire.js");
const { poolWorkerMessage } = await import("./api.js");

// The open document of a RenderPool.
const state = { pdf: null };

async function reply(m) {
  if (m instanceof Uint8Array) {
    const out = runImageJob(m);
    return [out, [out.buffer]];
  }
  return poolWorkerMessage(state, m);
}

if (node) {
  const { parentPort } = await import("node:worker_threads");
  parentPort.on("message", async (m) => {
    const [out, transfer] = await reply(m);
    parentPort.postMessage(out, transfer);
  });
  parentPort.postMessage("ready");
} else {
  self.onmessage = async (e) => {
    const [out, transfer] = await reply(e.data);
    self.postMessage(out, transfer);
  };
  self.postMessage("ready");
}
