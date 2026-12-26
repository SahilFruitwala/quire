#!/usr/bin/env node
// Text writing gate (#138, D122). For every tier-A and tier-B file F (tier
// C with --tier c) that Quire opens and saves, with a first page at least
// 220 × 130 points as displayed, four boxes are written at the top of
// page 1: Latin/Greek/Cyrillic in an embedded TrueType font, CJK in an
// embedded font (a collection member), Latin-1 in Helvetica, and Latin and
// Japanese in an embedded font with CFF outlines (D285). Then:
//   - every string fits its box with no missing glyphs;
//   - Quire (reopened) and pdf.js both extract each string from
//     page 1 (every non-space character, with repeats);
//   - pdf.js draws page 1 like the plain save's page 1 outside the boxes
//     (pixelmatch, under 0.1% of pixels), and draws ink in each box;
//   - qpdf --check finds no error the plain save doesn't have.
// Damaged inputs (the corpus gate's exclusions) report pdf.js differences,
// and drawText refusing a broken page, as known; Quire's extraction and
// qpdf still gate them.
//
// Usage: node write-text.mjs [--tier ab|c] [--only <substring>] [--verbose]
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import pixelmatch from "pixelmatch";
import { Pdf } from "../../crates/wasm/pkg/node.js";
import { load } from "./reference.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const corpus = join(here, "../../tests/corpus");
const fonts = join(here, "../../crates/core/tests/data");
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
const latin = new Uint8Array(readFileSync(join(fonts, "text-latin.ttf")));
const cjk = new Uint8Array(readFileSync(join(fonts, "text-cjk.ttc")));
const cff = new Uint8Array(readFileSync(join(fonts, "text-cff-cjk.otf")));

// [text, font ("latin", "cjk", "cff" or a standard name), box top in points]
const WRITES = [
  ["Quire Привет Ωμέγα 1234", "latin", 8],
  ["日本語です。한국어𠮟", "cjk", 38],
  ["Café façade €5", "Helvetica", 68],
  ["OpenType, 日本語です。中文字", "cff", 98],
];
const BOX_H = 28;
// Share of pixels outside the boxes allowed to differ (none should).
const TOLERANCE = 0.001;

const haveQpdf = spawnSync("qpdf", ["--version"]).status === 0;
if (!haveQpdf) console.log("qpdf not found: skipping the qpdf check");
const tmp = mkdtempSync(join(tmpdir(), "quire-write-text-"));
const qpdfFails = (bytes) => {
  const path = join(tmp, "check.pdf");
  writeFileSync(path, bytes);
  return spawnSync("qpdf", ["--check", path]).status === 2;
};
/** Whether `outer` holds every non-space character of `inner`, with repeats. */
function holds(outer, inner) {
  const count = new Map();
  for (const c of (outer ?? "").replace(/\s+/g, "")) count.set(c, (count.get(c) ?? 0) + 1);
  for (const c of inner.replace(/\s+/g, "")) {
    const n = count.get(c) ?? 0;
    if (n === 0) return false;
    count.set(c, n - 1);
  }
  return true;
}

async function render(doc) {
  const p = await doc.getPage(1);
  const vp = p.getViewport({ scale: 1 });
  const w = Math.max(1, Math.round(vp.width)), h = Math.max(1, Math.round(vp.height));
  const { canvas, context } = doc.canvasFactory.create(w, h);
  const orig = [console.warn, console.log];
  console.warn = console.log = () => {};
  try { await p.render({ canvasContext: context, canvas, viewport: vp }).promise; } finally { [console.warn, console.log] = orig; }
  const text = (await p.getTextContent()).items.map((i) => i.str ?? "").join("");
  const pixels = context.getImageData(0, 0, w, h).data;
  p.cleanup();
  return { w, h, pixels, text };
}

