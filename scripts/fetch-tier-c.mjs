#!/usr/bin/env node
// Fetch the tier-C corpus (#59): the first 1,000 files of the SafeDocs
// CC-MAIN-2021-31-PDF-UNTRUNCATED set, one pinned zip from Digital Corpora,
// into the git-ignored tests/corpus/tier-c/. The zip is cached in
// tests/corpus/.tier-c.zip and checked against tests/corpus/tier-c.json
// (zip SHA-256, then every extracted file's SHA-256). Exit 1 on a mismatch.
import { createHash } from "node:crypto";
import { createReadStream, createWriteStream, existsSync, mkdirSync, readFileSync, readdirSync, rmSync } from "node:fs";
import { dirname, join } from "node:path";
import { Readable } from "node:stream";
import { pipeline } from "node:stream/promises";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const corpus = join(root, "tests/corpus");
const manifest = JSON.parse(readFileSync(join(corpus, "tier-c.json"), "utf8"));
const zip = join(corpus, ".tier-c.zip");
const out = join(corpus, "tier-c");

async function fileSha(path) {
  const h = createHash("sha256");
  await pipeline(createReadStream(path), h);
  return h.digest("hex");
}

if (!existsSync(zip) || (await fileSha(zip)) !== manifest.zip.sha256) {
  console.log(`downloading ${manifest.zip.url} (${(manifest.zip.bytes / 1e9).toFixed(2)} GB)`);
  const res = await fetch(manifest.zip.url);
  if (!res.ok) { console.error(`HTTP ${res.status}`); process.exit(1); }
  await pipeline(Readable.fromWeb(res.body), createWriteStream(zip));
  const got = await fileSha(zip);
  if (got !== manifest.zip.sha256) { console.error(`zip sha256 mismatch: ${got}`); rmSync(zip); process.exit(1); }
}

rmSync(out, { recursive: true, force: true });
mkdirSync(out, { recursive: true });
// -j: flatten the zip's folder; only the pinned names are extracted.
const names = manifest.files.map((f) => f.name);
const r = spawnSync("unzip", ["-q", "-j", "-o", zip, ...manifest.files.map((f) => f.entry), "-d", out], { stdio: "inherit" });
if (r.status !== 0) { console.error(`unzip exit ${r.status}`); process.exit(1); }
let bad = 0;
for (const f of manifest.files) {
  const p = join(out, f.name);
  if (!existsSync(p) || (await fileSha(p)) !== f.sha256) { bad++; console.error(`${f.name}: missing or sha256 mismatch`); }
}
const extra = readdirSync(out).filter((n) => !names.includes(n));
console.log(`tier C: ${manifest.files.length} files, ${bad} bad, ${extra.length} unexpected`);
process.exit(bad || extra.length ? 1 : 0);
