// Node tests for the D17 JS API, run against the built package (scripts/build-wasm.sh).
import { test } from "node:test";
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import init, { Pdf, Drawing, QuireError, merge, compress, compressAsync, compressToTarget, compressToTargetAsync, targetLadder, registerFont, registerFonts, clearFonts, fontSlots,
  registerCidMap, registerCidMaps, clearCidMaps, registerCodecs, clearCodecs } from "../pkg/node.js";
import { loadCodecs } from "../../codecs/pkg/node.js";

const corpus = (name) => readFileSync(new URL(`../../../tests/corpus/generated/${name}`, import.meta.url));
const valid = ["classic.pdf", "objstm.pdf", "incremental.pdf", "linearized.pdf", "junk-before-header.pdf"];
const damaged = ["bad-startxref.pdf", "no-xref.pdf", "objstm-bad-startxref.pdf", "truncated-xref.pdf"];

const throwsCode = (fn, code) =>
  assert.throws(fn, (e) => e instanceof QuireError && e.code === code, `expected QuireError ${code}`);

test("init is a no-op in Node", async () => { await init(); });

test("open, pageCount, save round-trip for every valid file", () => {
  for (const name of [...valid, ...damaged]) {
    using pdf = Pdf.open(corpus(name));
    const n = pdf.pageCount;
    assert.ok(n > 0, name);
    for (const xref of ["stream", "classic"]) {
      const out = pdf.save({ xref });
      assert.ok(out instanceof Uint8Array);
      using again = Pdf.open(out, { strict: true });
      assert.equal(again.pageCount, n, `${name} ${xref}`);
    }
  }
});

test("ArrayBuffer input; caller buffer untouched", () => {
  const bytes = corpus("classic.pdf");
  const copy = Uint8Array.from(bytes);
  using pdf = Pdf.open(bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength));
  pdf.save();
  assert.deepEqual(new Uint8Array(bytes), copy);
});

test("save({ encrypt }): both methods, both passwords, permissions, fresh keys each save (D118)", () => {
  using pdf = Pdf.open(corpus("objstm.pdf"));
  const n = pdf.pageCount;
  const text = pdf.pageText(0);
  for (const method of [undefined, "aes-256", "aes-128"]) {
    for (const xref of ["stream", "classic"]) {
      const encrypt = { userPassword: "u", ownerPassword: "o", permissions: { print: false, copy: false } };
      if (method) encrypt.method = method;
      const out = pdf.save({ xref, encrypt });
      throwsCode(() => Pdf.open(out), "password");
      throwsCode(() => Pdf.open(out, { password: "nope" }), "password");
      for (const password of ["u", "o"]) {
        using back = Pdf.open(out, { password, strict: true });
        assert.equal(back.pageCount, n);
        assert.equal(back.pageText(0), text, `${method} ${xref} ${password}`);
      }
    }
  }
  // Fresh random bytes on every save.
  const a = pdf.save({ encrypt: { userPassword: "u" } });
  const b = pdf.save({ encrypt: { userPassword: "u" } });
  assert.notDeepEqual(a, b);
  // An empty user password opens without a prompt; the owner password still works.
  const open = pdf.save({ encrypt: { ownerPassword: "o", permissions: { modify: false } } });
  using noPrompt = Pdf.open(open);
  assert.equal(noPrompt.pageCount, n);
  // Unicode passwords with AES-256; AES-128 needs Latin-1.
  using uni = Pdf.open(pdf.save({ encrypt: { userPassword: "café 日本" } }), { password: "café 日本" });
  throwsCode(() => pdf.save({ encrypt: { userPassword: "日本", method: "aes-128" } }), "invalid-argument");
  // Bad options.
  for (const encrypt of [5, { userPassword: 5 }, { method: "rc4" }, { permissions: { fly: true } }, { permissions: { print: "no" } }, { foo: 1 }]) {
    throwsCode(() => pdf.save({ encrypt }), "invalid-argument");
  }
  throwsCode(() => pdf.save({ incremental: true, encrypt: {} }), "invalid-argument");
});

test("encrypt through saveTo, saveAsync and the one-shot merge", async () => {
  using pdf = Pdf.open(corpus("classic.pdf"));
  const chunks = [];
  pdf.saveTo({ write(c) { chunks.push(Uint8Array.from(c)); } }, { encrypt: { userPassword: "s" } });
  using viaSink = Pdf.open(Buffer.concat(chunks), { password: "s" });
  using viaAsync = Pdf.open(await pdf.saveAsync({ images: true, workers: 1, encrypt: { userPassword: "a" } }), { password: "a" });
  const { bytes } = merge([corpus("classic.pdf"), corpus("objstm.pdf")], { encrypt: { userPassword: "m", method: "aes-128" } });
  using merged = Pdf.open(bytes, { password: "m" });
  using second = Pdf.open(corpus("objstm.pdf"));
  assert.equal(merged.pageCount, viaSink.pageCount + second.pageCount);
  assert.equal(viaAsync.pageCount, viaSink.pageCount);
});

test("insertBlankPage and insertPages (D119)", () => {
  using pdf = Pdf.open(corpus("classic.pdf"));
  using src = Pdf.open(corpus("fonts-truetype-simple.pdf"));
  const n = pdf.pageCount;
  const text = (p) => Array.from({ length: p.pageCount }, (_, i) => p.pageText(i));
  const before = text(pdf);
  const from = text(src);
  pdf.insertBlankPage(1, { width: 300, height: 400 });
  pdf.insertBlankPage(n + 2);
  assert.equal(pdf.pageCount, n + 2);
  assert.deepEqual(pdf.pageInfo(0).width, 300);
  assert.equal(pdf.pageInfo(n + 1).width, pdf.pageInfo(n).width);
  // Source pages 2 then 1, after the first blank page.
  pdf.insertPages(2, src, [2, 1]);
  // Duplicate this document's (new) page 2 at the end.
  pdf.insertPages(pdf.pageCount + 1, pdf, "2");
  const got = text(pdf);
  assert.deepEqual(got, ["", from[1], from[0], ...before, "", from[1]]);
  using back = Pdf.open(pdf.save(), { strict: true });
  assert.deepEqual(text(back), got);
  using inc = Pdf.open(pdf.save({ incremental: true }), { strict: true });
  assert.deepEqual(text(inc), got);
  // All of a source by default.
  using all = Pdf.open(corpus("classic.pdf"));
  all.insertPages(1, src);
  assert.equal(all.pageCount, n + src.pageCount);
  // Bad arguments.
  for (const at of [0, n + 100, 1.5, "1"]) throwsCode(() => all.insertBlankPage(at), "invalid-argument");
  throwsCode(() => all.insertBlankPage(1, { width: 100 }), "invalid-argument");
  throwsCode(() => all.insertBlankPage(1, { width: 1, height: 100 }), "invalid-argument");
  throwsCode(() => all.insertBlankPage(1, { size: 1 }), "invalid-argument");
  throwsCode(() => all.insertPages(1, corpus("classic.pdf")), "invalid-argument");
  throwsCode(() => all.insertPages(1, src, [99]), "invalid-argument");
});

test("setPageBox, resizePages and Pdf.impose (D121)", () => {
  using pdf = Pdf.open(corpus("fonts-truetype-simple.pdf"));
  const n = pdf.pageCount;
  const { width: w, height: h } = pdf.pageInfo(0);
  const text0 = pdf.pageText(0);
  pdf.setPageBox("1", "crop", [10, 10, w - 10, h - 10]);
  assert.equal(pdf.pageInfo(0).width, w - 20);
  pdf.setPageBox([1], "crop", null);
  assert.equal(pdf.pageInfo(0).width, w);
  pdf.resizePages("1", { scale: 0.5 });
  assert.equal(pdf.pageInfo(0).width, w / 2);
  pdf.resizePages([1], { width: 300, height: 300 });
  assert.equal(pdf.pageInfo(0).width, 300);
  assert.equal(pdf.pageText(0), text0);
  using sheets = Pdf.impose(pdf, { cols: 2, rows: 1 });
  assert.equal(sheets.pageCount, Math.ceil(n / 2));
  using a4 = Pdf.impose(pdf, { cols: 2, rows: 2, width: 595, height: 842, margin: 20, gap: 10, pages: [1] });
  assert.equal(a4.pageCount, 1);
  assert.equal(a4.pageInfo(0).width, 595);
  using back = Pdf.open(sheets.save(), { strict: true });
  assert.equal(back.pageCount, sheets.pageCount);
  // Bad arguments.
  throwsCode(() => pdf.setPageBox("1", "page", null), "invalid-argument");
  throwsCode(() => pdf.setPageBox("1", "media", null), "invalid-argument");
  throwsCode(() => pdf.setPageBox("1", "crop", [1, 2, 3]), "invalid-argument");
  throwsCode(() => pdf.resizePages("1", { scale: 0 }), "invalid-argument");
  throwsCode(() => pdf.resizePages("1", { width: 100 }), "invalid-argument");
  throwsCode(() => pdf.resizePages("1", { width: 100, height: 100, scale: 2 }), "invalid-argument");
  throwsCode(() => Pdf.impose(pdf, { cols: 0 }), "invalid-argument");
  throwsCode(() => Pdf.impose(pdf, { width: 100 }), "invalid-argument");
  throwsCode(() => Pdf.impose(corpus("classic.pdf")), "invalid-argument");
});

test("damaged files open with a recovery warning, and fail in strict mode", () => {
  for (const name of damaged) {
    using pdf = Pdf.open(corpus(name));
    assert.ok(pdf.warnings.length > 0, name);
    for (const w of pdf.warnings) assert.equal(typeof w.code, "string");
    assert.throws(() => Pdf.open(corpus(name), { strict: true }), QuireError, name);
  }
  using p = Pdf.open(corpus("no-xref.pdf"));
  assert.ok(p.warnings.some((w) => w.code === "xref-reconstructed"));
});

test("encrypted files: passwords, wrong password, saved unencrypted", () => {
  using plain = Pdf.open(corpus("classic.pdf"));
  for (const name of ["encrypted-rc4-40.pdf", "encrypted-rc4-128.pdf", "encrypted-aes128.pdf", "encrypted-aes256-r5.pdf", "encrypted-aes256-objstm.pdf"]) {
    throwsCode(() => Pdf.open(corpus(name)), "password");
    throwsCode(() => Pdf.open(corpus(name), { password: "nope" }), "password");
    for (const password of ["user", "owner"]) {
      using p = Pdf.open(corpus(name), { password });
      assert.ok(p.warnings.some((w) => w.code === "decrypted"), name);
      using back = Pdf.open(p.save(), { strict: true });
      assert.ok(back.pageCount >= 1, name);
    }
  }
  using empty = Pdf.open(corpus("encrypted-aes256.pdf"));
  assert.equal(empty.pageCount, plain.pageCount);
  assert.throws(() => Pdf.open(corpus("classic.pdf"), { password: 5 }), (e) => e.code === "invalid-argument");
});

test("Pdf.merge: new handle, inputs untouched, page selections", () => {
  using a = Pdf.open(corpus("classic.pdf"));
  using b = Pdf.open(corpus("objstm.pdf"));
  const na = a.pageCount, nb = b.pageCount;
  using all = Pdf.merge([a, b]);
  assert.equal(all.pageCount, na + nb);
  assert.equal(a.pageCount, na);
  using sel = Pdf.merge([{ pdf: a, pages: "1" }, { pdf: b, pages: [1, 1] }]);
  assert.equal(sel.pageCount, 3);
  using again = Pdf.open(sel.save(), { strict: true });
  assert.equal(again.pageCount, 3);
  throwsCode(() => Pdf.merge([{ pdf: a, pages: [0] }]), "invalid-argument");
  throwsCode(() => Pdf.merge([{ pdf: a, pages: `${na + 1}` }]), "invalid-argument");
});

test("merged handle carries input warnings", () => {
  using d = Pdf.open(corpus("no-xref.pdf"));
  using c = Pdf.open(corpus("classic.pdf"));
  using m = Pdf.merge([c, d]);
  assert.ok(m.warnings.some((w) => w.code === "xref-reconstructed"));
});

test("one-shot merge", () => {
  const { bytes, warnings } = merge([corpus("classic.pdf"), { data: corpus("objstm.pdf"), pages: "1" }], { xref: "classic" });
  assert.ok(Array.isArray(warnings));
  using out = Pdf.open(bytes, { strict: true });
  using a = Pdf.open(corpus("classic.pdf"));
  assert.equal(out.pageCount, a.pageCount + 1);
  throwsCode(() => merge([corpus("encrypted-aes128.pdf")]), "password");
  merge([{ data: corpus("encrypted-aes128.pdf"), password: "user" }]);
});

/** Minimal classic-xref PDF; object i+1 = bodies[i], object 1 the catalog. */
const build = (bodies) => {
  let out = "%PDF-1.4\n";
  const offsets = bodies.map((b, i) => { const at = out.length; out += `${i + 1} 0 obj\n${b}\nendobj\n`; return at; });
  const xref = out.length;
  out += `xref\n0 ${bodies.length + 1}\n0000000000 65535 f \n`;
  for (const o of offsets) out += `${String(o).padStart(10, "0")} 00000 n \n`;
  out += `trailer\n<</Size ${bodies.length + 1} /Root 1 0 R>>\nstartxref\n${xref}\n%%EOF\n`;
  return new TextEncoder().encode(out);
};

test("merge keeps outlines and named destinations (D24)", () => {
  const nav = build([
    "<</Type /Catalog /Pages 2 0 R /Outlines 5 0 R /Dests <</two [4 0 R /Fit]>>>>",
    "<</Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 10 10]>>",
    "<</Type /Page /Parent 2 0 R /Annots [8 0 R]>>",
    "<</Type /Page /Parent 2 0 R>>",
    "<</Type /Outlines /First 6 0 R /Last 7 0 R /Count 2>>",
    "<</Title (One) /Parent 5 0 R /Next 7 0 R /Dest [3 0 R /Fit]>>",
    "<</Title (Two) /Parent 5 0 R /Prev 6 0 R /Dest /two>>",
    "<</Type /Annot /Subtype /Link /Rect [0 0 1 1] /Dest /two>>",
  ]);
  const text = (b) => new TextDecoder("latin1").decode(b);
  const whole = merge([nav], { xref: "classic" });
  assert.match(text(whole.bytes), /\/Outlines/);
  assert.match(text(whole.bytes), /\(Two\)/);
  assert.match(text(whole.bytes), /\/Dests/);
  assert.ok(!whole.warnings.some((w) => w.code === "dropped-outlines" || w.code === "dropped-links"));
  const first = merge([{ data: nav, pages: "1" }], { xref: "classic" });
  assert.match(text(first.bytes), /\(One\)/);
  assert.doesNotMatch(text(first.bytes), /\(Two\)/);
  const codes = first.warnings.map((w) => w.code);
  assert.ok(codes.includes("dropped-outlines") && codes.includes("dropped-links"), codes.join());
  using back = Pdf.open(first.bytes, { strict: true });
  assert.equal(back.pageCount, 1);
});

test("freed handle throws `freed`", () => {
  const pdf = Pdf.open(corpus("classic.pdf"));
  pdf.free();
  pdf.free(); // idempotent
  throwsCode(() => pdf.pageCount, "freed");
  throwsCode(() => pdf.save(), "freed");
  throwsCode(() => Pdf.merge([pdf]), "freed");
});

test("options are validated", () => {
  const bytes = corpus("classic.pdf");
  throwsCode(() => Pdf.open(bytes, { strct: true }), "invalid-argument");
  throwsCode(() => Pdf.open(bytes, { limits: { maxObject: 1 } }), "invalid-argument");
  throwsCode(() => Pdf.open(bytes, { limits: { maxObjects: -1 } }), "invalid-argument");
  throwsCode(() => Pdf.open("nope"), "invalid-argument");
  using p = Pdf.open(bytes);
  throwsCode(() => p.save({ xref: "table" }), "invalid-argument");
  throwsCode(() => merge([bytes], { bogus: 1 }), "invalid-argument");
});

test("limits are applied", () => {
  const bytes = corpus("classic.pdf");
  throwsCode(() => Pdf.open(bytes, { limits: { maxFileSize: 10 } }), "limit:file-size");
});

test("errors carry context fields when known", () => {
  try { Pdf.open(new TextEncoder().encode("not a pdf")); assert.fail("should throw"); }
  catch (e) { assert.ok(e instanceof QuireError); assert.equal(typeof e.message, "string"); }
});

test("compress: save option and one-shot, valid and never larger", () => {
  for (const name of [...valid, ...damaged]) {
    using pdf = Pdf.open(corpus(name));
    const plain = pdf.save();
    for (const xref of ["stream", "classic"]) {
      const out = pdf.save({ xref, compress: true });
      using again = Pdf.open(out, { strict: true });
      assert.equal(again.pageCount, pdf.pageCount, `${name} ${xref}`);
    }
    assert.ok(pdf.save({ compress: true }).length <= plain.length, name);
    const one = compress(corpus(name));
    assert.deepEqual(one.bytes, pdf.save({ compress: true }));
    assert.ok(Array.isArray(one.warnings));
  }
  const enc = compress(corpus("encrypted-aes128.pdf"), { password: "user" });
  assert.ok(enc.warnings.some((w) => w.code === "decrypted"));
  using pdf = Pdf.open(corpus("classic.pdf"));
  throwsCode(() => pdf.save({ compress: "yes" }), "invalid-argument");
  throwsCode(() => compress(corpus("classic.pdf"), { compress: false }), "invalid-argument");
  // Levels (D92): true is level 6; 1 and 9 are valid, others aren't.
  assert.deepEqual(pdf.save({ compress: { level: 6 } }), pdf.save({ compress: true }));
  assert.deepEqual(pdf.save({ compress: {} }), pdf.save({ compress: true }));
  assert.deepEqual(compress(corpus("classic.pdf"), { level: 9 }).bytes, pdf.save({ compress: { level: 9 } }));
  for (const level of [1, 9]) Pdf.open(pdf.save({ compress: { level } }), { strict: true }).free();
  for (const level of [0, 10, 2.5, "9"]) throwsCode(() => pdf.save({ compress: { level } }), "invalid-argument");
  throwsCode(() => pdf.save({ compress: { lvl: 9 } }), "invalid-argument");
  throwsCode(() => compress(corpus("classic.pdf"), { level: 0 }), "invalid-argument");
  // recompressFlate: false keeps Flate streams (D93): never smaller than with it.
  const kept = pdf.save({ compress: { recompressFlate: false } });
  Pdf.open(kept, { strict: true }).free();
  assert.ok(pdf.save({ compress: true }).length <= kept.length);
  assert.deepEqual(compress(corpus("classic.pdf"), { recompressFlate: false }).bytes, kept);
  throwsCode(() => pdf.save({ compress: { recompressFlate: "no" } }), "invalid-argument");
  const m = merge([corpus("classic.pdf"), corpus("objstm.pdf")], { compress: true });
  assert.ok(m.bytes.length <= merge([corpus("classic.pdf"), corpus("objstm.pdf")]).bytes.length);
});

