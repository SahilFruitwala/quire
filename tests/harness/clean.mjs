#!/usr/bin/env node
// Clean gate (#141, D142). For every tier-A and tier-B file (or tier C with
// --tier c), saves it with lossless compression, and again cleaned too
// (examples/clean.rs), then checks pdf.js:
// - text identical for each page (clean moves nothing);
// - pixels: the limits of the vector gate (vectors.mjs): at most MAX_DIFF
//   of a page's pixels differ by more than MAX_DELTA in any channel, and no
//   3 × 3 block differs by more than SOLID throughout, checked again at
//   RESCALE times the scale before a page fails.
// With --trim the cleaned save also trims vector precision (D133), and text
// is compared apart from whitespace, as vectors.mjs does.
// Prints the size saved.
//
// Usage: node clean.mjs [--tier ab|c] [--only <substring>] [--scale <n>] [--trim] [--verbose] [--sizes]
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
    trim: { type: "boolean", default: false },
  },
});
const SCALE = Number(args.scale);
// Anti-aliased edges moved by a fraction of a pixel change a little.
const MAX_DELTA = 64;
const MAX_DIFF = 0.001;
// A changed area: every pixel of a 3 × 3 block differs by more than this.
const SOLID = 128;
// A page over the limit is rendered again at this many times the scale.
const RESCALE = 1.15;

const files = [];
if (args.tier === "c") {
  for (const n of readdirSync(join(corpus, "tier-c")).filter((n) => n.endsWith(".pdf")).sort()) files.push(join(corpus, "tier-c", n));
} else {
  for (const n of readdirSync(join(corpus, "generated")).filter((n) => n.endsWith(".pdf")).sort()) files.push(join(corpus, "generated", n));
  for (const f of JSON.parse(readFileSync(join(corpus, "tier-b.json"), "utf8")).files) files.push(join(corpus, "third-party", f.path));
}

const build = spawnSync("cargo", ["build", "--release", "-q", "-p", "quire-pdf", "--example", "clean"], { cwd: root, stdio: "inherit" });
if (build.status !== 0) process.exit(1);
const bin = join(root, "target/release/examples/clean");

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

async function page(doc, i, scale = SCALE) {
  const p = await doc.getPage(i);
  const text = (await p.getTextContent()).items.map((it) => it.str ?? "").join("\u0001");
  const vp = p.getViewport({ scale });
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

// Pixels whose largest channel difference is above `delta`, the largest
// difference, and `solid`: pixels whose whole 3 × 3 neighbourhood differs by
// more than SOLID. Anti-aliasing changes and a line snapping a pixel differ
// along edges one pixel wide; a cap that vanished or a shape that moved
// differs over an area.
function diff(a, b, delta, w = 0, h = 0) {
  let n = 0, max = 0;
  const big = w ? new Uint8Array(w * h) : null;
  for (let i = 0; i < a.length; i += 4) {
    const d = Math.max(Math.abs(a[i] - b[i]), Math.abs(a[i + 1] - b[i + 1]), Math.abs(a[i + 2] - b[i + 2]), Math.abs(a[i + 3] - b[i + 3]));
    if (d > max) max = d;
    if (d > delta) n++;
    if (big && d > SOLID) big[i / 4] = 1;
  }
  let solid = 0;
  for (let y = 1; big && y < h - 1; y++) {
    for (let x = 1; x < w - 1; x++) {
      let all = true;
      for (let dy = -1; dy <= 1 && all; dy++) for (let dx = -1; dx <= 1 && all; dx++) all = big[(y + dy) * w + x + dx] === 1;
      if (all) solid++;
    }
  }
  return { n, max, solid };
}

const tmp = mkdtempSync(join(tmpdir(), "quire-clean-"));
let spaces = 0, snapped = 0;
const glyphs = (t) => t.replace(/[\s\u0001]/g, "");
let pass = 0, skip = 0, changed = 0, sizeA = 0, sizeB = 0, touched = 0, worst = 0;
const failures = [];
for (const path of files) {
  const id = path.slice(corpus.length + 1);
  if (args.only && !id.includes(args.only)) continue;
  if (!existsSync(path)) { skip++; continue; }
  const base = join(tmp, "base.pdf"), trimmed = join(tmp, "trimmed.pdf");
  const r = spawnSync(bin, [path, base, trimmed, ...(args.trim ? ["--trim"] : [])], { encoding: "utf8" });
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
      let x;
      try {
        x = await page(a, i);
      } catch {
        problem = "skip"; // pdf.js can't render the plain save either.
        break;
      }
      const y = await page(b, i);
      if (x.text !== y.text) spaces++;
      if (args.trim ? glyphs(x.text) !== glyphs(y.text) : x.text !== y.text) problem = `page ${i}: text differs`;
      else if (x.w !== y.w || x.h !== y.h) problem = `page ${i}: size differs`;
      else {
        const d = diff(x.pixels, y.pixels, MAX_DELTA, x.w, x.h);
        const any = diff(x.pixels, y.pixels, 0);
        fileMax = Math.max(fileMax, d.max);
        fileN += any.n;
        if (d.n > MAX_DIFF * x.w * x.h || d.solid) {
          // Canvas text snaps baselines to whole pixels, so a line sitting
          // on a half pixel jumps a pixel for any shift at all (every line
          // of a page at once when they share the fraction). A shape that
          // really changed differs at every scale; a snap flip only at one.
          const [u, v] = [await page(a, i, SCALE * RESCALE), await page(b, i, SCALE * RESCALE)];
          const e = diff(u.pixels, v.pixels, MAX_DELTA, u.w, u.h);
          if (e.n > MAX_DIFF * u.w * u.h || e.solid) problem = `page ${i}: ${d.n} pixels differ by more than ${MAX_DELTA} (max ${d.max}, ${d.solid} in solid areas); ${e.n} (${e.solid}) at scale ${SCALE * RESCALE}`;
          else snapped++;
        }
      }
    }
    worst = Math.max(worst, fileMax);
    if (fileN) changed++;
    if (args.verbose) console.log(`${id}: ${la} -> ${lb} (${(100 * (1 - lb / la)).toFixed(1)}%), ${fileN} pixels differ, max ${fileMax}`);
    if (problem === "skip") skip++;
    else if (problem) failures.push(`${id}: ${problem}`);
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
console.log(`clean: ${pass} pass, ${failures.length} fail, ${skip} skipped; ${touched} files changed, ${spaces} pages with whitespace moved, ${snapped} pages within the limit only at scale ${SCALE * RESCALE}, ${changed} with any pixel changed (largest channel difference ${worst}); ${sizeA} -> ${sizeB} bytes (${saved}% smaller)`);
process.exit(failures.length ? 1 : 0);
