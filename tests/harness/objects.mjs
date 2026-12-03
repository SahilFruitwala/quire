#!/usr/bin/env node
// Object API gate (#142, D143). For every tier-A and tier-B file (or tier C
// with --tier c): read every object with `pdf.object`, write it back
// unchanged (`setObject`, or `setStream` keeping the data), and save. The
// save must give the same bytes as a plain save. Where it doesn't (an
// integral real written back as an integer, §7.3.3), the output must reopen
// strictly with the same page count and the same text on every page.
// Also reports how long the walk takes.
//
// Usage: node objects.mjs [--tier ab|c] [--only <substring>]
// Needs: scripts/build-wasm.sh, scripts/fetch-corpus.mjs (and
// fetch-tier-c.mjs for --tier c).
import { readFileSync, readdirSync } from "node:fs";
import { dirname, join, basename } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { Pdf, PdfStream } from "../../crates/wasm/pkg/node.js";

const here = dirname(fileURLToPath(import.meta.url));
const corpus = join(here, "../../tests/corpus");
const { values: args } = parseArgs({ options: { tier: { type: "string", default: "ab" }, only: { type: "string" } } });

const files = [];
if (args.tier === "c") {
  for (const n of readdirSync(join(corpus, "tier-c")).filter((n) => n.endsWith(".pdf")).sort()) files.push(join(corpus, "tier-c", n));
} else {
  for (const n of readdirSync(join(corpus, "generated")).filter((n) => n.endsWith(".pdf")).sort()) files.push(join(corpus, "generated", n));
  for (const f of JSON.parse(readFileSync(join(corpus, "tier-b.json"), "utf8")).files) files.push(join(corpus, "third-party", f.path));
}

const texts = (pdf) => Array.from({ length: pdf.pageCount }, (_, i) => { try { return pdf.pageText(i); } catch { return null; } });

const stats = { files: 0, same: 0, equivalent: 0, skipped: 0, objects: 0, ms: 0 };
const fails = [];
for (const path of files.filter((p) => !args.only || p.includes(args.only))) {
  let pdf;
  try { pdf = Pdf.open(new Uint8Array(readFileSync(path))); } catch { stats.skipped++; continue; }
  try {
    let plain;
    try { plain = pdf.save(); } catch { stats.skipped++; continue; }
    stats.files++;
    const t0 = performance.now();
    const refs = pdf.objectRefs();
    for (const ref of refs) {
      const v = pdf.object(ref);
      if (v instanceof PdfStream) pdf.setStream(ref, v.dict);
      else pdf.setObject(ref, v);
    }
    stats.ms += performance.now() - t0;
    stats.objects += refs.length;
    const out = pdf.save();
    if (out.length === plain.length && out.every((b, i) => b === plain[i])) { stats.same++; continue; }
    using a = Pdf.open(plain);
    using b = Pdf.open(out, { strict: true });
    if (a.pageCount !== b.pageCount) throw new Error(`page count ${b.pageCount}, plain save ${a.pageCount}`);
    const ta = texts(a), tb = texts(b);
    const i = ta.findIndex((t, k) => t !== tb[k]);
    if (i >= 0) throw new Error(`page ${i + 1} text differs`);
    stats.equivalent++;
  } catch (e) {
    fails.push(`${basename(path)}: ${e.message ?? e}`);
  } finally {
    pdf.free();
  }
}

console.log(`objects: ${stats.files} files (${stats.skipped} skipped); ${stats.same} byte-identical, ${stats.equivalent} equivalent, ${fails.length} failed`);
console.log(`walk: ${stats.objects} objects read and written back in ${stats.ms.toFixed(0)} ms (${(stats.ms * 1000 / Math.max(stats.objects, 1)).toFixed(1)} µs each)`);
for (const f of fails) console.log(`FAIL ${f}`);
process.exit(fails.length ? 1 : 0);
