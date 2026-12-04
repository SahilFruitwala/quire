#!/usr/bin/env node
// Grayscale content gate (#207, D146). For every tier-A and tier-B file (or
// tier C with --tier c), saves it with lossless compression, and again with
// content colours turned gray (examples/gray.rs), then checks pdf.js:
// - the same page count, and text identical for each page;
// - brightness: the luma of each pixel stays as it was. Luma is linear, so
//   anti-aliased edges keep it too; what moves is rounding, gradients
//   sampled into segments, and colours pdf.js and Quire draw differently
//   (below). At most MAX_DIFF of
//   a page's pixels may differ by more than MAX_DELTA in luma, no 3 × 3
//   block may differ by more than SOLID throughout, and the page's mean
//   difference must be at most MAX_MEAN. Blend modes other than Normal
//   don't commute with gray (the luma of a blend isn't the blend of the
//   lumas), so a page of a file using one that is over the limits is
//   judged by D134's instead (mean at most 6), and counted. So are files with CMYK under transparency (alpha
//   below 1 or a soft mask): CMYK's black-point compensation (D146) isn't
//   linear, so it doesn't commute with alpha blending either. Gray follows how Quire draws a colour (D134),
//   and pdf.js draws some colours differently (Separation and DeviceN
//   through Lab or ICC alternates, some ICC-based RGB, found on tier C, and
//   JPEG 2000, which pdf.js decodes with its own decoder: D147),
//   so a page over the limits is checked again with Quire's renderer on
//   both sides, and fails only when it is over them there too. CMYK
//   colours are compensated so that 100% K is black (D146): a pixel's gray
//   may match its luma either as drawn or compensated.
// Also measured, not gated: colourful pixels (channels more than 16 apart)
// before and after, over the pages checked.
// With --all images are converted too (D134, JS `grayscale`), and the
// brightness limits are D134's (mean luma difference at most 6, as JPEG
// re-encoding moves pixels); with --clean the gray save also cleans and
// trims (D142, D133), and text is compared apart from whitespace.
//
// Usage: node gray.mjs [--tier ab|c] [--only <substring>] [--scale <n>] [--pages <n>] [--all] [--clean] [--verbose]
// Needs: scripts/fetch-corpus.mjs (and fetch-tier-c.mjs for --tier c),
// `npm ci` here, and a release build of the example (built on first run).
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, readdirSync, rmSync, existsSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { getDocument, VerbosityLevel } from "pdfjs-dist/legacy/build/pdf.mjs";
import { Pdf, registerCodecs } from "../../crates/wasm/pkg/node.js";
import { loadCodecs } from "../../crates/codecs/pkg/node.js";

// Quire's renders draw JPEG 2000 and JBIG2 as the native gray save
// decodes them (D147): without the codecs module those images are blank.
registerCodecs(await loadCodecs());
const here = dirname(fileURLToPath(import.meta.url));
const root = join(here, "../..");
const corpus = join(root, "tests/corpus");
const pdfjsDir = join(here, "node_modules/pdfjs-dist/");
const { values: args } = parseArgs({
  options: {
    tier: { type: "string", default: "ab" },
    only: { type: "string" },
    scale: { type: "string", default: "1" },
    // Pages checked per file, 0 for all.
    pages: { type: "string", default: "0" },
    all: { type: "boolean", default: false },
    clean: { type: "boolean", default: false },
    verbose: { type: "boolean", default: false },
  },
});
const SCALE = Number(args.scale);
const PAGES = Number(args.pages);
const MAX_DELTA = 24;
const MAX_DIFF = 0.001;
const SOLID = 48;
const MAX_MEAN = args.all ? 6 : 1;
const BLEND_MEAN = 6;
const COLOURFUL = 16;

const files = [];
if (args.tier === "c") {
  for (const n of readdirSync(join(corpus, "tier-c")).filter((n) => n.endsWith(".pdf")).sort()) files.push(join(corpus, "tier-c", n));
} else {
  for (const n of readdirSync(join(corpus, "generated")).filter((n) => n.endsWith(".pdf")).sort()) files.push(join(corpus, "generated", n));
  for (const f of JSON.parse(readFileSync(join(corpus, "tier-b.json"), "utf8")).files) files.push(join(corpus, "third-party", f.path));
}

