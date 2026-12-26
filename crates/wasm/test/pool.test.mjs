// Node tests for RenderPool (D173), run against the built package (scripts/build-wasm.sh).
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { inflateSync } from "node:zlib";
import { Pdf, RenderPool, QuireError } from "../pkg/node.js";

const corpus = (name) => readFileSync(new URL(`../../../tests/corpus/generated/${name}`, import.meta.url));
const codecsUrl = new URL("../../codecs/pkg/node.js", import.meta.url).href;

function buildPdf(bodies) {
  let out = "%PDF-1.7\n";
  const offs = [];
  bodies.forEach((b, i) => { offs.push(out.length); out += `${i + 1} 0 obj\n${b}\nendobj\n`; });
  const x = out.length;
  out += `xref\n0 ${bodies.length + 1}\n0000000000 65535 f \n` + offs.map((o) => `${String(o).padStart(10, "0")} 00000 n \n`).join("");
  out += `trailer\n<</Size ${bodies.length + 1} /Root 1 0 R>>\nstartxref\n${x}\n%%EOF\n`;
  return new TextEncoder().encode(out);
}

/** `n` pages, each with its own shapes and colours. */
function manyPages(n) {
  const bodies = ["<</Type /Catalog /Pages 2 0 R>>", ""];
  const kids = [];
  for (let i = 0; i < n; i++) {
    const c = `${(i % 3) / 2} ${((i + 1) % 4) / 3} 0.5 rg ${5 + i} ${10 + 2 * i} 60 40 re f 0 0 1 RG 3 w 10 90 m ${90 - i} ${20 + i} l S`;
    kids.push(`${bodies.length + 1} 0 R`);
    bodies.push(`<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 120] /Contents ${bodies.length + 2} 0 R>>`);
    bodies.push(`<</Length ${c.length}>>\nstream\n${c}\nendstream`);
  }
  bodies[1] = `<</Type /Pages /Kids [${kids.join(" ")}] /Count ${n}>>`;
  return buildPdf(bodies);
}

const docs = () => [manyPages(7), corpus("image.pdf"), corpus("fonts-truetype-simple.pdf"), corpus("classic.pdf")];

async function sameAsPdf(workers) {
  for (const bytes of docs()) {
    await using pool = await RenderPool.open(bytes, { workers });
    using pdf = Pdf.open(bytes);
    assert.equal(pool.pageCount, pdf.pageCount);
    assert.equal(pool.workers, workers);
    const pages = Array.from({ length: pdf.pageCount }, (_, i) => i);
    for (const opts of [{ scale: 1.5 }, { scale: 0.25, format: "rgb" }, { dpi: 50, format: "gray", background: [1, 0.9, 0.8] }]) {
      const seen = new Set();
      for await (const r of pool.render(pages, opts)) {
        assert.ok(!("error" in r), String(r.error));
        assert.ok(!seen.has(r.page));
        seen.add(r.page);
        const { page, ...got } = r;
        assert.deepEqual(got, pdf.renderPage(page, opts), `page ${page} ${JSON.stringify(opts)}`);
      }
      assert.equal(seen.size, pages.length);
    }
    assert.deepEqual(await pool.renderPage(0, { scale: 0.5 }), pdf.renderPage(0, { scale: 0.5 }));
    const region = { scale: 1.5, region: [10, 20, 30, 40] };
    assert.deepEqual(await pool.renderPage(0, region), pdf.renderPage(0, region));
    for (const type of ["png", "jpeg", "pnm", "pam"]) {
      const got = await pool.renderPage(0, { type, quality: 70 });
      const want = pdf.renderPageImage(0, { type, quality: 70 });
      assert.deepEqual({ ...got, data: Array.from(got.data) }, { ...want, data: Array.from(want.data) });
    }
  }
}

test("RenderPool renders as Pdf does, on workers", () => sameAsPdf(3));
test("RenderPool with workers: 0 renders on this thread, the same", () => sameAsPdf(0));

test("RenderPool reports a failed page and goes on", async () => {
  const bytes = manyPages(3);
  await using pool = await RenderPool.open(bytes, { workers: 2 });
  const out = [];
  for await (const r of pool.render([0, 99, 2])) out.push(r);
  assert.deepEqual(out.map((r) => r.page).sort(), [0, 2, 99]);
  const bad = out.find((r) => r.page === 99);
  assert.ok(bad.error instanceof QuireError);
  assert.equal(out.filter((r) => r.error).length, 1);
  await assert.rejects(pool.renderPage(99), (e) => e instanceof QuireError && e.code === bad.error.code);
  // Checked before any worker sees them.
  for (const [page, opts] of [[-1, {}], [0, { scale: -1 }], [0, { type: "gif" }], [0, { quality: 0, type: "jpeg" }], [0, { colour: "red" }], [0, { type: "jpeg", transparent: true }]]) {
    await assert.rejects(pool.renderPage(page, opts), { code: "invalid-argument" });
  }
  await assert.rejects(async () => { for await (const r of pool.render([0, "1"])) void r; }, { code: "invalid-argument" });
  assert.deepEqual((await pool.renderPage(1)).width, 100);
});

