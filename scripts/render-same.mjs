// Byte-identity of a candidate WASM build against a baseline over the
// corpus (tiers A, B and C; pages 1–3; RGB at 1.5× and four formats at
// 0.25×), for render changes that mustn't change pixels (D159, D160).
//   node scripts/render-same.mjs <base pkg dir> <cand pkg dir> [corpus dir] [--jobs 4]
// The candidate's renderPageView must match its renderPage too. Files are
// split over --jobs processes. Baseline hashes are cached by the
// baseline's wasm hash in tests/corpus/.render-same/, so later checks
// against the same baseline render only the candidate.
import { readFileSync, readdirSync, writeFileSync, existsSync, mkdirSync } from "node:fs";
import { join } from "node:path";
import { createHash } from "node:crypto";
import { spawn } from "node:child_process";
import { fileURLToPath } from "node:url";
const modes = [{ scale: 1.5, format: "rgb" }, { scale: 0.25, format: "rgba" }, { scale: 0.25, format: "gray" }, { scale: 0.25, format: "graya", transparent: true }, { scale: 0.25, format: "rgba", transparent: true }];
const h = (d) => createHash("sha1").update(d).digest("hex");

if (process.argv[2] === "--shard") {
  // Child: hashes of every render of `files` with `dir`, view as well when asked.
  const [, , , , dir, list, out, view] = process.argv;
  const q = await import(`${dir}/node.js`);
  const res = {};
  for (const f of JSON.parse(readFileSync(list, "utf8"))) {
    let d; try { d = q.Pdf.open(readFileSync(f)); } catch { continue; }
    for (let i = 0; i < Math.min(3, d.pageCount); i++) modes.forEach((m, k) => {
      const key = `${f}|${i}|${k}`;
      try { const p = d.renderPage(i, m); res[key] = h(p.data) + p.width + "x" + p.height; } catch (e) { res[key] = String(e.code); }
      if (view === "1") {
        try { const v = d.renderPageView(i, m); if (h(v.data) + v.width + "x" + v.height !== res[key]) res[key] += "!view"; } catch (e) { if (String(e.code) !== res[key]) res[key] += "!view"; }
      }
    });
    d.free();
  }
  writeFileSync(out, JSON.stringify(res));
  process.exit(0);
}

const [, , base, cand] = process.argv;
const root = fileURLToPath(new URL("..", import.meta.url));
const corpus = process.argv[4] && !process.argv[4].startsWith("--") ? process.argv[4] : join(root, "tests/corpus");
const jobs = Number(process.argv[process.argv.indexOf("--jobs") + 1]) || 4;
const scratch = join(root, "tests/corpus/.render-same");
mkdirSync(scratch, { recursive: true });
const walk = (d) => readdirSync(d, { withFileTypes: true }).flatMap((e) => e.isDirectory() ? walk(join(d, e.name)) : e.name.toLowerCase().endsWith(".pdf") ? [join(d, e.name)] : []);
const files = ["generated", "third-party", "tier-c"].flatMap((t) => walk(join(corpus, t)));
const run = async (dir, view, tag) => {
  const parts = await Promise.all(Array.from({ length: jobs }, (_, i) => new Promise((ok, fail) => {
    const list = join(scratch, `.same-${tag}-${i}.json`), out = join(scratch, `.same-${tag}-out-${i}.json`);
    writeFileSync(list, JSON.stringify(files.filter((_, k) => k % jobs === i)));
    const p = spawn(process.execPath, [fileURLToPath(import.meta.url), "--shard", "x", dir, list, out, view ? "1" : "0"], { stdio: "inherit" });
    p.on("close", (c) => c === 0 ? ok(JSON.parse(readFileSync(out, "utf8"))) : fail(new Error(`shard ${i}`)));
  })));
  return Object.assign({}, ...parts);
};
const wasmHash = h(readFileSync(join(base, "quire_bg.wasm")));
const cache = join(scratch, `.same-base-${wasmHash.slice(0, 12)}.json`);
const t = performance.now();
let A;
if (existsSync(cache)) A = JSON.parse(readFileSync(cache, "utf8"));
else { A = await run(base, false, "base"); writeFileSync(cache, JSON.stringify(A)); }
const B = await run(cand, true, "cand");
let diff = 0;
for (const k of new Set([...Object.keys(A), ...Object.keys(B)])) if (A[k] !== B[k]) { if (diff++ < 20) console.log("DIFF", k, A[k]?.slice(0, 30), B[k]?.slice(0, 30)); }
console.log({ renders: Object.keys(B).length, diff, seconds: Math.round((performance.now() - t) / 1e3) });
