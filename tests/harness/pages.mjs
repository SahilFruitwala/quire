#!/usr/bin/env node
// Page insertion gate (#133, D119). For every tier-A and tier-B file F
// (tier C with --tier c) that Quire opens, with tier A's classic.pdf as C:
//   - into C: F's pages after C's first, a blank page before them, and F's
//     first page copied again at the end: [C1, blank, F1..Fn, C2, C3, F1];
//   - into F: a blank first page, and C's first page at the end:
//     [blank, F1..Fn, C1].
// Each output is saved; Quire (reopened) and pdf.js must give each page the
// text of the page it came from (pdf.js text of the plain saves), qpdf
// --check must find no error the plain save of F doesn't have, and pdf.js
// must count the pages.
//
// Usage: node pages.mjs [--tier ab|c] [--only <substring>]
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { Pdf } from "../../crates/wasm/pkg/node.js";
import { readBacks } from "./reference.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const corpus = join(here, "../../tests/corpus");
const { values: args } = parseArgs({ options: { tier: { type: "string", default: "ab" }, only: { type: "string" } } });

// [path, key in exclusions.json]
const files = [];
if (args.tier === "c") {
  for (const n of readdirSync(join(corpus, "tier-c")).filter((n) => n.endsWith(".pdf")).sort()) files.push([join(corpus, "tier-c", n), `C/${n}`]);
} else {
  for (const n of readdirSync(join(corpus, "generated")).filter((n) => n.endsWith(".pdf")).sort()) files.push([join(corpus, "generated", n), `A/${n}`]);
  for (const f of JSON.parse(readFileSync(join(corpus, "tier-b.json"), "utf8")).files) files.push([join(corpus, "third-party", f.path), `B/${f.path}`]);
}
// Damaged inputs (the corpus gate's exclusions): pdf.js may read the
// plain save of one differently from Quire (a page tree that lists a page
// twice, say), so a pdf.js difference there is reported as known. Quire's
// own text and qpdf still gate them.
const excluded = JSON.parse(readFileSync(join(corpus, "exclusions.json"), "utf8"));

const classic = new Uint8Array(readFileSync(join(corpus, "generated/classic.pdf")));
const haveQpdf = spawnSync("qpdf", ["--version"]).status === 0;
if (!haveQpdf) console.log("qpdf not found: skipping the qpdf check");
const tmp = mkdtempSync(join(tmpdir(), "quire-pages-"));
const qpdfFails = (bytes) => {
  const path = join(tmp, "check.pdf");
  writeFileSync(path, bytes);
  return spawnSync("qpdf", ["--check", path]).status === 2;
};
const textOf = (pdf) => Array.from({ length: pdf.pageCount }, (_, i) => { try { return pdf.pageText(i); } catch { return null; } });

const checks = readBacks("text");
// Each output's expected page sources, compared after every read-back.
const outputs = [];
// pdf.js text of C's plain save.
const cRef = {};
{
  const c = Pdf.open(classic);
  await checks.add(c.save(), (d) => { cRef.data = d; return null; });
  c.free();
}

