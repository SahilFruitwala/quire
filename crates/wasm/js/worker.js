// Image-job worker for Pdf.saveAsync (#54). Each message is one encoded job
// from the engine; the reply is its encoded result. A Web Worker (module
// type) in browsers, a worker_threads Worker in Node.
const node = typeof process !== "undefined" && !!process.versions?.node && typeof WorkerGlobalScope === "undefined";

if (node) {
  const { parentPort } = await import("node:worker_threads");
  await import("./node.js"); // initialises the module synchronously
  const { runImageJob } = await import("./quire.js");
  parentPort.on("message", (job) => {
    const out = runImageJob(job);
    parentPort.postMessage(out, [out.buffer]);
  });
  parentPort.postMessage("ready");
} else {
  const { default: init } = await import("./index.js");
  await init();
  const { runImageJob } = await import("./quire.js");
  self.onmessage = (e) => {
    const out = runImageJob(e.data);
    self.postMessage(out, [out.buffer]);
  };
  self.postMessage("ready");
}