test("images: lossy recompression shrinks image pages and validates options", () => {
  const bytes = corpus("image.pdf");
  using pdf = Pdf.open(bytes);
  const lossless = pdf.save({ compress: true });
  const lossy = pdf.save({ compress: true, images: true });
  assert.ok(lossy.length < lossless.length / 3, `${lossy.length} vs ${lossless.length}`);
  using again = Pdf.open(lossy, { strict: true });
  assert.equal(again.pageCount, 1);
  // Keeping pixel size still re-encodes as JPEG; a lower quality is smaller.
  const keep = pdf.save({ images: { maxDpi: null } });
  const low = pdf.save({ images: { maxDpi: null, quality: 30 } });
  assert.ok(low.length < keep.length && keep.length < lossless.length);
  // One-shot compress and merge accept images.
  assert.deepEqual(compress(bytes, { images: true }).bytes, lossy);
  assert.ok(merge([bytes], { images: { quality: 50 } }).bytes.length < lossless.length);
  // Files without suitable images are unchanged by the option.
  using text = Pdf.open(corpus("classic.pdf"));
  assert.deepEqual(text.save({ images: true }), text.save());
  for (const bad of [{ images: "yes" }, { images: { quality: 0 } }, { images: { quality: 101 } },
    { images: { maxDpi: 0 } }, { images: { maxDpi: 1.5 } }, { images: { dpi: 72 } }]) {
    throwsCode(() => pdf.save(bad), "invalid-argument");
  }
});

test("images.grayscale converts colour images to gray (D134)", async () => {
  const bytes = corpus("image.pdf");
  using pdf = Pdf.open(bytes);
  const latin = (b) => Buffer.from(b).toString("latin1");
  assert.match(latin(pdf.save({ images: true })), /\/ColorSpace\s*\/DeviceRGB/);
  const gray = pdf.save({ images: { grayscale: true } });
  assert.match(latin(gray), /\/ColorSpace\s*\/DeviceGray/);
  assert.doesNotMatch(latin(gray), /DeviceRGB/);
  using again = Pdf.open(gray, { strict: true });
  assert.equal(again.pageCount, 1);
  // Gray and colour renders agree on brightness, and gray has no colour.
  const px = again.renderPage(0, { scale: 0.5 }).data;
  for (let i = 0; i < px.length; i += 4) assert.ok(px[i] === px[i + 1] && px[i + 1] === px[i + 2], `pixel ${i / 4}`);
  // Smaller than the colour version; one-shot compress, and workers, agree.
  const opts = { compress: true, images: { grayscale: true } };
  assert.ok(pdf.save(opts).length < pdf.save({ compress: true, images: true }).length);
  assert.deepEqual(compress(bytes, { images: { grayscale: true } }).bytes, pdf.save({ images: { grayscale: true } }));
  assert.deepEqual(await pdf.saveAsync({ ...opts, workers: 2 }), pdf.save(opts));
  // Off by default, and validated.
  assert.deepEqual(pdf.save({ images: { grayscale: false } }), pdf.save({ images: true }));
  throwsCode(() => pdf.save({ images: { grayscale: "yes" } }), "invalid-argument");
});


import { deflateSync, inflateSync } from "node:zlib";
import { imagesToPdf, imageInfo } from "../pkg/node.js";

function crc32(buf) {
  let c, crc = 0xffffffff;
  for (const b of buf) {
    c = (crc ^ b) & 0xff;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    crc = (crc >>> 8) ^ c;
  }
  return (crc ^ 0xffffffff) >>> 0;
}

/** w × h 8-bit RGB PNG, filter 0. */
function png(w, h) {
  const chunk = (type, body) => {
    const out = Buffer.alloc(12 + body.length);
    out.writeUInt32BE(body.length, 0);
    out.write(type, 4, "latin1");
    body.copy(out, 8);
    out.writeUInt32BE(crc32(out.subarray(4, 8 + body.length)), 8 + body.length);
    return out;
  };
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(w, 0); ihdr.writeUInt32BE(h, 4); ihdr[8] = 8; ihdr[9] = 2;
  const raw = Buffer.alloc(h * (1 + 3 * w));
  for (let i = 0; i < raw.length; i++) raw[i] = i % (1 + 3 * w) === 0 ? 0 : (i * 7) & 255;
  return new Uint8Array(Buffer.concat([
    Buffer.from("\x89PNG\r\n\x1a\n", "latin1"), chunk("IHDR", ihdr), chunk("IDAT", deflateSync(raw)), chunk("IEND", Buffer.alloc(0)),
  ]));
}

test("images to PDF (D27): handle, one-shot and options", () => {
  using pdf = Pdf.fromImages([png(4, 3), png(2, 2).buffer], { pageSize: "a4", margin: 10 });
  assert.equal(pdf.pageCount, 2);
  const again = Pdf.open(pdf.save());
  assert.equal(again.pageCount, 2);
  again.free();
  const { bytes, warnings } = imagesToPdf([png(3, 3)], { compress: true, dpi: 300 });
  assert.equal(Pdf.open(bytes).pageCount, 1);
  assert.deepEqual(warnings, []);
  assert.throws(() => Pdf.fromImages([]), { code: "invalid-argument" });
  assert.throws(() => Pdf.fromImages([png(1, 1)], { pageSize: "b9" }), { code: "invalid-argument" });
  assert.throws(() => Pdf.fromImages([png(1, 1)], { colour: 1 }), { code: "invalid-argument" });
  assert.throws(() => Pdf.fromImages([new Uint8Array([1, 2, 3])]), { code: "unsupported" });
});

function buildPdf(bodies) {
  let out = "%PDF-1.7\n";
  const offs = [];
  bodies.forEach((b, i) => { offs.push(out.length); out += `${i + 1} 0 obj\n${b}\nendobj\n`; });
  const x = out.length;
  out += `xref\n0 ${bodies.length + 1}\n0000000000 65535 f \n` + offs.map((o) => `${String(o).padStart(10, "0")} 00000 n \n`).join("");
  out += `trailer\n<</Size ${bodies.length + 1} /Root 1 0 R>>\nstartxref\n${x}\n%%EOF\n`;
  return new TextEncoder().encode(out);
}

test("grayscaleContent turns vector colours gray; grayscale does images too (D146)", async () => {
  const content = "1 0 0 rg 0 0 50 50 re f 0 0 1 RG 4 w 60 10 30 30 re S /DeviceCMYK cs 0 1 1 0 sc 0 60 40 40 re f";
  const bytes = buildPdf([
    "<</Type /Catalog /Pages 2 0 R>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100]>>",
    "<</Type /Page /Parent 2 0 R /Contents 4 0 R>>",
    `<</Length ${content.length}>>\nstream\n${content}\nendstream`,
  ]);
  using pdf = Pdf.open(bytes);
  const colourful = (px) => {
    let n = 0;
    for (let i = 0; i < px.length; i += 4) if (Math.max(px[i], px[i + 1], px[i + 2]) - Math.min(px[i], px[i + 1], px[i + 2]) > 1) n++;
    return n;
  };
  assert.ok(colourful(pdf.renderPage(0).data) > 1000);
  const gray = pdf.save({ grayscaleContent: true });
  using again = Pdf.open(gray, { strict: true });
  assert.equal(colourful(again.renderPage(0).data), 0);
  // One-shot compress agrees; with compress and clean too.
  assert.deepEqual(compress(bytes, { grayscaleContent: true }).bytes, pdf.save({ compress: true, grayscaleContent: true }));
  using cleaned = Pdf.open(pdf.save({ compress: true, clean: true, trimVectors: true, grayscaleContent: true }), { strict: true });
  assert.equal(colourful(cleaned.renderPage(0).data), 0);
  // grayscale is grayscaleContent plus images.grayscale.
  const img = corpus("image.pdf");
  using photo = Pdf.open(img);
  assert.deepEqual(photo.save({ grayscale: true }), photo.save({ grayscaleContent: true, images: { grayscale: true } }));
  assert.deepEqual(
    photo.save({ grayscale: true, images: { quality: 50 } }),
    photo.save({ grayscaleContent: true, images: { quality: 50, grayscale: true } }),
  );
  assert.deepEqual(await photo.saveAsync({ grayscale: true, workers: 2 }), photo.save({ grayscale: true }));
  // Off by default, validated, and not incremental.
  assert.deepEqual(pdf.save({ grayscaleContent: false }), pdf.save());
  throwsCode(() => pdf.save({ grayscaleContent: 1 }), "invalid-argument");
  throwsCode(() => pdf.save({ grayscale: "yes" }), "invalid-argument");
  throwsCode(() => pdf.save({ grayscale: true, images: { grayscale: false } }), "invalid-argument");
  throwsCode(() => pdf.save({ grayscaleContent: true, incremental: true }), "invalid-argument");
});

test("metadata: read, set, round trip (D54)", () => {
  using pdf = Pdf.open(buildPdf([
    "<</Type /Catalog /Pages 2 0 R>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 300]>>",
    "<</Type /Page /Parent 2 0 R>>",
  ]));
  assert.deepEqual(pdf.metadata, {});
  pdf.metadata = { title: "Café 日本", author: "Ada", creationDate: new Date("2024-05-01T10:20:30Z") };
  using back = Pdf.open(pdf.save());
  assert.deepEqual(back.metadata, { title: "Café 日本", author: "Ada", creationDate: "2024-05-01T10:20:30Z" });
  back.metadata = { ...back.metadata, title: undefined, modDate: "2024-06-01T00:00:00+02:00" };
  assert.deepEqual(back.metadata, { author: "Ada", creationDate: "2024-05-01T10:20:30Z", modDate: "2024-06-01T00:00:00+02:00" });
  assert.throws(() => { back.metadata = { modDate: "soon" }; }, { code: "invalid-argument" });
  assert.throws(() => { back.metadata = { colour: "red" }; }, { code: "invalid-argument" });
  assert.throws(() => { back.metadata = { title: 3 }; }, { code: "invalid-argument" });
});

test("outline: read, edit, round trip (D60)", () => {
  using pdf = Pdf.open(buildPdf([
    "<</Type /Catalog /Pages 2 0 R /Outlines 6 0 R>>",
    "<</Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 /MediaBox [0 0 300 300]>>",
    "<</Type /Page /Parent 2 0 R>>",
    "<</Type /Page /Parent 2 0 R>>",
    "<</Type /Page /Parent 2 0 R>>",
    "<</Type /Outlines /First 7 0 R /Last 9 0 R /Count 3>>",
    "<</Title (One) /Parent 6 0 R /Next 9 0 R /First 8 0 R /Last 8 0 R /Count 1 /Dest [3 0 R /XYZ 0 300 null] /F 2 /C [1 0 0]>>",
    "<</Title (Next) /Parent 7 0 R /A <</S /Named /N /NextPage>>>>",
    "<</Title (Web) /Parent 6 0 R /Prev 7 0 R /A <</S /URI /URI (https://example.com/)>>>>",
  ]));
  const o = pdf.outline;
  assert.deepEqual(o, [
    { id: 7, title: "One", page: 0, view: { type: "XYZ", left: 0, top: 300, zoom: null }, open: true, bold: true, italic: false, color: [1, 0, 0],
      children: [{ id: 8, title: "Next", other: true, open: false, bold: false, italic: false, children: [] }] },
    { id: 9, title: "Web", uri: "https://example.com/", open: false, bold: false, italic: false, children: [] },
  ]);
  pdf.outline = o; // unchanged: no edit
  // Retitle, move the named-action item to the top, add a new item.
  const [one, web] = o;
  const next = one.children.pop();
  one.title = "Chapter 1 — 日本";
  pdf.outline = [one, next, web, { title: "Appendix", page: 2, view: { type: "FitH", top: 100 }, italic: true,
    children: [{ title: "Leaf", page: 1 }] }];
  using back = Pdf.open(pdf.save({ xref: "classic" }));
  const strip = (items) => items.map(({ id, children, ...rest }) => ({ ...rest, children: strip(children) }));
  assert.deepEqual(strip(back.outline), [
    { title: "Chapter 1 — 日本", page: 0, view: { type: "XYZ", left: 0, top: 300, zoom: null }, open: false, bold: true, italic: false, color: [1, 0, 0], children: [] },
    { title: "Next", other: true, open: false, bold: false, italic: false, children: [] },
    { title: "Web", uri: "https://example.com/", open: false, bold: false, italic: false, children: [] },
    { title: "Appendix", page: 2, view: { type: "FitH", top: 100 }, open: false, bold: false, italic: true, children: [
      { title: "Leaf", page: 1, view: { type: "Fit" }, open: false, bold: false, italic: false, children: [] }] },
  ]);
  back.outline = [];
  assert.deepEqual(back.outline, []);

  throwsCode(() => { pdf.outline = [{ title: "x", page: 3 }]; }, "invalid-argument");
  throwsCode(() => { pdf.outline = [{ title: "x", other: true }]; }, "invalid-argument");
  throwsCode(() => { pdf.outline = [{ title: "x", page: 0, uri: "a" }]; }, "invalid-argument");
  throwsCode(() => { pdf.outline = [{ title: "x", page: 0, view: { type: "Zoom" } }]; }, "invalid-argument");
  throwsCode(() => { pdf.outline = [{ title: "x", page: 0, view: { type: "FitR", left: 0 } }]; }, "invalid-argument");
  throwsCode(() => { pdf.outline = [{ title: "x", colour: [1, 0, 0] }]; }, "invalid-argument");
  throwsCode(() => { pdf.outline = [{ title: 1 }]; }, "invalid-argument");
  throwsCode(() => { pdf.outline = [{ title: "x", id: 3 }]; }, "invalid-argument");
  throwsCode(() => { pdf.outline = "x"; }, "invalid-argument");
});

test("links: list, add, delete, named destinations (#130)", () => {
  using pdf = Pdf.open(buildPdf([
    "<</Type /Catalog /Pages 2 0 R /Names <</Dests <</Names [(intro) [4 0 R /FitH 250]]>>>>>>",
    "<</Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 300 300]>>",
    "<</Type /Page /Parent 2 0 R /Annots [5 0 R 6 0 R 7 0 R]>>",
    "<</Type /Page /Parent 2 0 R>>",
    "<</Type /Annot /Subtype /Link /Rect [20 10 0 0] /A <</S /URI /URI (https://example.com/)>>>>",
    "<</Type /Annot /Subtype /Link /Rect [0 0 5 5] /Dest (intro)>>",
    "<</Type /Annot /Subtype /Text /Rect [0 0 5 5]>>",
  ]));
  assert.deepEqual(pdf.links(0), [
    { id: 5, rect: [0, 0, 20, 10], uri: "https://example.com/" },
    { id: 6, rect: [0, 0, 5, 5], page: 1, view: { type: "FitH", top: 250 } },
  ]);
  assert.deepEqual(pdf.links(1), []);
  assert.deepEqual(pdf.destination("intro"), { page: 1, view: { type: "FitH", top: 250 } });
  assert.equal(pdf.destination("nope"), null);

  const a = pdf.addLink(1, { rect: [10, 10, 60, 30], page: 0, view: { type: "XYZ", left: 0, top: 300 } });
  const b = pdf.addLink(1, { rect: [10, 40, 60, 60], uri: "https://example.org/x" });
  assert.equal(typeof a, "number");
  pdf.deleteLink(0, 5);
  throwsCode(() => pdf.deleteLink(0, 7), "invalid-argument"); // a note, not a link
  using back = Pdf.open(pdf.save());
  assert.deepEqual(back.links(1).map(({ id, ...l }) => l), [
    { rect: [10, 10, 60, 30], page: 0, view: { type: "XYZ", left: 0, top: 300, zoom: null } },
    { rect: [10, 40, 60, 60], uri: "https://example.org/x" },
  ]);
  assert.equal(back.links(0).length, 1);
  assert.ok(b > a);

  throwsCode(() => pdf.links(2), "invalid-argument");
  throwsCode(() => pdf.addLink(0, { rect: [0, 0, 1], uri: "x" }), "invalid-argument");
  throwsCode(() => pdf.addLink(0, { rect: [0, 0, 1, 1] }), "invalid-argument");
  throwsCode(() => pdf.addLink(0, { rect: [0, 0, 1, 1], uri: "x", page: 0 }), "invalid-argument");
  throwsCode(() => pdf.addLink(0, { rect: [0, 0, 1, 1], page: 2 }), "invalid-argument");
  throwsCode(() => pdf.addLink(0, { rect: [0, 0, 1, 1], page: 0, view: { type: "Zoom" } }), "invalid-argument");
  throwsCode(() => pdf.addLink(0, { rect: [0, 0, 1, 1], uri: "x", colour: 1 }), "invalid-argument");
  throwsCode(() => pdf.deleteLink(0, 0), "invalid-argument");
});

test("page labels: read, label, set (#131)", () => {
  const kids = [3, 4, 5, 6, 7].map((n) => `${n} 0 R`).join(" ");
  using pdf = Pdf.open(buildPdf([
    "<</Type /Catalog /Pages 2 0 R /PageLabels <</Nums [0 <</S /r>> 2 <</S /D /P (p-) /St 9>>]>>>>",
    `<</Type /Pages /Kids [${kids}] /Count 5 /MediaBox [0 0 300 300]>>`,
    ...Array(5).fill("<</Type /Page /Parent 2 0 R>>"),
  ]));
  assert.deepEqual(pdf.pageLabels, [{ page: 0, style: "r", start: 1 }, { page: 2, style: "D", prefix: "p-", start: 9 }]);
  assert.deepEqual([0, 1, 2, 3, 4].map((i) => pdf.pageLabel(i)), ["i", "ii", "p-9", "p-10", "p-11"]);
  pdf.setPageLabels([{ page: 0, prefix: "Cover" }, { page: 1, style: "A", start: 26 }]);
  using back = Pdf.open(pdf.save());
  assert.deepEqual(back.pageLabels, [{ page: 0, prefix: "Cover", start: 1 }, { page: 1, style: "A", start: 26 }]);
  assert.deepEqual([0, 1, 2, 3, 4].map((i) => back.pageLabel(i)), ["Cover", "Z", "AA", "BB", "CC"]);
  back.setPageLabels([]);
  assert.deepEqual(back.pageLabels, []);
  assert.equal(back.pageLabel(4), "5");

  throwsCode(() => pdf.pageLabel(5), "invalid-argument");
  throwsCode(() => pdf.setPageLabels([{ page: 1 }]), "invalid-argument");
  throwsCode(() => pdf.setPageLabels([{ page: 0 }, { page: 0 }]), "invalid-argument");
  throwsCode(() => pdf.setPageLabels([{ page: 0, style: "x" }]), "invalid-argument");
  throwsCode(() => pdf.setPageLabels([{ page: 0, start: 0 }]), "invalid-argument");
  throwsCode(() => pdf.setPageLabels([{ page: 0, colour: 1 }]), "invalid-argument");
});

