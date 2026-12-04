#!/usr/bin/env node
// D19 merge validation harness. Runs every tier-A and tier-B file through the
// JS binding (Pdf.open -> Pdf.merge -> save, plus save({ compress: true }) and save({ compress: true, images: true }), and with images: { grayscale: true }, { bilevel: true }, an SSIM target or palettes, and saveToTarget) and checks each output with qpdf,
// pdf.js (strict, no xref recovery), page count, per-page text and a
// same-renderer raster diff (pixelmatch). Exit 1 on any gating failure.
//
// Usage: node run.mjs [--tier ab|c] [--only <substring>] [--scale <n>] [--report <file>]
//
// --tier c runs the 1,000-file SafeDocs set (scripts/fetch-tier-c.mjs) instead
// of tiers A+B. There is no reviewed exclusion list for it: an input that
// already fails the checks is excluded automatically, and every other
// problem is a failure (#59, by hand since D138, not a PR gate).
// A lossy page over the limits in pdf.js is checked again with Quire's
// renderer (D150), and the pages that pass only there are listed.
// Needs: scripts/build-wasm.sh, scripts/fetch-corpus.mjs, `npm ci` here, qpdf.
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, readdirSync, writeFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import pixelmatch from "pixelmatch";
import { getDocument, VerbosityLevel } from "pdfjs-dist/legacy/build/pdf.mjs";
import { Pdf, QuireError, targetLadder } from "../../crates/wasm/pkg/node.js";

const here = dirname(fileURLToPath(import.meta.url));
const root = join(here, "../..");
const corpus = join(root, "tests/corpus");
const pdfjsDir = join(here, "node_modules/pdfjs-dist/");

const { values: args } = parseArgs({
  options: {
    tier: { type: "string", default: "ab" },
    only: { type: "string" },
    scale: { type: "string", default: "0.5" },
    report: { type: "string", default: join(here, "report.json") },
  },
});
const SCALE = Number(args.scale);
const TIER_C = args.tier === "c";
if (!["ab", "c"].includes(args.tier)) throw new Error(`--tier must be ab or c, not ${args.tier}`);

// ---------- corpus ----------

const DAMAGED_A = {
  "bad-startxref.pdf": "xref-reconstructed",
  "no-xref.pdf": "xref-reconstructed",
  "objstm-bad-startxref.pdf": "xref-reconstructed",
  "truncated-xref.pdf": "xref-reconstructed",
  "damaged-update-trailer.pdf": "xref-reconstructed",
};
const files = [];
if (TIER_C) {
  for (const name of readdirSync(join(corpus, "tier-c")).filter((n) => n.endsWith(".pdf")).sort()) {
    files.push({ id: `C/${name}`, path: join(corpus, "tier-c", name), encrypted: false });
  }
} else {
for (const name of readdirSync(join(corpus, "generated")).filter((n) => n.endsWith(".pdf")).sort()) {
  files.push({
    id: `A/${name}`,
    path: join(corpus, "generated", name),
    encrypted: name.startsWith("encrypted-"),
    expectWarning: DAMAGED_A[name],
  });
}
for (const f of JSON.parse(readFileSync(join(corpus, "tier-b.json"), "utf8")).files) {
  files.push({ id: `B/${f.path}`, path: join(corpus, "third-party", f.path), encrypted: f.encrypted });
}
}
const exclusions = JSON.parse(readFileSync(join(corpus, "exclusions.json"), "utf8"));
const PARTNER = readFileSync(join(corpus, "generated/classic.pdf"));

// ---------- validators ----------

const tmp = mkdtempSync(join(tmpdir(), "quire-harness-"));
let tmpN = 0;

/**
 * `qpdf --check`; null when clean. With `ignoreLinearization`, warnings that
 * only concern linearization hints are tolerated: used for inputs, since the
 * writer never linearizes (D15). Outputs are always checked strictly.
 */
