#!/usr/bin/env node
// Vector precision gate (#108, D133). For every tier-A and tier-B file (or
// tier C with --tier c), saves it with lossless compression, and again with
// vector precision trimmed too (examples/vector_trim.rs), then checks that
// pdf.js gives identical text for each page, apart from whitespace (pdf.js
// inserts spaces where a gap crosses a threshold, so a gap right at it can
// flip; those are counted), and pixels within the gate:
// at most MAX_DIFF of a page's pixels differ by more than MAX_DELTA in any
// channel. Prints the size saved.
//
// Usage: node vectors.mjs [--tier ab|c] [--only <substring>] [--scale <n>] [--verbose] [--sizes]
// Needs: scripts/fetch-corpus.mjs (and fetch-tier-c.mjs for --tier c),
// `npm ci` here, and a release build of the example (built on first run).
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, readdirSync, rmSync, existsSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { getDocument, VerbosityLevel } from "pdfjs-dist/legacy/build/pdf.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const root = join(here, "../..");
const corpus = join(root, "tests/corpus");
const pdfjsDir = join(here, "node_modules/pdfjs-dist/");
const { values: args } = parseArgs({
  options: {
    tier: { type: "string", default: "ab" },
    only: { type: "string" },
    scale: { type: "string", default: "2" },
    verbose: { type: "boolean", default: false },
    // Sizes only: skip pdf.js.
    sizes: { type: "boolean", default: false },
  },
});
const SCALE = Number(args.scale);
// Anti-aliased edges moved by a fraction of a pixel change a little.
const MAX_DELTA = 64;
const MAX_DIFF = 0.001;

const files = [];
if (args.tier === "c") {
  for (const n of readdirSync(join(corpus, "tier-c")).filter((n) => n.endsWith(".pdf")).sort()) files.push(join(corpus, "tier-c", n));
} else {
  for (const n of readdirSync(join(corpus, "generated")).filter((n) => n.endsWith(".pdf")).sort()) files.push(join(corpus, "generated", n));
  for (const f of JSON.parse(readFileSync(join(corpus, "tier-b.json"), "utf8")).files) files.push(join(corpus, "third-party", f.path));
}

const build = spawnSync("cargo", ["build", "--release", "-q", "-p", "quire-pdf", "--example", "vector_trim"], { cwd: root, stdio: "inherit" });
if (build.status !== 0) process.exit(1);
const bin = join(root, "target/release/examples/vector_trim");

async function load(path) {
  const orig = [console.warn, console.log];
  console.warn = console.log = () => {};
  try {
    return await getDocument({
      data: new Uint8Array(readFileSync(path)),
      verbosity: VerbosityLevel.ERRORS,
      cMapUrl: join(pdfjsDir, "cmaps/"),
      cMapPacked: true,
      standardFontDataUrl: join(pdfjsDir, "standard_fonts/"),
      wasmUrl: join(pdfjsDir, "wasm/"),
      iccUrl: join(pdfjsDir, "iccs/"),
      isEvalSupported: false,
    }).promise;
  } finally {
    [console.warn, console.log] = orig;
  }
}

async function page(doc, i) {
  const p = await doc.getPage(i);
  const text = (await p.getTextContent()).items.map((it) => it.str ?? "").join("\u0001");
  const vp = p.getViewport({ scale: SCALE });
  const w = Math.max(1, Math.ceil(vp.width)), h = Math.max(1, Math.ceil(vp.height));
  const { canvas, context } = doc.canvasFactory.create(w, h);
  const orig = [console.warn, console.log];
  console.warn = console.log = () => {};
  try {
    await p.render({ canvasContext: context, canvas, viewport: vp }).promise;
  } finally {
    [console.warn, console.log] = orig;
  }
  const pixels = context.getImageData(0, 0, w, h).data;
  p.cleanup();
  return { text, w, h, pixels };
}

