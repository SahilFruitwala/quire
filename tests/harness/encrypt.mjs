#!/usr/bin/env node
// Encryption gate (#140, D118). For every tier-A and tier-B file (tier C
// with --tier c) that Quire opens, save it plain and encrypted twice:
// AES-256 with an xref stream, AES-128 with a classic table (user password
// "user", owner "owner", printing and copying off). Gates, per encrypted
// output:
//   - Quire: no password and a wrong one throw `password`; the user and
//     owner passwords open it, with the same page count, and the owner one
//     with the same text on every page as the plain save;
//   - qpdf --check with the user password and the owner password finds no
//     error the plain save doesn't have, and no password is refused;
//   - pdf.js opens it with the user password and extracts the same text
//     on every page as from the plain save.
// Files that need a password are opened with "user" (tier A's encrypted
// files).
//
// Usage: node encrypt.mjs [--tier ab|c] [--only <substring>]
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

const files = [];
if (args.tier === "c") {
  for (const n of readdirSync(join(corpus, "tier-c")).filter((n) => n.endsWith(".pdf")).sort()) files.push(join(corpus, "tier-c", n));
} else {
  for (const n of readdirSync(join(corpus, "generated")).filter((n) => n.endsWith(".pdf")).sort()) files.push(join(corpus, "generated", n));
  for (const f of JSON.parse(readFileSync(join(corpus, "tier-b.json"), "utf8")).files) files.push(join(corpus, "third-party", f.path));
}

const METHODS = [["aes-256", "stream"], ["aes-128", "classic"]];
const ENCRYPT = { userPassword: "user", ownerPassword: "owner", permissions: { print: false, copy: false } };

const haveQpdf = spawnSync("qpdf", ["--version"]).status === 0;
if (!haveQpdf) console.log("qpdf not found: skipping the qpdf check");
const tmp = mkdtempSync(join(tmpdir(), "quire-encrypt-"));
/** qpdf --check status: 0 clean, 3 warnings, 2 errors (a refused password is 2). */
function qpdf(bytes, password) {
  const path = join(tmp, "check.pdf");
  writeFileSync(path, bytes);
  const a = password === undefined ? [] : [`--password=${password}`];
  return spawnSync("qpdf", [...a, "--check", path]).status;
}

const code = (fn) => { try { fn(); return null; } catch (e) { return e.code ?? String(e); } };
const textOf = (pdf) => Array.from({ length: pdf.pageCount }, (_, i) => { try { return pdf.pageText(i); } catch { return null; } });
/** First page whose pdf.js text differs, or null. */
function textDiff(want, got) {
  if (!got) return "pdf.js can't open it";
  if (want.numPages !== got.numPages) return `pdf.js page count ${got.numPages} vs ${want.numPages}`;
  const i = want.pages.findIndex((t, k) => t !== got.pages[k]);
  return i < 0 ? null : `pdf.js text differs on page ${i + 1}`;
}

const stats = { files: 0, outputs: 0, pdfjsCompared: 0, skipped: 0 };
const fails = [];
const checks = readBacks("text");
// pdf.js text of each plain save and its encrypted outputs, compared once
// every read-back has run (they finish in any order).
const pairs = [];
for (const path of files) {
  const id = path.slice(corpus.length + 1);
  if (args.only && !id.includes(args.only)) continue;
  let data;
  try { data = new Uint8Array(readFileSync(path)); } catch { stats.skipped++; continue; }
  let pdf;
  try { pdf = Pdf.open(data); } catch {
    try { pdf = Pdf.open(data, { password: "user" }); } catch { stats.skipped++; continue; }
  }
  stats.files++;
  try {
    let plain;
    try { plain = pdf.save(); } catch { stats.skipped++; continue; } // Reported by the corpus gate.
    const n = pdf.pageCount;
    const text = textOf(pdf);
    const plainQpdf = haveQpdf ? qpdf(plain) : 0;
    // pdf.js text of the plain save, filled in by its read-back.
    const want = {};
    await checks.add(plain, (d) => { want.data = d; return null; });
    for (const [method, xref] of METHODS) {
      const what = `${basename(path)} ${method}`;
      const problems = [];
      const out = pdf.save({ xref, encrypt: { ...ENCRYPT, method } });
      stats.outputs++;
      for (const pw of [undefined, "wrong"]) {
        const c = code(() => Pdf.open(out, pw === undefined ? {} : { password: pw }).free());
        if (c !== "password") problems.push(`opening with ${pw ?? "no"} password: ${c ?? "opened"}`);
      }
      for (const pw of ["user", "owner"]) {
        let back;
        try {
          back = Pdf.open(out, { password: pw });
          if (back.pageCount !== n) problems.push(`${pw}: ${back.pageCount} pages, not ${n}`);
          else if (pw === "owner") {
            const got = textOf(back);
            const i = text.findIndex((t, k) => t !== got[k]);
            if (i >= 0) problems.push(`Quire text differs on page ${i + 1}`);
          }
        } catch (e) {
          problems.push(`${pw}: ${e.code ?? ""} ${e.message}`);
        } finally {
          back?.free();
        }
      }
      if (haveQpdf) {
        if (qpdf(out) !== 2) problems.push("qpdf opens it without a password");
        for (const pw of ["user", "owner"]) {
          const s = qpdf(out, pw);
          if (s === 2 && plainQpdf !== 2) problems.push(`qpdf --check with the ${pw} password fails`);
        }
      }
      if (problems.length) fails.push(`${what}: ${problems.join("; ")}`);
      const pair = { what, want };
      pairs.push(pair);
      await checks.add(out, (got) => { pair.got = got; return null; }, "user");
    }
  } catch (e) {
    fails.push(`${id}: ${e.code ?? ""} ${e.message}`);
  } finally {
    pdf.free();
  }
}
await checks.run();
for (const { what, want, got } of pairs) {
  if (!want.data) continue; // pdf.js can't read the plain save either.
  stats.pdfjsCompared++;
  const d = textDiff(want.data, got);
  if (d) fails.push(`${what}: ${d}`);
}
rmSync(tmp, { recursive: true, force: true });
for (const f of fails) console.log("FAIL", f);
console.log(`encryption: ${stats.files} files, ${stats.outputs} encrypted outputs (${stats.pdfjsCompared} compared with pdf.js), ${fails.length} fail, ${stats.skipped} skipped`);
process.exit(fails.length ? 1 : 0);