test("attachments: list, extract, add, remove (#132)", () => {
  using pdf = Pdf.open(buildPdf([
    "<</Type /Catalog /Pages 2 0 R /Names <</EmbeddedFiles <</Names [(a.txt) 4 0 R]>>>>>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 300]>>",
    "<</Type /Page /Parent 2 0 R /Annots [6 0 R]>>",
    "<</Type /Filespec /F (a.txt) /Desc (first) /EF <</F 5 0 R>>>>",
    "<</Type /EmbeddedFile /Subtype /text#2Fplain /Params <</Size 2>> /Length 2>>\nstream\nhi\nendstream",
    "<</Type /Annot /Subtype /FileAttachment /Rect [0 0 9 9] /FS <</F (pin.dat) /EF <</F 7 0 R>>>>>>",
    "<</Length 1>>\nstream\nZ\nendstream",
  ]));
  assert.deepEqual(pdf.attachments, [
    { kind: "embedded", name: "a.txt", fileName: "a.txt", description: "first", mime: "text/plain", size: 2, embedded: true },
    { kind: "annotation", page: 0, id: 6, name: "pin.dat", fileName: "pin.dat", embedded: true },
  ]);
  assert.equal(new TextDecoder().decode(pdf.attachment("a.txt")), "hi");
  assert.deepEqual(Array.from(pdf.attachment(pdf.attachments[1])), [90]);

  pdf.addAttachment("日本.csv", new TextEncoder().encode("x,y"), { mime: "text/csv", modified: new Date("2024-02-03T04:05:06Z"), relationship: "Data" });
  using back = Pdf.open(pdf.save());
  const csv = back.attachments.find((a) => a.name === "日本.csv");
  assert.deepEqual(csv, { kind: "embedded", name: "日本.csv", fileName: "日本.csv", mime: "text/csv", size: 3, modified: "2024-02-03T04:05:06Z", relationship: "Data", embedded: true });
  assert.equal(new TextDecoder().decode(back.attachment(csv)), "x,y");
  back.removeAttachment("a.txt");
  back.removeAttachment("日本.csv");
  assert.deepEqual(back.attachments.map((a) => a.kind), ["annotation"]);

  throwsCode(() => pdf.attachment("nope"), "invalid-argument");
  throwsCode(() => pdf.removeAttachment("nope"), "invalid-argument");
  throwsCode(() => pdf.addAttachment("", new Uint8Array(1)), "invalid-argument");
  throwsCode(() => pdf.addAttachment("x", new Uint8Array(1), { mime: "csv" }), "invalid-argument");
  throwsCode(() => pdf.addAttachment("x", new Uint8Array(1), { modified: "soon" }), "invalid-argument");
  throwsCode(() => pdf.addAttachment("x", new Uint8Array(1), { colour: 1 }), "invalid-argument");
});

test("annotations: list, update, delete (#135)", () => {
  using pdf = Pdf.open(buildPdf([
    "<</Type /Catalog /Pages 2 0 R>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 300]>>",
    "<</Type /Page /Parent 2 0 R /Annots [4 0 R 5 0 R 6 0 R]>>",
    "<</Type /Annot /Subtype /Highlight /Rect [10 10 110 30] /QuadPoints [10 30 110 30 10 10 110 10] /C [1 1 0] /T (Ada) /Popup 5 0 R /NM (k)>>",
    "<</Type /Annot /Subtype /Popup /Rect [0 0 1 1] /Parent 4 0 R>>",
    "<</Type /Annot /Subtype /Stamp /Rect [200 200 280 240] /M (D:20240101000000Z)>>",
  ]));
  pdf.addAnnotation(0, { type: "ink", paths: [[[1, 1], [5, 9]]], color: [0, 0, 1], width: 2 });
  pdf.addAnnotation(0, { type: "line", from: [0, 0], to: [50, 50] });
  const list = pdf.annotations(0);
  assert.deepEqual(list.map((a) => a.subtype), ["Highlight", "Popup", "Stamp", "Ink", "Line"]);
  assert.deepEqual(list[0], { id: 4, subtype: "Highlight", rect: [10, 10, 110, 30], flags: 0, author: "Ada", popup: 5,
    type: "highlight", quads: [[10, 30, 110, 30, 10, 10, 110, 10]], color: [1, 1, 0], opacity: 1, width: 1 });
  assert.equal(list[2].type, undefined);
  assert.equal(list[2].modified, "2024-01-01T00:00:00Z");
  assert.deepEqual(list[3].paths, [[[1, 1], [5, 9]]]);
  assert.deepEqual([list[4].from, list[4].to], [[0, 0], [50, 50]]);

  pdf.updateAnnotation(0, 4, { color: [0, 1, 0], contents: "Seen" });
  pdf.updateAnnotation(0, 6, { contents: "Approved", author: "Bob", date: new Date("2025-02-03T04:05:06Z") });
  pdf.updateAnnotation(0, list[4].id, { to: [80, 20], width: 3 });
  using back = Pdf.open(pdf.save());
  const b = back.annotations(0);
  assert.deepEqual([b[0].color, b[0].contents, b[0].author, b[0].popup !== undefined], [[0, 1, 0], "Seen", "Ada", true]);
  assert.deepEqual([b[2].contents, b[2].author, b[2].modified], ["Approved", "Bob", "2025-02-03T04:05:06Z"]);
  assert.deepEqual([b[4].to, b[4].width], [[80, 20], 3]);

  throwsCode(() => pdf.updateAnnotation(0, 6, { color: [1, 0, 0] }), "invalid-argument");
  throwsCode(() => pdf.updateAnnotation(0, 99, { contents: "x" }), "invalid-argument");
  throwsCode(() => pdf.updateAnnotation(0, 4, { type: "square" }), "invalid-argument");
  pdf.deleteAnnotation(0, 4);
  assert.deepEqual(pdf.annotations(0).map((a) => a.subtype), ["Stamp", "Ink", "Line"]);
  throwsCode(() => pdf.deleteAnnotation(0, 4), "invalid-argument");
});

test("squiggly underlines, dashed borders and unknown spec keys (D301)", () => {
  using pdf = Pdf.open(buildPdf([
    "<</Type /Catalog /Pages 2 0 R>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1>>",
    "<</Type /Page /Parent 2 0 R /MediaBox [0 0 300 300]>>",
  ]));
  pdf.addAnnotation(0, { type: "squiggly", rects: [[10, 10, 110, 24]] });
  pdf.addAnnotation(0, { type: "square", rect: [20, 40, 80, 90], dash: [6, 3] });
  using back = Pdf.open(pdf.save(), { strict: true });
  const [sq, box] = back.annotations(0);
  assert.deepEqual([sq.subtype, sq.type, sq.quads], ["Squiggly", "squiggly", [[10, 24, 110, 24, 10, 10, 110, 10]]]);
  assert.equal(sq.dash, undefined);
  assert.deepEqual(box.dash, [6, 3]);

  // A listed entry can be passed back as a copy.
  back.addAnnotation(0, { ...box, popup: 1, created: "2025-01-01T00:00:00Z", modified: undefined });
  back.addAnnotation(0, sq);
  assert.deepEqual(back.annotations(0).map((a) => [a.type, a.dash]), [["squiggly", undefined], ["square", [6, 3]], ["square", [6, 3]], ["squiggly", undefined]]);

  back.updateAnnotation(0, box.id, { color: [1, 0, 0] });
  assert.deepEqual(back.annotations(0)[1].dash, [6, 3]);
  back.updateAnnotation(0, box.id, { dash: [] });
  assert.equal(back.annotations(0)[1].dash, undefined);

  assert.throws(() => back.addAnnotation(0, { type: "square", rect: [0, 0, 9, 9], colour: [1, 0, 0] }), { code: "invalid-argument", message: /colour/ });
  for (const dash of [3, [-1], [0, 0], [NaN]]) throwsCode(() => back.addAnnotation(0, { type: "square", rect: [0, 0, 9, 9], dash }), "invalid-argument");
  throwsCode(() => back.addAnnotation(0, { type: "highlight", rects: [[0, 0, 9, 9]], dash: [3] }), "invalid-argument");
});

test("form fields: list, set, fill (D28)", () => {
  const w = "/Type /Annot /Subtype /Widget /Rect [10 10 200 40] /P 3 0 R";
  using pdf = Pdf.open(buildPdf([
    "<</Type /Catalog /Pages 2 0 R /AcroForm <</Fields [4 0 R 5 0 R] /DA (/Helv 0 Tf 0 g)>>>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 300]>>",
    "<</Type /Page /Parent 2 0 R /Annots [4 0 R 5 0 R]>>",
    `<<${w} /FT /Tx /T (name)>>`,
    `<<${w} /FT /Btn /T (ok) /AP <</N <</Yes 6 0 R /Off 6 0 R>>>>>>`,
    "<</Length 0>>\nstream\n\nendstream",
  ]));
  assert.deepEqual(pdf.fields.map((f) => [f.name, f.kind]), [["name", "text"], ["ok", "checkbox"]]);
  pdf.fill({ name: "Quire", ok: true });
  using back = Pdf.open(pdf.save());
  assert.deepEqual(back.fields.map((f) => f.value), [["Quire"], ["Yes"]]);
  assert.throws(() => back.setField("nope", "y"), { code: "invalid-argument" });
  assert.throws(() => back.setField("name", 3), { code: "invalid-argument" });
  assert.throws(() => back.setField("name", true), { code: "invalid-argument" });
  assert.throws(() => back.flatten({ fields: ["nope"] }), { code: "invalid-argument" });
  assert.deepEqual(back.flatten({ fields: ["name"] }), { drawn: 1, removed: 0, annotations: { drawn: 0, removed: 0 } });
  assert.deepEqual(back.fields.map((f) => f.name), ["ok"]);
  assert.deepEqual(back.flatten(), { drawn: 0, removed: 1, annotations: { drawn: 0, removed: 0 } });
  using flat = Pdf.open(back.save());
  assert.deepEqual(flat.fields, []);
});

test("incremental save keeps the original bytes (D29)", () => {
  const orig = buildPdf([
    "<</Type /Catalog /Pages 2 0 R /AcroForm <</Fields [4 0 R]>>>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 300]>>",
    "<</Type /Page /Parent 2 0 R /Annots [4 0 R]>>",
    "<</Type /Annot /Subtype /Widget /Rect [10 10 200 40] /P 3 0 R /FT /Tx /T (name)>>",
  ]);
  using pdf = Pdf.open(orig);
  pdf.setField("name", "Ada");
  const out = pdf.save({ incremental: true });
  assert.deepEqual(out.subarray(0, orig.length), orig);
  using back = Pdf.open(out);
  assert.deepEqual(back.fields[0].value, ["Ada"]);
  assert.throws(() => pdf.save({ incremental: true, compress: true }), { code: "invalid-argument" });
});

test("add annotations (D32)", () => {
  using pdf = Pdf.open(buildPdf([
    "<</Type /Catalog /Pages 2 0 R>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1>>",
    "<</Type /Page /Parent 2 0 R /MediaBox [0 0 300 300]>>",
  ]));
  pdf.addAnnotation(0, { type: "note", at: [10, 10], contents: "hi", author: "Ada", date: new Date(Date.UTC(2026, 10, 11)) });
  pdf.addAnnotation(0, { type: "highlight", rects: [[20, 20, 120, 32]], opacity: 0.5 });
  pdf.addAnnotation(0, { type: "ink", paths: [[[0, 0], [10, 10]], [[5, 5]]], color: [0, 0, 1], width: 2 });
  pdf.addAnnotation(0, { type: "circle", rect: [50, 50, 90, 80], fill: [1, 0, 0] });
  pdf.addAnnotation(0, { type: "line", from: [0, 0], to: [100, 100] });
  pdf.addAnnotation(0, { type: "polygon", points: [[0, 0], [10, 0], [5, 9]] });
  pdf.addAnnotation(0, { type: "freetext", rect: [100, 100, 200, 140], text: "Hello", fontSize: 10 });
  const out = Buffer.from(pdf.save({ xref: "classic" })).toString("latin1");
  for (const t of ["Text", "Highlight", "Ink", "Circle", "Line", "Polygon", "FreeText"]) assert.ok(out.includes(`/Subtype /${t}`), t);
  assert.ok(out.includes("(D:20261111000000Z)"));
  assert.throws(() => pdf.addAnnotation(1, { type: "note", at: [0, 0] }), { code: "invalid-argument" });
  assert.throws(() => pdf.addAnnotation(0, { type: "blob" }), { code: "invalid-argument" });
  assert.throws(() => pdf.addAnnotation(0, { type: "note", at: [NaN, 0] }), { code: "invalid-argument" });
  assert.throws(() => pdf.addAnnotation(0, { type: "square", rect: [0, 0, 1] }), { code: "invalid-argument" });
});

test("stamps, pop-ups, replies, attachments, line endings, callouts, carets and clouds (D186)", () => {
  using pdf = Pdf.open(buildPdf([
    "<</Type /Catalog /Pages 2 0 R>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1>>",
    "<</Type /Page /Parent 2 0 R /MediaBox [0 0 300 300]>>",
  ]));
  const stamp = pdf.addAnnotation(0, { type: "stamp", name: "Approved", rect: [10, 10, 160, 40] });
  assert.ok(Number.isInteger(stamp) && stamp > 0);
  const note = pdf.addAnnotation(0, { type: "note", at: [200, 200], contents: "look", author: "Ada" });
  const popup = pdf.addAnnotation(0, { type: "popup", parent: note, rect: [210, 100, 290, 190], open: true });
  const reply = pdf.addAnnotation(0, { type: "reply", replyTo: note, contents: "agreed", author: "Bob" });
  pdf.addAnnotation(0, { type: "reply", replyTo: reply, group: true, contents: "+1" });
  pdf.addAnnotation(0, { type: "attachment", at: [10, 100], file: new TextEncoder().encode("hello"), fileName: "hi.txt", icon: "Paperclip", mime: "text/plain" });
  pdf.addAnnotation(0, { type: "line", from: [20, 250], to: [120, 250], lineEnds: ["OpenArrow", "Diamond"], fill: [1, 0, 0] });
  pdf.addAnnotation(0, { type: "polyline", points: [[20, 200], [60, 220], [100, 200]], lineEnds: ["Slash", "ClosedArrow"] });
  pdf.addAnnotation(0, { type: "freetext", rect: [100, 120, 180, 150], text: "Here", callout: [[40, 60], [60, 135], [100, 135]], lineEnds: ["ClosedArrow"] });
  pdf.addAnnotation(0, { type: "caret", rect: [150, 60, 165, 75], paragraph: true });
  pdf.addAnnotation(0, { type: "square", rect: [180, 20, 280, 80], cloud: 2 });
  assert.equal(pdf.addAnnotation(0, { type: "stamp", name: "Draft", rect: [10, 50, 80, 70], mode: "content" }), 0);

  const roundTrip = (p) => Pdf.open(p.save(), { strict: true });
  using back = roundTrip(pdf);
  {
    using inc = Pdf.open(pdf.save({ incremental: true }), { strict: true });
    assert.equal(inc.annotations(0).length, back.annotations(0).length);
  }
  const list = back.annotations(0);
  const byType = (t) => list.find((a) => a.type === t);
  const st = byType("stamp");
  assert.equal(st.subtype, "Stamp");
  assert.equal(st.name, "Approved");
  assert.deepEqual(st.rect, [10, 10, 160, 40]);
  const n = list.find((a) => a.subtype === "Text" && a.contents === "look");
  const p = list.find((a) => a.subtype === "Popup");
  assert.equal(n.popup, p.id);
  const replies = list.filter((a) => a.replyTo !== undefined);
  assert.equal(replies.length, 2);
  assert.equal(replies[0].replyTo, n.id);
  assert.equal(replies[0].contents, "agreed");
  assert.equal(replies[1].replyTo, replies[0].id);
  const att = back.attachments.filter((a) => a.kind === "annotation");
  assert.equal(att.length, 1);
  assert.equal(att[0].fileName, "hi.txt");
  assert.equal(att[0].mime, "text/plain");
  assert.equal(new TextDecoder().decode(back.attachment(att[0])), "hello");
  assert.deepEqual(byType("line").lineEnds, ["OpenArrow", "Diamond"]);
  assert.deepEqual(byType("polyline").lineEnds, ["Slash", "ClosedArrow"]);
  const ft = byType("freetext");
  assert.deepEqual(ft.callout, [[40, 60], [60, 135], [100, 135]]);
  assert.deepEqual(ft.rect, [100, 120, 180, 150]);
  assert.equal(byType("caret").paragraph, true);
  assert.equal(byType("square").cloud, 2);
  assert.equal(list.filter((a) => a.subtype === "Stamp").length, 1, "content-mode stamp leaves no annotation");

  // Stamps and callouts can be edited; the rest of the spec reads back as given.
  const ft2 = { ...ft };
  back.updateAnnotation(0, st.id, { name: "Final" });
  assert.equal(back.annotations(0).find((a) => a.id === st.id).name, "Final");
  back.updateAnnotation(0, ft.id, { callout: [[20, 20], [100, 135]], lineEnds: [undefined, undefined] });
  const ft3 = back.annotations(0).find((a) => a.id === ft.id);
  assert.deepEqual(ft3.callout, [[20, 20], [100, 135]]);
  assert.deepEqual(ft3.rect, ft2.rect);
  assert.equal(ft3.lineEnds, undefined);
  back.deleteAnnotation(0, n.id);
  assert.equal(back.annotations(0).filter((a) => a.subtype === "Popup" || a.replyTo !== undefined).length, 0);

  // Renders: the stamp border shows.
  const px = roundTrip(pdf).renderPage(0);
  let inked = 0;
  for (let y = 258; y < 292; y++) for (let x = 12; x < 158; x++) if (px.data[(y * 300 + x) * 4 + 1] !== 255) inked++;
  assert.ok(inked > 100, `stamp border drawn (${inked})`);

  // An image stamp.
  const chunk = (type, body) => { const h = Buffer.alloc(8); h.writeUInt32BE(body.length); h.write(type, 4, "latin1"); return Buffer.concat([h, body, Buffer.alloc(4)]); };
  const ihdr = Buffer.alloc(13); ihdr.writeUInt32BE(4, 0); ihdr.writeUInt32BE(4, 4); ihdr.set([8, 2, 0, 0, 0], 8);
  const png = Buffer.concat([Buffer.from("\x89PNG\r\n\x1a\n", "latin1"), chunk("IHDR", ihdr), chunk("IDAT", deflateSync(Buffer.alloc(4 * (1 + 12)))), chunk("IEND", Buffer.alloc(0))]);
  const img = pdf.addAnnotation(0, { type: "stamp", image: png, rect: [200, 200, 260, 260], fit: "fill" });
  assert.ok(img > 0);
  // Errors.
  const bad = (spec) => assert.throws(() => pdf.addAnnotation(0, spec), { code: "invalid-argument" });
  bad({ type: "stamp", name: "Nope", rect: [0, 0, 10, 10] });
  bad({ type: "stamp", rect: [0, 0, 10, 10] });
  bad({ type: "stamp", name: "Draft", image: png, rect: [0, 0, 10, 10] });
  bad({ type: "popup", parent: 999, rect: [0, 0, 10, 10] });
  bad({ type: "popup", rect: [0, 0, 10, 10] });
  bad({ type: "popup", parent: popup, rect: [0, 0, 10, 10] });
  bad({ type: "reply", replyTo: 999 });
  bad({ type: "attachment", at: [0, 0], file: new Uint8Array(1) });
  bad({ type: "attachment", at: [0, 0], file: new Uint8Array(1), fileName: "a", icon: "Star" });
  bad({ type: "line", from: [0, 0], to: [9, 9], lineEnds: ["Blob"] });
  bad({ type: "square", rect: [0, 0, 9, 9], cloud: 3 });
  bad({ type: "square", rect: [0, 0, 9, 9], callout: [[0, 0], [1, 1]] });
  bad({ type: "freetext", rect: [0, 0, 9, 9], text: "x", callout: [[0, 0]] });
  bad({ type: "reply", replyTo: note, mode: "content" });
});

