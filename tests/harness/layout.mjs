#!/usr/bin/env node
// Page layout gate (#134, D121). For every tier-A and tier-B file F (tier C
// with --tier c) that Quire opens and saves:
//   - resize: every page scaled by 0.5. Quire (reopened) gives each page the
//     same text; pdf.js shows each page at half the plain save's size, and
//     draws page 1 like the plain save's page 1 drawn at half the scale
//     (pixelmatch); qpdf --check finds no error the plain save doesn't have.
//   - impose: 2 × 2 sheets. pdf.js counts ceil(n / 4) sheets, and each
//     sheet's text holds every character of its pages' text in the plain
//     save (order across cells may differ; whitespace is ignored). It may
//     hold more: pdf.js extracts text outside a form's /BBox, which Quire
//     sets to each page's crop box, though nothing there is drawn. qpdf as
//     above.
// Pages whose half would be under 3 points skip the resize. Damaged inputs
// (the corpus gate's exclusions) and pages with /UserUnit (which Quire
// folds into the new size and pdf.js ignores) report pdf.js differences as
// known; Quire and qpdf still gate them.
//
// Usage: node layout.mjs [--tier ab|c] [--only <substring>] [--verbose]
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import pixelmatch from "pixelmatch";
import { Pdf } from "../../crates/wasm/pkg/node.js";
import { load, readBacks } from "./reference.mjs";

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
const excluded = JSON.parse(readFileSync(join(corpus, "exclusions.json"), "utf8"));

// pdf.js draws at this scale (the plain save at half of it).
const SCALE = 1;
// Share of pixels allowed to differ (anti-aliasing of edges drawn at a
// different scale).
const TOLERANCE = 0.01;

const haveQpdf = spawnSync("qpdf", ["--version"]).status === 0;
if (!haveQpdf) console.log("qpdf not found: skipping the qpdf check");
const tmp = mkdtempSync(join(tmpdir(), "quire-layout-"));
const qpdfFails = (bytes) => {
  const path = join(tmp, "check.pdf");
  writeFileSync(path, bytes);
  return spawnSync("qpdf", ["--check", path]).status === 2;
};
const textOf = (pdf) => Array.from({ length: pdf.pageCount }, (_, i) => { try { return pdf.pageText(i); } catch { return null; } });
/** Whether `outer` holds every non-space character of `inner`, with repeats. */
function holds(outer, inner) {
  const count = new Map();
  for (const c of (outer ?? "").replace(/\s+/g, "")) count.set(c, (count.get(c) ?? 0) + 1);
  for (const c of (inner ?? "").replace(/\s+/g, "")) {
    const n = count.get(c) ?? 0;
    if (n === 0) return false;
    count.set(c, n - 1);
  }
  return true;
}

async function render(doc, i, scale) {
  const p = await doc.getPage(i);
  const vp = p.getViewport({ scale });
  const w = Math.max(1, Math.round(vp.width)), h = Math.max(1, Math.round(vp.height));
  const { canvas, context } = doc.canvasFactory.create(w, h);
  const orig = [console.warn, console.log];
  console.warn = console.log = () => {};
  try { await p.render({ canvasContext: context, canvas, viewport: vp }).promise; } finally { [console.warn, console.log] = orig; }
  const pixels = context.getImageData(0, 0, w, h).data;
  p.cleanup();
  return { w, h, pixels, size: [p.view[2] - p.view[0], p.view[3] - p.view[1]] };
}

