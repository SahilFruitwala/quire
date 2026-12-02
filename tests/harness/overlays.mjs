#!/usr/bin/env node
// Content overlay gate (D123, D124): drawings Quire appends to a page's
// content must land where asked, whatever state the content leaves set (a
// `cm` or clip outside any `q`, as Google Docs and pdfkit write, an
// unbalanced `q`, an open text object). For every tier-A and tier-B file F
// (tier C with --tier c) that Quire opens and saves, with a first page at
// least 140 × 100 points as displayed:
//   - placeImage: an opaque black PNG is placed into page 1's content (fit
//     "fill") in the box BOX, displayed coordinates. Quire must reopen the
//     result; pdf.js must draw page 1 like the plain save's page 1 outside
//     the box (pixelmatch, under 0.1% of pixels) and draw at least 98% of
//     the box's pixels not under an annotation (drawn above) dark; qpdf
//     --check must find no error the plain save doesn't have.
//   - addAnnotation in content mode: a filled black square is added to page
//     1 once as an annotation and, in a second copy, drawn into the content.
//     Quire must reopen the content copy and qpdf find no new error; pdf.js
//     must draw page 1 of both copies alike (under 0.1% of the pixels not
//     under an existing annotation, which a content drawing sits below),
//     and the annotation copy must differ from the plain save.
//   - draw (#139): a third copy has a black rectangle drawn over BOX with
//     a Drawing. Quire must reopen it and qpdf find no new error; pdf.js
//     must draw page 1 like the placeImage copy (under 0.1% of the pixels
//     not under an annotation).
// Damaged inputs (the corpus gate's exclusions) report pdf.js differences,
// and either call refusing a broken page, as known; Quire's reopen and qpdf
// still gate them.
//
// Usage: node overlays.mjs [--tier ab|c] [--only <substring>] [--verbose]
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { deflateSync } from "node:zlib";
import pixelmatch from "pixelmatch";
import { Drawing, Pdf } from "../../crates/wasm/pkg/node.js";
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
const excluded = JSON.parse(readFileSync(join(corpus, "exclusions.json"), "utf8"));

// The box, [x0, y0, x1, y1] in displayed points (a pdf.js viewport at scale 1).
const BOX = [20, 15, 120, 75];
// Share of pixels outside the box allowed to differ (none should).
const TOLERANCE = 0.001;
// Share of pixels inside the box (less a 2 pt border) that must be dark.
const COVER = 0.98;

/** An opaque black RGB PNG, `w × h`. */
function blackPng(w, h) {
  const crcTable = Array.from({ length: 256 }, (_, n) => {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    return c >>> 0;
  });
  const crc = (b) => {
    let c = 0xffffffff;
    for (const x of b) c = crcTable[(c ^ x) & 0xff] ^ (c >>> 8);
    return (c ^ 0xffffffff) >>> 0;
  };
  const chunk = (type, body) => {
    const out = Buffer.alloc(12 + body.length);
    out.writeUInt32BE(body.length, 0);
    out.write(type, 4, "latin1");
    body.copy(out, 8);
    out.writeUInt32BE(crc(out.subarray(4, 8 + body.length)), 8 + body.length);
    return out;
  };
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(w, 0);
  ihdr.writeUInt32BE(h, 4);
  ihdr.set([8, 2, 0, 0, 0], 8);
  const raw = Buffer.alloc((1 + w * 3) * h); // filter 0, all zero: black
  return new Uint8Array(Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", ihdr),
    chunk("IDAT", deflateSync(raw)),
    chunk("IEND", Buffer.alloc(0)),
  ]));
}
const image = blackPng(20, 12);

const haveQpdf = spawnSync("qpdf", ["--version"]).status === 0;
if (!haveQpdf) console.log("qpdf not found: skipping the qpdf check");
const tmp = mkdtempSync(join(tmpdir(), "quire-overlays-"));
const qpdfFails = (bytes) => {
  const path = join(tmp, "check.pdf");
  writeFileSync(path, bytes);
  return spawnSync("qpdf", ["--check", path]).status === 2;
};

