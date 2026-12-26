#!/usr/bin/env node
// Vector output gate (D152): SVG (#144) and pages redrawn as PDF (#139).
// For every tier-A and tier-B file F (tier C with --tier c) that Quire
// opens and saves:
//   - Pdf.pagesToPdf(F, page 1) must save, and Quire must reopen the result
//     strictly with one page of page 1's displayed size; qpdf --check must
//     find no error.
//   - pdf.js must draw that page like page 1 of the plain save
//     (pixelmatch at 2×, threshold 0.2, under TOLERANCE of the pixels), so
//     the PDF is checked by a renderer other than Quire's. Text is glyph
//     shapes and images are re-encoded, so anti-aliasing differs a little.
//   - renderPageSvg(0) must give a document whose elements are balanced, and
//     selectableText must only add its layer to it (D293).
// A page over TOLERANCE in pdf.js is drawn again by Quire on both sides and
// fails only when it is over it there too (as D150 does): the redrawn page
// follows how Quire reads the original, so where pdf.js and Quire draw the
// original differently (render.mjs's known pages) pdf.js can't judge it.
// Those pages are listed as rejudged. Damaged inputs (the corpus gate's
// exclusions) report differences as known; the reopen, size and qpdf
// checks still gate them. Fonts and codecs are registered as for render.mjs.
//
// Usage: node vector.mjs [--tier ab|c] [--only <substring>] [--verbose]
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import pixelmatch from "pixelmatch";
import { Pdf, registerFonts, registerCodecs } from "../../crates/wasm/pkg/node.js";
import { loadCodecs } from "../../crates/codecs/pkg/node.js";
import { loadFonts } from "../../target/fonts/quire-fonts/node.js";
import { load } from "./reference.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const corpus = join(here, "../../tests/corpus");
const { values: args } = parseArgs({
  options: { tier: { type: "string", default: "ab" }, only: { type: "string" }, verbose: { type: "boolean", default: false } },
});

const files = [];
if (args.tier === "c") {
  for (const n of readdirSync(join(corpus, "tier-c")).filter((n) => n.endsWith(".pdf")).sort()) files.push([join(corpus, "tier-c", n), `C/${n}`]);
} else {
  for (const n of readdirSync(join(corpus, "generated")).filter((n) => n.endsWith(".pdf")).sort()) files.push([join(corpus, "generated", n), `A/${n}`]);
  for (const f of JSON.parse(readFileSync(join(corpus, "tier-b.json"), "utf8")).files) files.push([join(corpus, "third-party", f.path), `B/${f.path}`]);
}
registerFonts(await loadFonts());
registerCodecs(await loadCodecs());
const excluded = JSON.parse(readFileSync(join(corpus, "exclusions.json"), "utf8"));

// Share of pixels allowed to differ between pdf.js's two drawings.
const TOLERANCE = 0.01;
const SCALE = 2;

const haveQpdf = spawnSync("qpdf", ["--version"]).status === 0;
if (!haveQpdf) console.log("qpdf not found: skipping the qpdf check");
const tmp = mkdtempSync(join(tmpdir(), "quire-vector-"));
const qpdfFails = (bytes) => {
  const path = join(tmp, "check.pdf");
  writeFileSync(path, bytes);
  return spawnSync("qpdf", ["--check", path]).status === 2;
};

/** pdf.js's page 1 of `bytes` at SCALE, or null when pdf.js can't load or draw it. */
async function draw(bytes) {
  let d;
  try { d = await load(bytes.slice()); } catch { return null; } // pdf.js detaches the buffer it gets
  try {
    let p;
    try { p = await d.getPage(1); } catch { return null; }
    const vp = p.getViewport({ scale: SCALE });
    const w = Math.max(1, Math.round(vp.width)), h = Math.max(1, Math.round(vp.height));
    const { canvas, context } = d.canvasFactory.create(w, h);
    const orig = [console.warn, console.log];
    console.warn = console.log = () => {};
    try { await p.render({ canvasContext: context, canvas, viewport: vp }).promise; } finally { [console.warn, console.log] = orig; }
    const pixels = context.getImageData(0, 0, w, h).data;
    p.cleanup();
    return { w, h, pixels };
  } finally {
    await d.loadingTask.destroy();
  }
}

/** Page 1 of `pdf` drawn by Quire at SCALE. */
function quire(pdf) {
  const px = pdf.renderPage(0, { scale: SCALE });
  return { w: px.width, h: px.height, pixels: px.data };
}

/** Open `data` as the gates do, or null. */
function open(data) {
  try { return Pdf.open(data); } catch {
    try { return Pdf.open(data, { password: "user" }); } catch { return null; }
  }
}