function qpdfCheck(bytes, ignoreLinearization = false) {
  const f = join(tmp, `q${tmpN++}.pdf`);
  writeFileSync(f, bytes);
  const r = spawnSync("qpdf", ["--check", f], { encoding: "utf8" });
  rmSync(f);
  if (r.status === 0) return null;
  const lines = `${r.stderr}\n${r.stdout}`.split("\n")
    .filter((l) => l.startsWith("WARNING: ") || l.startsWith("qpdf: ") && !/succeeded/.test(l) || /^ERROR/.test(l))
    .map((l) => l.replaceAll(`${f}: `, "").replaceAll(`${f} `, "").replaceAll(f, "<file>").replace(/^WARNING: /, ""));
  if (ignoreLinearization && r.status === 3 && lines.length > 0 && lines.every((l) => /lineariz|hint|page \d+ has shared identifier|shared object|first page object \(\/O\)|space before first xref item|end of first page|main cross-reference table/i.test(l))) return null;
  return `qpdf --check exit ${r.status}: ${lines.slice(0, 3).join(" | ")}`;
}

/** qpdf's rewrite of a damaged file (it reconstructs the xref). */
function qpdfRepair(bytes) {
  const i = join(tmp, `r${tmpN++}.pdf`), o = join(tmp, `r${tmpN++}.pdf`);
  writeFileSync(i, bytes);
  spawnSync("qpdf", [i, o]);
  try { return readFileSync(o); } catch { return new Uint8Array(); } finally { rmSync(i); rmSync(o, { force: true }); }
}

/** Load with pdf.js in strict mode; collect warnings it prints. */
async function pdfjsLoad(bytes, lenient = false) {
  const warnings = [];
  const orig = console.warn, origLog = console.log;
  console.warn = console.log = (...a) => warnings.push(a.join(" "));
  try {
    const doc = await getDocument({
      data: new Uint8Array(bytes),
      stopAtErrors: !lenient,
      verbosity: VerbosityLevel.WARNINGS,
      cMapUrl: join(pdfjsDir, "cmaps/"),
      cMapPacked: true,
      standardFontDataUrl: join(pdfjsDir, "standard_fonts/"),
      wasmUrl: join(pdfjsDir, "wasm/"),
      iccUrl: join(pdfjsDir, "iccs/"),
      isEvalSupported: false,
    }).promise;
    return { doc, warnings };
  } catch (e) {
    return { error: `pdf.js: ${e?.message ?? e}`, warnings };
  } finally {
    console.warn = orig;
    console.log = origLog;
  }
}

/** Per-page text and raster for page `i` (1-based), cached per document. */
async function pageInfo(doc, i, cache, annotationMode = 1) {
  const key = `${i}/${annotationMode}`;
  if (cache?.has(key)) return cache.get(key);
  const page = await doc.getPage(i);
  const tc = await page.getTextContent();
  const text = tc.items.map((it) => it.str ?? "").join("\u0001");
  const viewport = page.getViewport({ scale: SCALE });
  const w = Math.max(1, Math.ceil(viewport.width)), h = Math.max(1, Math.ceil(viewport.height));
  const { canvas, context } = doc.canvasFactory.create(w, h);
  const orig = console.warn, origLog = console.log;
  console.warn = console.log = () => {};
  try {
    await page.render({ canvasContext: context, canvas, viewport, annotationMode }).promise;
  } finally {
    console.warn = orig;
    console.log = origLog;
  }
  const pixels = context.getImageData(0, 0, w, h).data;
  const info = { text, w, h, pixels, view: page.view.join(","), rotate: page.rotate };
  page.cleanup();
  // pdf.js keeps decoded images in per-document caches that page.cleanup()
  // leaves alone; on long image-heavy files (C/0000849.pdf) they filled a
  // 2 GB heap. Clearing them once the heap is large keeps renders the same.
  if (process.memoryUsage().heapUsed > 512 * 1024 ** 2) await doc.cleanup();
  cache?.set(key, info);
  return info;
}

// Lossy (D23) outputs: JPEG artefacts are expected, so instead of exact
// pixels the mean absolute channel difference must stay small. That still
// catches a blank, shifted, wrong-size or wrong-colour image. The mean is
// taken on renders averaged over 3x3 pixels: an image downsampled to
// max_dpi is scaled to the page from another size, so sharp text in a scan
// aliases differently at the harness's 0.5 scale (tier-C 0000101.pdf: 7.65
// raw, 3.6 averaged, 4.0 raw at scale 2, no shift). The raw mean must also
// stay within LOSSY_RAW_DIFF, which the averaging would let a 1-pixel shift
// pass (on that page 13.5 raw, 4.1 averaged).
const LOSSY_MEAN_DIFF = 6;
const LOSSY_RAW_DIFF = 10;