const stats = { files: 0, outputs: 0, pdfjsCompared: 0, skipped: 0 };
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
  let c;
  try {
    let plain;
    try { plain = f.save(); } catch { stats.skipped++; continue; } // Reported by the corpus gate.
    stats.files++;
    const n = f.pageCount;
    const fRef = {};
    await checks.add(plain, (d) => { fRef.data = d; return null; });
    const plainQpdf = haveQpdf && qpdfFails(plain);
    c = Pdf.open(classic);
    const cText = textOf(c);
    const fText = textOf(f);
    // Copied pages leave F's structure tree behind (D119), so text that
    // comes from it (`/ActualText` on structure elements, D182) doesn't
    // come with them: a copy reads like F without `/StructTreeRoot`.
    const fCopyText = (() => {
      const g = Pdf.open(plain);
      try {
        const root = g.catalogRef;
        const cat = root && g.object(root);
        if (!cat || !("StructTreeRoot" in cat)) return fText;
        const { StructTreeRoot, ...rest } = cat;
        g.setObject(root, rest);
        return textOf(g);
      } finally {
        g.free();
      }
    })();
    // Page sources: ["c", i] page i of C, ["f", i] page i of F, ["fc", i]
    // a copy of page i of F in another document, ["blank"].
    const F = Array.from({ length: n }, (_, i) => ["f", i]);
    const FC = Array.from({ length: n }, (_, i) => ["fc", i]);
    const cases = [];
    try {
      c.insertPages(2, f);
      c.insertBlankPage(2);
      c.insertPages(c.pageCount + 1, c, [3]);
      cases.push([`${basename(path)} into classic`, c, [["c", 0], ["blank"], ...FC, ["c", 1], ["c", 2], ["fc", 0]]]);
    } catch (e) {
      fails.push(`${basename(path)} into classic: ${e.code ?? ""} ${e.message}`);
    }
    try {
      f.insertBlankPage(1);
      f.insertPages(f.pageCount + 1, c, [1]);
      cases.push([`classic into ${basename(path)}`, f, [["blank"], ...F, ["c", 0]]]);
    } catch (e) {
      fails.push(`classic into ${basename(path)}: ${e.code ?? ""} ${e.message}`);
    }
    for (const [what, pdf, want] of cases) {
      stats.outputs++;
      let out;
      try { out = pdf.save(); } catch (e) { fails.push(`${what}: save: ${e.code ?? ""} ${e.message}`); continue; }
      const problems = [];
      let back;
      try {
        back = Pdf.open(out);
        const got = textOf(back);
        if (got.length !== want.length) problems.push(`${got.length} pages, not ${want.length}`);
        else {
          const i = want.findIndex(([src, k], j) => got[j] !== (src === "blank" ? "" : { c: cText, f: fText, fc: fCopyText }[src][k]));
          if (i >= 0) problems.push(`Quire text differs on page ${i + 1}`);
        }
      } catch (e) {
        problems.push(`reopen: ${e.code ?? ""} ${e.message}`);
      } finally {
        back?.free();
      }
      if (haveQpdf && !plainQpdf && qpdfFails(out)) problems.push("qpdf --check fails");
      if (problems.length) fails.push(`${what}: ${problems.join("; ")}`);
      const entry = { what, want, fRef, known: key in excluded };
      outputs.push(entry);
      await checks.add(out, (d) => { entry.got = d; return null; });
    }
  } catch (e) {
    fails.push(`${id}: ${e.code ?? ""} ${e.message}`);
  } finally {
    f.free();
    c?.free();
  }
}
await checks.run();
for (const { what, want, fRef, got, known: isKnown } of outputs) {
  // Not compared when pdf.js can't read a plain save either.
  if (!fRef.data || !cRef.data) continue;
  stats.pdfjsCompared++;
  const report = isKnown ? known : fails;
  if (!got) { report.push(`${what}: pdf.js can't open it`); continue; }
  if (got.numPages !== want.length) { report.push(`${what}: pdf.js counts ${got.numPages} pages, not ${want.length}`); continue; }
  const text = ([src, k]) => (src === "blank" ? "" : (src === "c" ? cRef : fRef).data.pages[k]);
  // A page pdf.js can't read in the plain save (null) isn't compared.
  const i = want.findIndex((s, j) => text(s) !== null && got.pages[j] !== text(s));
  if (i >= 0) report.push(`${what}: pdf.js text differs on page ${i + 1}`);
}
rmSync(tmp, { recursive: true, force: true });
for (const k of known) console.log("known (damaged input)", k);
for (const f of fails) console.log("FAIL", f);
console.log(`pages: ${stats.files} files, ${stats.outputs} outputs (${stats.pdfjsCompared} compared with pdf.js), ${fails.length} fail, ${known.length} known, ${stats.skipped} skipped`);
process.exit(fails.length ? 1 : 0);