test("annotations drawn into content, and flattened (D61)", () => {
  const page = () => Pdf.open(buildPdf([
    "<</Type /Catalog /Pages 2 0 R>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1>>",
    "<</Type /Page /Parent 2 0 R /MediaBox [0 0 300 300]>>",
  ]));
  {
    using pdf = page();
    pdf.addAnnotation(0, { type: "square", rect: [10, 10, 60, 40], mode: "content" });
    pdf.addAnnotation(0, { type: "freetext", rect: [100, 100, 200, 140], text: "Step 1", mode: "content" });
    const out = Buffer.from(pdf.save({ xref: "classic" })).toString("latin1");
    assert.ok(!out.includes("/Annots"));
    assert.ok(out.includes("/QFlat1 ") && out.includes("/QFlat2 "));
    assert.throws(() => pdf.addAnnotation(0, { type: "note", at: [0, 0], mode: "stamp" }), { code: "invalid-argument" });
  }
  {
    using pdf = page();
    pdf.addAnnotation(0, { type: "square", rect: [10, 10, 60, 40] });
    pdf.addAnnotation(0, { type: "ink", paths: [[[0, 0], [10, 10]]] });
    assert.deepEqual(pdf.flatten({ annotations: ["Ink"] }), { drawn: 0, removed: 0, annotations: { drawn: 1, removed: 0 } });
    assert.deepEqual(pdf.flatten({ annotations: true }), { drawn: 0, removed: 0, annotations: { drawn: 1, removed: 0 } });
    const out = Buffer.from(pdf.save({ xref: "classic" })).toString("latin1");
    assert.ok(!out.includes("/Annots"));
    assert.throws(() => pdf.flatten({ annotations: "all" }), { code: "invalid-argument" });
  }
});

test("renderPage draws paths (D62, #113, #114)", () => {
  using pdf = Pdf.open(buildPdf([
    "<</Type /Catalog /Pages 2 0 R>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1>>",
    "<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 50] /Contents 4 0 R>>",
    "<</Length 23>>\nstream\n1 0 0 rg 0 0 50 25 re f\nendstream",
  ]));
  const p = pdf.renderPage(0);
  assert.deepEqual([p.width, p.height, p.stride, p.format, p.data.length], [100, 50, 400, "rgba", 20000]);
  const at = (x, y) => Array.from(p.data.subarray((y * 100 + x) * 4, (y * 100 + x) * 4 + 4));
  assert.deepEqual(at(10, 40), [255, 0, 0, 255]);
  assert.deepEqual(at(10, 10), [255, 255, 255, 255]);
  const g = pdf.renderPage(0, { width: 50, format: "gray" });
  assert.deepEqual([g.width, g.height, g.stride, g.data.length], [50, 25, 50, 1250]);
  const t = pdf.renderPage(0, { scale: 0.5, format: "graya", transparent: true });
  assert.deepEqual(Array.from(t.data.subarray(0, 2)), [0, 0]);
  assert.throws(() => pdf.renderPage(1), { code: "invalid-argument" });
  assert.throws(() => pdf.renderPage(0, { scale: 0 }), { code: "invalid-argument" });
  assert.throws(() => pdf.renderPage(0, { format: "cmyk" }), { code: "invalid-argument" });
  assert.throws(() => pdf.renderPage(0, { background: [1, 1] }), { code: "invalid-argument" });
});

test("region renders exactly that part of the page (plan 3.2)", () => {
  using pdf = Pdf.open(buildPdf([
    "<</Type /Catalog /Pages 2 0 R>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1>>",
    "<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 50] /Contents 4 0 R>>",
    "<</Length 52>>\nstream\n1 0 0 rg 0 0 50 25 re f 0 0 1 RG 3 w 3 47 m 97 2 l S\nendstream",
  ]));
  for (const format of ["rgba", "rgb", "gray"]) {
    const full = pdf.renderPage(0, { scale: 2.5, format });
    const ch = full.stride / full.width;
    for (const r of [[0, 0, 250, 125], [37, 11, 101, 64], [249, 124, 1, 1]]) {
      const t = pdf.renderPage(0, { scale: 2.5, format, region: r });
      assert.deepEqual([t.width, t.height, t.stride], [r[2], r[3], r[2] * ch]);
      for (let y = 0; y < r[3]; y++) {
        const at = (r[1] + y) * full.stride + r[0] * ch;
        assert.deepEqual(t.data.subarray(y * t.stride, (y + 1) * t.stride), full.data.subarray(at, at + t.stride), `${format} ${r} row ${y}`);
      }
    }
  }
  const v = pdf.renderPageView(0, { region: [10, 20, 30, 5] });
  assert.deepEqual([v.width, v.height, v.data.length], [30, 5, 600]);
  const png = pdf.renderPageImage(0, { region: [10, 20, 30, 5] });
  assert.deepEqual([png.width, png.height], [30, 5]);
  for (const region of [[0, 0, 0, 5], [0, 0, 5], [90, 0, 11, 5], [0, 0, 1.5, 2], [-1, 0, 2, 2], "0,0,1,1"]) {
    assert.throws(() => pdf.renderPage(0, { region }), { code: "invalid-argument" }, String(region));
  }
});

test("maxBytes sets the memory limit of a render (D205)", () => {
  // A 100-point page with /UserUnit 10 is 1000 points square: at 72 dpi
  // that is 4,000,000 bytes of RGBA.
  using pdf = Pdf.open(buildPdf([
    "<</Type /Catalog /Pages 2 0 R>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1>>",
    "<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /UserUnit 10 /Contents 4 0 R>>",
    "<</Length 23>>\nstream\n1 0 0 rg 0 0 50 25 re f\nendstream",
  ]));
  assert.throws(() => pdf.renderPage(0, { maxBytes: 1_000_000 }), { code: "invalid-argument" });
  assert.throws(() => pdf.renderPageImage(0, { maxBytes: 1_000_000 }), { code: "invalid-argument" });
  const p = pdf.renderPage(0, { maxBytes: 8_000_000 });
  assert.deepEqual([p.width, p.height, p.data.length], [1000, 1000, 4_000_000]);
  assert.equal(pdf.renderPageView(0, { maxBytes: 8_000_000 }).width, 1000);
  assert.equal(pdf.renderPageImage(0, { maxBytes: 8_000_000 }).width, 1000);
  for (const maxBytes of [0, -1, 1.5, 2 ** 32, "1000", null]) {
    assert.throws(() => pdf.renderPage(0, { maxBytes }), { code: "invalid-argument" }, String(maxBytes));
  }
});

test("renderPageView reads pixels in engine memory until the next render (D159)", () => {
  using pdf = Pdf.open(buildPdf([
    "<</Type /Catalog /Pages 2 0 R>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1>>",
    "<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 50] /Contents 4 0 R>>",
    "<</Length 23>>\nstream\n1 0 0 rg 0 0 50 25 re f\nendstream",
  ]));
  for (const format of ["rgba", "rgb", "gray", "graya"]) {
    const copy = pdf.renderPage(0, { scale: 1.3, format, transparent: format === "graya" });
    const v = pdf.renderPageView(0, { scale: 1.3, format, transparent: format === "graya" });
    assert.deepEqual([v.width, v.height, v.stride, v.format], [copy.width, copy.height, copy.stride, copy.format]);
    assert.deepEqual(v.data, copy.data, format);
    // Still readable after other calls, even ones that grow engine memory.
    const big = pdf.save();
    assert.ok(big.length > 0);
    assert.deepEqual(v.data, copy.data, `${format} after save`);
    // The copy is the caller's: a later render doesn't touch it.
    const before = copy.data.slice();
    pdf.renderPage(0, { scale: 0.7, format: "rgb", background: [0, 0, 1] });
    assert.deepEqual(copy.data, before);
    assert.throws(() => v.data, { code: "stale" });
  }
  const v = pdf.renderPageView(0);
  pdf.renderPageImage(0);
  assert.throws(() => v.data, { code: "stale" });
  const w = pdf.renderPageView(0);
  assert.equal(w.data[(40 * 100 + 10) * 4], 255);
  pdf.free();
  assert.throws(() => w.data, { code: "stale" });
});

test("JBIG2 images draw with the codecs module registered (D68, D112)", async () => {
  // An 8 × 2 page, an MMR generic region black at x 0–3, end of page,
  // as ASCIIHex ahead of JBIG2Decode.
  const jbig2 = "000000003000010000001300000008000000020000000000000000000000" +
    "00000001260001000000150000000800000002000000000000000000" +
    "0126afc0" + "0000000231000100000000>";
  const doc = () => Pdf.open(buildPdf([
    "<</Type /Catalog /Pages 2 0 R>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1>>",
    "<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 50] /Contents 4 0 R /Resources <</XObject <</Im 5 0 R>>>>>>",
    "<</Length 27>>\nstream\nq 100 0 0 50 0 0 cm /Im Do Q\nendstream",
    `<</Type /XObject /Subtype /Image /Width 8 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 1 /Filter [/AHx /JBIG2Decode] /Length ${jbig2.length}>>\nstream\n${jbig2}\nendstream`,
  ]));
  const left = (p) => p.data[(25 * 100 + 20) * 4];
  const right = (p) => p.data[(25 * 100 + 80) * 4];
  { using pdf = doc(); assert.equal(left(pdf.renderPage(0)), 255, "blank without the module"); }
  assert.throws(() => registerCodecs({}), { code: "invalid-argument" });
  const codecs = await loadCodecs();
  assert.equal(await loadCodecs(), codecs);
  registerCodecs(codecs);
  try {
    using pdf = doc();
    const p = pdf.renderPage(0);
    assert.equal(left(p), 0);
    assert.equal(right(p), 255);
    // The decoder on its own: width and height (u32 LE), then the rows.
    const bytes = Uint8Array.from(jbig2.slice(0, -1).match(/../g), (h) => parseInt(h, 16));
    assert.deepEqual(Array.from(codecs.jbig2(bytes, new Uint8Array())), [8, 0, 0, 0, 2, 0, 0, 0, 0x0f, 0x0f]);
    assert.equal(codecs.jbig2(new Uint8Array([1, 2, 3]), new Uint8Array()), undefined);
  } finally {
    clearCodecs();
  }
  { using pdf = doc(); assert.equal(left(pdf.renderPage(0)), 255, "blank after clearCodecs"); }
});

test("JPEG 2000 images draw with the codecs module registered (D113)", async () => {
  const jp2 = readFileSync(new URL("../../core/tests/data/jpx-rgb.jp2", import.meta.url));
  const hex = Array.from(jp2, (b) => b.toString(16).padStart(2, "0")).join("") + ">";
  const doc = () => Pdf.open(buildPdf([
    "<</Type /Catalog /Pages 2 0 R>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1>>",
    "<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 50] /Contents 4 0 R /Resources <</XObject <</Im 5 0 R>>>>>>",
    "<</Length 27>>\nstream\nq 100 0 0 50 0 0 cm /Im Do Q\nendstream",
    `<</Type /XObject /Subtype /Image /Width 16 /Height 8 /Filter [/AHx /JPXDecode] /Length ${hex.length}>>\nstream\n${hex}\nendstream`,
  ]));
  const at = (p, x) => Array.from(p.data.subarray((25 * 100 + x) * 4, (25 * 100 + x) * 4 + 3));
  { using pdf = doc(); assert.deepEqual(at(pdf.renderPage(0), 20), [255, 255, 255], "blank without the module"); }
  const codecs = await loadCodecs();
  registerCodecs(codecs);
  try {
    using pdf = doc();
    const p = pdf.renderPage(0);
    assert.deepEqual(at(p, 20), [255, 0, 0]);
    assert.deepEqual(at(p, 80), [0, 0, 255]);
    // The decoder on its own: 16 × 8, 3 channels, no alpha, RGB, no profile.
    const out = codecs.jpx(jp2, true);
    assert.deepEqual(Array.from(out.subarray(0, 15)), [16, 0, 0, 0, 8, 0, 0, 0, 3, 0, 1, 0, 0, 0, 0]);
    assert.equal(out.length, 15 + 16 * 8 * 3);
    // At half size where asked (D114): 8 × 4.
    const half = codecs.jpx(jp2, true, 2);
    assert.deepEqual(Array.from(half.subarray(0, 8)), [8, 0, 0, 0, 4, 0, 0, 0]);
    assert.equal(half.length, 15 + 8 * 4 * 3);
    assert.equal(codecs.jpx(new Uint8Array([1, 2, 3]), true), undefined);
  } finally {
    clearCodecs();
  }
});

test("redact paints JBIG2 and JPEG 2000 images with the codecs registered at open (D241)", async () => {
  // The JBIG2 and JPEG 2000 data of the tests above, as ASCIIHex.
  const jbig2 = "000000003000010000001300000008000000020000000000000000000000" +
    "00000001260001000000150000000800000002000000000000000000" +
    "0126afc0" + "0000000231000100000000>";
  const jp2 = readFileSync(new URL("../../core/tests/data/jpx-rgb.jp2", import.meta.url));
  const hex = Array.from(jp2, (b) => b.toString(16).padStart(2, "0")).join("") + ">";
  const codecs = await loadCodecs();
  const latin = (b) => Buffer.from(b).toString("latin1");
  const under = [0, 25, 100, 50];
  // Pixel rows `from`..`to` of the 100 × 50 page.
  const rows = (pdf, from, to) => pdf.renderPage(0).data.slice(from * 400, to * 400);
  const black = (d) => d.every((v, i) => v === (i % 4 === 3 ? 255 : 0));
  const white = (d) => d.every((v) => v === 255);
  for (const [filter, size, data] of [
    ["JBIG2Decode", "/Width 8 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 1", jbig2],
    ["JPXDecode", "/Width 16 /Height 8", hex],
  ]) {
    const bytes = buildPdf([
      "<</Type /Catalog /Pages 2 0 R>>",
      "<</Type /Pages /Kids [3 0 R] /Count 1>>",
      "<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 50] /Contents 4 0 R /Resources <</XObject <</Im 5 0 R>>>>>>",
      "<</Length 27>>\nstream\nq 100 0 0 50 0 0 cm /Im Do Q\nendstream",
      `<</Type /XObject /Subtype /Image ${size} /Filter [/AHx /${filter}] /Length ${data.length}>>\nstream\n${data}\nendstream`,
    ]);
    const removed = (pdf) => {
      assert.deepEqual(pdf.redact(0, [under]).images, { painted: 0, removed: 1 }, filter);
      assert.ok(white(rows(pdf, 0, 25)) && black(rows(pdf, 25, 50)), filter);
      assert.doesNotMatch(latin(pdf.save()), /JPXDecode|JBIG2Decode/);
    };
    { using pdf = Pdf.open(bytes); removed(pdf); }
    using late = Pdf.open(bytes);
    registerCodecs(codecs);
    try {
      // A document keeps the codecs registered when it was made.
      removed(late);
      using pdf = Pdf.open(bytes);
      const above = rows(pdf, 0, 24);
      assert.ok(!white(above), filter);
      assert.deepEqual(pdf.redact(0, [under], { fill: null }).images, { painted: 1, removed: 0 }, filter);
      clearCodecs();
      for (const compress of [false, true]) {
        const saved = pdf.save({ compress });
        assert.doesNotMatch(latin(saved), /JPXDecode|JBIG2Decode/);
        assert.ok(!latin(saved).includes(data), filter);
        // The painted copy needs no codec.
        using again = Pdf.open(saved);
        assert.deepEqual(rows(again, 0, 24), above, filter);
        assert.ok(black(rows(again, 25, 50)), filter);
      }
    } finally {
      clearCodecs();
    }
  }
});

test("images.grayscale converts JPEG 2000 with the codecs module registered (D147)", async () => {
  const jp2 = readFileSync(new URL("../../core/tests/data/jpx-rgb.jp2", import.meta.url));
  const hex = Array.from(jp2, (b) => b.toString(16).padStart(2, "0")).join("") + ">";
  const bytes = buildPdf([
    "<</Type /Catalog /Pages 2 0 R>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1>>",
    "<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 50] /Contents 4 0 R /Resources <</XObject <</Im 5 0 R>>>>>>",
    "<</Length 27>>\nstream\nq 100 0 0 50 0 0 cm /Im Do Q\nendstream",
    `<</Type /XObject /Subtype /Image /Width 16 /Height 8 /ColorSpace /DeviceRGB /Filter [/AHx /JPXDecode] /Length ${hex.length}>>\nstream\n${hex}\nendstream`,
  ]);
  const latin = (b) => Buffer.from(b).toString("latin1");
  const opts = { images: { grayscale: true } };
  { using pdf = Pdf.open(bytes); assert.match(latin(pdf.save(opts)), /JPXDecode/, "kept without the module"); }
  registerCodecs(await loadCodecs());
  try {
    using pdf = Pdf.open(bytes);
    const gray = pdf.save(opts);
    assert.doesNotMatch(latin(gray), /JPXDecode|DeviceRGB/);
    using again = Pdf.open(gray, { strict: true });
    const p = again.renderPage(0);
    const at = (x) => Array.from(p.data.subarray((25 * 100 + x) * 4, (25 * 100 + x) * 4 + 3));
    // Red then blue, as their lumas.
    for (const [x, y] of [[20, 76], [80, 29]]) {
      const [r, g, b] = at(x);
      assert.ok(r === g && g === b && Math.abs(r - y) < 6, `${x}: ${[r, g, b]}`);
    }
    assert.deepEqual(await pdf.saveAsync({ ...opts, workers: 2 }), gray);
  } finally {
    clearCodecs();
  }
});

test("renderPage draws annotation appearances unless asked not to (#122)", () => {
  using pdf = Pdf.open(buildPdf([
    "<</Type /Catalog /Pages 2 0 R>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1>>",
    "<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 50] /Contents 4 0 R>>",
    "<</Length 0>>\nstream\n\nendstream",
  ]));
  pdf.addAnnotation(0, { type: "square", rect: [10, 10, 60, 40], color: [1, 0, 0], fill: [0, 0, 1] });
  const at = (p, x, y) => Array.from(p.data.subarray((y * 100 + x) * 4, (y * 100 + x) * 4 + 4));
  assert.deepEqual(at(pdf.renderPage(0), 35, 25), [0, 0, 255, 255]);
  assert.deepEqual(at(pdf.renderPage(0, { annotations: false }), 35, 25), [255, 255, 255, 255]);
  assert.throws(() => pdf.renderPage(0, { annotations: "no" }), { code: "invalid-argument" });
});

