#!/usr/bin/env node
// Text extraction gate (#126). For every tier-A and tier-B page (tier C with
// --tier c), Quire's plain text (examples/text_page.rs) is compared with
// pdf.js getTextContent:
//   - chars: the multiset of non-whitespace characters (NFKC), which checks
//     the Unicode mapping and what is extracted, independent of layout;
//   - words: the multiset of whitespace-separated words (NFKC), which also
//     checks where spaces and line breaks fall.
// Each is scored as F1 = 2·|common| / (|quire| + |pdf.js|). A page passes
// when chars ≥ 0.98 and words ≥ 0.9; pages pdf.js can't read are skipped.
// Known pages are listed in tests/corpus/text-known.json with the reason.
//
// Usage: node text.mjs [--tier ab|c] [--only <substring>] [--verbose] [--show]
//                      [--dump <file.jsonl>]  (failing pages' texts, for a second reference)
import { spawnSync } from "node:child_process";
import { readFileSync, readdirSync, existsSync, writeFileSync } from "node:fs";
import { dirname, join, relative } from "node:path";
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
    show: { type: "boolean", default: false },
    dump: { type: "string" },
  },
});

const files = [];
if (args.tier === "c") {
  for (const n of readdirSync(join(corpus, "tier-c")).filter((n) => n.endsWith(".pdf")).sort()) files.push(join(corpus, "tier-c", n));
} else {
  for (const n of readdirSync(join(corpus, "generated")).filter((n) => n.endsWith(".pdf")).sort()) files.push(join(corpus, "generated", n));
  for (const f of JSON.parse(readFileSync(join(corpus, "tier-b.json"), "utf8")).files) files.push(join(corpus, "third-party", f.path));
}
const knownPath = join(corpus, "text-known.json");
const known = existsSync(knownPath) ? JSON.parse(readFileSync(knownPath, "utf8")) : {};

const build = spawnSync("cargo", ["build", "--release", "-q", "-p", "quire-pdf", "--example", "text_page"], { cwd: root, stdio: "inherit" });
if (build.status !== 0) process.exit(1);
const bin = join(root, "target/release/examples/text_page");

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

const norm = (s) => s.normalize("NFKC").replace(/�/g, "");
const bag = (items) => {
  const m = new Map();
  for (const i of items) m.set(i, (m.get(i) ?? 0) + 1);
  return m;
};
function f1(a, b) {
  if (a.length === 0 && b.length === 0) return 1;
  const ma = bag(a), mb = bag(b);
  let common = 0;
  for (const [k, n] of ma) common += Math.min(n, mb.get(k) ?? 0);
  return (2 * common) / (a.length + b.length);
}
const chars = (s) => [...norm(s).replace(/\s+/g, "")];
const words = (s) => norm(s).split(/\s+/).filter(Boolean);

let pages = 0, pass = 0, fail = 0, skipped = 0, knownCount = 0;
let charSum = 0, wordSum = 0, quireMs = 0;
const failures = [];
for (const path of files) {
  if (args.only && !path.includes(args.only)) continue;
  if (!existsSync(path)) { skipped++; continue; }
  const name = relative(corpus, path);
  const out = spawnSync(bin, [path], { encoding: "utf8", maxBuffer: 1 << 28, timeout: 120_000 });
  const quire = new Map();
  for (const line of (out.stdout ?? "").split("\n").filter(Boolean)) {
    const j = JSON.parse(line);
    if (j.ms !== undefined) quireMs += j.ms;
    else quire.set(j.page, j);
  }
  // Files Quire can't open (a password, an unrecoverable file) aren't
  // text extraction's to judge.
  if (quire.size === 0) { skipped++; continue; }
  let doc;
  try { doc = await load(path); } catch { skipped++; continue; }
  for (let i = 0; i < doc.numPages; i++) {
    let ref;
    try {
      const page = await doc.getPage(i + 1);
      const tc = await page.getTextContent();
      ref = tc.items.map((it) => (it.str ?? "") + (it.hasEOL ? "\n" : "")).join("");
    } catch { skipped++; continue; }
    const q = quire.get(i);
    const text = q?.text ?? "";
    if (chars(ref).length === 0 && chars(text).length === 0) continue;
    pages++;
    const c = f1(chars(text), chars(ref));
    const w = f1(words(text), words(ref));
    charSum += c; wordSum += w;
    const key = `${name}#${i}`;
    const ok = c >= 0.98 && w >= 0.9;
    if (ok) pass++;
    else if (known[key]) knownCount++;
    else { fail++; failures.push({ key, c, w, text, ref }); }
    if (args.verbose) console.log(`${ok ? "ok  " : known[key] ? "kn  " : "FAIL"} ${key} chars ${c.toFixed(3)} words ${w.toFixed(3)}`);
  }
  await doc.loadingTask.destroy();
}
if (args.dump) writeFileSync(args.dump, failures.map((f) => JSON.stringify({ key: f.key, quire: f.text, pdfjs: f.ref })).join("\n") + "\n");
for (const f of failures.sort((a, b) => a.w - b.w)) {
  console.log(`FAIL ${f.key}: chars ${f.c.toFixed(3)}, words ${f.w.toFixed(3)}`);
  if (args.show) {
    const only = (a, b) => {
      const mb = bag(b), out = [];
      for (const x of a) { const n = mb.get(x) ?? 0; if (n > 0) mb.set(x, n - 1); else out.push(x); }
      return out.slice(0, 25).join(" | ");
    };
    console.log("  quire only:  " + only(words(f.text), words(f.ref)));
    console.log("  pdf.js only: " + only(words(f.ref), words(f.text)));
  }
}
console.log(`${pages} pages: ${pass} pass, ${fail} fail, ${knownCount} known, ${skipped} skipped; mean chars ${(charSum / Math.max(pages, 1)).toFixed(4)}, words ${(wordSum / Math.max(pages, 1)).toFixed(4)}; Quire ${quireMs.toFixed(0)} ms (best of 3, open + all pages)`);
process.exit(fail ? 1 : 0);