/** RGB averaged over each pixel's 3x3 neighbourhood (clamped at edges), cached. */
function blurred(info) {
  if (info.blurred) return info.blurred;
  const { w, h, pixels: p } = info;
  const out = new Float32Array(w * h * 3);
  for (let y = 0; y < h; y++) {
    for (let x = 0; x < w; x++) {
      let r = 0, g = 0, b = 0, n = 0;
      for (let yy = Math.max(0, y - 1); yy <= Math.min(h - 1, y + 1); yy++) {
        for (let xx = Math.max(0, x - 1); xx <= Math.min(w - 1, x + 1); xx++) {
          const i = (yy * w + xx) * 4;
          r += p[i]; g += p[i + 1]; b += p[i + 2]; n++;
        }
      }
      const o = (y * w + x) * 3;
      out[o] = r / n; out[o + 1] = g / n; out[o + 2] = b / n;
    }
  }
  return (info.blurred = out);
}

// Rec. 601 luma, the weights the grayscale conversion uses (D134).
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

/** Mean difference of RGB triples `step` apart (4 raw RGBA, 3 averaged), in luma when `gray`. */
function meanDiff(pa, pb, step, gray) {
  let sum = 0;
  for (let i = 0; i < pa.length; i += step) {
    sum += gray
      ? grayDiff(luma(pa, i), luma(pb, i))
      : (Math.abs(pa[i] - pb[i]) + Math.abs(pa[i + 1] - pb[i + 1]) + Math.abs(pa[i + 2] - pb[i + 2])) / 3;
  }
  return sum / (pa.length / step);
}

// `lossy`: false (exact), true (D23 mean difference) or "gray" (D134: the
// mean difference in luma, since colour images turn gray).
// `looseText`: compare text apart from whitespace, for trimmed vectors
// (D133: pdf.js puts a space where a gap crosses a threshold).
const noSpace = (t) => t.replace(/[\s\u0001]/g, "");
function comparePage(a, b, lossy = false, looseText = false) {
  if (looseText ? noSpace(a.text) !== noSpace(b.text) : a.text !== b.text) return "text differs";
  if (a.rotate !== b.rotate) return `rotation ${a.rotate} vs ${b.rotate}`;
  if (a.w !== b.w || a.h !== b.h) return `size ${a.w}x${a.h} vs ${b.w}x${b.h}`;
  if (lossy) return lossyDiff(a, b, lossy);
  const n = pixelmatch(a.pixels, b.pixels, null, a.w, a.h, { threshold: 0 });
  return n ? `${n} pixels differ` : null;
}

/** D23's mean difference of two same-size renders (`lossy` as in comparePage), or null. */
function lossyDiff(a, b, lossy) {
  const gray = lossy === "gray";
  const what = gray ? "luma" : "pixel";
  const mean = meanDiff(blurred(a), blurred(b), 3, gray);
  if (mean > LOSSY_MEAN_DIFF) return `mean ${what} difference ${mean.toFixed(2)} > ${LOSSY_MEAN_DIFF}`;
  return rawDiff(a, b, lossy);
}

/** D138's raw limit on two same-size renders, or null. */
function rawDiff(a, b, lossy) {
  const gray = lossy === "gray";
  const raw = meanDiff(a.pixels, b.pixels, 4, gray);
  return raw > LOSSY_RAW_DIFF ? `raw mean ${gray ? "luma" : "pixel"} difference ${raw.toFixed(2)} > ${LOSSY_RAW_DIFF}` : null;
}

// Gray follows how Quire draws a colour (D134), and pdf.js draws some
// ICC-based colour differently: tier-C 0000355.pdf, with grayscale on,
// measures 6.80, 14.87 and 6.18 on pages 18, 36 and 61 in pdf.js, where
// pdf.js and Quire are 6.77, 15.49 and 6.29 apart on the original but at
// most 0.43 apart on the gray output, and in Quire the pages differ by at
// most 0.40. So, as in gray.mjs (D146), a page over the lossy limits in
// pdf.js is drawn again by Quire on both sides and fails only when it is
// over them there too. Text and page size stay pdf.js's.
// A page over only the raw limit there is drawn at FINE times the scale,
// and the raw limit applies to that: a scan downsampled to max_dpi aliases
// at the harness's scale (D138), and less the finer it is drawn, while a
// shift grows with the scale. 0000916.pdf, a 300 dpi text scan capped at
// 200 dpi by saveToTarget's step 1, measures 11.1 to 13.9 raw in Quire at
// 0.5 and 6.7 to 8.7 at 2, and is best at no shift; shifted by 1 pt it
// measures 36.6 to 45.5 at 2, and by 2 pt 34.1 to 40.4.
const FINE = 4;
const rejudged = []; // "<file> <check> page <n>: <pdf.js problem>", for the report
let current = ""; // the file being checked

