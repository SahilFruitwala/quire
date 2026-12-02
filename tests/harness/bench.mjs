#!/usr/bin/env node
// A/B benchmark of built WASM packages (D70). Times each operation over
// every PDF in tests/corpus (generated and third-party), with the builds
// interleaved in one process and their order rotated each round, and
// checks that every build gives byte-identical output (a SHA-256 per file).
// Reports min and median per build, and the median's change from the first.
// Exits 1 if outputs differ.
//
// Make a "before" package by building another commit in a worktree:
//   git worktree add ../quire-base <commit> && (cd ../quire-base && scripts/build-wasm.sh)
//   node bench.mjs ../../../quire-base/crates/wasm/pkg ../../crates/wasm/pkg
// Run a build against a copy of itself first to see the noise floor
// (D70 saw ±5% on medians).
//
// Usage: node bench.mjs <pkg dir>... [--rounds 30] [--ops open,save,...]
//   [--render-pages 5] [--only <substring>]
// Ops: open save compress compressSubset split render redact mergeAll
//   placeImage drawText drawAnnotation flatten (page 1, then save; an op a
//   build lacks counts as an error for every file).
// Needs: scripts/build-wasm.sh for each package, scripts/build-fonts.py (for render)
// --latin-only, scripts/fetch-corpus.mjs, `npm ci` here.
import { createHash } from "node:crypto";
import { readFileSync, readdirSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { parseArgs } from "node:util";
import { deflateSync } from "node:zlib";

const here = dirname(fileURLToPath(import.meta.url));
const root = join(here, "../..");
const corpus = join(root, "tests/corpus");
const ALL_OPS = ["open", "save", "compress", "compressSubset", "split", "render", "redact", "mergeAll", "placeImage", "drawText", "drawAnnotation", "flatten"];
const { values: args, positionals } = parseArgs({
  allowPositionals: true,
  options: {
    rounds: { type: "string", default: "30" },
    ops: { type: "string", default: ALL_OPS.join(",") },
    "render-pages": { type: "string", default: "5" },
    only: { type: "string" },
  },
});
if (positionals.length < 1) {
  console.error("usage: node bench.mjs <pkg dir>... [--rounds N] [--ops a,b] [--render-pages N] [--only s]");
  process.exit(2);
}
const rounds = Number(args.rounds);
const renderPages = Number(args["render-pages"]);
const opNames = args.ops.split(",");
for (const op of opNames) if (!ALL_OPS.includes(op)) throw new Error(`unknown op ${op}`);

// Builds, labelled by their directory (with a number when two share a name).
const builds = [];
for (const [i, dir] of positionals.entries()) {
  const m = await import(pathToFileURL(join(resolve(dir), "node.js")).href);
  builds.push({ label: `${i}:${dir}`, m });
}
// Substitute fonts matter only to rendering; other ops run without them.
if (opNames.includes("render")) {
  const { loadFonts } = await import(pathToFileURL(join(root, "target/fonts/quire-fonts/node.js")).href);
  const fonts = await loadFonts();
  for (const b of builds) b.m.registerFonts(fonts);
}

const paths = readdirSync(join(corpus, "generated"))
  .filter((n) => n.endsWith(".pdf"))
  .map((n) => join(corpus, "generated", n));
for (const f of JSON.parse(readFileSync(join(corpus, "tier-b.json"), "utf8")).files) {
  paths.push(join(corpus, "third-party", f.path));
}
const docs = paths
  .filter((p) => !args.only || p.includes(args.only))
  .sort()
  .map((p) => ({ path: p, bytes: new Uint8Array(readFileSync(p)) }));

const open = (m, bytes) => m.Pdf.open(bytes.slice());
const png = (() => {
  const crcTable = Array.from({ length: 256 }, (_, n) => {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    return c >>> 0;
  });
  const crc = (buf) => { let c = 0xffffffff; for (const x of buf) c = crcTable[(c ^ x) & 0xff] ^ (c >>> 8); return (c ^ 0xffffffff) >>> 0; };
  const chunk = (type, body) => {
    const out = Buffer.alloc(12 + body.length);
    out.writeUInt32BE(body.length, 0);
    out.write(type, 4, "latin1");
    body.copy(out, 8);
    out.writeUInt32BE(crc(out.subarray(4, 8 + body.length)), 8 + body.length);
    return out;
  };
  const [w, h] = [64, 48];
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(w, 0); ihdr.writeUInt32BE(h, 4); ihdr.set([8, 2, 0, 0, 0], 8);
  const raw = Buffer.alloc((1 + w * 3) * h);
  for (let y = 0; y < h; y++) for (let x = 0; x < w; x++) raw.set([x * 4, y * 5, 128], y * (1 + w * 3) + 1 + x * 3);
  return new Uint8Array(Buffer.concat([Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]), chunk("IHDR", ihdr), chunk("IDAT", deflateSync(raw)), chunk("IEND", Buffer.alloc(0))]));
})();
const latinFont = new Uint8Array(readFileSync(join(root, "crates/core/tests/data/text-latin.ttf")));
const withDoc = (m, bytes, f) => {
  const p = open(m, bytes);
  try { return f(p); } finally { p.free(); }
};
const perFile = {
  open: (m, b) => withDoc(m, b, (p) => String(p.pageCount)),
  save: (m, b) => withDoc(m, b, (p) => p.save()),
  compress: (m, b) => withDoc(m, b, (p) => p.save({ compress: true })),
  compressSubset: (m, b) => withDoc(m, b, (p) => p.save({ compress: true, subsetFonts: true })),
  split: (m, b) => withDoc(m, b, (p) => {
    const out = [];
    for (let i = 1; i <= Math.min(p.pageCount, 10); i++) {
      const q = m.Pdf.merge([{ pdf: p, pages: [i] }]);
      try { out.push(q.save()); } finally { q.free(); }
    }
    return Buffer.concat(out);
  }),
  render: (m, b) => withDoc(m, b, (p) => {
    const out = [];
    for (let i = 0; i < Math.min(p.pageCount, renderPages); i++) out.push(p.renderPage(i, { scale: 1 }).data);
    return Buffer.concat(out);
  }),
  redact: (m, b) => withDoc(m, b, (p) => {
    if (p.pageCount === 0) return "";
    p.redact(0, [[50, 50, 300, 400]]);
    return p.save();
  }),
  // A 64 × 48 RGB PNG into page 1's content (D53, D123).
  placeImage: (m, b) => withDoc(m, b, (p) => {
    if (p.pageCount === 0) return "";
    p.placeImage(0, png, [20, 15, 120, 75], { fit: "fill" });
    return p.save();
  }),
  // Two boxes on page 1: Latin in an embedded font, then Helvetica (D122).
  drawText: (m, b) => withDoc(m, b, (p) => {
    if (p.pageCount === 0) return "";
    const f = p.addFont(latinFont);
    p.drawText(0, "Quire Привет Ωμέγα 1234", [10, 10, 300, 40], { font: f, size: 14 });
    p.drawText(0, "Café façade €5", [10, 45, 300, 75], { font: "Helvetica", size: 14 });
    return p.save();
  }),
  // A filled square drawn into page 1's content (D61, D124).
  drawAnnotation: (m, b) => withDoc(m, b, (p) => {
    if (p.pageCount === 0) return "";
    const [x, y] = p.pageInfo(0).cropBox;
    p.addAnnotation(0, { type: "square", rect: [x + 20, y + 20, x + 120, y + 80], fill: [0, 0, 0], mode: "content" });
    return p.save();
  }),
  // Every annotation and widget flattened into the content (D31, D124).
  flatten: (m, b) => withDoc(m, b, (p) => {
    p.flatten({ annotations: true });
    return p.save();
  }),
};

