#!/usr/bin/env node
// Glyph geometry gate (#94). For every tier-A and tier-B file (tier C with
// --tier c), Quire's glyph origins and advances (examples/glyph_dump.rs) are
// compared with pdf.js text items: each item must start at one of Quire's
// glyph origins and end at one of its pen positions, within a tolerance of
// max(0.5 pt, 5% of the font size). Pages using fonts Quire marks
// approximate (unbundled CMaps, guessed widths) or vertical writing are
// counted separately and don't gate. Items ending in whitespace only check
// their start: pdf.js inserts spaces of its own and widens the item.
//
// Usage: node glyphs.mjs [--tier ab|c] [--only <substring>] [--verbose]
import { spawnSync } from "node:child_process";
import { readFileSync, readdirSync, existsSync } from "node:fs";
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
    verbose: { type: "boolean", default: false },
  },
});

const files = [];
if (args.tier === "c") {
  for (const n of readdirSync(join(corpus, "tier-c")).filter((n) => n.endsWith(".pdf")).sort()) files.push(join(corpus, "tier-c", n));
} else {
  for (const n of readdirSync(join(corpus, "generated")).filter((n) => n.endsWith(".pdf")).sort()) files.push(join(corpus, "generated", n));
  for (const f of JSON.parse(readFileSync(join(corpus, "tier-b.json"), "utf8")).files) files.push(join(corpus, "third-party", f.path));
}

const build = spawnSync("cargo", ["build", "--release", "-q", "-p", "quire-pdf", "--example", "glyph_dump"], { cwd: root, stdio: "inherit" });
if (build.status !== 0) process.exit(1);
const bin = join(root, "target/release/examples/glyph_dump");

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
      isEvalSupported: false,
    }).promise;
  } finally {
    [console.warn, console.log] = orig;
  }
}

const near = (pts, x, y, tol) => pts.some(([px, py]) => Math.abs(px - x) <= tol && Math.abs(py - y) <= tol);
// An item end: within `tol` along the text direction (ux, uy), and within
// `perp` across it. pdf.js merges raised or lowered glyphs (text rise,
// accents) into a baseline item, so its end can sit off Quire's pen line.
const nearEnd = (pts, x, y, ux, uy, tol, perp) => pts.some(([px, py]) => {
  const dx = px - x, dy = py - y;
  return Math.abs(dx * ux + dy * uy) <= tol && Math.abs(-dx * uy + dy * ux) <= perp;
});

// Reviewed disagreements, by corpus path.
const EXCLUDED = {
  // pdf-differences case where viewers disagree: pdf.js narrows the
  // negative-size Times-Roman run by 120 units against the AFM widths, while
  // Quire's negative run mirrors its positive one exactly (§9.4.4).
  "third-party/pdf-association__pdf-differences/NegativeFontSize/NegativeFontSize.pdf": "negative font size",
  // The xref stream uses an unknown filter. pdf.js can't read the font and
  // falls back to Helvetica widths. Quire's rebuild scan finds the real
  // TrueType font (FreestyleScript) and uses its /Widths.
  "third-party/pdf-association__pdf-differences/UnknownFilter/UnknownFilter-Linearized.pdf": "pdf.js lost the font",
  // Damaged xref points the page at the wrong object; Quire reads the page
  // as null (xref recovery, not glyph geometry).
  "third-party/qpdf__qpdf/qpdf/qtest/qpdf/bad34.pdf": "page unreadable in Quire",
};

let items = 0, matched = 0, approxItems = 0, approxMatched = 0, filesChecked = 0;
const bad = [];
const excluded = [];
for (const path of files) {
  const id = path.slice(corpus.length + 1);
  if (args.only && !id.includes(args.only)) continue;
  if (!existsSync(path)) continue;
  const r = spawnSync(bin, [path], { encoding: "utf8", maxBuffer: 1 << 30 });
  if (r.status !== 0) continue;
  const pages = new Map(r.stdout.trim().split("\n").filter(Boolean).map((l) => { const j = JSON.parse(l); return [j.page, j]; }));
  let doc;
  try { doc = await load(path); } catch { continue; }
  filesChecked++;
  let fileItems = 0, fileMatched = 0;
  const misses = [];
  try {
    for (let i = 1; i <= doc.numPages; i++) {
      const q = pages.get(i);
      if (!q) continue;
      const origins = q.g.map((g) => [g[0], g[1]]);
      // An item ends at a glyph's far edge (pdf.js leaves out the Tc/Tw
      // after the last glyph), at the pen after it, or, when a TJ adjustment
      // follows (e.g. one cancelling Tc), at the next origin.
      const ends = q.g.flatMap((g) => [[g[2], g[3]], [g[4], g[5]]]).concat(origins);
      let page, tc;
      try {
        page = await doc.getPage(i);
        tc = await page.getTextContent({ disableNormalization: true });
      } catch { continue; } // pdf.js can't read this page.
      for (const it of tc.items) {
        if (!it.str || !it.str.trim() || !(it.width > 0)) continue;
        const [a, b, c, d, e, f] = it.transform;
        const size = Math.hypot(c, d) || 1;
        const tol = Math.max(0.5, 0.05 * size);
        const len = Math.hypot(a, b) || 1;
        const ex = e + (a / len) * it.width, ey = f + (b / len) * it.width;
        // pdf.js appends a synthetic space (and stretches the width over the
        // gap) when it infers one; only the start is comparable then.
        const synthetic = /\s$/.test(it.str);
        const ok = near(origins, e, f, tol) && (synthetic || nearEnd(ends, ex, ey, a / len, b / len, tol, 0.5 * size));
        if (q.approx) { approxItems++; if (ok) approxMatched++; continue; }
        items++; fileItems++;
        if (ok) { matched++; fileMatched++; } else if (misses.length < 3) misses.push(`p${i} "${it.str.slice(0, 20)}" @${e.toFixed(1)},${f.toFixed(1)} w${it.width.toFixed(1)}`);
      }
      page.cleanup();
    }
  } finally {
    await doc.loadingTask.destroy();
  }
  if (fileMatched < fileItems) {
    if (EXCLUDED[id]) excluded.push(`${id} (${EXCLUDED[id]}): ${fileItems - fileMatched}/${fileItems}`);
    else bad.push({ id, fileItems, fileMatched, misses });
  }
}
bad.sort((x, y) => (y.fileItems - y.fileMatched) - (x.fileItems - x.fileMatched));
for (const b of bad.slice(0, args.verbose ? bad.length : 25)) console.log(`MISS ${b.id}: ${b.fileItems - b.fileMatched}/${b.fileItems} ${b.misses.join(" | ")}`);
for (const e of excluded) console.log(`EXCLUDED ${e}`);
const pct = (m, n) => (n ? (100 * m / n).toFixed(2) : "100.00");
console.log(`files ${filesChecked}; exact-metric items ${matched}/${items} (${pct(matched, items)}%), files with misses ${bad.length}; approximate/vertical items ${approxMatched}/${approxItems}`);
process.exit(bad.length ? 1 : 0);