// Pixels whose largest channel difference is above `delta`.
function diff(a, b, delta) {
  let n = 0, max = 0;
  for (let i = 0; i < a.length; i += 4) {
    const d = Math.max(Math.abs(a[i] - b[i]), Math.abs(a[i + 1] - b[i + 1]), Math.abs(a[i + 2] - b[i + 2]), Math.abs(a[i + 3] - b[i + 3]));
    if (d > max) max = d;
    if (d > delta) n++;
  }
  return { n, max };
}

const tmp = mkdtempSync(join(tmpdir(), "quire-vectors-"));
let spaces = 0;
const glyphs = (t) => t.replace(/[\s\u0001]/g, "");
let pass = 0, skip = 0, changed = 0, sizeA = 0, sizeB = 0, touched = 0, worst = 0;
const failures = [];
for (const path of files) {
  const id = path.slice(corpus.length + 1);
  if (args.only && !id.includes(args.only)) continue;
  if (!existsSync(path)) { skip++; continue; }
  const base = join(tmp, "base.pdf"), trimmed = join(tmp, "trimmed.pdf");
  const r = spawnSync(bin, [path, base, trimmed], { encoding: "utf8" });
  if (r.status !== 0) { skip++; continue; } // Quire can't open it: not this gate's concern.
  const [la, lb] = r.stdout.trim().split(" ").map(Number);
  sizeA += la; sizeB += lb;
  if (la === lb && readFileSync(base).equals(readFileSync(trimmed))) { pass++; continue; }
  touched++;
  if (args.sizes) {
    if (args.verbose) console.log(`${id}: ${la} -> ${lb} (${(100 * (1 - lb / la)).toFixed(1)}%)`);
    pass++;
    continue;
  }
  let a, b;
  try {
    a = await load(base);
  } catch { skip++; continue; } // pdf.js can't read the plain save either.
  try {
    b = await load(trimmed);
    let problem = a.numPages !== b.numPages ? `pages ${a.numPages} vs ${b.numPages}` : null;
    let fileMax = 0, fileN = 0;
    for (let i = 1; !problem && i <= a.numPages; i++) {
      const [x, y] = [await page(a, i), await page(b, i)];
      if (x.text !== y.text) spaces++;
      if (glyphs(x.text) !== glyphs(y.text)) problem = `page ${i}: text differs`;
      else if (x.w !== y.w || x.h !== y.h) problem = `page ${i}: size differs`;
      else {
        const d = diff(x.pixels, y.pixels, MAX_DELTA);
        const any = diff(x.pixels, y.pixels, 0);
        fileMax = Math.max(fileMax, d.max);
        fileN += any.n;
        if (d.n > MAX_DIFF * x.w * x.h) problem = `page ${i}: ${d.n} pixels differ by more than ${MAX_DELTA} (max ${d.max})`;
      }
    }
    worst = Math.max(worst, fileMax);
    if (fileN) changed++;
    if (args.verbose) console.log(`${id}: ${la} -> ${lb} (${(100 * (1 - lb / la)).toFixed(1)}%), ${fileN} pixels differ, max ${fileMax}`);
    if (problem) failures.push(`${id}: ${problem}`);
    else pass++;
  } catch (e) {
    failures.push(`${id}: ${e?.message ?? e}`);
  } finally {
    await a?.loadingTask.destroy();
    await b?.loadingTask.destroy();
  }
}
rmSync(tmp, { recursive: true, force: true });
for (const f of failures) console.log(`FAIL ${f}`);
const saved = sizeA ? (100 * (1 - sizeB / sizeA)).toFixed(2) : "0";
console.log(`vector trim: ${pass} pass, ${failures.length} fail, ${skip} skipped; ${touched} files trimmed, ${spaces} pages with whitespace moved, ${changed} with any pixel changed (largest channel difference ${worst}); ${sizeA} -> ${sizeB} bytes (${saved}% smaller)`);
process.exit(failures.length ? 1 : 0);
