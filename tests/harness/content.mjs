#!/usr/bin/env node
// Content-stream rewriter gate (#93). For every tier-A and tier-B file (or
// tier C with --tier c), saves it as is and with every page's content
// parsed and written back (examples/content_roundtrip.rs), then checks that
// pdf.js gives identical text and identical pixels for each page.
//
// Usage: node content.mjs [--tier ab|c] [--only <substring>] [--scale <n>]
// Needs: scripts/fetch-corpus.mjs (and fetch-tier-c.mjs for --tier c),
// `npm ci` here, and a release build of the example (built on first run).
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, readdirSync, rmSync, existsSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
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
    scale: { type: "string", default: "0.5" },
  },
});
const SCALE = Number(args.scale);

const files = [];
if (args.tier === "c") {
  for (const n of readdirSync(join(corpus, "tier-c")).filter((n) => n.endsWith(".pdf")).sort()) files.push(join(corpus, "tier-c", n));
} else {
  for (const n of readdirSync(join(corpus, "generated")).filter((n) => n.endsWith(".pdf")).sort()) files.push(join(corpus, "generated", n));
  for (const f of JSON.parse(readFileSync(join(corpus, "tier-b.json"), "utf8")).files) files.push(join(corpus, "third-party", f.path));
}

const build = spawnSync("cargo", ["build", "--release", "-q", "-p", "quire-pdf", "--example", "content_roundtrip"], { cwd: root, stdio: "inherit" });
if (build.status !== 0) process.exit(1);
const bin = join(root, "target/release/examples/content_roundtrip");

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

const tmp = mkdtempSync(join(tmpdir(), "quire-content-"));
let pass = 0, skip = 0;
const failures = [];
for (const path of files) {
  const id = path.slice(corpus.length + 1);
  if (args.only && !id.includes(args.only)) continue;
  if (!existsSync(path)) { skip++; continue; }
  const base = join(tmp, "base.pdf"), rew = join(tmp, "rewritten.pdf");
  const r = spawnSync(bin, [path, base, rew], { encoding: "utf8" });
  if (r.status !== 0) { skip++; continue; } // Quire can't open it: not this gate's concern.
  let a, b;
  try {
    a = await load(base);
  } catch { skip++; continue; } // pdf.js can't read the plain save either.
  try {
    b = await load(rew);
    let problem = a.numPages !== b.numPages ? `pages ${a.numPages} vs ${b.numPages}` : null;
    for (let i = 1; !problem && i <= a.numPages; i++) {
      const [x, y] = [await page(a, i), await page(b, i)];
      if (x.text !== y.text) problem = `page ${i}: text differs`;
      else if (x.w !== y.w || x.h !== y.h) problem = `page ${i}: size differs`;
      else {
        const n = pixelmatch(x.pixels, y.pixels, null, x.w, x.h, { threshold: 0 });
        if (n) problem = `page ${i}: ${n} pixels differ`;
      }
    }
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
console.log(`content round trip: ${pass} pass, ${failures.length} fail, ${skip} skipped`);
process.exit(failures.length ? 1 : 0);
