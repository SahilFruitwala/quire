#!/usr/bin/env node
// Regenerate tests/corpus/tier-b.json: pick tier-B files (D19, corpus research)
// from pinned commits, download them, record SHA-256 and auto tags.
// Needs `gh` (authenticated) and `qpdf`. Run rarely; review the diff by hand.
import { execFileSync, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdirSync, writeFileSync, readFileSync, existsSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const cache = join(root, "tests/corpus/third-party");

// repo, pinned commit, licence, path filter
const SOURCES = [
  ["pdf-association/pdf-differences", "907fe96e52b73e491489eee545c47b119bf9989b", "CC-BY-4.0", () => true],
  ["pdf-association/safedocs", "68f730ab8c39204844112c499c5707b79878533b", "Apache-2.0", () => true],
  ["pdf-association/pdf20examples", "c20f2c17bfcc4baab7cfe62e70fae64caf14d5fa", "CC-BY-SA-4.0", () => true],
  ["openpreserve/format-corpus", "366f068cec399d0cdfd61fa473de3ab6dc858098", "CC0-1.0", (p) => p.startsWith("pdfCabinetOfHorrors/")],
  ["py-pdf/sample-files", "80d67b91f3e28909756ca7807bbe8f43b599d12f", "CC-BY-SA-4.0", () => true],
  ["qpdf/qpdf", "4eba95899886e851cc41d76886483b347612f2a8", "Apache-2.0",
    (p) => /^qpdf\/qtest\/qpdf\/[^/]*$/.test(p) && /(xref|objstm|object-stream|obj-stream|bad|damaged|broken|enc|aes|rc4|linear)/i.test(p.split("/").pop())],
  ["mozilla/pdf.js", "94a48f3c844d4677b264b6e7c0a1e239c245189f", "Apache-2.0",
    (p) => /^test\/pdfs\/[^/]*\.pdf$/.test(p) && /(xref|password|startxref|trailer|-bad)/i.test(p)],
];
const MAX_BYTES = 3 * 1024 * 1024;

const gh = (path) => JSON.parse(execFileSync("gh", ["api", path], { maxBuffer: 1 << 28 }).toString());

function tags(file) {
  const bytes = readFileSync(file);
  const s = bytes.toString("latin1");
  const t = [];
  if (/\/Type\s*\/XRef/.test(s)) t.push("xref-stream");
  if (/(^|[\r\n])\s*xref\s/.test(s)) t.push("xref-table");
  if (/\/ObjStm/.test(s)) t.push("objstm");
  if (/\/Linearized/.test(s)) t.push("linearized");
  if (/\/Encrypt/.test(s)) t.push("encrypted");
  const check = spawnSync("qpdf", ["--check", file], { encoding: "utf8" });
  const enc = spawnSync("qpdf", ["--is-encrypted", file]).status === 0;
  if (check.status === 2) t.push("damaged");
  const qpdf = check.status === 0 ? "ok" : check.status === 3 ? "warnings" : "errors";
  return { tags: t, qpdf, encrypted: enc };
}

const entries = [];
for (const [repo, commit, license, keep] of SOURCES) {
  const tree = gh(`repos/${repo}/git/trees/${commit}?recursive=1`).tree;
  for (const f of tree) {
    if (f.type !== "blob" || !f.path.toLowerCase().endsWith(".pdf") || !keep(f.path) || f.size > MAX_BYTES) continue;
    const local = join(repo.replace("/", "__"), f.path);
    const dest = join(cache, local);
    if (!existsSync(dest)) {
      const url = `https://raw.githubusercontent.com/${repo}/${commit}/${encodeURI(f.path)}`;
      const res = await fetch(url);
      if (!res.ok) { console.error(`skip ${url}: ${res.status}`); continue; }
      mkdirSync(dirname(dest), { recursive: true });
      writeFileSync(dest, Buffer.from(await res.arrayBuffer()));
    }
    const sha256 = createHash("sha256").update(readFileSync(dest)).digest("hex");
    if (!readFileSync(dest).subarray(0, 1024).toString("latin1").includes("%PDF-")) continue; // LFS pointers etc.
    entries.push({ path: local, repo, commit, file: f.path, license, sha256, ...tags(dest) });
  }
  console.error(`${repo}: ${entries.length} total`);
}
writeFileSync(join(root, "tests/corpus/tier-b.json"), JSON.stringify({ version: 1, files: entries }, null, 1) + "\n");
console.error(`wrote ${entries.length} entries`);