const rejudged = [];
const stats = { files: 0, written: 0, pixelPages: 0, svgs: 0, skipped: 0, bytesIn: 0, bytesOut: 0 };
const fails = [];
const known = [];
for (const [path, key] of files) {
  const id = path.slice(corpus.length + 1);
  if (args.only && !id.includes(args.only)) continue;
  let data;
  try { data = new Uint8Array(readFileSync(path)); } catch { stats.skipped++; continue; }
  const f = open(data);
  if (!f) { stats.skipped++; continue; }
  const report = key in excluded ? known : fails;
  const name = basename(path);
  try {
    let plain;
    try { plain = f.save(); } catch { stats.skipped++; continue; } // Reported by the corpus gate.
    let width, height;
    try { ({ width, height } = f.pageInfo(0)); } catch (e) { report.push(`${name}: pageInfo: ${e.code ?? ""} ${e.message}`); continue; }
    stats.files++;

    try {
      const svg = f.renderPageSvg(0);
      if (!svg.startsWith("<?xml") || !svg.trimEnd().endsWith("</svg>")) fails.push(`${name}: SVG isn't a whole document`);
      for (const tag of ["g", "clipPath", "mask"]) {
        const opened = svg.split(`<${tag}`).length - 1, closed = svg.split(`</${tag}>`).length - 1;
        if (opened !== closed) fails.push(`${name}: SVG opens ${opened} <${tag}> and closes ${closed}`);
      }
      const layered = f.renderPageSvg(0, { selectableText: true });
      if (layered.replace(/<style>\.quire-text .*?<\/style><g class="quire-text".*?<\/g>/s, "") !== svg) fails.push(`${name}: selectableText changes the drawing`);
      stats.svgs++;
    } catch (e) {
      report.push(`${name}: renderPageSvg: ${e.code ?? ""} ${e.message}`);
    }

    let out;
    try {
      using v = Pdf.pagesToPdf(f, { pages: [1] });
      out = v.save();
    } catch (e) {
      report.push(`${name}: pagesToPdf: ${e.code ?? ""} ${e.message}`);
      continue;
    }
    stats.written++;
    stats.bytesIn += plain.length;
    stats.bytesOut += out.length;
    try {
      using back = Pdf.open(out, { strict: true });
      const i = back.pageInfo(0);
      if (back.pageCount !== 1) fails.push(`${name}: ${back.pageCount} pages`);
      if (Math.abs(i.width - width) > 0.01 || Math.abs(i.height - height) > 0.01) {
        fails.push(`${name}: page is ${i.width} × ${i.height}, not ${width} × ${height}`);
      }
    } catch (e) {
      fails.push(`${name}: strict reopen: ${e.code ?? ""} ${e.message}`);
    }
    if (haveQpdf && qpdfFails(out)) fails.push(`${name}: qpdf --check fails`);

    const x = await draw(plain);
    if (!x) continue; // pdf.js can't read the plain save either.
    const y = await draw(out);
    if (!y) { report.push(`${name}: pdf.js can't load the redrawn page`); continue; }
    if (x.w !== y.w || x.h !== y.h) { report.push(`${name}: page drawn ${y.w} × ${y.h}, not ${x.w} × ${x.h}`); continue; }
    stats.pixelPages++;
    const share = (a, b) => pixelmatch(a.pixels, b.pixels, null, a.w, a.h, { threshold: 0.2 }) / (a.w * a.h);
    const p = share(x, y);
    if (p <= TOLERANCE) {
      if (args.verbose) console.log(`${id}: ${(100 * p).toFixed(3)}%`);
      continue;
    }
    // Over the limit in pdf.js: judged again with Quire on both sides.
    let q = null;
    try {
      using back = Pdf.open(out);
      const [a, b] = [quire(f), quire(back)];
      if (a.w === b.w && a.h === b.h) q = share(a, b);
    } catch { /* judged by pdf.js alone */ }
    const pct = (v) => `${(100 * v).toFixed(2)}%`;
    if (q !== null && q <= TOLERANCE) rejudged.push(`${name}: ${pct(p)} in pdf.js, ${pct(q)} in Quire`);
    else report.push(`${name}: ${pct(p)} of pixels differ in pdf.js${q === null ? "" : `, ${pct(q)} in Quire`}`);
  } catch (e) {
    fails.push(`${id}: ${e.code ?? ""} ${e.message}`);
  } finally {
    f.free();
  }
}

rmSync(tmp, { recursive: true, force: true });
for (const r of rejudged) console.log("rejudged", r);
for (const k of known) console.log("known", k);
for (const f of fails) console.log("FAIL", f);
const growth = stats.bytesIn ? (stats.bytesOut / stats.bytesIn).toFixed(2) : "-";
console.log(`vector: ${stats.files} files, ${stats.svgs} SVGs, ${stats.written} redrawn as PDF (${growth}× the plain save), ${stats.pixelPages} pixel-checked with pdf.js (${rejudged.length} judged again with Quire); ${fails.length} fail, ${known.length} known, ${stats.skipped} skipped`);
process.exit(fails.length ? 1 : 0);
