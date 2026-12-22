// The browser entries of the font and CMap packages (fonts/*/index.js, D221).
// The files themselves are built by scripts/build-fonts.py, so `fetch` is
// stubbed: it answers each request with the URL asked for.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const dir = (name) => new URL(`../../../fonts/${name}/`, import.meta.url);

/** Run `load` with a `fetch` that records what was asked for. */
async function fetched(load) {
  const real = globalThis.fetch;
  const asked = [];
  globalThis.fetch = async (url) => {
    asked.push(String(url));
    return { ok: true, status: 200, arrayBuffer: async () => new TextEncoder().encode(String(url)).buffer };
  };
  try {
    return { result: await load(), asked: asked.sort() };
  } finally {
    globalThis.fetch = real;
  }
}

test("every file has a literal new URL a bundler can follow", async () => {
  for (const name of ["latin", "cjk", "cmaps"]) {
    const source = readFileSync(new URL("index.js", dir(name)), "utf8");
    const { manifest } = await import(new URL("manifest.js", dir(name)));
    const files = Object.values(manifest).flat();
    for (const f of files) assert.ok(source.includes(`new URL("./${f}", import.meta.url)`), `${name}: ${f}`);
    assert.equal(source.match(/new URL\("\.\//g).length, files.length, name);
    // The Node entry and the types still import.
    await import(new URL("node.js", dir(name)));
  }
});

test("loadFonts and loadCidMaps fetch only the chosen files, next to the module", async () => {
  const at = (name, f) => new URL(f, dir(name)).href;
  const text = (b) => new TextDecoder().decode(b);
  for (const [name, slots] of [["latin", ["mono", "symbol"]], ["cjk", ["cjk-korean"]]]) {
    const { loadFonts, manifest } = await import(new URL("index.js", dir(name)));
    const some = await fetched(() => loadFonts({ slots }));
    assert.deepEqual(Object.keys(some.result).sort(), [...slots].sort());
    assert.deepEqual(some.asked, slots.flatMap((s) => manifest[s]).map((f) => at(name, f)).sort());
    for (const s of slots) assert.deepEqual(some.result[s].map(text), manifest[s].map((f) => at(name, f)));
    const all = await fetched(() => loadFonts());
    assert.deepEqual(all.asked, Object.values(manifest).flat().map((f) => at(name, f)).sort());
  }
  const { loadCidMaps, manifest } = await import(new URL("index.js", dir("cmaps")));
  const one = await fetched(() => loadCidMaps({ collections: ["Adobe-GB1"] }));
  assert.deepEqual(one.asked, [at("cmaps", manifest["Adobe-GB1"])]);
  assert.equal((await fetched(() => loadCidMaps())).result.length, Object.keys(manifest).length);
});