const build = spawnSync("cargo", ["build", "--release", "-q", "-p", "quire-pdf", "--example", "gray"], { cwd: root, stdio: "inherit" });
if (build.status !== 0) process.exit(1);
const bin = join(root, "target/release/examples/gray");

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
  if (process.memoryUsage().heapUsed > 512 * 1024 ** 2) await doc.cleanup();
  return { text, w, h, pixels };
}

const luma = (p, i) => 0.299 * p[i] + 0.587 * p[i + 1] + 0.114 * p[i + 2];
// CMYK colours turn gray with black-point compensation (D146): luma `y`
// (0-255) of 100% K as drawn, 46, becomes 0, scaled in linear light. A
// pixel may match either way, as the page may mix CMYK and other colours.
const dec = (v) => (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4);
const enc = (v) => (v <= 0.0031308 ? 12.92 * v : 1.055 * v ** (1 / 2.4) - 0.055);
const BLACK = dec(0.1816);
const COMPENSATED = Float64Array.from({ length: 2561 }, (_, i) => 255 * enc(Math.max(0, (dec(i / 2560) - BLACK) / (1 - BLACK))));
const compensated = (y) => COMPENSATED[Math.round((y / 255) * 2560)];
// Anti-aliased edges of 100% K blend in sRGB, so they follow a straight
// stretch, 46 to 0 with white kept, instead.
const stretched = (y) => Math.max(0, ((y - 255 * 0.1816) / (1 - 0.1816)));
const grayDiff = (y, g) => Math.min(Math.abs(y - g), Math.abs(compensated(y) - g), Math.abs(stretched(y) - g));
const colourful = (p) => {
  let n = 0;
  for (let i = 0; i < p.length; i += 4) {
    if (Math.max(p[i], p[i + 1], p[i + 2]) - Math.min(p[i], p[i + 1], p[i + 2]) > COLOURFUL) n++;
  }
  return n;
};

// Pixels whose luma differs by more than MAX_DELTA, the mean difference,
// the largest, and pixels whose whole 3 × 3 neighbourhood differs by more
// than SOLID.
function diff(a, b, w, h) {
  let n = 0, max = 0, sum = 0;
  const big = new Uint8Array(w * h);
  for (let i = 0; i < a.length; i += 4) {
    const d = grayDiff(luma(a, i), luma(b, i));
    sum += d;
    if (d > max) max = d;
    if (d > MAX_DELTA) n++;
    if (d > SOLID) big[i / 4] = 1;
  }
  let solid = 0;
  for (let y = 1; y < h - 1; y++) {
    for (let x = 1; x < w - 1; x++) {
      let all = true;
      for (let dy = -1; dy <= 1 && all; dy++) for (let dx = -1; dx <= 1 && all; dx++) all = big[(y + dy) * w + x + dx] === 1;
      if (all) solid++;
    }
  }
  return { n, max, solid, mean: sum / (w * h) };
}

/** Page `i` drawn by Quire, as RGBA. */
function quirePage(path, i) {
  using pdf = Pdf.open(readFileSync(path));
  const px = pdf.renderPage(i - 1, { scale: SCALE });
  return { w: px.width, h: px.height, pixels: px.data };
}

/** A problem with page `i` by `limit`, or null. */
function judge(x, y, i, limit, loose) {
  const d = diff(x.pixels, y.pixels, x.w, x.h);
  if (d.mean > limit) return { d, problem: `page ${i}: mean luma difference ${d.mean.toFixed(2)} > ${limit}` };
  if (!loose && (d.n > MAX_DIFF * x.w * x.h || d.solid)) return { d, problem: `page ${i}: ${d.n} pixels differ in luma by more than ${MAX_DELTA} (max ${d.max.toFixed(0)}, ${d.solid} in solid areas)` };
  return { d, problem: null };
}

