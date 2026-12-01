#!/usr/bin/env node
// Redaction gate (#99, D52). For every tier-A and tier-B file (tier C with
// --tier c), examples/redact_file.rs saves the file as is and again with a
// band across the middle of every page (40–60% of the displayed height,
// full width) redacted with black boxes. Gates:
//   - no text left in the band: pdf.js text items whose centre is inside
//     the band, and Quire's own glyph boxes over the saved output (which
//     reads the decoded content streams and forms);
//   - qpdf --check finds no error the plain save doesn't have;
//   - no XObject left in a page's resources undrawn that the plain save
//     doesn't also have (an original keeps its unredacted data);
//   - outside the band, pixels are unchanged (pixelmatch, small tolerance)
//     on pages where only glyphs were removed or pixels painted. Glyphs
//     that overlap the band go whole, so the compared area also leaves out
//     the rows those glyphs reach (`rows` from the example). Removing
//     whole paths, images, forms or annotations that reach outside the band
//     changes pixels there by design; those pages are counted, not gated.
//
// Usage: node redact.mjs [--tier ab|c] [--only <substring>] [--verbose]
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, readdirSync, rmSync, existsSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import pixelmatch from "pixelmatch";
import { getDocument, VerbosityLevel } from "pdfjs-dist/legacy/build/pdf.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const root = join(here, "../..");
const corpus = join(root, "tests/corpus");
const pdfjsDir = join(here, "node_modules/pdfjs-dist/");
const { values: args } = parseArgs({
  options: {
    tier: { type: "string", default: "ab" },
    only: { type: "string" },
    verbose: { type: "boolean", default: false },
  },
});
const SCALE = 0.5;
// Share of outside-band pixels allowed to differ on gated pages (edge
// anti-aliasing, JPEG re-encoding of painted images).
const OUTSIDE_TOLERANCE = 0.005;
// Files whose original pdf.js draws differently from a plain copy of the
// same decoded samples, so a painted copy differs outside the band through
// pdf.js alone. Their text and qpdf checks still apply; a pixel difference
// is reported as known. Each was checked with Quire's own renders, which
// match outside the band exactly.
const PDFJS_DRAWS_ORIGINAL_DIFFERENTLY = new Map([
  ["balloon_a1b_jp2k.pdf", "pdf.js decodes this 10-megapixel JPEG 2000 image at reduced resolution (D113), the painted copy at full"],
]);

const files = [];
if (args.tier === "c") {
  for (const n of readdirSync(join(corpus, "tier-c")).filter((n) => n.endsWith(".pdf")).sort()) files.push(join(corpus, "tier-c", n));
} else {
  for (const n of readdirSync(join(corpus, "generated")).filter((n) => n.endsWith(".pdf")).sort()) files.push(join(corpus, "generated", n));
  for (const f of JSON.parse(readFileSync(join(corpus, "tier-b.json"), "utf8")).files) files.push(join(corpus, "third-party", f.path));
}

const build = spawnSync("cargo", ["build", "--release", "-q", "-p", "quire-pdf", "--example", "redact_file"], { cwd: root, stdio: "inherit" });
if (build.status !== 0) process.exit(1);
const bin = join(root, "target/release/examples/redact_file");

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

const quiet = async (f) => {
  const orig = [console.warn, console.log];
  console.warn = console.log = () => {};
  try { return await f(); } finally { [console.warn, console.log] = orig; }
};

/// Text items whose centre lies inside the band (1 pt inset), at scale 1.
async function leakedText(doc, i) {
  const p = await doc.getPage(i);
  const vp = p.getViewport({ scale: 1 });
  const [y0, y1] = [0.4 * vp.height + 1, 0.6 * vp.height - 1];
  const out = [];
  for (const it of (await p.getTextContent()).items) {
    if (!it.str || !it.str.trim()) continue;
    const [a, b, , , e, f] = it.transform;
    const len = Math.hypot(a, b) || 1;
    // Baseline start and end, and half the height up from the middle.
    const ex = e + (a / len) * it.width, ey = f + (b / len) * it.width;
    const mx = (e + ex) / 2 - (b / len) * it.height / 2, my = (f + ey) / 2 + (a / len) * it.height / 2;
    const [x, y] = vp.convertToViewportPoint(mx, my);
    if (y > y0 && y < y1 && x > 1 && x < vp.width - 1) out.push(it.str);
  }
  p.cleanup();
  return out;
}

async function render(doc, i) {
  const p = await doc.getPage(i);
  const vp = p.getViewport({ scale: SCALE });
  const w = Math.max(1, Math.ceil(vp.width)), h = Math.max(1, Math.ceil(vp.height));
  const { canvas, context } = doc.canvasFactory.create(w, h);
  await quiet(() => p.render({ canvasContext: context, canvas, viewport: vp }).promise);
  const pixels = context.getImageData(0, 0, w, h).data;
  p.cleanup();
  return { w, h, pixels };
}

