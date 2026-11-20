#!/usr/bin/env node
// Outline gate (D59, #129). For every tier-A and tier-B file (or tier C
// with --tier c) that has an outline:
//  1. read: Quire's `pdf.outline` against pdf.js `getOutline()`, item by
//     item in preorder (title, destination page, URI, bold, italic, colour,
//     open state);
//  2. write: reverse the top-level items, retitle the first, add a new item,
//     then full and incremental save; pdf.js must read back exactly the
//     edited tree, and items Quire keeps but does not model must have the
//     same pdf.js action/URL as before.
//
// Usage: node outline.mjs [--tier ab|c] [--only <substring>] [--verbose]
// Needs: scripts/build-wasm.sh, scripts/fetch-corpus.mjs (and
// fetch-tier-c.mjs for --tier c), `npm ci` here.
import { readFileSync, readdirSync } from "node:fs";
import { dirname, join, basename } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { getDocument, VerbosityLevel } from "pdfjs-dist/legacy/build/pdf.mjs";
import { Pdf } from "../../crates/wasm/pkg/node.js";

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

async function load(data) {
  const orig = [console.warn, console.log];
  console.warn = console.log = () => {};
  try {
    return await getDocument({
      data,
      verbosity: VerbosityLevel.ERRORS,
      standardFontDataUrl: join(pdfjsDir, "standard_fonts/"),
      isEvalSupported: false,
    }).promise;
  } finally {
    [console.warn, console.log] = orig;
  }
}

/** pdf.js outline in preorder: { title, page, url, action, bold, italic, color, open }. */
async function pdfjsFlat(doc) {
  const out = [];
  const outline = (await doc.getOutline()) ?? [];
  const stack = [...outline].reverse();
  while (stack.length) {
    const it = stack.pop();
    let page = null;
    try {
      let dest = it.dest;
      if (typeof dest === "string") dest = await doc.getDestination(dest);
      if (Array.isArray(dest)) {
        const p = dest[0];
        if (Number.isInteger(p)) page = p < doc.numPages ? p : null;
        else if (p && typeof p === "object") page = await doc.getPageIndex(p);
      }
    } catch { page = null; }
    const c = it.color ? Array.from(it.color) : [0, 0, 0];
    out.push({
      title: it.title,
      page,
      url: it.url ?? it.unsafeUrl ?? null,
      action: it.action ?? null,
      bold: !!it.bold,
      italic: !!it.italic,
      color: c.some((x) => x !== 0) ? c : null,
      open: (it.count ?? 0) > 0 && it.items.length > 0,
    });
    for (let i = it.items.length - 1; i >= 0; i--) stack.push(it.items[i]);
  }
  return out;
}

/** Quire outline in preorder, in pdf.js terms. */
function quireFlat(items) {
  const out = [];
  const stack = [...items].reverse();
  while (stack.length) {
    const it = stack.pop();
    out.push({
      title: it.title,
      page: it.page ?? null,
      uri: it.uri ?? null,
      other: !!it.other,
      bold: it.bold,
      italic: it.italic,
      // pdf.js gives colour as 0–255 bytes.
      color: it.color ? it.color.map((x) => Math.round(x * 255)) : null,
      open: it.open && it.children.length > 0,
    });
    for (let i = it.children.length - 1; i >= 0; i--) stack.push(it.children[i]);
  }
  return out;
}