async function render(doc) {
  const p = await doc.getPage(1);
  const vp = p.getViewport({ scale: 1 });
  const w = Math.max(1, Math.round(vp.width)), h = Math.max(1, Math.round(vp.height));
  const { canvas, context } = doc.canvasFactory.create(w, h);
  const orig = [console.warn, console.log];
  console.warn = console.log = () => {};
  try { await p.render({ canvasContext: context, canvas, viewport: vp }).promise; } finally { [console.warn, console.log] = orig; }
  const pixels = context.getImageData(0, 0, w, h).data;
  // Annotations are drawn above the content, so they may cover the image.
  const annots = (await p.getAnnotations()).filter((a) => Array.isArray(a.rect)).map((a) => {
    const [ax0, ay0] = vp.convertToViewportPoint(a.rect[0], a.rect[1]);
    const [ax1, ay1] = vp.convertToViewportPoint(a.rect[2], a.rect[3]);
    return [Math.min(ax0, ax1) - 1, Math.min(ay0, ay1) - 1, Math.max(ax0, ax1) + 1, Math.max(ay0, ay1) + 1];
  });
  p.cleanup();
  return { w, h, pixels, annots };
}

/** Pixels of `x` and `y` (same size) that differ, not under `skip` rects; and the pixels counted. */
function differing(x, y, skip) {
  const mask = new Uint8Array(x.w * x.h * 4);
  pixelmatch(x.pixels, y.pixels, mask, x.w, x.h, { threshold: 0.1, diffMask: true });
  let n = 0, total = 0;
  for (let py = 0; py < x.h; py++) {
    for (let px = 0; px < x.w; px++) {
      if (skip.some(([ax0, ay0, ax1, ay1]) => px >= ax0 && px < ax1 && py >= ay0 && py < ay1)) continue;
      total++;
      if (mask[(py * x.w + px) * 4 + 3] !== 0) n++;
    }
  }
  return [n, total];
}

/** Open `data` as the gate does, or null. */
function open(data) {
  try { return Pdf.open(data); } catch {
    try { return Pdf.open(data, { password: "user" }); } catch { return null; }
  }
}

/** pdf.js's page 1 of `bytes`, or null when pdf.js can't load it. */
async function draw(bytes) {
  let d;
  try { d = await load(bytes.slice()); } catch { return null; } // pdf.js detaches the buffer it gets
  try { return await render(d); } finally { await d.loadingTask.destroy(); }
}