const hash = (x) =>
  createHash("sha256")
    .update(typeof x === "string" ? x : Buffer.from(x.buffer, x.byteOffset, x.byteLength))
    .digest("hex");
const outcome = (f) => {
  try { return hash(f()); } catch (e) { return `error:${e.code ?? e.message}`; }
};

/** One timed pass of `op` over the corpus: { ms, hashes }. */
function pass(m, op) {
  const t0 = performance.now();
  let hashes;
  if (op === "mergeAll") {
    // Every openable file with pages merged into one document, then saved.
    const pdfs = [];
    for (const d of docs) {
      try {
        const p = open(m, d.bytes);
        if (p.pageCount > 0) pdfs.push(p); else p.free();
      } catch {}
    }
    hashes = [outcome(() => {
      const q = m.Pdf.merge(pdfs);
      try { return q.save(); } finally { q.free(); }
    })];
    for (const p of pdfs) p.free();
  } else {
    hashes = docs.map((d) => outcome(() => perFile[op](m, d.bytes)));
  }
  return { ms: performance.now() - t0, hashes };
}

const median = (a) => [...a].sort((x, y) => x - y)[Math.floor(a.length / 2)];
console.log(`${docs.length} files, ${rounds} rounds; builds: ${builds.map((b) => b.label).join(", ")}`);
let differ = false;
for (const op of opNames) {
  // An untimed first pass per build (warm-up and the output check), then
  // timed rounds, rotating which build goes first.
  const first = builds.map((b) => pass(b.m, op).hashes);
  const times = builds.map(() => []);
  for (let r = 0; r < rounds; r++) {
    for (let k = 0; k < builds.length; k++) {
      const i = (k + r) % builds.length;
      times[i].push(pass(builds[i].m, op).ms);
    }
  }
  const diffs = new Set();
  for (const h of first.slice(1)) {
    h.forEach((x, j) => { if (x !== first[0][j]) diffs.add(op === "mergeAll" ? "merged output" : docs[j].path); });
  }
  differ ||= diffs.size > 0;
  const base = median(times[0]);
  const cells = builds.map((b, i) => {
    const med = median(times[i]);
    const change = i === 0 ? "" : ` ${med >= base ? "+" : ""}${((med / base - 1) * 100).toFixed(1)}%`;
    return `[${i}] min ${Math.min(...times[i]).toFixed(0)} med ${med.toFixed(0)} ms${change}`;
  });
  const errors = first[0].filter((h) => h.startsWith("error:")).length;
  console.log(`${op.padEnd(15)} ${cells.join("  ")}  errors ${errors}  output ${diffs.size ? `DIFFERS (${diffs.size})` : "identical"}`);
  for (const d of [...diffs].slice(0, 5)) console.log(`  differs: ${d}`);
}
process.exit(differ ? 1 : 0);