/** First difference between Quire and pdf.js lists, or null. */
function diff(q, p) {
  if (q.length !== p.length) return `item count ${q.length} vs pdf.js ${p.length}`;
  for (let i = 0; i < q.length; i++) {
    const a = q[i], b = p[i];
    // pdf.js strips trailing NULs from titles.
    if (a.title.replace(/\0+$/, "") !== b.title.replace(/\0+$/, "")) return `#${i} title ${JSON.stringify(a.title)} vs ${JSON.stringify(b.title)}`;
    // A kept target ("other") is left as written; pdf.js may still resolve
    // a page for it (e.g. a page object outside the page tree, via /Parent).
    if (a.other && b.page !== null) notes.otherResolved++;
    // An item with no destination but a structure element (/SE): pdf.js
    // goes to the element's page; ISO 32000 gives /SE no destination, and
    // Quire keeps it on write.
    const noTarget = a.page === null && !a.other && a.uri === null;
    if (noTarget && b.page !== null) notes.structureResolved++;
    if (a.page !== b.page && !a.other && !noTarget) return `#${i} page ${a.page} vs ${b.page} (${JSON.stringify(a.title)})`;
    if (a.uri !== null && a.uri !== b.url && !b.url?.startsWith(a.uri)) return `#${i} uri ${a.uri} vs ${b.url}`;
    if (a.bold !== b.bold || a.italic !== b.italic) return `#${i} style`;
    if (JSON.stringify(a.color) !== JSON.stringify(b.color)) return `#${i} color ${a.color} vs ${b.color}`;
    if (a.open !== b.open) return `#${i} open ${a.open} vs ${b.open}`;
  }
  return null;
}

const notes = { otherResolved: 0, structureResolved: 0 };
const stats = { files: 0, withOutline: 0, items: 0, readOk: 0, writeFull: 0, writeInc: 0, incUnsupported: 0, skipped: 0 };
const fails = [];
const time = { read: 0, write: 0 };
for (const path of files) {
  if (args.only && !path.includes(args.only)) continue;
  let data;
  try { data = new Uint8Array(readFileSync(path)); } catch { stats.skipped++; continue; }
  let pdf;
  try { pdf = Pdf.open(data); } catch { stats.skipped++; continue; }
  stats.files++;
  try {
    let t = performance.now();
    const tree = pdf.outline;
    time.read += performance.now() - t;
    if (tree.length === 0) continue;
    let pjs;
    try { pjs = await load(data.slice()); } catch { stats.skipped++; continue; }
    stats.withOutline++;
    const want = await pdfjsFlat(pjs);
    const q = quireFlat(tree);
    stats.items += q.length;
    const d = diff(q, want);
    if (d) fails.push(`${basename(path)} read: ${d}`);
    else stats.readOk++;

    // Edit: reverse the top level, retitle the first, add an item.
    const edited = [...tree].reverse();
    edited[0] = { ...edited[0], title: `${edited[0].title} (edited)` };
    edited.push({ title: "Added", page: 0, bold: true });
    t = performance.now();
    pdf.outline = edited;
    const full = pdf.save();
    time.write += performance.now() - t;
    let inc = null;
    try { inc = pdf.save({ incremental: true }); } catch { stats.incUnsupported++; }
    const expect = quireFlat(edited.map((it) => ({ children: [], open: false, bold: false, italic: false, ...it })));
    // pdf.js actions of kept "other" items, by title order.
    for (const [kind, bytes] of [["full", full], ["incremental", inc]]) {
      if (!bytes) continue;
      let back;
      try { back = await load(bytes); } catch (e) { fails.push(`${basename(path)} ${kind}: pdf.js can't open (${e.message})`); continue; }
      const got = await pdfjsFlat(back);
      const d2 = diff(expect, got);
      if (d2) { fails.push(`${basename(path)} ${kind}: ${d2}`); continue; }
      // Kept targets: same pdf.js url/action as the original read.
      const origOther = want.filter((_, i) => q[i].other).map((x) => JSON.stringify([x.url, x.action]));
      const backOther = got.filter((_, i) => expect[i].other).map((x) => JSON.stringify([x.url, x.action])).sort();
      if (JSON.stringify(origOther.sort()) !== JSON.stringify(backOther)) { fails.push(`${basename(path)} ${kind}: kept actions differ`); continue; }
      if (kind === "full") stats.writeFull++; else stats.writeInc++;
    }
  } catch (e) {
    fails.push(`${basename(path)}: ${e.code ?? ""} ${e.message}`);
  } finally {
    pdf.free();
  }
}
for (const f of fails) console.log("FAIL", f);
console.log(JSON.stringify(stats));
console.log(`pdf.js finds a page for (counted per check): kept targets ${notes.otherResolved}, items with only /SE ${notes.structureResolved}`);
console.log(`Quire read (all opened files): ${time.read.toFixed(1)} ms; edit + full save (files with outline): ${time.write.toFixed(1)} ms`);
process.exit(fails.length ? 1 : 0);