const stats = { files: 0, written: 0, pixelPages: 0, tooSmall: 0, skipped: 0 };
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
  try {
    let plain;
    try { plain = f.save(); } catch { stats.skipped++; continue; } // Reported by the corpus gate.
    stats.files++;
    const { width, height } = f.pageInfo(0);
    if (width < 220 || height < 130) { stats.tooSmall++; continue; }
    const handles = { latin: f.addFont(latin), cjk: f.addFont(cjk, { index: 1 }), cff: f.addFont(cff) };
    const boxes = [];
    let ok = true;
    for (const [text, font, top] of WRITES) {
      const rect = [10, top, width - 10, top + BOX_H];
      let r;
      try { r = f.drawText(0, text, rect, { font: handles[font] ?? font, size: 14 }); } catch (e) {
        report.push(`${name}: drawText: ${e.code ?? ""} ${e.message}`);
        ok = false;
        break;
      }
      if (!r.fits || r.missing !== 0 || r.lines !== 1) { fails.push(`${name}: "${text}" gave ${JSON.stringify(r)}`); ok = false; }
      boxes.push(rect);
    }
    if (!ok) continue;
    stats.written++;
    const out = f.save();
    let back;
    try {
      back = Pdf.open(out);
      const got = back.pageText(0);
      for (const [text] of WRITES) if (!holds(got, text)) fails.push(`${name}: Quire doesn't extract "${text}"`);
    } catch (e) {
      fails.push(`${name}: reopen: ${e.code ?? ""} ${e.message}`);
    } finally {
      back?.free();
    }
    if (haveQpdf && !qpdfFails(plain) && qpdfFails(out)) fails.push(`${name}: qpdf --check fails`);

    let a, b;
    try { a = await load(plain); } catch { continue; } // pdf.js can't read the plain save either.
    try {
      b = await load(out);
      const x = await render(a);
      const y = await render(b);
      for (const [text] of WRITES) if (!holds(y.text, text)) report.push(`${name}: pdf.js doesn't extract "${text}"`);
      if (x.w !== y.w || x.h !== y.h) { report.push(`${name}: page 1 drawn ${y.w} × ${y.h}, not ${x.w} × ${x.h}`); continue; }
      stats.pixelPages++;
      const mask = new Uint8Array(x.w * x.h * 4);
      pixelmatch(x.pixels, y.pixels, mask, x.w, x.h, { threshold: 0.1, diffMask: true });
      const inBox = (px, py) => boxes.some(([x0, y0, x1, y1]) => px >= x0 - 2 && px < x1 + 2 && py >= y0 - 2 && py < y1 + 2);
      const ink = boxes.map(() => 0);
      let outside = 0, total = 0;
      for (let py = 0; py < x.h; py++) {
        for (let px = 0; px < x.w; px++) {
          const d = mask[(py * x.w + px) * 4 + 3] !== 0;
          if (inBox(px, py)) {
            if (d) boxes.forEach(([x0, y0, x1, y1], i) => { if (px >= x0 && px < x1 && py >= y0 && py < y1) ink[i]++; });
          } else {
            total++;
            if (d) outside++;
          }
        }
      }
      if (outside > TOLERANCE * total) report.push(`${name}: ${outside} of ${total} pixels outside the boxes differ`);
      ink.forEach((n, i) => { if (n < 30) report.push(`${name}: pdf.js draws ${n} pixels for "${WRITES[i][0]}"`); });
    } catch (e) {
      report.push(`${name}: pdf.js: ${e?.message ?? e}`);
    } finally {
      await a?.loadingTask.destroy();
      await b?.loadingTask.destroy();
    }
    if (args.verbose) console.log(`done ${id}`);
  } catch (e) {
    fails.push(`${id}: ${e.code ?? ""} ${e.message}`);
  } finally {
    f.free();
  }
}
rmSync(tmp, { recursive: true, force: true });
for (const k of known) console.log("known", k);
for (const f of fails) console.log("FAIL", f);
console.log(`write-text: ${stats.files} files, ${stats.written} written, ${stats.pixelPages} pixel-checked with pdf.js, ${fails.length} fail, ${known.length} known, ${stats.tooSmall} too small, ${stats.skipped} skipped`);
process.exit(fails.length ? 1 : 0);