test("renderPageImage writes PNG and JPEG files (#123)", () => {
  using pdf = Pdf.open(buildPdf([
    "<</Type /Catalog /Pages 2 0 R>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1>>",
    "<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 50] /Contents 4 0 R>>",
    "<</Length 23>>\nstream\n1 0 0 rg 0 0 50 25 re f\nendstream",
  ]));
  const ihdr = (d) => {
    const v = new DataView(d.buffer, d.byteOffset);
    return [v.getUint32(16), v.getUint32(20), d[24], d[25]]; // width, height, depth, colour type
  };
  const png = pdf.renderPageImage(0);
  assert.deepEqual([png.width, png.height, png.type], [100, 50, "image/png"]);
  assert.deepEqual(Array.from(png.data.subarray(0, 8)), [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
  assert.deepEqual(ihdr(png.data), [100, 50, 8, 6]);
  assert.deepEqual(ihdr(pdf.renderPageImage(0, { format: "gray", scale: 2 }).data), [200, 100, 8, 0]);
  const jpg = pdf.renderPageImage(0, { type: "jpeg", quality: 70, width: 40 });
  assert.deepEqual([jpg.width, jpg.height, jpg.type], [40, 20, "image/jpeg"]);
  assert.deepEqual(Array.from(jpg.data.subarray(0, 2)), [0xff, 0xd8]);
  assert.throws(() => pdf.renderPageImage(0, { type: "gif" }), { code: "invalid-argument" });
  assert.throws(() => pdf.renderPageImage(0, { type: "jpeg", quality: 0 }), { code: "invalid-argument" });
  assert.throws(() => pdf.renderPageImage(0, { type: "jpeg", transparent: true }), { code: "invalid-argument" });
  assert.throws(() => pdf.renderPageImage(1), { code: "invalid-argument" });
});

test("renderPageImage writes PNM and PAM files (D294)", () => {
  using pdf = Pdf.open(buildPdf([
    "<</Type /Catalog /Pages 2 0 R>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1>>",
    "<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 50] /Contents 4 0 R>>",
    "<</Length 23>>\nstream\n1 0 0 rg 0 0 50 25 re f\nendstream",
  ]));
  const latin1 = (d) => Buffer.from(d).toString("latin1");
  for (const [format, magic, mime, comps] of [
    ["rgba", "P6", "image/x-portable-pixmap", 3],
    ["rgb", "P6", "image/x-portable-pixmap", 3],
    ["gray", "P5", "image/x-portable-graymap", 1],
    ["graya", "P5", "image/x-portable-graymap", 1],
  ]) {
    const got = pdf.renderPageImage(0, { type: "pnm", format });
    assert.deepEqual([got.width, got.height, got.type], [100, 50, mime], format);
    const head = `${magic}\n100 50\n255\n`;
    assert.ok(latin1(got.data).startsWith(head), format);
    // The page is opaque: the samples are a render's without alpha.
    assert.deepEqual(got.data.slice(head.length), new Uint8Array(pdf.renderPage(0, { format: comps === 1 ? "gray" : "rgb" }).data), format);
  }
  for (const [format, depth, tuple] of [["rgba", 4, "RGB_ALPHA"], ["rgb", 3, "RGB"], ["gray", 1, "GRAYSCALE"], ["graya", 2, "GRAYSCALE_ALPHA"]]) {
    const got = pdf.renderPageImage(0, { type: "pam", format });
    assert.equal(got.type, "image/x-portable-arbitrarymap");
    const head = `P7\nWIDTH 100\nHEIGHT 50\nDEPTH ${depth}\nMAXVAL 255\nTUPLTYPE ${tuple}\nENDHDR\n`;
    assert.ok(latin1(got.data).startsWith(head), format);
    assert.deepEqual(got.data.slice(head.length), pdf.renderPage(0, { format }).data, format);
  }
  // Transparency is kept: the top right of the page has nothing drawn on it.
  const clear = pdf.renderPageImage(0, { type: "pam", transparent: true }).data;
  const first = clear.length - 100 * 50 * 4;
  assert.equal(clear[first + 99 * 4 + 3], 0);
  assert.throws(() => pdf.renderPageImage(0, { type: "pnm", transparent: true }), { code: "invalid-argument", message: /PNM has no transparency/ });
  assert.throws(() => pdf.renderPageImage(0, { type: "ppm" }), { code: "invalid-argument", message: /"png", "jpeg", "pnm" or "pam"/ });
  assert.throws(() => pdf.renderPageImage(0, { type: "pam", quality: 101 }), { code: "invalid-argument" });
});

test("renderPageSvg and Pdf.pagesToPdf write vector output (#144, #139, D152)", () => {
  using pdf = Pdf.open(buildPdf([
    "<</Type /Catalog /Pages 2 0 R>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1>>",
    "<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 50] /Rotate 90 /Contents 4 0 R>>",
    "<</Length 23>>\nstream\n1 0 0 rg 0 0 50 25 re f\nendstream",
  ]));
  const svg = pdf.renderPageSvg(0);
  assert.equal(typeof svg, "string");
  assert.ok(svg.startsWith("<?xml") && svg.includes('width="50pt" height="100pt"'), svg);
  assert.ok(svg.includes('fill="#ff0000"'), svg);
  assert.equal(pdf.renderPageSvg(0, { annotations: false, rasterDpi: 72 }).includes("<path"), true);
  assert.throws(() => pdf.renderPageSvg(1), { code: "invalid-argument" });
  assert.throws(() => pdf.renderPageSvg(0, { rasterDpi: 0 }), { code: "invalid-argument" });
  assert.throws(() => pdf.renderPageSvg(0, { dpi: 72 }), { code: "invalid-argument" });

  using out = Pdf.pagesToPdf(pdf);
  assert.equal(out.pageCount, 1);
  // Upright at the displayed size, and drawn like the original.
  const a = pdf.renderPage(0), b = out.renderPage(0);
  assert.deepEqual([b.width, b.height], [50, 100]);
  assert.deepEqual(Array.from(b.data), Array.from(a.data));
  using two = Pdf.pagesToPdf(pdf, { pages: [1, 1], rasterDpi: 300 });
  assert.equal(two.pageCount, 2);
  using back = Pdf.open(two.save());
  assert.equal(back.pageCount, 2);
  assert.throws(() => Pdf.pagesToPdf(pdf, { pages: [2] }), { code: "invalid-argument" });
  assert.throws(() => Pdf.pagesToPdf(pdf, { annotations: 1 }), { code: "invalid-argument" });
  assert.throws(() => Pdf.pagesToPdf({}), { code: "invalid-argument" });
});

test("renderPageSvg's selectableText adds invisible text over the same drawing", () => {
  using pdf = Pdf.open(corpus("fonts-truetype-simple.pdf"));
  const plain = pdf.renderPageSvg(0);
  assert.ok(!plain.includes("<text"), plain);
  assert.equal(pdf.renderPageSvg(0, { selectableText: false }), plain);
  const svg = pdf.renderPageSvg(0, { selectableText: true });
  assert.ok(svg.includes('<g class="quire-text" fill-opacity="0"') && svg.includes("<tspan "), svg);
  assert.equal(svg.replace(/<style>\.quire-text .*<\/g>(?=\n<\/svg>)/, ""), plain);
  assert.throws(() => pdf.renderPageSvg(0, { selectableText: 1 }), { code: "invalid-argument" });
  assert.throws(() => Pdf.pagesToPdf(pdf, { selectableText: true }), { code: "invalid-argument" });
});

/** The DejaVu Sans subset embedded in the font corpus (a TrueType program). */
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

test("registerFonts draws text in fonts that aren't embedded (#116, D66)", () => {
  using pdf = Pdf.open(buildPdf([
    "<</Type /Catalog /Pages 2 0 R>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1>>",
    "<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 50] /Contents 4 0 R /Resources <</Font <</H 5 0 R>>>>>>",
    "<</Length 30>>\nstream\nBT /H 30 Tf 5 15 Td (Hi) Tj ET\nendstream",
    "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica>>",
  ]));
  const ink = (p) => { let n = 0; for (let i = 0; i < p.data.length; i += 4) if (p.data[i] < 128) n++; return n; };
  clearFonts();
  assert.deepEqual(fontSlots(), []);
  assert.equal(ink(pdf.renderPage(0)), 0);
  const ttf = corpusTrueType();
  registerFonts({ sans: ttf, serif: [ttf] });
  assert.deepEqual(fontSlots(), ["sans", "serif"]);
  assert.ok(ink(pdf.renderPage(0)) > 50);
  assert.throws(() => registerFont("cursive", ttf), { code: "invalid-argument" });
  assert.throws(() => registerFont("sans", new Uint8Array(8)), { code: "invalid-argument" });
  assert.throws(() => registerFonts(null), { code: "invalid-argument" });
  clearFonts();
  assert.equal(ink(pdf.renderPage(0)), 0);
});

test("a render that can't draw text for want of a font warns missing-font (D66)", () => {
  const bytes = buildPdf([
    "<</Type /Catalog /Pages 2 0 R>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1>>",
    "<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 50] /Contents 4 0 R /Resources <</Font <</H 5 0 R>>>>>>",
    "<</Length 30>>\nstream\nBT /H 30 Tf 5 15 Td (Hi) Tj ET\nendstream",
    "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica>>",
  ]);
  const missing = (pdf) => pdf.warnings.filter((w) => w.code === "missing-font");
  clearFonts();
  using bare = Pdf.open(bytes, { strict: true });
  bare.renderPage(0);
  bare.renderPage(0);
  assert.equal(missing(bare).length, 1);
  assert.match(missing(bare)[0].msg, /^text in font Helvetica isn't drawn/);
  registerFont("sans", corpusTrueType());
  using drawn = Pdf.open(bytes);
  drawn.renderPage(0);
  assert.deepEqual(missing(drawn), []);
  clearFonts();
});

test("registerCidMap maps Adobe-Japan1 CIDs in fonts without /ToUnicode (#125, D107)", () => {
  const bytes = buildPdf([
    "<</Type /Catalog /Pages 2 0 R>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1>>",
    "<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 50] /Contents 4 0 R /Resources <</Font <</J 5 0 R>>>>>>",
    "<</Length 36>>\nstream\nBT /J 10 Tf 5 15 Td <0205020E> Tj ET\nendstream",
    "<</Type /Font /Subtype /Type0 /BaseFont /Ryumin-Light /Encoding /Identity-H /DescendantFonts [6 0 R]>>",
    "<</Type /Font /Subtype /CIDFontType0 /BaseFont /Ryumin-Light /CIDSystemInfo <</Registry (Adobe) /Ordering (Japan1) /Supplement 6>> /FontDescriptor 7 0 R>>",
    "<</Type /FontDescriptor /FontName /Ryumin-Light /Flags 4 /FontBBox [0 -120 1000 880] /ItalicAngle 0 /Ascent 880 /Descent -120 /CapHeight 700 /StemV 80>>",
  ]);
  clearCidMaps();
  using before = Pdf.open(bytes);
  assert.equal(before.pageText(0), "\uFFFD\uFFFD\n\n");
  // Adobe's own map, as the quire-cmaps package ships it (built by
  // scripts/build-fonts.py); a minimal one when it hasn't been built.
  const built = new URL("../../../target/fonts/quire-cmaps/Adobe-Japan1-UCS2", import.meta.url);
  const map = existsSync(built) ? readFileSync(built) : new TextEncoder().encode(
    "/CMapName /Adobe-Japan1-UCS2 def 2 beginbfchar <0205> <3041> <020e> <3042> endbfchar");
  assert.equal(registerCidMap(map), "Adobe-Japan1");
  // Only documents opened from now on.
  assert.equal(before.pageText(0), "\uFFFD\uFFFD\n\n");
  using after = Pdf.open(bytes);
  assert.equal(after.pageText(0), "ぁあ\n\n");
  assert.deepEqual(registerCidMaps([map]), ["Adobe-Japan1"]);
  throwsCode(() => registerCidMap(new Uint8Array(8)), "invalid-argument");
  throwsCode(() => registerCidMaps(null), "invalid-argument");
  clearCidMaps();
  using cleared = Pdf.open(bytes);
  assert.equal(cleared.pageText(0), "\uFFFD\uFFFD\n\n");
});

test("registerCidMap accepts an encoding CMap, so 90ms-RKSJ-H text extracts (#268)", async () => {
  const bytes = buildPdf([
    "<</Type /Catalog /Pages 2 0 R>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1>>",
    "<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 50] /Contents 4 0 R /Resources <</Font <</J 5 0 R>>>>>>",
    "<</Length 44>>\nstream\nBT /J 10 Tf 5 15 Td <93FA967B8CEA41B1> Tj ET\nendstream",
    "<</Type /Font /Subtype /Type0 /BaseFont /Ryumin-Light /Encoding /90ms-RKSJ-H /DescendantFonts [6 0 R]>>",
    "<</Type /Font /Subtype /CIDFontType0 /BaseFont /Ryumin-Light /CIDSystemInfo <</Registry (Adobe) /Ordering (Japan1) /Supplement 2>>>>",
  ]);
  // Japan1's maps as the quire-cmaps package ships them, when it has been
  // built; minimal ones when it hasn't.
  const built = new URL("../../../target/fonts/quire-cmaps/node.js", import.meta.url);
  const text = (s) => new TextEncoder().encode(s);
  const maps = existsSync(built)
    ? await (await import(built)).loadCidMaps({ collections: ["Adobe-Japan1"] })
    : [
      text("/CMapName /Adobe-Japan1-UCS2 def 5 beginbfchar <0001> <65E5> <0002> <672C> <0003> <8A9E> <0022> <0041> <0147> <FF71> endbfchar"),
      text("/CMapName /90ms-RKSJ-H def 3 begincodespacerange <00> <80> <A0> <DF> <8140> <9FFC> endcodespacerange 5 begincidchar <93FA> 1 <967B> 2 <8CEA> 3 <41> 34 <B1> 327 endcidchar"),
    ];
  clearCidMaps();
  const names = registerCidMaps(maps);
  assert.ok(names.includes("Adobe-Japan1") && names.includes("90ms-RKSJ-H"), String(names));
  using pdf = Pdf.open(bytes);
  assert.equal(pdf.pageText(0), "日本語Aｱ\n\n");
  assert.equal(registerCidMap(text("/CMapName /Mine-H def 1 begincidchar <41> 1 endcidchar")), "Mine-H");
  clearCidMaps();
});

test("saveTo streams the same bytes save returns, sized up front (#53)", () => {
  for (const name of [...valid, "image.pdf"]) {
    using pdf = Pdf.open(corpus(name));
    for (const opts of [undefined, { xref: "classic" }, { compress: true }, { compress: true, images: true }]) {
      const whole = pdf.save(opts);
      let total = -1, begins = 0;
      const parts = [];
      const n = pdf.saveTo({
        begin(t) { total = t; begins++; },
        write(chunk) { assert.ok(chunk instanceof Uint8Array); parts.push(chunk.slice()); },
      }, opts);
      const joined = Buffer.concat(parts);
      assert.equal(begins, 1, name);
      assert.equal(total, whole.length, `${name} size announced`);
      assert.equal(n, whole.length);
      assert.ok(joined.equals(Buffer.from(whole)), `${name} ${JSON.stringify(opts)} identical`);
    }
  }
});

test("saveTo: begin is optional, incremental works, errors pass through", () => {
  using pdf = Pdf.open(corpus("classic.pdf"));
  const parts = [];
  pdf.saveTo({ write(c) { parts.push(c.slice()); } }, { incremental: true });
  assert.ok(Buffer.concat(parts).equals(corpus("classic.pdf")), "unchanged incremental save is the input");
  const boom = new Error("disk full");
  assert.throws(() => pdf.saveTo({ write() { throw boom; } }), (e) => e === boom);
  assert.throws(() => pdf.saveTo({ begin() { throw boom; }, write() {} }), (e) => e === boom);
  throwsCode(() => pdf.saveTo({}), "invalid-argument");
  throwsCode(() => pdf.saveTo(null), "invalid-argument");
  // The handle still works after a failed save.
  assert.ok(pdf.save().length > 0);
});

test("compress keeps fonts by default; subsetFonts: true subsets them (D41)", () => {
  const input = corpus("fonts-truetype-simple.pdf");
  const on = compress(input, { subsetFonts: true }).bytes;
  const off = compress(input).bytes;
  assert.equal(compress(input, { subsetFonts: false }).bytes.length, off.length);
  assert.ok(on.length * 2 < off.length, `${on.length} vs ${off.length}`);
  using pdf = Pdf.open(input);
  assert.equal(pdf.save({ compress: true }).length, off.length);
  assert.equal(pdf.save({ compress: true, subsetFonts: true }).length, on.length);
  throwsCode(() => pdf.save({ compress: true, subsetFonts: "yes" }), "invalid-argument");
  // The form's font is never subset.
  const form = corpus("fonts-truetype-acroform.pdf");
  assert.equal(compress(form, { subsetFonts: true }).bytes.length, compress(form).bytes.length);
});

test("trimVectors rounds page content numbers; incremental refuses it (D133)", () => {
  let body = "";
  for (let i = 0; i < 200; i++) body += `${(i * 1.234567).toFixed(6)} ${(i * 2.345678).toFixed(6)} ${(10.123456).toFixed(6)} ${(10.654321).toFixed(6)} re\n`;
  body += "f\n";
  const input = buildPdf([
    "<</Type /Catalog /Pages 2 0 R>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    "<</Type /Page /Parent 2 0 R /Contents 4 0 R>>",
    `<</Length ${body.length}>>\nstream\n${body}\nendstream`,
  ]);
  const plain = compress(input).bytes;
  const trimmed = compress(input, { trimVectors: true }).bytes;
  assert.ok(trimmed.length < plain.length * 0.9, `${trimmed.length} vs ${plain.length}`);
  using pdf = Pdf.open(input);
  assert.equal(pdf.save({ compress: true, trimVectors: true }).length, trimmed.length);
  assert.equal(pdf.save({ compress: true, trimVectors: false }).length, plain.length);
  // Drawn the same: the rectangles moved by at most 0.005 pt.
  using a = Pdf.open(plain, { strict: true });
  using b = Pdf.open(trimmed, { strict: true });
  const [x, y] = [a.renderPage(0, { scale: 1 }), b.renderPage(0, { scale: 1 })];
  let worst = 0;
  for (let i = 0; i < x.data.length; i++) worst = Math.max(worst, Math.abs(x.data[i] - y.data[i]));
  assert.ok(worst <= 8, `largest channel difference ${worst}`);
  // Merge passes it on.
  assert.ok(merge([input], { compress: true, trimVectors: true }).bytes.length < merge([input], { compress: true }).bytes.length);
  throwsCode(() => pdf.save({ trimVectors: "yes" }), "invalid-argument");
  throwsCode(() => pdf.save({ incremental: true, trimVectors: true }), "invalid-argument");
  throwsCode(() => compress(input, { trimVectors: 1 }), "invalid-argument");
});

test("clean drops unused resources and sanitizes content; incremental refuses it (D142)", () => {
  const body = "q BT /F1 12 Tf 10 10 Td (a) Tj ET Q Q foo";
  const input = buildPdf([
    "<</Type /Catalog /Pages 2 0 R>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200]>>",
    "<</Type /Page /Parent 2 0 R /Resources <</Font <</F1 5 0 R /F2 6 0 R>>>> /Contents 4 0 R>>",
    `<</Length ${body.length}>>\nstream\n${body}\nendstream`,
    "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica>>",
    "<</Type /Font /Subtype /Type1 /BaseFont /Courier>>",
  ]);
  const text = (b) => new TextDecoder("latin1").decode(b);
  using pdf = Pdf.open(input);
  const out = text(pdf.save({ xref: "classic", clean: true }));
  assert.match(out, /Helvetica/);
  assert.doesNotMatch(out, /Courier/);
  assert.match(text(pdf.save({ xref: "classic" })), /Courier/);
  assert.doesNotMatch(text(compress(input, { xref: "classic", clean: true }).bytes), /Courier/);
  assert.doesNotMatch(text(merge([input], { xref: "classic", clean: true }).bytes), /Courier/);
  using back = Pdf.open(pdf.save({ clean: true }), { strict: true });
  assert.equal(back.pageText(0).trim(), "a");
  throwsCode(() => pdf.save({ clean: "yes" }), "invalid-argument");
  throwsCode(() => pdf.save({ incremental: true, clean: true }), "invalid-argument");
});

test("rotate and delete pages in place (D42)", () => {
  const orig = buildPdf([
    "<</Type /Catalog /Pages 2 0 R>>",
    "<</Type /Pages /Kids [3 0 R 6 0 R] /Count 3 /MediaBox [0 0 300 400]>>",
    "<</Type /Page /Parent 2 0 R>>",
    "<</Type /Page /Parent 6 0 R /Contents 7 0 R>>",
    "<</Type /Page /Parent 6 0 R>>",
    "<</Type /Pages /Parent 2 0 R /Kids [4 0 R 5 0 R] /Count 2 /Rotate 90>>",
    "<</Length 0>>\nstream\n\nendstream",
  ]);
  const text = (b) => new TextDecoder("latin1").decode(b);
  using pdf = Pdf.open(orig);
  assert.equal(pdf.pageCount, 3);

  // Page 2 inherits /Rotate 90; a quarter turn makes it 180. Page 1 had none.
  pdf.rotate([2, 2], 90);
  pdf.rotate("1", -90);
  const rotated = text(pdf.save({ xref: "classic" }));
  assert.match(rotated, /\/Rotate 180/);
  assert.match(rotated, /\/Rotate 270/);

  pdf.deletePages("3");
  assert.equal(pdf.pageCount, 2);
  // Page 2 moved out of the node that carried /Rotate and /MediaBox: both
  // are now on the page itself.
  using back = Pdf.open(pdf.save(), { strict: true });
  assert.equal(back.pageCount, 2);
  const flat = text(pdf.save({ xref: "classic" }));
  assert.equal((flat.match(/\/MediaBox \[0 0 300 400\]/g) ?? []).length >= 2, true);

  // Still an ordinary edit: an incremental save keeps the original bytes.
  const inc = pdf.save({ incremental: true });
  assert.deepEqual(inc.subarray(0, orig.length), orig);
  using inc2 = Pdf.open(inc);
  assert.equal(inc2.pageCount, 2);

  throwsCode(() => pdf.rotate("1", 45), "invalid-argument");
  throwsCode(() => pdf.rotate(undefined, 90), "invalid-argument");
  throwsCode(() => pdf.rotate([3], 90), "invalid-argument");
  throwsCode(() => pdf.deletePages("1-2"), "invalid-argument");
  throwsCode(() => pdf.deletePages([0]), "invalid-argument");
  assert.equal(pdf.pageCount, 2);
});

test("pageInfo: boxes, inherited rotation, displayed size (#110)", () => {
  const orig = buildPdf([
    "<</Type /Catalog /Pages 2 0 R>>",
    "<</Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 300 400] /Rotate 90>>",
    "<</Type /Page /Parent 2 0 R /CropBox [10 20 210 420] /TrimBox [15 25 205 395] /UserUnit 2>>",
    "<</Type /Page /Parent 2 0 R /Rotate 0>>",
  ]);
  using pdf = Pdf.open(orig);
  assert.deepEqual(pdf.pageInfo(0), {
    mediaBox: [0, 0, 300, 400], cropBox: [10, 20, 210, 400], bleedBox: [10, 20, 210, 400],
    trimBox: [15, 25, 205, 395], artBox: [10, 20, 210, 400],
    rotate: 90, userUnit: 2, width: 760, height: 400,
  });
  const p2 = pdf.pageInfo(1);
  assert.deepEqual([p2.rotate, p2.width, p2.height], [0, 300, 400]);
  // Tracks in-place edits.
  pdf.rotate("2", 90);
  assert.deepEqual([pdf.pageInfo(1).width, pdf.pageInfo(1).height], [400, 300]);
  throwsCode(() => pdf.pageInfo(2), "invalid-argument");
  throwsCode(() => pdf.pageInfo(-1), "invalid-argument");
  throwsCode(() => pdf.pageInfo(1.5), "invalid-argument");
});

test("reorder pages in place (#102)", () => {
  const orig = buildPdf([
    "<</Type /Catalog /Pages 2 0 R /Outlines 9 0 R>>",
    "<</Type /Pages /Kids [3 0 R 6 0 R] /Count 3 /MediaBox [0 0 300 400]>>",
    "<</Type /Page /Parent 2 0 R /Contents 7 0 R>>",
    "<</Type /Page /Parent 6 0 R /Contents 8 0 R>>",
    "<</Type /Page /Parent 6 0 R /Contents 11 0 R>>",
    "<</Type /Pages /Parent 2 0 R /Kids [4 0 R 5 0 R] /Count 2 /Rotate 90 /MediaBox [0 0 100 200]>>",
    "<</Length 6>>\nstream\n(A) Tj\nendstream",
    "<</Length 6>>\nstream\n(B) Tj\nendstream",
    "<</Type /Outlines /First 10 0 R /Last 10 0 R /Count 1>>",
    "<</Title (Go to C) /Parent 9 0 R /Dest [5 0 R /Fit]>>",
    "<</Length 6>>\nstream\n(C) Tj\nendstream",
  ]);
  const text = (b) => new TextDecoder("latin1").decode(b);
  using pdf = Pdf.open(orig);
  pdf.reorder("3-1");
  const inc = pdf.save({ incremental: true });
  assert.deepEqual(inc.subarray(0, orig.length), orig);
  using back = Pdf.open(inc, { strict: true });
  assert.equal(back.pageCount, 3);
  // New /Kids order is C, B, A (objects 5, 4, 3); the outline still targets object 5.
  const tail = text(inc.subarray(orig.length));
  assert.match(tail, /\/Kids \[5 0 R 4 0 R 3 0 R\]/);
  assert.doesNotMatch(tail, /10 0 obj/);
  // Inherited /Rotate and /MediaBox moved onto the pages that had them.
  const obj = (n) => tail.match(new RegExp(`(?:^|\\n)${n} 0 obj([^]*?)endobj`))?.[1] ?? "";
  assert.match(obj(4), /\/Rotate 90/);
  assert.match(obj(4), /\/MediaBox \[0 0 100 200\]/);
  assert.match(obj(3), /\/MediaBox \[0 0 300 400\]/);
  assert.doesNotMatch(obj(3), /\/Rotate/);

  throwsCode(() => pdf.reorder([1, 2]), "invalid-argument");
  throwsCode(() => pdf.reorder([1, 1, 2]), "invalid-argument");
  throwsCode(() => pdf.reorder([1, 2, 4]), "invalid-argument");
  throwsCode(() => pdf.reorder([0, 1, 2]), "invalid-argument");
  throwsCode(() => pdf.reorder(undefined), "invalid-argument");
  pdf.reorder([1, 2, 3]);
  assert.equal(pdf.pageCount, 3);
});

test("merge with one bookmark per input (#103)", () => {
  const withOutline = buildPdf([
    "<</Type /Catalog /Pages 2 0 R /Outlines 4 0 R>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100]>>",
    "<</Type /Page /Parent 2 0 R>>",
    "<</Type /Outlines /First 5 0 R /Last 5 0 R /Count 1>>",
    "<</Title (Inner) /Parent 4 0 R /Dest [3 0 R /Fit]>>",
  ]);
  const plain = buildPdf([
    "<</Type /Catalog /Pages 2 0 R>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100]>>",
    "<</Type /Page /Parent 2 0 R>>",
  ]);
  const text = (b) => new TextDecoder("latin1").decode(b);
  using a = Pdf.open(withOutline);
  using b = Pdf.open(plain);
  using m = Pdf.merge([{ pdf: a, title: "first.pdf" }, b], { bookmarks: true });
  assert.equal(m.pageCount, 2);
  const out = text(m.save({ xref: "classic" }));
  assert.match(out, /\/Title \(first\.pdf\)/);
  assert.match(out, /\/Title \(Document 2\)/);
  assert.match(out, /\/Title \(Inner\)/);
  assert.match(out, /\/Count -1/);
  // Without the option, the outline is just the inputs' own items.
  using n = Pdf.merge([{ pdf: a, title: "ignored" }, b]);
  const plainOut = text(n.save({ xref: "classic" }));
  assert.doesNotMatch(plainOut, /first\.pdf|ignored|Document 2/);
  // One-shot form.
  const r = merge([{ data: withOutline, title: "x.pdf" }, { data: plain, title: "y.pdf" }], { bookmarks: true, xref: "classic" });
  assert.match(text(r.bytes), /\/Title \(x\.pdf\)[^]*\/Title \(y\.pdf\)|\/Title \(y\.pdf\)[^]*\/Title \(x\.pdf\)/);
  throwsCode(() => Pdf.merge([a], { bookmarks: "yes" }), "invalid-argument");
  throwsCode(() => Pdf.merge([{ pdf: a, title: 3 }], { bookmarks: true }), "invalid-argument");
  throwsCode(() => Pdf.merge([a], { outline: true }), "invalid-argument");
});

test("merge with dropStructureTree leaves no tagging (D190)", () => {
  const tagged = buildPdf([
    "<</Type /Catalog /Pages 2 0 R /StructTreeRoot 5 0 R /MarkInfo <</Marked true>>>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100]>>",
    "<</Type /Page /Parent 2 0 R /StructParents 0 /Annots [7 0 R]>>",
    "null",
    "<</Type /StructTreeRoot /K 6 0 R /ParentTree 8 0 R /ParentTreeNextKey 2>>",
    "<</Type /StructElem /S /P /P 5 0 R /Pg 3 0 R /K 0>>",
    "<</Type /Annot /Subtype /Link /Rect [0 0 10 10] /StructParent 1 /A <</S /URI /URI (https://example.com)>>>>",
    "<</Nums [0 [6 0 R] 1 6 0 R]>>",
  ]);
  const text = (b) => new TextDecoder("latin1").decode(b);
  const tags = /StructTreeRoot|StructElem|MarkInfo|StructParent/;
  using a = Pdf.open(tagged);
  using kept = Pdf.merge([a, a]);
  assert.match(text(kept.save({ xref: "classic" })), tags);
  using dropped = Pdf.merge([a, a], { dropStructureTree: true });
  assert.equal(dropped.pageCount, 2);
  assert.equal(dropped.warnings.length, 0);
  const out = text(dropped.save({ xref: "classic" }));
  assert.doesNotMatch(out, tags);
  assert.match(out, /example\.com/);
  // false is the default, byte for byte.
  using explicit = Pdf.merge([a, a], { dropStructureTree: false });
  assert.deepEqual(explicit.save(), kept.save());
  // One-shot form, with another merge option beside it.
  const r = merge([tagged, tagged], { dropStructureTree: true, bookmarks: true, xref: "classic" });
  assert.doesNotMatch(text(r.bytes), tags);
  assert.match(text(r.bytes), /\/Title \(Document 1\)/);
  throwsCode(() => Pdf.merge([a], { dropStructureTree: "yes" }), "invalid-argument");
  throwsCode(() => Pdf.merge([a], { dropStructureTree: 1 }), "invalid-argument");
  throwsCode(() => Pdf.merge([a], { dropStructure: true }), "invalid-argument");
});

test("saveAsync: image work on workers gives the bytes save gives (#54)", async () => {
  // Four separate inputs, so the merged file has four images to share out.
  const parts = [0, 1, 2, 3].map(() => Pdf.open(corpus("image.pdf")));
  using pdf = Pdf.merge(parts);
  for (const p of parts) p.free();
  const opts = { compress: true, images: { quality: 60, maxDpi: 100 } };
  const want = pdf.save(opts);
  for (const workers of [1, 3, 8]) {
    const got = await pdf.saveAsync({ ...opts, workers });
    assert.deepEqual(got, want, `workers: ${workers}`);
  }
  // Without images it is a plain save.
  assert.deepEqual(await pdf.saveAsync({ compress: true }), pdf.save({ compress: true }));

  // The Pdf cannot be edited while the work is pending.
  const pending = pdf.saveAsync({ ...opts, workers: 2 });
  throwsCode(() => pdf.rotate("1", 90), "invalid-argument");
  assert.deepEqual(await pending, want);
  pdf.rotate("1", 90); // fine again afterwards

  const one = await compressAsync(corpus("image.pdf"), { images: true, workers: 2 });
  assert.deepEqual(one.bytes, compress(corpus("image.pdf"), { images: true }).bytes);
  await assert.rejects(pdf.saveAsync({ images: true, workers: 0 }), { code: "invalid-argument" });
});

test("redact removes text under display rects and reports it", () => {
  using pdf = Pdf.open(corpus("classic.pdf"));
  const before = pdf.save();
  const r = pdf.redact(0, [[0, 0, 10000, 10000]]);
  assert.equal(typeof r.text.glyphs, "number");
  assert.ok(r.text.glyphs > 0 || r.lineArt.paths > 0 || r.images.painted > 0, JSON.stringify(r));
  const after = pdf.save();
  assert.notDeepEqual(after, before);
  using again = Pdf.open(after, { strict: true });
  assert.equal(again.pageCount, pdf.pageCount);
  throwsCode(() => pdf.redact(0, [[1, 2, 3]]), "invalid-argument");
  throwsCode(() => pdf.redact(0, [], { fill: [1, 2] }), "invalid-argument");
  const none = pdf.redact(0, [[0, 0, 1, 1]], { fill: null });
  assert.equal(none.annotations, 0);
});

test("redact keeps a stroked frame whose lines miss the box (D242)", () => {
  const content = "1 0 0 RG 4 w 10 10 380 480 re S";
  const input = buildPdf([
    "<</Type /Catalog /Pages 2 0 R>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 400 500]>>",
    "<</Type /Page /Parent 2 0 R /Contents 4 0 R>>",
    `<</Length ${content.length}>>\nstream\n${content}\nendstream`,
  ]);
  // A pixel on the frame's left side.
  const side = (pdf) => Array.from(pdf.renderPage(0).data.subarray((250 * 400 + 10) * 4, (250 * 400 + 10) * 4 + 3));
  using pdf = Pdf.open(input);
  const r = pdf.redact(0, [[100, 200, 200, 220]], { fill: [0, 0, 0] });
  assert.equal(r.lineArt.paths, 0);
  assert.deepEqual(side(pdf), [255, 0, 0]);
  using crossing = Pdf.open(input);
  assert.equal(crossing.redact(0, [[0, 200, 50, 220]], { fill: null }).lineArt.paths, 1);
  assert.deepEqual(side(crossing), [255, 255, 255]);
});

test("placeImage draws an image into the page, or as a stamp annotation", () => {
  using pdf = Pdf.open(corpus("classic.pdf"));
  const img = png(4, 3);
  const before = pdf.save();
  pdf.placeImage(0, img, [10, 10, 110, 60]);
  pdf.placeImage(0, img.buffer, [10, 100, 60, 150], { mode: "annotation", opacity: 0.5, fit: "fill" });
  const after = pdf.save();
  assert.ok(after.length > before.length);
  using again = Pdf.open(after, { strict: true });
  assert.equal(again.pageCount, pdf.pageCount);
  throwsCode(() => pdf.placeImage(0, img, [0, 0, 1]), "invalid-argument");
  throwsCode(() => pdf.placeImage(0, img, [0, 0, 1, 1], { fit: "cover" }), "invalid-argument");
  throwsCode(() => pdf.placeImage(0, new Uint8Array([1, 2, 3]), [0, 0, 1, 1]), "unsupported");
});

test("addFont and drawText write wrapped text that extracts (#138)", () => {
  const data = (name) => readFileSync(new URL(`../../core/tests/data/${name}`, import.meta.url));
  using pdf = Pdf.open(corpus("classic.pdf"));
  const latin = pdf.addFont(data("text-latin.ttf"));
  const cjk = pdf.addFont(new Uint8Array(data("text-cjk.ttc")).buffer, { index: 1 });
  assert.deepEqual(
    pdf.drawText(0, "Привет, Ωμέγα", [20, 20, 400, 60], { font: latin, size: 14, color: [0, 0, 1] }),
    { lines: 1, fits: true, missing: 0 },
  );
  assert.deepEqual(pdf.drawText(0, "日本語です。𠮟Ж", [20, 80, 400, 120], { font: cjk, align: "center" }),
    { lines: 1, fits: true, missing: 1 });
  const r = pdf.drawText(0, "one two three four five six seven", [20, 140, 70, 160], { font: "Times-Bold", lineHeight: 1 });
  assert.equal(r.fits, false);
  using again = Pdf.open(pdf.save(), { strict: true });
  const text = again.pageText(0);
  assert.ok(text.includes("Привет, Ωμέγα"), text);
  assert.ok(text.includes("日本語です。𠮟"), text);
  assert.ok(text.includes("one"), text);

  const cff = pdf.addFont(data("text-cff-cjk.otf")); // CFF outlines (D285)
  assert.deepEqual(pdf.drawText(0, "café 日本語", [20, 170, 400, 190], { font: cff }), { lines: 1, fits: true, missing: 0 });
  assert.match(pdf.pageText(0), /café 日本語/);
  throwsCode(() => pdf.addFont(new Uint8Array([1, 2, 3])), "unsupported");
  throwsCode(() => pdf.addFont(data("text-cjk.ttf"), { index: 1 }), "invalid-argument");
  throwsCode(() => pdf.drawText(0, "x", [0, 0, 10, 10], { font: "Symbol" }), "invalid-argument");
  throwsCode(() => pdf.drawText(0, "x", [0, 0, 10, 10], { font: { font: 99 } }), "invalid-argument");
  throwsCode(() => pdf.drawText(0, "x", [0, 0, 10, 10], { font: 0 }), "invalid-argument");
  throwsCode(() => pdf.drawText(0, "x", [0, 0, 10, 10], { align: "justify" }), "invalid-argument");
  throwsCode(() => pdf.drawText(0, "x", [0, 0, 10]), "invalid-argument");
  throwsCode(() => pdf.drawText(0, 5, [0, 0, 10, 10]), "invalid-argument");
});

test("Drawing and draw: paths, state, images and text (#139)", () => {
  const data = (name) => readFileSync(new URL(`../../core/tests/data/${name}`, import.meta.url));
  using pdf = Pdf.create();
  assert.equal(pdf.pageCount, 0);
  pdf.insertBlankPage(1, { width: 300, height: 200 });
  const latin = pdf.addFont(data("text-latin.ttf"));
  const d = new Drawing()
    .fillColor([1, 0, 0]).rect(10, 20, 50, 30).fill()
    .save().strokeColor(0).lineWidth(4).lineCap("round").lineJoin("bevel").miterLimit(2).dash([6, 3], 1)
    .moveTo(100, 20).lineTo(200, 20).curveTo(210, 30, 210, 40, 200, 50).close().stroke().restore()
    .save().rect(100, 100, 20, 20).clip("evenodd").opacity(0.5).blendMode("Multiply")
    .fillColor([0, 0, 0, 1]).rect(90, 90, 60, 60).fillStroke("evenodd").restore()
    .transform([1, 0, 0, 1, 0, 0])
    .image(png(4, 3), [200, 100, 280, 160], { fit: "fill" })
    .fillColor(0).text(10, 150, "Hello Привет", { font: latin, size: 14 }).text(10, 180, "a→b");
  assert.deepEqual(pdf.draw(0, d), { missing: 1 });
  const p = pdf.renderPage(0);
  const px = (x, y) => Array.from(p.data.subarray(y * p.stride + x * 4, y * p.stride + x * 4 + 3));
  assert.deepEqual(px(30, 30), [255, 0, 0]);
  assert.deepEqual(px(30, 60), [255, 255, 255]);
  using again = Pdf.open(pdf.save(), { strict: true });
  assert.ok(again.pageText(0).includes("Hello Привет"));

  // Behind and replace.
  const blue = new Drawing().fillColor([0, 0, 1]).rect(0, 0, 300, 200).fill();
  pdf.draw(0, blue, { mode: "behind" });
  assert.deepEqual(Array.from(pdf.renderPage(0).data.subarray(30 * p.stride + 120, 30 * p.stride + 123)), [255, 0, 0]);
  pdf.draw(0, blue, { mode: "replace" });
  assert.deepEqual(Array.from(pdf.renderPage(0).data.subarray(30 * p.stride + 120, 30 * p.stride + 123)), [0, 0, 255]);

  const before = pdf.save();
  throwsCode(() => pdf.draw(0, new Drawing().fill()), "invalid-argument");
  throwsCode(() => pdf.draw(0, new Drawing().moveTo(0, 0)), "invalid-argument");
  throwsCode(() => pdf.draw(0, new Drawing().restore()), "invalid-argument");
  throwsCode(() => pdf.draw(0, new Drawing().blendMode("Plus")), "invalid-argument");
  throwsCode(() => pdf.draw(0, new Drawing().fillColor([2, 0, 0])), "invalid-argument");
  throwsCode(() => pdf.draw(0, new Drawing().text(0, 0, "x", { font: "Arial" })), "invalid-argument");
  throwsCode(() => pdf.draw(0, new Drawing().rect(0, 0, 1, 1).fill().image(new Uint8Array([1, 2]), [0, 0, 1, 1])), "unsupported");
  assert.deepEqual(pdf.save(), before);
  throwsCode(() => pdf.draw(0, {}), "invalid-argument");
  throwsCode(() => pdf.draw(0, blue, { mode: "over" }), "invalid-argument");
  throwsCode(() => new Drawing().moveTo(NaN, 0), "invalid-argument");
  throwsCode(() => new Drawing().fillColor([1, 0]), "invalid-argument");
  throwsCode(() => new Drawing().fill("odd"), "invalid-argument");
  throwsCode(() => new Drawing().lineCap("flat"), "invalid-argument");
  throwsCode(() => new Drawing().text(0, 0, "x", { font: 0 }), "invalid-argument");
});

test("Drawing.text with hidden: unseen, selectable text stretched to a width", () => {
  using pdf = Pdf.create();
  pdf.insertBlankPage(1, { width: 300, height: 200 });
  const blank = pdf.renderPage(0).data;
  const d = new Drawing().text(20, 50, "Scanned words", { hidden: { width: 150 } });
  assert.deepEqual(pdf.draw(0, d), { missing: 0 });
  assert.deepEqual(pdf.renderPage(0).data, blank);
  using again = Pdf.open(pdf.save(), { strict: true });
  assert.equal(again.pageText(0).trim(), "Scanned words");
  const [quad] = again.search("Scanned words")[0].quads;
  assert.ok(Math.abs(quad[0] - 20) < 0.5 && Math.abs(quad[2] - 170) < 0.5, `${quad}`);
  // Text drawn after it is seen.
  const font = pdf.addFont(readFileSync(new URL("../../core/tests/data/text-latin.ttf", import.meta.url)));
  pdf.draw(0, new Drawing().text(20, 100, "Unseen", { font, hidden: { width: 40 } }).text(20, 150, "Seen", { font }));
  assert.notDeepEqual(pdf.renderPage(0).data, blank);
  const before = pdf.save();
  for (const width of [0, -1]) {
    throwsCode(() => pdf.draw(0, new Drawing().text(0, 0, "x", { hidden: { width } })), "invalid-argument");
  }
  assert.deepEqual(pdf.save(), before);
  for (const hidden of [true, null, {}, { width: "1" }, { width: NaN }, { width: Infinity }]) {
    throwsCode(() => new Drawing().text(0, 0, "x", { hidden }), "invalid-argument");
  }
});

test("addField, resetFields and calculationOrder (#137)", () => {
  using pdf = Pdf.create();
  pdf.insertBlankPage(1, { width: 300, height: 200 });
  pdf.addField(0, { type: "text", name: "name", rect: [10, 10, 150, 30], value: "Ada", tooltip: "Your name" });
  pdf.addField(0, { type: "checkbox", name: "agree", rect: [10, 40, 24, 54], checked: true });
  pdf.addField(0, { type: "radio", name: "size", options: [{ value: "S", rect: [10, 60, 24, 74] }, { value: "M", rect: [30, 60, 44, 74] }], value: "S" });
  pdf.addField(0, { type: "combo", name: "colour", rect: [10, 80, 150, 100], options: ["red", "blue"], value: "red" });
  pdf.addField(0, { type: "list", name: "pets", rect: [160, 10, 290, 70], options: ["cat", "dog"], selected: ["cat", "dog"], multiSelect: true });
  pdf.addField(0, { type: "button", name: "go", rect: [160, 80, 220, 100], caption: "Go", backgroundColor: [0, 0, 1], borderColor: null });
  pdf.addField(0, { type: "signature", name: "sig", rect: [10, 120, 150, 160], required: true });
  assert.throws(() => pdf.addField(0, { type: "text", name: "name", rect: [0, 0, 10, 10] }), /already exists/);
  assert.throws(() => pdf.addField(0, { type: "dial", name: "x", rect: [0, 0, 10, 10] }), /type is one of/);
  assert.throws(() => pdf.addField(0, { type: "text", name: "x", rect: [0, 0, 10] }), /rect/);

  using again = Pdf.open(pdf.save(), { strict: true });
  const f = Object.fromEntries(again.fields.map((x) => [x.name, x]));
  assert.deepEqual(Object.keys(f), ["name", "agree", "size", "colour", "pets", "go", "sig"]);
  assert.deepEqual(f.name.value, ["Ada"]);
  assert.deepEqual(f.agree.value, ["Yes"]);
  assert.deepEqual(f.size.value, ["S"]);
  assert.deepEqual(f.colour.value, ["red"]);
  assert.deepEqual(f.pets.value, ["cat", "dog"]);
  assert.equal(f.go.kind, "button");
  assert.equal(f.sig.required, true);
  // The button's background is painted.
  const p = again.renderPage(0);
  const px = (x, y) => Array.from(p.data.subarray(y * p.stride + x * 4, y * p.stride + x * 4 + 3));
  assert.deepEqual(px(165, 85), [0, 0, 255]);

  again.fill({ name: "Grace", agree: false, size: "M" });
  assert.equal(again.resetFields(["name"]), 1);
  assert.deepEqual(again.fields.find((x) => x.name === "name").value, ["Ada"]);
  assert.deepEqual(again.fields.find((x) => x.name === "agree").value, []);
  assert.equal(again.resetFields(), 5);
  assert.deepEqual(again.fields.find((x) => x.name === "agree").value, ["Yes"]);
  assert.deepEqual(again.fields.find((x) => x.name === "size").value, ["S"]);
  assert.deepEqual(again.calculationOrder, []);
});

test("pageText dehyphenate joins words broken across lines (D106)", () => {
  const content = "BT /F1 10 Tf 20 150 Td (an exam-) Tj 0 -12 Td (ple. See-) Tj 0 -12 Td (Also) Tj ET";
  using pdf = Pdf.open(buildPdf([
    "<</Type /Catalog /Pages 2 0 R>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1>>",
    "<</Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R /Resources <</Font <</F1 5 0 R>>>>>>",
    `<</Length ${content.length}>>\nstream\n${content}\nendstream`,
    "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica>>",
  ]));
  assert.equal(pdf.pageText(0), "an exam-\nple. See-\nAlso\n\n");
  assert.equal(pdf.pageText(0, { dehyphenate: true }), "an example. See-\nAlso\n\n");
  throwsCode(() => pdf.pageText(0, { dehyphenate: 1 }), "invalid-argument");
  throwsCode(() => pdf.pageText(0, { dehyphenate: true, format: "html" }), "invalid-argument");
});

test("pageText and textPage extract text with layout and boxes (#126)", () => {
  using pdf = Pdf.open(corpus("fonts-truetype-simple.pdf"));
  assert.equal(pdf.pageText(0), "Hello World café\n\n");
  assert.equal(pdf.pageText(1, { dedupe: false, ligatures: true, readingOrder: false }), "Quire subsets fonts\n\n");
  const t = pdf.textPage(0);
  const { width, height } = pdf.pageInfo(0);
  assert.deepEqual([t.width, t.height], [width, height]);
  assert.equal(t.blocks.length, 1);
  const line = t.blocks[0].lines[0];
  assert.equal(line.text, "Hello World café");
  assert.deepEqual(line.dir, [1, 0]);
  assert.equal(line.vertical, false);
  const [x0, y0, x1, y1] = line.bbox;
  assert.ok(x0 >= 0 && y0 >= 0 && x1 <= width && y1 <= height && x0 < x1 && y0 < y1, JSON.stringify(line.bbox));
  const span = line.spans[0];
  assert.equal(typeof span.font, "string");
  assert.match(span.color, /^#[0-9a-f]{6}$/);
  assert.equal(span.chars, undefined);
  assert.equal(line.spans.map((s) => s.text).join(""), line.text);
  const chars = pdf.textPage(0, { chars: true }).blocks[0].lines[0].spans.flatMap((s) => s.chars);
  assert.equal(chars.map((c) => c.c).join(""), "Hello World café");
  assert.equal(chars[0].quad.length, 8);
  assert.equal(chars[0].origin.length, 2);
  throwsCode(() => pdf.pageText(2), "invalid-argument");
  throwsCode(() => pdf.pageText(-1), "invalid-argument");
  throwsCode(() => pdf.pageText(0, { dedupe: 1 }), "invalid-argument");
  throwsCode(() => pdf.textPage(0, { chars: "yes" }), "invalid-argument");
  throwsCode(() => pdf.textPage(0, null), "invalid-argument");
});

test("search finds text with quads, and pageText writes HTML (#127)", () => {
  using pdf = Pdf.open(corpus("fonts-truetype-simple.pdf"));
  const hits = pdf.search("world");
  assert.equal(hits.length, 1);
  assert.equal(hits[0].page, 0);
  assert.equal(hits[0].quads.length, 1);
  assert.equal(hits[0].quads[0].length, 8);
  const word = pdf.textPage(0, { chars: true }).blocks[0].lines[0].spans.flatMap((s) => s.chars).find((c) => c.c === "W");
  // The match starts where "W" does (textPage rounds to 3 decimals).
  for (let i = 0; i < 2; i++) assert.ok(Math.abs(hits[0].quads[0][i] - word.quad[i]) < 1e-3, `${hits[0].quads[0]} vs ${word.quad}`);
  assert.equal(pdf.search("World", { caseSensitive: true }).length, 1);
  assert.equal(pdf.search("world", { caseSensitive: true }).length, 0);
  assert.deepEqual(pdf.search("subsets", { page: 1 }).map((h) => h.page), [1]);
  assert.equal(pdf.search("subsets", { page: 0 }).length, 0);
  assert.deepEqual(pdf.search("   "), []);
  throwsCode(() => pdf.search(1), "invalid-argument");
  throwsCode(() => pdf.search("a", { page: 9 }), "invalid-argument");
  throwsCode(() => pdf.search("a", { caseSensitive: "no" }), "invalid-argument");
  const html = pdf.pageText(0, { format: "html" });
  assert.match(html, /^<div class="page" style="position:relative;width:[\d.]+pt;height:[\d.]+pt">/);
  assert.match(html, />Hello World café<\/span>/);
  throwsCode(() => pdf.pageText(0, { format: "pdf" }), "invalid-argument");
});

/** A w × h 8-bit gray PNG of text-like strokes: ink 25, paper 235, noise. */
function scanPng(w, h) {
  let seed = 0x9e3779b9;
  const rnd = (n) => { seed ^= seed << 13; seed ^= seed >>> 17; seed ^= seed << 5; return (seed >>> 0) % n; };
  const px = new Uint8Array(w * h).fill(235);
  for (let line = 0; line < Math.floor(h / 36); line++) {
    for (let x = 30; x + 20 < w; ) {
      const gw = rnd(9) + 4;
      for (let y = line * 36 + 8; y < line * 36 + 22; y++) {
        for (let xx = x - 1; xx <= x + gw; xx++) px[y * w + xx] = xx < x || xx === x + gw ? 235 - 21 * (rnd(9) + 1) : 25;
      }
      x += gw + rnd(8) + 4;
    }
  }
  const raw = Buffer.alloc(h * (1 + w));
  for (let y = 0; y < h; y++) {
    for (let x = 0; x < w; x++) raw[y * (1 + w) + 1 + x] = Math.max(0, Math.min(255, px[y * w + x] + rnd(21) - 10));
  }
  const chunk = (type, body) => {
    const out = Buffer.alloc(12 + body.length);
    out.writeUInt32BE(body.length, 0);
    out.write(type, 4, "latin1");
    body.copy(out, 8);
    out.writeUInt32BE(crc32(out.subarray(4, 8 + body.length)), 8 + body.length);
    return out;
  };
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(w, 0); ihdr.writeUInt32BE(h, 4); ihdr[8] = 8; ihdr[9] = 0;
  return new Uint8Array(Buffer.concat([
    Buffer.from("\x89PNG\r\n\x1a\n", "latin1"), chunk("IHDR", ihdr), chunk("IDAT", deflateSync(raw)), chunk("IEND", Buffer.alloc(0)),
  ]));
}

test("images.bilevel stores black-and-white scans as 1-bit (D135)", async () => {
  const { bytes } = imagesToPdf([scanPng(900, 1200)], { dpi: 300 });
  using pdf = Pdf.open(bytes);
  const latin = (b) => Buffer.from(b).toString("latin1");
  const plain = pdf.save({ images: true });
  const opts = { images: { bilevel: true } };
  const scan = pdf.save(opts);
  assert.match(latin(scan), /\/CCITTFaxDecode/);
  assert.match(latin(scan), /\/BitsPerComponent\s+1/);
  assert.doesNotMatch(latin(plain), /\/CCITTFaxDecode/);
  assert.ok(scan.length * 3 < plain.length, `${scan.length} vs ${plain.length}`);
  // It renders as the scan did: same brightness, within D23's limit.
  using again = Pdf.open(scan, { strict: true });
  const a = pdf.renderPage(0, { format: "gray" }).data;
  const b = again.renderPage(0, { format: "gray" }).data;
  let diff = 0;
  for (let i = 0; i < a.length; i++) diff += Math.abs(a[i] - b[i]);
  assert.ok(diff / a.length < 6, `mean difference ${diff / a.length}`);
  // A dpi of 300 is what true means; one-shot compress and workers agree.
  assert.deepEqual(pdf.save({ images: { bilevel: 300 } }), scan);
  assert.deepEqual(compress(bytes, opts).bytes, pdf.save({ compress: true, ...opts }));
  assert.deepEqual(await pdf.saveAsync({ ...opts, workers: 2 }), scan);
  // Drawn at 300 dpi, 1-bit at 150 dpi halves the pixels each way.
  assert.match(latin(pdf.save({ images: { bilevel: 150 } })), /\/Width\s+450/);
  // Off by default, and validated.
  assert.deepEqual(pdf.save({ images: { bilevel: false } }), plain);
  for (const bilevel of ["yes", 0, -1, 1.5]) throwsCode(() => pdf.save({ images: { bilevel } }), "invalid-argument");
});

function photoPng(w, h) {
  const raw = Buffer.alloc(h * (1 + 3 * w));
  for (let y = 0; y < h; y++) {
    for (let x = 0; x < w; x++) {
      for (let c = 0; c < 3; c++) {
        const v = 128 + 60 * Math.sin(x * 0.05) + 40 * Math.cos(y * 0.07 + c) + (((y * w + x) * 7919 + c) % 13) - 6;
        raw[y * (1 + 3 * w) + 1 + 3 * x + c] = Math.max(0, Math.min(255, Math.round(v)));
      }
    }
  }
  const chunk = (type, body) => {
    const out = Buffer.alloc(12 + body.length);
    out.writeUInt32BE(body.length, 0);
    out.write(type, 4, "latin1");
    body.copy(out, 8);
    out.writeUInt32BE(crc32(out.subarray(4, 8 + body.length)), 8 + body.length);
    return out;
  };
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(w, 0); ihdr.writeUInt32BE(h, 4); ihdr[8] = 8; ihdr[9] = 2;
  return new Uint8Array(Buffer.concat([
    Buffer.from("\x89PNG\r\n\x1a\n", "latin1"), chunk("IHDR", ihdr), chunk("IDAT", deflateSync(raw)), chunk("IEND", Buffer.alloc(0)),
  ]));
}

test("images.minSsim picks each JPEG's quality by similarity (D136)", async () => {
  const { bytes } = imagesToPdf([photoPng(600, 400)], { dpi: 150 });
  using pdf = Pdf.open(bytes);
  const fixed = pdf.save({ images: { quality: 90 } });
  const opts = { images: { quality: 90, minQuality: 30, minSsim: 0.955 } };
  const picked = pdf.save(opts);
  assert.ok(picked.length < fixed.length * 0.85, `${picked.length} vs ${fixed.length}`);
  // It still looks the same: within D23's mean difference.
  using again = Pdf.open(picked, { strict: true });
  const a = pdf.renderPage(0, { format: "gray" }).data;
  const b = again.renderPage(0, { format: "gray" }).data;
  let diff = 0;
  for (let i = 0; i < a.length; i++) diff += Math.abs(a[i] - b[i]);
  assert.ok(diff / a.length < 6, `mean difference ${diff / a.length}`);
  // One-shot compress and workers agree; a target no copy reaches is
  // `quality`, and null is off.
  assert.deepEqual(compress(bytes, opts).bytes, pdf.save({ compress: true, ...opts }));
  assert.deepEqual(await pdf.saveAsync({ ...opts, workers: 2 }), picked);
  assert.deepEqual(pdf.save({ images: { quality: 90, minSsim: 1 } }), fixed);
  assert.deepEqual(pdf.save({ images: { quality: 90, minSsim: null } }), fixed);
  for (const minSsim of ["0.9", 0, -0.5, 1.5, NaN]) throwsCode(() => pdf.save({ images: { minSsim } }), "invalid-argument");
  for (const minQuality of [0, 101, 1.5, "30"]) throwsCode(() => pdf.save({ images: { minSsim: 0.9, minQuality } }), "invalid-argument");
});

function bandsPng(w, h) {
  const colours = [[255, 255, 255], [200, 30, 30], [30, 30, 200], [0, 0, 0], [250, 220, 0]];
  const raw = Buffer.alloc(h * (1 + 3 * w));
  for (let y = 0; y < h; y++) {
    for (let x = 0; x < w; x++) {
      const c = colours[(Math.floor(x / 50) + Math.floor(y / 60)) % 5];
      for (let k = 0; k < 3; k++) raw[y * (1 + 3 * w) + 1 + 3 * x + k] = c[k];
    }
  }
  const chunk = (type, body) => {
    const out = Buffer.alloc(12 + body.length);
    out.writeUInt32BE(body.length, 0);
    out.write(type, 4, "latin1");
    body.copy(out, 8);
    out.writeUInt32BE(crc32(out.subarray(4, 8 + body.length)), 8 + body.length);
    return out;
  };
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(w, 0); ihdr.writeUInt32BE(h, 4); ihdr[8] = 8; ihdr[9] = 2;
  return new Uint8Array(Buffer.concat([
    Buffer.from("\x89PNG\r\n\x1a\n", "latin1"), chunk("IHDR", ihdr), chunk("IDAT", deflateSync(raw)), chunk("IEND", Buffer.alloc(0)),
  ]));
}

test("images.minPalettePsnr stores few-colour images as palettes (D137)", async () => {
  // Five-colour RGB line art, which the lossy pass otherwise keeps.
  const { bytes } = imagesToPdf([bandsPng(500, 300)], { dpi: 150 });
  using pdf = Pdf.open(bytes);
  const latin = (b) => Buffer.from(b).toString("latin1");
  const lossy = pdf.save({ images: true });
  assert.doesNotMatch(latin(lossy), /\/Indexed/);
  const opts = { images: { minPalettePsnr: 40 } };
  const pal = pdf.save(opts);
  assert.match(latin(pal), /\/Indexed\s*\/DeviceRGB\s*4/);
  assert.match(latin(pal), /\/BitsPerComponent\s+4/);
  assert.ok(pal.length < lossy.length, `${pal.length} vs ${lossy.length}`);
  // Exact: it renders as before.
  using again = Pdf.open(pal, { strict: true });
  assert.deepEqual(again.renderPage(0).data, pdf.renderPage(0).data);
  // One-shot compress and workers agree; null is off.
  assert.deepEqual(compress(bytes, opts).bytes, pdf.save({ compress: true, ...opts }));
  assert.deepEqual(await pdf.saveAsync({ ...opts, workers: 2 }), pal);
  assert.deepEqual(pdf.save({ images: { minPalettePsnr: null } }), lossy);
  for (const minPalettePsnr of ["40", 0, -1, 101, NaN, true]) throwsCode(() => pdf.save({ images: { minPalettePsnr } }), "invalid-argument");
});

test("saveToTarget keeps the gentlest step that fits (D141)", async () => {
  const { bytes } = imagesToPdf([photoPng(1200, 800)], { dpi: 300 });
  using pdf = Pdf.open(bytes);
  const ladder = targetLadder();
  assert.equal(ladder.length, 5);
  assert.deepEqual(ladder[1], { images: { quality: 85, maxDpi: 150, minQuality: 45, minSsim: 0.955, minPalettePsnr: 40, bilevel: 300 }, trimVectors: true });
  const lossless = pdf.save({ compress: true });
  // Fits lossless: one save, the same bytes.
  let r = pdf.saveToTarget(lossless.length);
  assert.deepEqual([r.step, r.fit, r.tries], [0, true, 1]);
  assert.deepEqual(r.bytes, lossless);
  // A third of it: a lossy step, the same bytes as that step saved directly.
  const target = Math.floor(lossless.length / 3);
  r = pdf.saveToTarget(target);
  assert.ok(r.fit && r.step >= 1 && r.bytes.length <= target && r.tries <= 4, JSON.stringify({ ...r, bytes: r.bytes.length }));
  const s = ladder[r.step - 1];
  assert.deepEqual(r.bytes, pdf.save({ compress: true, images: { ...s.images, grayscale: false }, trimVectors: s.trimVectors }));
  using again = Pdf.open(r.bytes, { strict: true });
  assert.equal(again.pageCount, 1);
  // Nothing fits: the smallest output.
  r = pdf.saveToTarget(100);
  assert.deepEqual([r.step, r.fit], [5, false]);
  // Workers and the one-shot functions agree.
  const sync = pdf.saveToTarget(target);
  const viaWorkers = await pdf.saveToTargetAsync(target, { workers: 2 });
  assert.deepEqual([viaWorkers.step, viaWorkers.bytes], [sync.step, sync.bytes]);
  const one = compressToTarget(bytes, target);
  assert.deepEqual([one.step, one.bytes], [sync.step, sync.bytes]);
  assert.ok(Array.isArray(one.warnings));
  const oneAsync = await compressToTargetAsync(bytes, target, { workers: 2 });
  assert.deepEqual(oneAsync.bytes, sync.bytes);
  // Grayscale skips lossless.
  r = pdf.saveToTarget(lossless.length, { grayscale: true });
  assert.deepEqual([r.step, r.fit], [1, true]);
  for (const t of [0, -5, 1.5, "100", NaN, undefined]) throwsCode(() => pdf.saveToTarget(t), "invalid-argument");
  throwsCode(() => pdf.saveToTarget(1000, { images: true }), "invalid-argument");
  throwsCode(() => pdf.saveToTarget(1000, { grayscale: 1 }), "invalid-argument");
});

test("lastSaveReport and the report on every compress result say what the save wrote (D212)", async () => {
  const zero = { imagesConsidered: 0, imagesJpeg: 0, imagesPalette: 0, imagesLossless: 0, imagesBilevel: 0, fontsEmbedded: 0, fontsSubset: 0, streamsTrimmed: 0 };
  const { bytes } = imagesToPdf([photoPng(1200, 800)], { dpi: 300 });
  using pdf = Pdf.open(bytes);
  // Null before a save; a save that throws leaves it null.
  assert.equal(pdf.lastSaveReport, null);
  throwsCode(() => pdf.save({ incremental: true, compress: true }), "invalid-argument");
  assert.equal(pdf.lastSaveReport, null);
  pdf.save();
  assert.deepEqual(pdf.lastSaveReport, zero);
  // The photo is considered and written as a JPEG.
  const lossy = pdf.save({ compress: true, images: true });
  const jpeg = { ...zero, imagesConsidered: 1, imagesJpeg: 1 };
  assert.deepEqual(pdf.lastSaveReport, jpeg);
  // A failing save keeps the report of the one before.
  throwsCode(() => pdf.save({ incremental: true, compress: true }), "invalid-argument");
  assert.deepEqual(pdf.lastSaveReport, jpeg);
  // saveTo and saveAsync record it too, the same for the same options.
  pdf.save();
  pdf.saveTo({ write() {} }, { compress: true, images: true });
  assert.deepEqual(pdf.lastSaveReport, jpeg);
  pdf.save();
  const viaWorkers = await pdf.saveAsync({ compress: true, images: true, workers: 2 });
  assert.deepEqual(viaWorkers, lossy);
  assert.deepEqual(pdf.lastSaveReport, jpeg);
  // The result is a copy: changing it changes nothing.
  pdf.lastSaveReport.imagesJpeg = 99;
  assert.deepEqual(pdf.lastSaveReport, jpeg);
  // One-shot compress, sync and async.
  assert.deepEqual(compress(bytes).report, zero);
  assert.deepEqual(compress(bytes, { images: true }).report, jpeg);
  assert.deepEqual((await compressAsync(bytes, { images: true, workers: 2 })).report, jpeg);
  // Fonts and trimmed streams.
  const fonts = compress(corpus("fonts-truetype-simple.pdf"), { subsetFonts: true }).report;
  assert.ok(fonts.fontsEmbedded >= 1 && fonts.fontsSubset >= 1 && fonts.fontsSubset <= fonts.fontsEmbedded, JSON.stringify(fonts));
  assert.equal(compress(corpus("fonts-truetype-simple.pdf")).report.fontsSubset, 0);
  assert.equal(compress(corpus("fonts-truetype-acroform.pdf"), { subsetFonts: true }).report.fontsSubset, 0);
  let body = "";
  for (let i = 0; i < 50; i++) body += `${(i * 1.234567).toFixed(6)} ${(i * 2.345678).toFixed(6)} 10.123456 10.654321 re\n`;
  body += "f\n";
  const vectors = buildPdf([
    "<</Type /Catalog /Pages 2 0 R>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800]>>",
    "<</Type /Page /Parent 2 0 R /Contents 4 0 R>>",
    `<</Length ${body.length}>>\nstream\n${body}\nendstream`,
  ]);
  assert.equal(compress(vectors, { trimVectors: true }).report.streamsTrimmed, 1);
  assert.equal(compress(vectors).report.streamsTrimmed, 0);
});

test("saveToTarget and compressToTarget carry the report of the save they kept (D212)", async () => {
  const { bytes } = imagesToPdf([photoPng(1200, 800)], { dpi: 300 });
  using pdf = Pdf.open(bytes);
  const ladder = targetLadder();
  const lossless = pdf.save({ compress: true });
  // Lossless: no image work.
  let r = pdf.saveToTarget(lossless.length);
  assert.equal(r.step, 0);
  assert.equal(r.report.imagesConsidered, 0);
  assert.deepEqual(pdf.lastSaveReport, r.report);
  // A lossy step: the report is that step's own save, not the last try's.
  const target = Math.floor(lossless.length / 3);
  r = pdf.saveToTarget(target);
  assert.ok(r.fit && r.step >= 1);
  const s = ladder[r.step - 1];
  pdf.save({ compress: true, images: { ...s.images, grayscale: false }, trimVectors: s.trimVectors });
  assert.deepEqual(r.report, pdf.lastSaveReport);
  assert.deepEqual([r.report.imagesConsidered, r.report.imagesJpeg], [1, 1]);
  // Nothing fits: the smallest output's report.
  r = pdf.saveToTarget(100);
  assert.equal(r.step, 5);
  const last = ladder[4];
  pdf.save({ compress: true, images: { ...last.images, grayscale: false }, trimVectors: last.trimVectors });
  assert.deepEqual(r.report, pdf.lastSaveReport);
  // Async, and the one-shot functions.
  const sync = pdf.saveToTarget(target);
  const viaWorkers = await pdf.saveToTargetAsync(target, { workers: 2 });
  assert.deepEqual(viaWorkers.report, sync.report);
  assert.deepEqual(compressToTarget(bytes, target).report, sync.report);
  assert.deepEqual((await compressToTargetAsync(bytes, target, { workers: 2 })).report, sync.report);
  // Grayscale skips lossless: step 1 is gray Flate or JPEG, and counted.
  r = pdf.saveToTarget(lossless.length, { grayscale: true });
  assert.equal(r.step, 1);
  assert.equal(r.report.imagesConsidered, 1);
});

test("stripHidden leaves out editor data and thumbnails, through every save (D219)", async () => {
  const stream = (dict, data) => `<<${dict} /Length ${data.length}>>\nstream\n${data}\nendstream`;
  const gray = "/Width 8 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8";
  const input = buildPdf([
    "<</Type /Catalog /Pages 2 0 R /PieceInfo <</A <</P (HIDDEN-catalog)>>>>>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100]>>",
    "<</Type /Page /Parent 2 0 R /Contents 4 0 R /Thumb 5 0 R /PieceInfo <</A <</P (HIDDEN-page)>>>> /Resources <</XObject <</Im 6 0 R>>>>>>",
    stream("", "q 50 0 0 50 0 0 cm /Im Do Q"),
    stream(gray, "HIDDEN!!"),
    stream(`/Type /XObject /Subtype /Image ${gray} /OPI <</2.0 <</F (HIDDEN-opi)>>>>`, "SHOWNPIX"),
  ]);
  const text = (b) => new TextDecoder("latin1").decode(b);
  const plain = { xref: "classic" };
  using pdf = Pdf.open(input);
  assert.match(text(pdf.save(plain)), /HIDDEN-catalog[\s\S]*HIDDEN!!|HIDDEN!![\s\S]*HIDDEN-catalog/);
  const clean = (bytes, via) => {
    assert.doesNotMatch(text(bytes), /HIDDEN|\/PieceInfo|\/Thumb|\/OPI/, via);
    assert.match(text(bytes), /SHOWNPIX/, via);
  };
  clean(pdf.save({ ...plain, stripHidden: true }), "save");
  const chunks = [];
  pdf.saveTo({ write(c) { chunks.push(Uint8Array.from(c)); } }, { ...plain, stripHidden: true });
  clean(Buffer.concat(chunks), "saveTo");
  clean(await pdf.saveAsync({ ...plain, stripHidden: true, images: true, workers: 1 }), "saveAsync");
  clean(compress(input, { ...plain, stripHidden: true }).bytes, "compress");
  clean((await compressAsync(input, { ...plain, stripHidden: true, workers: 1 })).bytes, "compressAsync");
  clean(compressToTarget(input, 1e6, { ...plain, stripHidden: true }).bytes, "compressToTarget");
  clean((await compressToTargetAsync(input, 1e6, { ...plain, stripHidden: true, workers: 1 })).bytes, "compressToTargetAsync");
  clean(pdf.saveToTarget(1e6, { ...plain, stripHidden: true }).bytes, "saveToTarget");
  clean(merge([input], { ...plain, stripHidden: true }).bytes, "merge");
  imagesToPdf([png(3, 3)], { stripHidden: true });
  throwsCode(() => pdf.save({ stripHidden: "yes" }), "invalid-argument");
  throwsCode(() => pdf.save({ incremental: true, stripHidden: true }), "invalid-argument");
});

test("imageInfo reads a JPEG's or PNG's size as placeImage draws it (D220)", () => {
  assert.deepEqual(imageInfo(png(4, 3)), { width: 4, height: 3, format: "png", orientation: 1 });
  assert.deepEqual(imageInfo(png(4, 3).slice().buffer), { width: 4, height: 3, format: "png", orientation: 1 });
  // A header-only JPEG, 7 × 3, with an EXIF orientation.
  const jpeg = (o) => new Uint8Array([
    0xff, 0xd8,
    0xff, 0xe1, 0, 34, ...Buffer.from("Exif\0\0MM\0*"), 0, 0, 0, 8, 0, 1, 1, 0x12, 0, 3, 0, 0, 0, 1, 0, o, 0, 0, 0, 0, 0, 0,
    0xff, 0xc0, 0, 11, 8, 0, 3, 0, 7, 1, 1, 0x11, 0,
    0xff, 0xda,
  ]);
  for (let o = 1; o <= 8; o++) {
    const [width, height] = o >= 5 ? [3, 7] : [7, 3];
    assert.deepEqual(imageInfo(jpeg(o)), { width, height, format: "jpeg", orientation: o }, `orientation ${o}`);
  }
  throwsCode(() => imageInfo(png(4, 3).subarray(0, 40)), "syntax");
  throwsCode(() => imageInfo(jpeg(1).subarray(0, 20)), "syntax");
  throwsCode(() => imageInfo(new Uint8Array([1, 2, 3])), "unsupported");
  throwsCode(() => imageInfo(corpus("classic.pdf")), "unsupported");
  throwsCode(() => imageInfo("x.png"), "invalid-argument");
});

test("placeImage and imageInfo take a GIF and a TIFF (D229)", () => {
  const img = (n) => readFileSync(new URL(`../../core/tests/data/images/${n}`, import.meta.url));
  for (const [n, format] of [["trans-interlaced.gif", "gif"], ["rgb-lzw.tif", "tiff"]]) {
    assert.deepEqual(imageInfo(img(n)), { width: 37, height: 23, format, orientation: 1 }, n);
    using pdf = Pdf.open(corpus("classic.pdf"));
    const before = pdf.save().length;
    pdf.placeImage(0, img(n), [10, 10, 47, 33]);
    assert.ok(pdf.save().length > before, n);
  }
});

test("redact drops the structure text and thumbnail of what it removed (D218)", () => {
  const content = "/P <</MCID 0>> BDC BT /F1 20 Tf 10 160 Td (secret) Tj ET EMC /P <</MCID 1>> BDC BT /F1 20 Tf 10 20 Td (public) Tj ET EMC";
  const input = buildPdf([
    "<</Type /Catalog /Pages 2 0 R /StructTreeRoot 6 0 R>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 200]>>",
    "<</Type /Page /Parent 2 0 R /Contents 4 0 R /Thumb 9 0 R /StructParents 0 /Resources <</Font <</F1 5 0 R>>>>>>",
    `<</Length ${content.length}>>\nstream\n${content}\nendstream`,
    "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica>>",
    "<</Type /StructTreeRoot /K [7 0 R 8 0 R] /ParentTree <</Nums [0 [7 0 R 8 0 R]]>>>>",
    "<</S /P /P 6 0 R /Pg 3 0 R /K 0 /Alt (ALT-secret)>>",
    "<</S /P /P 6 0 R /Pg 3 0 R /K 1 /Alt (ALT-public)>>",
    "<</Width 8 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Length 8>>\nstream\nTHUMBPIX\nendstream",
  ]);
  using pdf = Pdf.open(input);
  const r = pdf.redact(0, [[0, 0, 200, 60]]);
  assert.equal(r.text.glyphs, 6);
  const out = new TextDecoder("latin1").decode(pdf.save({ xref: "classic" }));
  assert.doesNotMatch(out, /ALT-secret|THUMBPIX|\/Thumb/);
  assert.match(out, /ALT-public/);
});

test("redact reports what it couldn't read and kept for it (D234)", () => {
  // Page 2 shares page 1's resources and its content can't be decoded: it
  // might draw the image page 1 drew, so the original stays and is counted.
  const draw = "q 200 0 0 200 0 0 cm /Im Do Q";
  const input = buildPdf([
    "<</Type /Catalog /Pages 2 0 R>>",
    "<</Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 200 200] /Resources <</XObject <</Im 7 0 R>>>>>>",
    "<</Type /Page /Parent 2 0 R /Contents 5 0 R>>",
    "<</Type /Page /Parent 2 0 R /Contents 6 0 R>>",
    `<</Length ${draw.length}>>\nstream\n${draw}\nendstream`,
    "<</Filter /NoSuchDecode /Length 12>>\nstream\n0 0 9 9 re f\nendstream",
    "<</Type /XObject /Subtype /Image /Width 8 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Length 8>>\nstream\nSECRETPX\nendstream",
  ]);
  using pdf = Pdf.open(input);
  const r = pdf.redact(0, [[0, 0, 200, 200]]);
  assert.equal(r.unreadable, 1);
  assert.equal(r.keptUnreadable, 1);
  using clean = Pdf.open(corpus("classic.pdf"));
  const c = clean.redact(0, [[0, 0, 10000, 10000]]);
  assert.deepEqual([c.unreadable, c.keptUnreadable], [0, 0]);
});

test("a path the page left open isn't painted by draw or a redact fill (D243)", () => {
  const content = "40 40 m 200 40 l 200 100 l";
  const input = buildPdf([
    "<</Type /Catalog /Pages 2 0 R>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 200]>>",
    "<</Type /Page /Parent 2 0 R /Contents 4 0 R>>",
    `<</Length ${content.length}>>\nstream\n${content}\nendstream`,
  ]);
  // On the old path as written and mirrored: its two lines and the inside.
  const old = [[120, 160], [200, 130], [180, 150], [120, 40], [200, 70], [180, 50]];
  const check = (pdf, mark) => {
    const { data, width } = pdf.renderPage(0);
    const at = ([x, y]) => [...data.slice(4 * (y * width + x), 4 * (y * width + x) + 3)];
    for (const p of old) assert.deepEqual(at(p), [255, 255, 255], `${p}`);
    assert.deepEqual(at(mark), [255, 0, 0]);
  };
  using drawn = Pdf.open(input);
  drawn.draw(0, new Drawing().strokeColor([1, 0, 0]).lineWidth(3).rect(50, 50, 60, 40).stroke());
  check(drawn, [80, 50]);
  using redacted = Pdf.open(input);
  redacted.redact(0, [[10, 10, 40, 30]], { fill: [1, 0, 0] });
  check(redacted, [25, 20]);
});