/// Differing pixels outside rows `[r0, r1]` (points, 2 px margin), and
/// the pixel count.
function outsideDiff(a, b, [r0, r1]) {
  const diff = new Uint8Array(a.w * a.h * 4);
  pixelmatch(a.pixels, b.pixels, diff, a.w, a.h, { threshold: 0.1, diffMask: true });
  const [y0, y1] = [Math.floor(r0 * SCALE) - 2, Math.ceil(r1 * SCALE) + 2];
  let n = 0, total = 0;
  for (let y = 0; y < a.h; y++) {
    if (y >= y0 && y <= y1) continue;
    for (let x = 0; x < a.w; x++) {
      total++;
      if (diff[(y * a.w + x) * 4 + 3]) n++;
    }
  }
  return { n, total };
}

const qpdfErr = (path) => spawnSync("qpdf", ["--check", path]).status === 2;
const haveQpdf = spawnSync("qpdf", ["--version"]).status === 0;
if (!haveQpdf) console.log("qpdf not found: skipping the qpdf check");

const tmp = mkdtempSync(join(tmpdir(), "quire-redact-"));
let pass = 0, skip = 0, gatedPages = 0, ungatedPages = 0;
const known = [];
const failures = [];
for (const path of files) {
  const id = path.slice(corpus.length + 1);
  if (args.only && !id.includes(args.only)) continue;
  if (!existsSync(path)) { skip++; continue; }
  const base = join(tmp, "base.pdf"), red = join(tmp, "redacted.pdf");
  const r = spawnSync(bin, [path, base, red], { encoding: "utf8" });
  if (r.status !== 0) { skip++; continue; } // Quire can't open or redact it: reported by other gates.
  const reports = r.stdout.trim().split("\n").filter(Boolean).map((l) => JSON.parse(l));
  const problems = [];
  for (const rep of reports) if (rep.leaks) problems.push(`page ${rep.page}: ${rep.leaks} glyphs left in the band`);
  // An original image or form left in the resources keeps its unredacted
  // data in the file even though the page no longer draws it (D116).
  for (const rep of reports) if (rep.undrawn) problems.push(`page ${rep.page}: ${rep.undrawn} XObjects left in the resources undrawn`);
  if (haveQpdf && qpdfErr(red) && !qpdfErr(base)) problems.push("qpdf --check fails");
  let a, b;
  try {
    a = await load(base);
  } catch { skip++; continue; } // pdf.js can't read the plain save either.
  try {
    b = await load(red);
    if (a.numPages !== b.numPages) problems.push(`pages ${a.numPages} vs ${b.numPages}`);
    for (let i = 1; i <= Math.min(a.numPages, b.numPages); i++) {
      const left = await leakedText(b, i);
      if (left.length) problems.push(`page ${i}: pdf.js text left in the band: ${JSON.stringify(left.slice(0, 3))}`);
      const rep = reports[i - 1] ?? {};
      const whole = rep.paths || rep.shadings || rep.imagesRemoved || rep.formsRemoved || rep.annotations;
      if (whole) { ungatedPages++; continue; }
      gatedPages++;
      const [x, y] = [await render(a, i), await render(b, i)];
      if (x.w !== y.w || x.h !== y.h) { problems.push(`page ${i}: size differs`); continue; }
      const { n, total } = outsideDiff(x, y, rep.rows ?? [0.4 * x.h / SCALE, 0.6 * x.h / SCALE]);
      if (n <= OUTSIDE_TOLERANCE * total) continue;
      const why = PDFJS_DRAWS_ORIGINAL_DIFFERENTLY.get(basename(path));
      if (why) known.push(`${id} p${i}: ${n} of ${total} pixels outside the band differ (${why})`);
      else problems.push(`page ${i}: ${n} of ${total} pixels outside the band differ`);
    }
  } catch (e) {
    problems.push(e?.message ?? String(e));
  } finally {
    await a?.loadingTask.destroy();
    await b?.loadingTask.destroy();
  }
  if (problems.length) failures.push(`${id}: ${problems.join("; ")}`);
  else {
    pass++;
    if (args.verbose) console.log(`ok ${id}`);
  }
}
rmSync(tmp, { recursive: true, force: true });
for (const k of known) console.log(`known ${k}`);
for (const f of failures) console.log(`FAIL ${f}`);
console.log(`redaction: ${pass} pass, ${failures.length} fail, ${skip} skipped; pixels gated on ${gatedPages} pages, ${ungatedPages} with whole-object removals`);
process.exit(failures.length ? 1 : 0);