const stats = { files: 0, drawings: 0, placed: 0, pixelPages: 0, drawn: 0, drawnPixelPages: 0, tooSmall: 0, skipped: 0 };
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
    stats.files++;
    const { width, height } = f.pageInfo(0);
    if (width < 140 || height < 100) { stats.tooSmall++; continue; }
    await annotationPass(data, plain, f.pageInfo(0), report, name);
    try { f.placeImage(0, image, BOX, { fit: "fill" }); } catch (e) {
      report.push(`${name}: placeImage: ${e.code ?? ""} ${e.message}`);
      continue;
    }
    stats.placed++;
    const out = f.save();
    try { Pdf.open(out).free(); } catch (e) { fails.push(`${name}: reopen: ${e.code ?? ""} ${e.message}`); }
    if (haveQpdf && !qpdfFails(plain) && qpdfFails(out)) fails.push(`${name}: qpdf --check fails`);

    let a, b;
    try { a = await load(plain); } catch { continue; } // pdf.js can't read the plain save either.
    try {
      b = await load(out);
      const x = await render(a);
      const y = await render(b);
      if (x.w !== y.w || x.h !== y.h) { report.push(`${name}: page 1 drawn ${y.w} × ${y.h}, not ${x.w} × ${x.h}`); continue; }
      stats.pixelPages++;
      const mask = new Uint8Array(x.w * x.h * 4);
      pixelmatch(x.pixels, y.pixels, mask, x.w, x.h, { threshold: 0.1, diffMask: true });
      const [x0, y0, x1, y1] = BOX;
      let outside = 0, total = 0, dark = 0, inner = 0;
      for (let py = 0; py < x.h; py++) {
        for (let px = 0; px < x.w; px++) {
          const at = (py * x.w + px) * 4;
          if (px >= x0 + 2 && px < x1 - 2 && py >= y0 + 2 && py < y1 - 2) {
            if (y.annots.some(([ax0, ay0, ax1, ay1]) => px >= ax0 && px < ax1 && py >= ay0 && py < ay1)) continue;
            inner++;
            if (y.pixels[at] < 64 && y.pixels[at + 1] < 64 && y.pixels[at + 2] < 64) dark++;
          } else if (!(px >= x0 - 2 && px < x1 + 2 && py >= y0 - 2 && py < y1 + 2)) {
            total++;
            if (mask[at + 3] !== 0) outside++;
          }
        }
      }
      if (outside > TOLERANCE * total) report.push(`${name}: ${outside} of ${total} pixels outside the box differ`);
      if (dark < COVER * inner) report.push(`${name}: pdf.js draws ${dark} of ${inner} pixels in the box dark`);
      await drawPass(data, plain, y, report, name);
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
/** The draw check: a black rectangle over BOX, drawn like the placed image `img`. */
async function drawPass(data, plain, img, report, name) {
  const g = open(data);
  if (!g) return;
  let out;
  try {
    const [x0, y0, x1, y1] = BOX;
    g.draw(0, new Drawing().fillColor(0).rect(x0, y0, x1 - x0, y1 - y0).fill());
    out = g.save();
  } catch (e) {
    report.push(`${name}: draw: ${e.code ?? ""} ${e.message}`);
    return;
  } finally {
    g.free();
  }
  stats.drawings++;
  try { Pdf.open(out).free(); } catch (e) { fails.push(`${name}: reopen after draw: ${e.code ?? ""} ${e.message}`); }
  if (haveQpdf && !qpdfFails(plain) && qpdfFails(out)) fails.push(`${name}: qpdf --check fails after draw`);
  const z = await draw(out);
  if (!z) { report.push(`${name}: pdf.js can't load the drawn copy`); return; }
  if (z.w !== img.w || z.h !== img.h) { report.push(`${name}: drawn copy's page 1 is ${z.w} × ${z.h}, not ${img.w} × ${img.h}`); return; }
  const [n, total] = differing(img, z, img.annots);
  if (n > TOLERANCE * total) report.push(`${name}: ${n} of ${total} pixels differ between the drawn rectangle and the placed image`);
}

/** The addAnnotation check: the square as an annotation and drawn into the content. */
async function annotationPass(data, plain, info, report, name) {
  const [cx, cy] = info.cropBox;
  const spec = { type: "square", rect: [cx + 20, cy + 20, cx + 120, cy + 80], color: [0, 0, 0], fill: [0, 0, 0] };
  const copies = {};
  for (const mode of ["annotation", "content"]) {
    const g = open(data);
    if (!g) return;
    try {
      g.addAnnotation(0, { ...spec, mode });
      copies[mode] = g.save();
    } catch (e) {
      report.push(`${name}: addAnnotation (${mode}): ${e.code ?? ""} ${e.message}`);
      return;
    } finally {
      g.free();
    }
  }
  stats.drawn++;
  try { Pdf.open(copies.content).free(); } catch (e) { fails.push(`${name}: reopen after drawing: ${e.code ?? ""} ${e.message}`); }
  if (haveQpdf && !qpdfFails(plain) && qpdfFails(copies.content)) fails.push(`${name}: qpdf --check fails after drawing`);
  try {
    const x = await draw(plain);
    if (!x) return; // pdf.js can't read the plain save either.
    const a = await draw(copies.annotation);
    const c = await draw(copies.content);
    if (!a || !c) { report.push(`${name}: pdf.js can't load a copy with the square`); return; }
    if (a.w !== c.w || a.h !== c.h) { report.push(`${name}: page 1 drawn ${c.w} × ${c.h}, not ${a.w} × ${a.h}`); return; }
    stats.drawnPixelPages++;
    const [shown] = differing(x, a, []);
    if (shown < 30) { report.push(`${name}: pdf.js shows ${shown} pixels of the square annotation`); return; }
    const [n, total] = differing(a, c, x.annots);
    if (n > TOLERANCE * total) report.push(`${name}: ${n} of ${total} pixels differ between the square drawn into the content and as an annotation`);
  } catch (e) {
    report.push(`${name}: pdf.js: ${e?.message ?? e}`);
  }
}

rmSync(tmp, { recursive: true, force: true });
for (const k of known) console.log("known", k);
for (const f of fails) console.log("FAIL", f);
console.log(`overlays: ${stats.files} files, ${stats.placed} images placed, ${stats.pixelPages} pixel-checked with pdf.js; ${stats.drawn} squares drawn, ${stats.drawnPixelPages} pixel-checked; ${stats.drawings} drawings; ${fails.length} fail, ${known.length} known, ${stats.tooSmall} too small, ${stats.skipped} skipped`);
process.exit(fails.length ? 1 : 0);
