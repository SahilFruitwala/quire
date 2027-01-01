#!/usr/bin/env node
// Semver bump driven by a PR body marker: exactly one of #major#, #minor#, #patch#.
//
//   node scripts/version.mjs level  <body-file>   -> prints major|minor|patch (exit 1 if not exactly one)
//   node scripts/version.mjs current              -> prints the current version
//   node scripts/version.mjs bump   <level>       -> rewrites every version file, prints the new version
//
// Version files kept in lockstep: Cargo.toml [workspace.package], Cargo.lock
// (workspace crates), crates/wasm/js/package.json and
// crates/codecs/js/package.json (the codecs module's calls match its core's,
// D112), and python/quire/_version.py (D149).
import { readFileSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const CARGO = join(root, "Cargo.toml");
const LOCK = join(root, "Cargo.lock");
const PKGS = [join(root, "crates/wasm/js/package.json"), join(root, "crates/codecs/js/package.json")];
const CRATES = ["quire-pdf", "quire-pdf-wasm", "quire-codecs-wasm", "quire-shaping-wasm", "quire-instructions-wasm", "quire-signatures-wasm", "quire-barcodes-wasm", "quire-word-wasm", "quire-ffi", "quire-cli"];
const PY_VERSION_FILE = join(root, "python/quire/_version.py");

export function levelFromBody(body) {
  // Markers quoted in code (`#minor#`, fenced blocks) are documentation, not a choice.
  const prose = body.replace(/```[\s\S]*?```/g, "").replace(/`[^`\n]*`/g, "");
  const found = [...new Set((prose.match(/#(major|minor|patch)#/gi) ?? []).map((m) => m.slice(1, -1).toLowerCase()))];
  if (found.length !== 1) {
    throw new Error(
      found.length === 0
        ? "PR body must contain one of #major#, #minor#, #patch#"
        : `PR body has conflicting version markers: ${found.map((l) => `#${l}#`).join(", ")}`,
    );
  }
  return found[0];
}

export function bumped(version, level) {
  const m = /^(\d+)\.(\d+)\.(\d+)$/.exec(version);
  if (!m) throw new Error(`not a plain semver version: ${version}`);
  let [major, minor, patch] = m.slice(1).map(Number);
  if (level === "major") [major, minor, patch] = [major + 1, 0, 0];
  else if (level === "minor") [minor, patch] = [minor + 1, 0];
  else if (level === "patch") patch += 1;
  else throw new Error(`unknown level: ${level}`);
  return `${major}.${minor}.${patch}`;
}

const WS_VERSION = /(\[workspace\.package\][^[]*?\nversion = ")([^"]+)(")/;

function current() {
  const m = WS_VERSION.exec(readFileSync(CARGO, "utf8"));
  if (!m) throw new Error("no version in [workspace.package] of Cargo.toml");
  return m[2];
}

function bump(level) {
  const from = current();
  const to = bumped(from, level);
  writeFileSync(CARGO, readFileSync(CARGO, "utf8").replace(WS_VERSION, `$1${to}$3`));

  let lock = readFileSync(LOCK, "utf8");
  for (const name of CRATES) {
    const re = new RegExp(`(name = "${name}"\\nversion = ")[^"]+(")`);
    if (!re.test(lock)) throw new Error(`${name} not found in Cargo.lock`);
    lock = lock.replace(re, `$1${to}$2`);
  }
  writeFileSync(LOCK, lock);

  // Edit in place so the files' hand formatting survives.
  for (const file of PKGS) {
    const pkg = readFileSync(file, "utf8");
    const PKG_VERSION = /("version":\s*")[^"]+(")/;
    if (!PKG_VERSION.test(pkg)) throw new Error(`no version in ${file}`);
    writeFileSync(file, pkg.replace(PKG_VERSION, `$1${to}$2`));
  }

  const py = readFileSync(PY_VERSION_FILE, "utf8");
  const PY_VERSION = /(__version__ = ")[^"]+(")/;
  if (!PY_VERSION.test(py)) throw new Error(`no __version__ in ${PY_VERSION_FILE}`);
  writeFileSync(PY_VERSION_FILE, py.replace(PY_VERSION, `$1${to}$2`));
  return to;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const [cmd, arg] = process.argv.slice(2);
  try {
    if (cmd === "level") console.log(levelFromBody(readFileSync(arg, "utf8")));
    else if (cmd === "current") console.log(current());
    else if (cmd === "bump") console.log(bump(arg));
    else throw new Error("usage: version.mjs level <body-file> | current | bump <level>");
  } catch (e) {
    console.error(e.message);
    process.exit(1);
  }
}
