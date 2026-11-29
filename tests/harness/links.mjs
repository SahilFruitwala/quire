#!/usr/bin/env node
// Links gate (#130, D100). For every tier-A and tier-B file (or tier C with
// --tier c), page by page:
//  1. read: Quire's `pdf.links(page)` against pdf.js `getAnnotations()`
//     link annotations, in order: rectangle, destination page (named
//     destinations resolved), URI;
//  2. write: delete the first link that has an id, add a URI link and a
//     page link, then full and incremental save; pdf.js must read back the
//     edited list.
//
// Usage: node links.mjs [--tier ab|c] [--only <substring>]
// Needs: scripts/build-wasm.sh, scripts/fetch-corpus.mjs (and
// fetch-tier-c.mjs for --tier c), `npm ci` here.
import { readFileSync, readdirSync } from "node:fs";
import { dirname, join, basename } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { Pdf } from "../../crates/wasm/pkg/node.js";
import { readBacks, references } from "./reference.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const root = join(here, "../..");
const corpus = join(root, "tests/corpus");
const { values: args } = parseArgs({
  options: {
    tier: { type: "string", default: "ab" },
    only: { type: "string" },
  },
});

const files = [];
if (args.tier === "c") {
  for (const n of readdirSync(join(corpus, "tier-c")).filter((n) => n.endsWith(".pdf")).sort()) files.push(join(corpus, "tier-c", n));
} else {
  for (const n of readdirSync(join(corpus, "generated")).filter((n) => n.endsWith(".pdf")).sort()) files.push(join(corpus, "generated", n));
  for (const f of JSON.parse(readFileSync(join(corpus, "tier-b.json"), "utf8")).files) files.push(join(corpus, "third-party", f.path));
}

const close = (a, b) => a.every((x, i) => Math.abs(x - b[i]) < 1e-3);

/** First difference between a Quire link list and pdf.js's, or null. */
function diff(q, p) {
  // pdf.js skips links without a usable /Rect; so does Quire.
  if (q.length !== p.length) return `link count ${q.length} vs pdf.js ${p.length}`;
  for (let i = 0; i < q.length; i++) {
    const a = q[i], b = p[i];
    if (!close(a.rect, b.rect)) return `#${i} rect ${a.rect} vs ${b.rect}`;
    if (a.page !== undefined && a.page !== b.page) return `#${i} page ${a.page} vs ${b.page}`;
    if (a.page === undefined && b.page !== null && !a.other) return `#${i} no page vs pdf.js page ${b.page}`;
    if (a.other && b.page !== null) notes.otherResolved++;
    // pdf.js normalises through `new URL`, adds a scheme to a bare host
    // ("www.x" → "http://www.x/"), and reads the bytes one per character
    // where Quire reads UTF-8 ("ü" as "Ã¼").
    const norm = (u) => { try { return new URL(u).href; } catch { return u; } };
    if (a.uri !== undefined) {
      const got = b.url === null ? null : Buffer.from(b.url, "latin1").toString("utf8");
      // A relative URI is given as written; pdf.js resolves it against the
      // catalog's /URI /Base.
      const relative = !/^[a-z][a-z0-9+.-]*:/i.test(a.uri) && !!b.url?.endsWith(`/${a.uri}`);
      const ok = relative || [a.uri, norm(a.uri), norm(`http://${a.uri}`)].some((u) => u === b.url || u === got);
      if (!ok) return `#${i} uri ${a.uri} vs ${b.url}`;
    }
  }
  return null;
}

const notes = { otherResolved: 0 };
const stats = { files: 0, withLinks: 0, links: 0, pagesOk: 0, pagesBad: 0, writeFull: 0, writeInc: 0, incUnsupported: 0, skipped: 0 };
const fails = [];
const selected = files.filter((p) => !args.only || p.includes(args.only));
const refs = await references("links", selected);
const checks = readBacks("links");
for (const path of selected) {
  let data;
  try { data = new Uint8Array(readFileSync(path)); } catch { stats.skipped++; continue; }
  let pdf;
  try { pdf = Pdf.open(data); } catch { stats.skipped++; continue; }
  stats.files++;
  try {
    const n = pdf.pageCount;
    const ours = [];
    for (let i = 0; i < n; i++) ours.push(pdf.links(i));
    const ref = refs.get(path);
    if (!ref) { stats.skipped++; continue; }
    const want = ref.pages;
    if (!ours.some((l) => l.length)) {
      const p = want.findIndex((l) => l.length);
      if (p >= 0) fails.push(`${basename(path)} p${p + 1} read: no links vs pdf.js ${want[p].length}`);
      continue;
    }
    stats.withLinks++;
    let bad = false;
    for (let i = 0; i < n; i++) {
      stats.links += ours[i].length;
      const d = diff(ours[i], want[i] ?? []);
      if (d) { fails.push(`${basename(path)} p${i + 1} read: ${d}`); stats.pagesBad++; bad = true; } else stats.pagesOk++;
    }
    if (bad) continue;

    // Edit page 1: delete its first link with an id, add a URI and a page link.
    const expect = ours.map((l) => l.slice());
    const first = expect[0].findIndex((l) => l.id !== undefined);
    if (first >= 0) { pdf.deleteLink(0, expect[0][first].id); expect[0].splice(first, 1); }
    pdf.addLink(0, { rect: [10, 10, 60, 30], uri: "https://example.com/quire" });
    pdf.addLink(0, { rect: [10, 40, 60, 60], page: n - 1, view: { type: "XYZ", left: 0, top: 100 } });
    expect[0].push({ rect: [10, 10, 60, 30], uri: "https://example.com/quire" }, { rect: [10, 40, 60, 60], page: n - 1 });
    const full = pdf.save();
    let inc = null;
    try { inc = pdf.save({ incremental: true }); } catch { stats.incUnsupported++; }
    for (const [kind, bytes] of [["full", full], ["incremental", inc]]) {
      if (!bytes) continue;
      await checks.add(bytes, (back) => {
        const got = back?.pages;
        if (!got) return `${basename(path)} ${kind}: pdf.js can't open the output`;
        const d = expect.map((l, i) => diff(l, got[i] ?? [])).find((x) => x);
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
console.log(`pdf.js finds a page for ${notes.otherResolved} links Quire reads as other`);
process.exit(fails.length ? 1 : 0);
