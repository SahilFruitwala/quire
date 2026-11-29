#!/usr/bin/env node
// Attachments gate (#132, D103). For every tier-A and tier-B file (or tier C
// with --tier c):
//  1. read: Quire's embedded files against pdf.js `getAttachments()` (name,
//     file name, description, bytes), and file attachment annotations
//     against pdf.js `getAnnotations()` (file name, bytes);
//  2. write: add a file, replace or remove the first embedded file, then
//     full and incremental save; pdf.js must read back the edited set.
//
// Usage: node attachments.mjs [--tier ab|c] [--only <substring>]
// Needs: scripts/build-wasm.sh, scripts/fetch-corpus.mjs (and
// fetch-tier-c.mjs for --tier c), `npm ci` here.
import { readFileSync, readdirSync } from "node:fs";
import { dirname, join, basename } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { createHash } from "node:crypto";
import { Pdf } from "../../crates/wasm/pkg/node.js";
import { readBacks, references } from "./reference.mjs";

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

const sha = (b) => createHash("sha256").update(b).digest("hex");
/** Reference data with the embedded files as a Map by name. */
const refFiles = (ref) => ({ embedded: new Map(ref.embedded), annots: ref.annots });

/** First difference between Quire's attachments and pdf.js's, or null. */
function diff(pdf, mine, theirs) {
  const emb = mine.filter((a) => a.kind === "embedded");
  if (emb.length !== theirs.embedded.size) return `embedded count ${emb.length} vs pdf.js ${theirs.embedded.size}`;
  for (const a of emb) {
    const t = theirs.embedded.get(a.name);
    if (!t) return `embedded ${JSON.stringify(a.name)} missing in pdf.js (has ${JSON.stringify([...theirs.embedded.keys()].slice(0, 5))})`;
    if (t.description !== undefined && t.description !== "" && (a.description ?? "") !== t.description) return `${a.name} description ${a.description} vs ${t.description}`;
    let bytes = null;
    try { bytes = a.embedded ? pdf.attachment(a.name) : null; } catch (e) { bytes = null; }
    const want = t.sha ?? null;
    if ((bytes === null) !== (want === null)) return `${a.name} content ${bytes ? bytes.length : "none"} vs pdf.js ${want ? t.size : "none"}`;
    if (bytes && sha(bytes) !== want) return `${a.name} content differs (${bytes.length} vs ${t.size} bytes)`;
  }
  const ann = mine.filter((a) => a.kind === "annotation" && a.embedded);
  if (ann.length !== theirs.annots.length) return `annotation files ${ann.length} vs pdf.js ${theirs.annots.length}`;
  for (let i = 0; i < ann.length; i++) {
    const a = ann[i], t = theirs.annots[i];
    if (a.page !== t.page) return `annotation file #${i} page ${a.page} vs ${t.page}`;
    const bytes = pdf.attachment(a);
    if (sha(bytes) !== t.sha) return `annotation file #${i} content differs`;
  }
  return null;
}

const stats = { files: 0, withFiles: 0, embedded: 0, annotations: 0, associated: 0, readOk: 0, writeFull: 0, writeInc: 0, incUnsupported: 0, skipped: 0 };
const fails = [];
const payload = new TextEncoder().encode("quire attachment test\n");
const payloadSha = sha(payload);
const selected = files.filter((p) => !args.only || p.includes(args.only));
const refs = await references("attachments", selected);
const checks = readBacks("attachments");
for (const path of selected) {
  let data;
  try { data = new Uint8Array(readFileSync(path)); } catch { stats.skipped++; continue; }
  let pdf;
  try { pdf = Pdf.open(data); } catch { stats.skipped++; continue; }
  stats.files++;
  try {
    const mine = pdf.attachments;
    const ref = refs.get(path);
    if (!ref) { stats.skipped++; continue; }
    const theirs = refFiles(ref);
    if (mine.length === 0 && theirs.embedded.size === 0 && theirs.annots.length === 0) continue;
    stats.withFiles++;
    for (const a of mine) stats[a.kind === "embedded" ? "embedded" : a.kind === "annotation" ? "annotations" : "associated"]++;
    const d = diff(pdf, mine, theirs);
    if (d) { fails.push(`${basename(path)} read: ${d}`); continue; }
    stats.readOk++;

    // Edit: add one, remove the first embedded file (if any).
    pdf.addAttachment("quire-test.txt", payload, { description: "added", mime: "text/plain" });
    const first = mine.find((a) => a.kind === "embedded");
    if (first) pdf.removeAttachment(first.name);
    const full = pdf.save();
    let inc = null;
    try { inc = pdf.save({ incremental: true }); } catch { stats.incUnsupported++; }
    for (const [kind, bytes] of [["full", full], ["incremental", inc]]) {
      if (!bytes) continue;
      await checks.add(bytes, (back) => {
        if (!back) return `${basename(path)} ${kind}: pdf.js can't open the output`;
        const got = refFiles(back);
        const added = got.embedded.get("quire-test.txt");
        const wantCount = theirs.embedded.size + 1 - (first ? 1 : 0);
        if (!added || added.sha !== payloadSha || added.description !== "added") return `${basename(path)} ${kind}: added file not read back`;
        if (got.embedded.size !== wantCount) return `${basename(path)} ${kind}: ${got.embedded.size} embedded files, expected ${wantCount}`;
        if (first && got.embedded.has(first.name)) return `${basename(path)} ${kind}: removed file still there`;
        if (got.annots.length !== theirs.annots.length) return `${basename(path)} ${kind}: annotation files changed`;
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