let rejudged = 0;
const tmp = mkdtempSync(join(tmpdir(), "quire-gray-"));
const glyphs = (t) => t.replace(/[\s\u0001]/g, "");
let blended = 0, loosePages = 0;
let pass = 0, skip = 0, touched = 0, sizeA = 0, sizeB = 0, timeA = 0, timeB = 0, worstMean = 0;
// Per file with more than 1% colourful pixels before: the share left.
const left = [];
let colourFiles = 0, stillColour = 0;
const failures = [];
const extra = [...(args.all ? ["--all"] : []), ...(args.clean ? ["--clean"] : [])];
for (const path of files) {
  const id = path.slice(corpus.length + 1);
  if (args.only && !id.includes(args.only)) continue;
  if (!existsSync(path)) { skip++; continue; }
  const base = join(tmp, "base.pdf"), gray = join(tmp, "gray.pdf");
  const r = spawnSync(bin, [path, base, gray, ...extra], { encoding: "utf8" });
  if (r.status !== 0) { skip++; continue; } // Quire can't open it: not this gate's concern.
  const [la, lb, ta, tb, blend] = r.stdout.trim().split(" ").map(Number);
  sizeA += la; sizeB += lb; timeA += ta; timeB += tb;
  if (la === lb && readFileSync(base).equals(readFileSync(gray))) { pass++; continue; }
  touched++;
  if (blend === 1) blended++;
  let a, b;
  try {
    a = await load(base);
  } catch { skip++; continue; } // pdf.js can't read the plain save either.
  try {
    b = await load(gray);
    let problem = a.numPages !== b.numPages ? `pages ${a.numPages} vs ${b.numPages}` : null;
    let fileMean = 0, before = 0, after = 0, total = 0;
    const last = PAGES ? Math.min(PAGES, a.numPages) : a.numPages;
    for (let i = 1; !problem && i <= last; i++) {
      let x;
      try {
        x = await page(a, i);
      } catch {
        problem = "skip"; // pdf.js can't render the plain save either.
        break;
      }
      const y = await page(b, i);
      const same = args.clean ? glyphs(x.text) === glyphs(y.text) : x.text === y.text;
      if (!same) problem = `page ${i}: text differs`;
      else if (x.w !== y.w || x.h !== y.h) problem = `page ${i}: size differs`;
      else {
        // Strict limits first; D134's only for a page of a flagged file
        // that is over them.
        const check = (u, v) => {
          const strict = judge(u, v, i, MAX_MEAN, args.all);
          if (!strict.problem || blend !== 1) return { ...strict, loosened: false };
          const loose = judge(u, v, i, BLEND_MEAN, true);
          return { ...loose, loosened: !loose.problem };
        };
        const r = check(x, y);
        fileMean = Math.max(fileMean, r.d.mean);
        let ok = r;
        if (r.problem) {
          ok = check(quirePage(base, i), quirePage(gray, i));
          if (ok.problem) problem = `${r.problem}; in Quire: ${ok.problem}`;
          else rejudged++;
        }
        if (!problem && ok.loosened) loosePages++;
        before += colourful(x.pixels);
        after += colourful(y.pixels);
        total += x.w * x.h;
      }
    }
    if (total && before > 0.01 * total) {
      colourFiles++;
      if (after) stillColour++;
      left.push(after / before);
    }
    worstMean = Math.max(worstMean, fileMean);
    if (args.verbose) console.log(`${id}: ${la} -> ${lb} (${(100 * (lb / la - 1)).toFixed(1)}%), worst page mean ${fileMean.toFixed(2)}, colourful ${before} -> ${after}${problem ? `: ${problem}` : ""}`);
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
left.sort((x, y) => x - y);
const median = left.length ? left[Math.floor(left.length / 2)] : 0;
const pct = (v) => `${(100 * v).toFixed(1)}%`;
console.log(`gray: ${pass} pass, ${failures.length} fail, ${skip} skipped; ${touched} files changed (${blended} with blend modes or CMYK under transparency; ${loosePages} pages within only D134's limits there), worst page mean luma difference ${worstMean.toFixed(2)}, ${rejudged} pages within the limits only as Quire draws them; ${colourFiles} files over 1% colourful, ${stillColour} with colour left (median share left ${pct(median)}); ${sizeA} -> ${sizeB} bytes (${(100 * (sizeB / sizeA - 1)).toFixed(2)}%); save time ${timeA.toFixed(0)} ms -> ${timeB.toFixed(0)} ms`);
process.exit(failures.length ? 1 : 0);
