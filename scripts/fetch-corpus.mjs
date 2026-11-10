#!/usr/bin/env node
// Fetch tier-B corpus files listed in tests/corpus/tier-b.json into the
// git-ignored tests/corpus/third-party/, verifying each SHA-256. Cached files
// that already match are skipped. Exit 1 on any mismatch or failed download.
import { createHash } from "node:crypto";
import { mkdirSync, writeFileSync, readFileSync, existsSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const cache = join(root, "tests/corpus/third-party");
const { files } = JSON.parse(readFileSync(join(root, "tests/corpus/tier-b.json"), "utf8"));
const sha = (b) => createHash("sha256").update(b).digest("hex");

let fetched = 0, failed = 0;
const queue = files.filter((f) => !(existsSync(join(cache, f.path)) && sha(readFileSync(join(cache, f.path))) === f.sha256));
async function worker() {
  for (let f; (f = queue.shift()); ) {
    const url = `https://raw.githubusercontent.com/${f.repo}/${f.commit}/${encodeURI(f.file)}`;
    try {
      const res = await fetch(url);
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      const buf = Buffer.from(await res.arrayBuffer());
      if (sha(buf) !== f.sha256) throw new Error("sha256 mismatch");
      mkdirSync(dirname(join(cache, f.path)), { recursive: true });
      writeFileSync(join(cache, f.path), buf);
      fetched++;
    } catch (e) {
      failed++;
      console.error(`${f.path}: ${e.message} (${url})`);
    }
  }
}
await Promise.all(Array.from({ length: 8 }, worker));
console.log(`tier B: ${files.length} files, ${fetched} fetched, ${files.length - fetched - failed} cached, ${failed} failed`);
process.exit(failed ? 1 : 0);