/** Page `i` (1-based) of `pdf` drawn by Quire, as RGBA; null if it can't be. */
function quirePage(pdf, i, scale = SCALE) {
  try {
    const px = pdf.renderPage(i - 1, { scale });
    return { w: px.width, h: px.height, pixels: px.data };
  } catch {
    return null;
  }
}

/** Check one merged output; `sources` lists [srcDoc, srcCache, page] per output page. */
// D16 drops form widgets on purpose; when a merge reports it, rasters are
// compared without annotations (0 = DISABLE) so only page content is checked.
// `quireSrc`: for a lossy check, `{ pdf, check }`: the source as a Pdf, to
// draw pages over the limits again with Quire (above), and the check's name.
async function checkOutput(bytes, sources, annotationMode = 1, lossy = false, looseText = false, quireSrc = null) {
  const q = qpdfCheck(bytes);
  if (q) return q;
  const { doc, error, warnings } = await pdfjsLoad(bytes);
  if (error) return error;
  let quireOut = null;
  try {
    if (warnings.some((w) => /Indexing all PDF objects/.test(w))) return "pdf.js recovered the xref";
    if (doc.numPages !== sources.length) return `pdf.js page count ${doc.numPages}, expected ${sources.length}`;
    for (let i = 0; i < sources.length; i++) {
      const [srcDoc, srcCache, p] = sources[i];
      const a = await pageInfo(srcDoc, p, srcCache, annotationMode), b = await pageInfo(doc, i + 1, null, annotationMode);
      let diff = comparePage(a, b, lossy, looseText);
      // Only a raster difference is judged again: text, rotation and size passed.
      if (diff && lossy && quireSrc && a.w === b.w && a.h === b.h && lossyDiff(a, b, lossy) === diff) {
        quireOut ??= Pdf.open(bytes, OPEN);
        const x = quirePage(quireSrc.pdf, p), y = quirePage(quireOut, i + 1);
        let again = !x || !y ? "Quire can't draw it" : x.w !== y.w || x.h !== y.h ? "size differs" : lossyDiff(x, y, lossy);
        if (again && again === rawDiff(x, y, lossy)) {
          const u = quirePage(quireSrc.pdf, p, FINE * SCALE), v = quirePage(quireOut, i + 1, FINE * SCALE);
          const fine = !u || !v ? "Quire can't draw it" : u.w !== v.w || u.h !== v.h ? "size differs" : rawDiff(u, v, lossy);
          again = fine ? `${again}, at scale ${FINE * SCALE}: ${fine}` : null;
        }
        if (again) diff = `${diff}; in Quire: ${again}`;
        else { rejudged.push(`${current} ${quireSrc.check} page ${i + 1}: ${diff}`); diff = null; }
      }
      if (diff) return `page ${i + 1} (source page ${p}): ${diff}`;
    }
    return null;
  } finally {
    quireOut?.free();
    await doc.loadingTask.destroy();
  }
}

// ---------- per file ----------

const OPEN = { limits: { maxDecodedPerDocument: 4 * 1024 ** 3 } };

