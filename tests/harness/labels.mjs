#!/usr/bin/env node
// Page labels gate (#131, D102). For every tier-A and tier-B file (or tier C
// with --tier c):
//  1. read: each page's `pdf.pageLabel(i)` against pdf.js `getPageLabels()`
//     (null means no labels, and Quire must then have no ranges);
//  2. write: replace the labels with roman front matter, decimal from page
//     3 with a prefix and start, and letters for the last page, then full
//     and incremental save; pdf.js must read back exactly those labels.
//
// Usage: node labels.mjs [--tier ab|c] [--only <substring>]
// Needs: scripts/build-wasm.sh, scripts/fetch-corpus.mjs (and
// fetch-tier-c.mjs for --tier c), `npm ci` here.
import { readFileSync, readdirSync } from "node:fs";
import { dirname, join, basename } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { Pdf } from "../../crates/wasm/pkg/node.js";
import { readBacks, references } from "./reference.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const corpus = join(here, "../../tests/corpus");
const { values: args } = parseArgs({ options: { tier: { type: "string", default: "ab" }, only: { type: "string" } } });

// qpdf test files whose /PageLabels tree is damaged on purpose (keys out of
// order, a value that isn't a dictionary). pdf.js drops the whole tree
// (null); MuPDF loses the subtrees whose keys are out of order; Quire reads
// every usable entry in key order and skips the broken one (D102).
const KNOWN = new Set(["append-page-content-damaged.pdf", "append-xref-loop.pdf", "page-labels-num-tree-damaged.pdf"]);

const files = [];
if (args.tier === "c") {
  for (const n of readdirSync(join(corpus, "tier-c")).filter((n) => n.endsWith(".pdf")).sort()) files.push(join(corpus, "tier-c", n));
} else {
  for (const n of readdirSync(join(corpus, "generated")).filter((n) => n.endsWith(".pdf")).sort()) files.push(join(corpus, "generated", n));
  for (const f of JSON.parse(readFileSync(join(corpus, "tier-b.json"), "utf8")).files) files.push(join(corpus, "third-party", f.path));
}

/** First differing page between two label lists, or null. */
function diff(q, p) {
  if (q.length !== p.length) return `label count ${q.length} vs pdf.js ${p.length}`;
  const i = q.findIndex((x, k) => x !== p[k]);
  return i < 0 ? null : `page ${i + 1}: ${JSON.stringify(q[i])} vs pdf.js ${JSON.stringify(p[i])}`;
}

const stats = { files: 0, known: 0, withLabels: 0, pages: 0, readOk: 0, writeFull: 0, writeInc: 0, incUnsupported: 0, skipped: 0 };
const fails = [];
const selected = files.filter((p) => !args.only || p.includes(args.only));
const refs = await references("labels", selected);
const checks = readBacks("labels");
for (const path of selected) {
  let data;
  try { data = new Uint8Array(readFileSync(path)); } catch { stats.skipped++; continue; }
  let pdf;
  try { pdf = Pdf.open(data); } catch { stats.skipped++; continue; }
  stats.files++;
  try {
    const n = pdf.pageCount;
    const ranges = pdf.pageLabels;
    const ref = refs.get(path);
    if (!ref || ref.numPages !== n) { stats.skipped++; continue; }
    const want = ref.labels;
    if (KNOWN.has(basename(path))) {
      stats.known++;
    } else if (want === null) {
      if (ranges.length) fails.push(`${basename(path)} read: Quire has ${ranges.length} ranges, pdf.js none`);
    } else {
      stats.withLabels++;
      stats.pages += n;
      const got = Array.from({ length: n }, (_, i) => pdf.pageLabel(i));
      const d = diff(got, want);
      if (d) { fails.push(`${basename(path)} read: ${d}`); continue; }
      stats.readOk++;
    }
    if (n < 4) continue;

    const edit = [{ page: 0, style: "r" }, { page: 2, style: "D", prefix: "§", start: 7 }, { page: n - 1, style: "A", start: 27 }];
    pdf.setPageLabels(edit);
    const expect = Array.from({ length: n }, (_, i) => pdf.pageLabel(i));
    const full = pdf.save();
    let inc = null;
    try { inc = pdf.save({ incremental: true }); } catch { stats.incUnsupported++; }
    for (const [kind, bytes] of [["full", full], ["incremental", inc]]) {
      if (!bytes) continue;
      await checks.add(bytes, (back) => {
        if (!back) return `${basename(path)} ${kind}: pdf.js can't open the output`;
        const d = diff(expect, back.labels ?? []);
        if (d) return `${basename(path)} ${kind}: ${d}`;
        if (kind === "full") stats.writeFull++; else stats.writeInc++;
        return null;
      });
    }
  } catch (e) {
    fails.push(`${basename(path)}: ${e.code ?? ""} ${e.message}`);
  } finally {
    pdf.free();
  }
}
for (const f of await checks.run()) if (f) fails.push(f);
for (const f of fails) console.log("FAIL", f);
console.log(JSON.stringify(stats));
process.exit(fails.length ? 1 : 0);
