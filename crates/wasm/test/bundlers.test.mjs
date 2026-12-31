// What webpack 5 and Vite need of the browser entry at their default
// settings (D310). They aren't run here: both bring packages under licences
// that aren't on the allowlist.
import { test } from "node:test";
import assert from "node:assert/strict";
import { once } from "node:events";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { Worker } from "node:worker_threads";

const pkg = new URL("../pkg/", import.meta.url);

/** The package's files a bundler follows from `entry`, by name, with their source. */
function reachable(entry) {
  const files = new Map();
  const visit = (name) => {
    if (files.has(name)) return;
    const source = readFileSync(new URL(name, pkg), "utf8").replace(/^\s*(\/\/|\*|\/\*\*).*$/gm, "");
    files.set(name, source);
    for (const [, next] of source.matchAll(/(?:from|import|import\(|new URL\()\s*["']\.\/([\w-]+\.js)["']/g)) visit(next);
  };
  visit(entry);
  return files;
}

test("a browser build meets no Node module and no import it can't follow", () => {
  const files = reachable("index.js");
  assert.ok(files.has("worker.js"), "the worker is part of the build");
  assert.ok(!files.has("node.js"), "the Node entry is not");
  for (const [name, source] of files) {
    assert.doesNotMatch(source, /(?:from|import)\s*["']node:/, `${name} imports a Node module`);
    for (const [call] of source.matchAll(/\bimport\((?!\s*["']\.\/).*/g)) {
      assert.match(call, /^import\(\/\* webpackIgnore: true \*\/ /, `${name}: ${call}`);
    }
  }
});

// Vite builds workers as "iife" by default, which can't hold one. `require`
// refuses a module that has one, or imports one that has.
test("the worker starts without a top-level await", async () => {
  const worker = new Worker("require(require('node:worker_threads').workerData)", {
    eval: true,
    workerData: fileURLToPath(new URL("worker.js", pkg)),
  });
  try {
    assert.deepEqual(await once(worker, "message"), ["ready"]);
  } finally {
    await worker.terminate();
  }
});
