import http from "node:http"; import { readFile } from "node:fs/promises"; import { join, normalize, extname } from "node:path";
const T = { ".html": "text/html", ".js": "text/javascript", ".mjs": "text/javascript", ".wasm": "application/wasm" };
/** Serves `root` and resolves `result` with what a page posts to /result. */
export async function serve(root, port = 0) {
  let done; const next = { result: new Promise((r) => (done = r)) };
  const s = http.createServer(async (q, r) => {
    if (q.method === "POST") { let b = ""; for await (const c of q) b += c; r.end(); done(JSON.parse(b)); return; }
    const p = normalize(new URL(q.url, "http://x").pathname);
    try { const d = await readFile(join(root, p.endsWith("/") ? p + "index.html" : p)); r.setHeader("content-type", T[extname(p.endsWith("/") ? "a.html" : p)] ?? "application/octet-stream"); r.end(d); } catch { r.statusCode = 404; r.end("no"); }
  });
  await new Promise((r) => s.listen(port, "127.0.0.1", r));
  return { port: s.address().port, next, reset() { next.result = new Promise((r) => (done = r)); }, close: () => { s.closeAllConnections?.(); s.close(); } };
}