async function runFile(f) {
  const bytes = readFileSync(f.path);
  const r = { id: f.id, status: "pass", detail: [] };
  const fail = (m) => { r.status = "fail"; r.detail.push(m); };

  if (f.encrypted) {
    // D21: supported encryption is decrypted. Tier-A files use the user
    // password "user" (or the one below) (encrypted-aes256.pdf has an empty one); other files
    // are opened without a password and must either open or throw
    // `password` / `encrypted`. Whatever opens must save to a valid,
    // unencrypted PDF.
    const known = f.id.startsWith("A/") && f.id !== "A/encrypted-aes256.pdf";
    // encrypted-aes256-unicode.pdf (SASLprep, #57) has user password "café 日本".
    const password = f.id === "A/encrypted-aes256-unicode.pdf" ? "café 日本" : "user";
    let pdf;
    try {
      pdf = Pdf.open(bytes, known ? { ...OPEN, password } : OPEN);
    } catch (e) {
      if (known) fail(`open with password: ${e.code ?? ""} ${e.message}`);
      else if (!(e instanceof QuireError && (e.code === "password" || e.code === "encrypted"))) fail(`expected password or encrypted, got ${e.code ?? e}`);
      return r;
    }
    try {
      if (!pdf.warnings.some((w) => w.code === "decrypted")) fail("missing warning decrypted");
      const out = pdf.save();
      const problem = qpdfCheck(out, true);
      if (problem) fail(`decrypted output: ${problem}`);
      const f2 = join(tmp, `e${tmpN++}.pdf`);
      writeFileSync(f2, out);
      // qpdf --is-encrypted: exit 0 = encrypted, 2 = not encrypted.
      if (spawnSync("qpdf", ["--is-encrypted", f2]).status !== 2) fail("output is still encrypted");
      rmSync(f2);
    } finally {
      pdf.free();
    }
    return r;
  }

  // Input gate: an input that already fails the checks needs a reviewed exclusion.
  let inputProblem = qpdfCheck(bytes, true);
  const src = await pdfjsLoad(bytes);
  if (!inputProblem && src.error) inputProblem = src.error;
  if (!inputProblem && src.warnings.some((w) => /Indexing all PDF objects/.test(w))) inputProblem = "pdf.js recovered the xref";
  // Render every source page up front (strict pdf.js); a page pdf.js cannot
  // process is an input problem, not a merge problem.
  const cache = new Map();
  if (!inputProblem) {
    try {
      for (let i = 1; i <= src.doc.numPages; i++) await pageInfo(src.doc, i, cache);
    } catch (e) {
      inputProblem = `pdf.js page error: ${e?.message || e?.name || e}`;
    }
  }
  // Tier C has no reviewed list: inputs that fail the checks are excluded.
  const excluded = TIER_C ? (inputProblem ? `input: ${inputProblem}` : undefined) : exclusions[f.id];

  let pdf, partner;
  try {
    try {
      pdf = Pdf.open(bytes, OPEN);
    } catch (e) {
      if (excluded) { r.status = "excluded"; r.detail.push(`open: ${e.code}: ${e.message}`); return r; }
      fail(`open: ${e.code ?? ""} ${e.message}`);
      return r;
    }
    if (f.expectWarning && !pdf.warnings.some((w) => w.code === f.expectWarning)) fail(`missing warning ${f.expectWarning}`);

    if (inputProblem && !f.expectWarning) {
      if (!excluded) fail(`input fails checks and is not excluded: ${inputProblem}`);
      else { r.status = "excluded"; r.detail.push(`input: ${inputProblem}`.slice(0, 300)); }
      // Excluded files must still merge and save without throwing; the output
      // is checked with qpdf for information (not gating).
      try {
        using m = Pdf.merge([pdf, pdf]);
        const q = qpdfCheck(m.save());
        if (q) r.detail.push(`output of excluded input: ${q}`);
        else r.outputClean = true;
      } catch (e) { r.detail.push(`merge on excluded input: ${e.code}: ${e.message}`); }
      return r;
    }
    if (excluded && !inputProblem) fail("stale exclusion: input now passes; remove it from tests/corpus/exclusions.json");

    const n = pdf.pageCount;
    partner = Pdf.open(PARTNER);
    const pdoc = (await pdfjsLoad(PARTNER)).doc;
    // Damaged tier-A inputs fail the strict load; render them leniently as the reference.
    // If pdf.js cannot open them at all, use qpdf's repaired copy as the reference.
    if (!src.doc) src.doc = (await pdfjsLoad(bytes, true)).doc ?? (await pdfjsLoad(qpdfRepair(bytes))).doc;
    if (!src.doc) { fail("no reference rendering: pdf.js and qpdf both fail on the input"); return r; }
    const srcDoc = src.doc;
    const pcache = new Map();
    const range = n === 1 ? [1] : [n, 1];
    const plans = [
      ["self", [pdf, pdf], [...pages(n).map((p) => [srcDoc, cache, p]), ...pages(n).map((p) => [srcDoc, cache, p])]],
      ["partner", [pdf, partner], [...pages(n).map((p) => [srcDoc, cache, p]), ...pages(partner.pageCount).map((p) => [pdoc, pcache, p])]],
      ["range", [{ pdf, pages: range.join(",") }], range.map((p) => [srcDoc, cache, p])],
    ];
    try {
      for (const [name, inputs, sources] of plans) {
        let out, mode = 1;
        try {
          using m = Pdf.merge(inputs);
          if (m.pageCount !== sources.length) { fail(`${name}: page count ${m.pageCount}, expected ${sources.length}`); continue; }
          out = m.save();
          // Merge also removes the "signed" appearance of signed fields on
          // purpose (cleared-signatures, D33).
          if (m.warnings.some((w) => w.code === "dropped-acroform" || w.code === "cleared-signatures")) mode = 0;
        } catch (e) {
          fail(`${name}: ${e.code ?? ""} ${e.message}`);
          continue;
        }
        const problem = await checkOutput(out, sources, mode);
        if (problem) fail(`${name}: ${problem}`);
      }
      // D22: compress must keep every page identical (lossless) and never
      // grow the file relative to a plain save.
      try {
        const plain = pdf.save();
        const out = pdf.save({ compress: true });
        if (out.length > plain.length) fail(`compress: ${out.length} bytes > plain save ${plain.length}`);
        r.compress = { input: bytes.length, plain: plain.length, compressed: out.length };
        const problem = await checkOutput(out, pages(n).map((p) => [srcDoc, cache, p]));
        if (problem) fail(`compress: ${problem}`);
      } catch (e) {
        fail(`compress: ${e.code ?? ""} ${e.message}`);
      }
      // D23: lossy image recompression must give a valid file with the same
      // pages and text, pages that look the same, and never a larger file
      // than lossless compress.
      try {
        const lossless = pdf.save({ compress: true });
        const out = pdf.save({ compress: true, images: true });
        if (out.length > lossless.length) fail(`images: ${out.length} bytes > lossless ${lossless.length}`);
        r.images = { lossless: lossless.length, lossy: out.length };
        const problem = await checkOutput(out, pages(n).map((p) => [srcDoc, cache, p]), 1, true, false, { pdf, check: "images" });
        if (problem) fail(`images: ${problem}`);
      } catch (e) {
        fail(`images: ${e.code ?? ""} ${e.message}`);
      }
      // D134: grayscale gives a valid file with the same pages and text,
      // and pages as bright as before. Sizes are recorded, not gated: a
      // converted image is written gray even when that isn't smaller.
      try {
        const out = pdf.save({ compress: true, images: { grayscale: true } });
        r.gray = { lossy: r.images?.lossy, gray: out.length };
        const problem = await checkOutput(out, pages(n).map((p) => [srcDoc, cache, p]), 1, "gray", false, { pdf, check: "grayscale" });
        if (problem) fail(`grayscale: ${problem}`);
      } catch (e) {
        fail(`grayscale: ${e.code ?? ""} ${e.message}`);
      }
      // D146: grayscale (content and images) gives a valid file with the
      // same pages and text, and pages as bright as before (gray.mjs checks
      // content alone more tightly and measures the colour left).
      try {
        const out = pdf.save({ compress: true, grayscale: true });
        r.grayAll = { gray: r.gray?.gray, all: out.length };
        const problem = await checkOutput(out, pages(n).map((p) => [srcDoc, cache, p]), 1, "gray", false, { pdf, check: "grayscale all" });
        if (problem) fail(`grayscale all: ${problem}`);
      } catch (e) {
        fail(`grayscale all: ${e.code ?? ""} ${e.message}`);
      }
      // D135: bilevel gives a valid file with the same pages and text,
      // pages within D23's mean difference, and never a larger file than
      // the lossy save without it.
      try {
        const out = pdf.save({ compress: true, images: { bilevel: true } });
        r.bilevel = { lossy: r.images?.lossy, bilevel: out.length };
        if (r.images && out.length > r.images.lossy) fail(`bilevel: ${out.length} bytes > lossy ${r.images.lossy}`);
        const problem = await checkOutput(out, pages(n).map((p) => [srcDoc, cache, p]), 1, true, false, { pdf, check: "bilevel" });
        if (problem) fail(`bilevel: ${problem}`);
      } catch (e) {
        fail(`bilevel: ${e.code ?? ""} ${e.message}`);
      }
      // D136: quality picked by SSIM (filemite's balanced setting) gives a
      // valid file with the same pages and text, pages within D23's mean
      // difference, and never a larger file than lossless compress.
      try {
        const lossless = r.images?.lossless ?? pdf.save({ compress: true }).length;
        const out = pdf.save({ compress: true, images: { quality: 85, minQuality: 45, minSsim: 0.955 } });
        r.ssim = { lossy: r.images?.lossy, ssim: out.length };
        if (out.length > lossless) fail(`ssim: ${out.length} bytes > lossless ${lossless}`);
        const problem = await checkOutput(out, pages(n).map((p) => [srcDoc, cache, p]), 1, true, false, { pdf, check: "ssim" });
        if (problem) fail(`ssim: ${problem}`);
      } catch (e) {
        fail(`ssim: ${e.code ?? ""} ${e.message}`);
      }
      // D137: the same with palettes (filemite's balanced setting, 40 dB):
      // valid, same pages and text, within D23's mean difference, and never
      // larger than lossless compress.
      try {
        const lossless = r.images?.lossless ?? pdf.save({ compress: true }).length;
        const out = pdf.save({ compress: true, images: { quality: 85, minQuality: 45, minSsim: 0.955, minPalettePsnr: 40 } });
        r.palette = { ssim: r.ssim?.ssim, palette: out.length };
        if (out.length > lossless) fail(`palette: ${out.length} bytes > lossless ${lossless}`);
        const problem = await checkOutput(out, pages(n).map((p) => [srcDoc, cache, p]), 1, true, false, { pdf, check: "palette" });
        if (problem) fail(`palette: ${problem}`);
      } catch (e) {
        fail(`palette: ${e.code ?? ""} ${e.message}`);
      }
      // D141: a save to half the lossless size is valid, keeps the pages
      // and text (apart from whitespace when the step trims vectors, as in
      // D133's gate), stays within D23's mean difference, fits when it
      // says so, and when nothing fits is no larger than lossless compress.
      try {
        const lossless = r.images?.lossless ?? pdf.save({ compress: true }).length;
        const target = Math.max(1, Math.floor(lossless / 2));
        const t = pdf.saveToTarget(target);
        r.target = { lossless, target, size: t.bytes.length, fit: t.fit, step: t.step, tries: t.tries };
        if (t.fit && t.bytes.length > target) fail(`target: fit but ${t.bytes.length} bytes > ${target}`);
        if (!t.fit && t.bytes.length > lossless) fail(`target: ${t.bytes.length} bytes > lossless ${lossless}`);
        const trimmed = t.step > 0 && targetLadder()[t.step - 1].trimVectors;
        const problem = await checkOutput(t.bytes, pages(n).map((p) => [srcDoc, cache, p]), 1, true, trimmed, { pdf, check: "target" });
        if (problem) fail(`target (step ${t.step}): ${problem}`);
      } catch (e) {
        fail(`target: ${e.code ?? ""} ${e.message}`);
      }
    } finally {
      await pdoc.loadingTask.destroy();
    }
    return r;
  } finally {
    pdf?.free();
    partner?.free();
    await src.doc?.loadingTask.destroy();
  }
}