const checks = readBacks("text");
const imposed = [];
const stats = { files: 0, pixelPages: 0, imposed: 0, skipped: 0, tooSmall: 0 };
const fails = [];
const known = [];
for (const [path, key] of files) {
  const id = path.slice(corpus.length + 1);
  if (args.only && !id.includes(args.only)) continue;
  let data;
  try { data = new Uint8Array(readFileSync(path)); } catch { stats.skipped++; continue; }
  let f;
  try { f = Pdf.open(data); } catch {
    try { f = Pdf.open(data, { password: "user" }); } catch { stats.skipped++; continue; }
  }
  const report = key in excluded ? known : fails;
  const name = basename(path);
  let sheets;
  try {
    let plain;
    try { plain = f.save(); } catch { stats.skipped++; continue; } // Reported by the corpus gate.
    stats.files++;
    const n = f.pageCount;
    const text = textOf(f);
    const plainQpdf = haveQpdf && qpdfFails(plain);

    // Impose first, from the unchanged document.
    try {
      sheets = Pdf.impose(f, { cols: 2, rows: 2 });
      const out = sheets.save();
      if (sheets.pageCount !== Math.ceil(n / 4)) fails.push(`${name} impose: ${sheets.pageCount} sheets for ${n} pages`);
      if (haveQpdf && !plainQpdf && qpdfFails(out)) fails.push(`${name} impose: qpdf --check fails`);
      const entry = { name, n, report };
      imposed.push(entry);
      await checks.add(plain, (d) => { entry.want = d; return null; });
      await checks.add(out, (d) => { entry.got = d; return null; });
    } catch (e) {
      fails.push(`${name} impose: ${e.code ?? ""} ${e.message}`);
    }

    // Resize every page to half.
    const infos = Array.from({ length: n }, (_, i) => f.pageInfo(i));
    if (infos.some((p) => Math.min(p.width, p.height) / 2 < 3)) { stats.tooSmall++; continue; }
    const pdfjsReport = infos[0].userUnit !== 1 ? known : report;
    f.resizePages(`1-${n}`, { scale: 0.5 });
    const out = f.save();
    let back;
    try {
      back = Pdf.open(out);
      const got = textOf(back);
      // Pages whose text Quire can't read before (null) aren't compared.
      const i = text.findIndex((t, k) => t !== null && t !== got[k]);
      if (got.length !== n) fails.push(`${name} resize: ${got.length} pages, not ${n}`);
      else if (i >= 0) fails.push(`${name} resize: Quire text differs on page ${i + 1}`);
    } catch (e) {
      fails.push(`${name} resize: reopen: ${e.code ?? ""} ${e.message}`);
    } finally {
      back?.free();
    }
    if (haveQpdf && !plainQpdf && qpdfFails(out)) fails.push(`${name} resize: qpdf --check fails`);
    let a, b;
    try {
      a = await load(plain);
    } catch { continue; } // pdf.js can't read the plain save either.
    try {
      b = await load(out);
      if (b.numPages !== a.numPages) { pdfjsReport.push(`${name} resize: pdf.js counts ${b.numPages} pages, not ${a.numPages}`); continue; }
      const x = await render(a, 1, SCALE / 2);
      const y = await render(b, 1, SCALE);
      const [aw, ah] = x.size, [bw, bh] = y.size;
      if (Math.abs(aw / 2 - bw) > 0.5 || Math.abs(ah / 2 - bh) > 0.5) pdfjsReport.push(`${name} resize: page 1 is ${bw} × ${bh}, not half of ${aw} × ${ah}`);
      else if (x.w !== y.w || x.h !== y.h) pdfjsReport.push(`${name} resize: page 1 drawn ${y.w} × ${y.h}, not ${x.w} × ${x.h}`);
      else {
        stats.pixelPages++;
        // A 1-pixel border is left out: a page side that isn't a whole
        // number of pixels leaves an edge column or row half covered, and
        // the two scales draw it differently.
        const mask = new Uint8Array(x.w * x.h * 4);
        pixelmatch(x.pixels, y.pixels, mask, x.w, x.h, { threshold: 0.1, diffMask: true });
        let diff = 0, total = 0;
        for (let py = 1; py < x.h - 1; py++) {
          for (let px = 1; px < x.w - 1; px++) {
            total++;
            if (mask[(py * x.w + px) * 4 + 3]) diff++;
          }
        }
        if (diff > TOLERANCE * total) pdfjsReport.push(`${name} resize: ${diff} of ${total} pixels differ on page 1`);
      }
    } catch (e) {
      pdfjsReport.push(`${name} resize: pdf.js: ${e?.message ?? e}`);
    } finally {
      await a?.loadingTask.destroy();
      await b?.loadingTask.destroy();
    }
    if (args.verbose) console.log(`done ${id}`);
  } catch (e) {
    fails.push(`${id}: ${e.code ?? ""} ${e.message}`);
  } finally {
    f.free();
    sheets?.free();
  }
}
await checks.run();
for (const { name, n, report, want, got } of imposed) {
  if (!want) continue; // pdf.js can't read the plain save.
  stats.imposed++;
  if (!got) { report.push(`${name} impose: pdf.js can't open it`); continue; }
  if (got.numPages !== Math.ceil(n / 4)) { report.push(`${name} impose: pdf.js counts ${got.numPages} sheets`); continue; }
  for (let s = 0; s < got.numPages; s++) {
    const src = want.pages.slice(4 * s, 4 * s + 4);
    if (src.some((t) => t === null)) continue; // A page pdf.js can't read.
    if (!holds(got.pages[s], src.join(""))) { report.push(`${name} impose: sheet ${s + 1} is missing text of its pages`); break; }
  }
}
rmSync(tmp, { recursive: true, force: true });
for (const k of known) console.log("known", k);
for (const f of fails) console.log("FAIL", f);
console.log(`layout: ${stats.files} files, ${stats.pixelPages} resized pages pixel-checked, ${stats.imposed} imposed checked with pdf.js, ${fails.length} fail, ${known.length} known, ${stats.tooSmall} too small to halve, ${stats.skipped} skipped`);
process.exit(fails.length ? 1 : 0);