test("RenderPool.open checks its options and rejects as Pdf.open throws", async () => {
  await assert.rejects(RenderPool.open(new Uint8Array([1, 2, 3]), { workers: 2 }), (e) => e instanceof QuireError);
  const locked = Pdf.open(manyPages(2));
  const enc = locked.save({ encrypt: { userPassword: "p" } });
  locked.free();
  await assert.rejects(RenderPool.open(enc, { workers: 2 }), { code: "password" });
  await assert.rejects(RenderPool.open(enc, { workers: 0 }), { code: "password" });
  await using ok = await RenderPool.open(enc, { workers: 2, password: "p" });
  assert.equal(ok.pageCount, 2);
  for (const opts of [{ workers: -1 }, { workers: 1.5 }, { threads: 2 }, { fonts: { cursive: new Uint8Array(4) } }, { codecs: 3 }, { cidMaps: "x" }]) {
    await assert.rejects(RenderPool.open(enc, opts), { code: "invalid-argument" });
  }
});

test("RenderPool: aborting drops waiting pages; leaving the loop too", async () => {
  const bytes = manyPages(7);
  await using pool = await RenderPool.open(bytes, { workers: 1 });
  const before = new AbortController();
  before.abort();
  await assert.rejects(pool.renderPage(0, { signal: before.signal }), { name: "AbortError" });

  const ac = new AbortController();
  const pending = [0, 1, 2, 3].map((p) => pool.renderPage(p, { signal: ac.signal }));
  ac.abort();
  const settled = await Promise.allSettled(pending);
  // The first may already be with the worker; the rest were waiting.
  for (const s of settled.slice(1)) assert.equal(s.status, "rejected");

  const loop = new AbortController();
  const got = [];
  await assert.rejects(async () => {
    for await (const r of pool.render([0, 1, 2, 3, 4, 5, 6], { signal: loop.signal })) { got.push(r.page); loop.abort(); }
  }, { name: "AbortError" });
  assert.equal(got.length, 1);

  for await (const r of pool.render([0, 1, 2, 3, 4, 5, 6])) { void r; break; }
  // Still usable after both.
  assert.equal((await pool.renderPage(6)).height, 120);
});

test("RenderPool.close ends the workers; waiting and later pages reject", async () => {
  const pool = await RenderPool.open(manyPages(5), { workers: 1 });
  const pending = [0, 1, 2, 3, 4].map((p) => pool.renderPage(p));
  await pool.close();
  for (const s of await Promise.allSettled(pending)) {
    assert.equal(s.status, "rejected");
    assert.equal(s.reason.code, "freed");
  }
  await assert.rejects(pool.renderPage(0), { code: "freed" });
  await pool.close();
  assert.equal(pool.workers, 0);
});

function corpusTrueType() {
  const b = corpus("fonts-truetype-simple.pdf");
  for (let i = b.indexOf("stream"); i >= 0; i = b.indexOf("stream", i + 6)) {
    let at = i + 6;
    if (b[at] === 13) at++;
    if (b[at] !== 10) continue;
    const end = b.indexOf("endstream", at);
    try {
      const data = inflateSync(b.subarray(at + 1, end));
      if (data[0] === 0 && data[1] === 1 && data[2] === 0 && data[3] === 0) return new Uint8Array(data);
    } catch { /* not Flate */ }
  }
  throw new Error("no TrueType program in the corpus file");
}

test("RenderPool workers register the fonts and codecs they are given", async () => {
  const text = buildPdf([
    "<</Type /Catalog /Pages 2 0 R>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1>>",
    "<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 50] /Contents 4 0 R /Resources <</Font <</H 5 0 R>>>>>>",
    "<</Length 30>>\nstream\nBT /H 30 Tf 5 15 Td (Hi) Tj ET\nendstream",
    "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica>>",
  ]);
  const ink = (p) => { let n = 0; for (let i = 0; i < p.data.length; i += 4) if (p.data[i] < 128) n++; return n; };
  { using pdf = Pdf.open(text); assert.equal(ink(pdf.renderPage(0)), 0, "no fonts on this thread"); }
  { await using pool = await RenderPool.open(text, { workers: 2 }); assert.equal(ink(await pool.renderPage(0)), 0); }
  { await using pool = await RenderPool.open(text, { workers: 2, fonts: { sans: corpusTrueType() } }); assert.ok(ink(await pool.renderPage(0)) > 50); }

  // An 8 × 2 JBIG2 page, black at x 0–3 (as in binding.test.mjs).
  const jbig2 = "000000003000010000001300000008000000020000000000000000000000" +
    "00000001260001000000150000000800000002000000000000000000" +
    "0126afc0" + "0000000231000100000000>";
  const image = buildPdf([
    "<</Type /Catalog /Pages 2 0 R>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1>>",
    "<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 50] /Contents 4 0 R /Resources <</XObject <</Im 5 0 R>>>>>>",
    "<</Length 27>>\nstream\nq 100 0 0 50 0 0 cm /Im Do Q\nendstream",
    `<</Type /XObject /Subtype /Image /Width 8 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 1 /Filter [/AHx /JBIG2Decode] /Length ${jbig2.length}>>\nstream\n${jbig2}\nendstream`,
  ]);
  const left = (p) => p.data[(25 * 100 + 20) * 4];
  { await using pool = await RenderPool.open(image, { workers: 1 }); assert.equal(left(await pool.renderPage(0)), 255); }
  { await using pool = await RenderPool.open(image, { workers: 1, codecs: codecsUrl }); assert.equal(left(await pool.renderPage(0)), 0); }
  // On this thread, they are registered on it.
  { await using pool = await RenderPool.open(image, { workers: 0, codecs: new URL(codecsUrl) }); assert.equal(left(await pool.renderPage(0)), 0); }
});