const pages = (n) => Array.from({ length: n }, (_, i) => i + 1);

// ---------- main ----------

const results = [];
const t0 = Date.now();
for (const f of files) {
  if (args.only && !f.id.includes(args.only)) continue;
  let r;
  current = f.id;
  try { r = await runFile(f); }
  catch (e) { r = { id: f.id, status: "fail", detail: [`harness: ${e?.stack ?? e}`] }; }
  results.push(r);
  if (r.status !== "pass") console.log(`${r.status.toUpperCase().padEnd(8)} ${r.id}: ${r.detail.join("; ")}`);
}
rmSync(tmp, { recursive: true, force: true });
const count = (s) => results.filter((r) => r.status === s).length;
const summary = { files: results.length, pass: count("pass"), excluded: count("excluded"), excludedOutputClean: results.filter((r) => r.outputClean).length, fail: count("fail"), rejudged: rejudged.length, seconds: Math.round((Date.now() - t0) / 1000) };
writeFileSync(args.report, JSON.stringify({ summary, rejudged, results }, null, 1) + "\n");
for (const line of rejudged) console.log(`in Quire only: ${line}`);
console.log(`\n${summary.files} files: ${summary.pass} pass, ${summary.excluded} excluded (${summary.excludedOutputClean} with a clean merged output), ${summary.fail} fail; ${rejudged.length} lossy pages within the limits only as Quire draws them (${summary.seconds}s)`);
process.exit(summary.fail ? 1 : 0);
