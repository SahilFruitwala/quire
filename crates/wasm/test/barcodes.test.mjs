// Barcodes (D298) through the optional module of quire-pdf-codecs, drawn and
// rendered with the main package.
import { test } from "node:test";
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { Pdf, Drawing } from "../pkg/node.js";
import { loadBarcodes } from "../../codecs/pkg/barcodes-node.js";

const root = fileURLToPath(new URL("../../../", import.meta.url));
const codecsPkg = join(root, "crates/codecs/pkg");

const { createBarcode, readBarcodes, readPageBarcodes } = await loadBarcodes();

const invalidArgument = (re) => (e) => e.name === "QuireError" && e.code === "invalid-argument" && re.test(e.message);

/** A blank page of `size`, after `prepare`, with `codes` drawn, saved and opened again. */
function page(codes, size = { width: 400, height: 400 }, prepare = () => {}) {
  using pdf = Pdf.create();
  pdf.insertBlankPage(1, size);
  prepare(pdf);
  const drawing = new Drawing();
  for (const [code, rect] of codes) assert.equal(code.drawOn(drawing, rect), drawing);
  pdf.draw(0, drawing);
  return Pdf.open(pdf.save());
}

/** `found` lies in `rect` (give or take `slack` points) and spans at least half its width. */
function near(found, rect, slack = 3) {
  const [x0, y0, x1, y1] = found;
  const where = `${found} in ${rect}`;
  assert.ok(x0 >= rect[0] - slack && y0 >= rect[1] - slack && x1 <= rect[2] + slack && y1 <= rect[3] + slack, where);
  assert.ok(x1 - x0 >= (rect[2] - rect[0]) / 2 && y1 > y0, where);
}

/** The modules of `code` as a gray image, `scale` pixels a module, in a white margin. */
function image(code, scale = 4, margin = 20) {
  const rows = code.height === 1 ? 20 : code.height; // bars need some height
  const width = code.width * scale + 2 * margin, height = rows * scale + 2 * margin;
  const data = new Uint8Array(width * height).fill(255);
  for (let y = 0; y < rows * scale; y++) {
    const row = code.height === 1 ? 0 : Math.floor(y / scale);
    for (let x = 0; x < code.width * scale; x++) {
      if (code.modules[row * code.width + Math.floor(x / scale)]) data[(y + margin) * width + x + margin] = 0;
    }
  }
  return { data, width, height };
}

const only = (found) => {
  assert.equal(found.length, 1, JSON.stringify(found));
  return found[0];
};

for (const [kind, text, encoded, rect] of [
  ["qrcode", "https://example.com/quire", undefined, [60, 80, 200, 220]],
  ["code128", "QUIRE-128-abc", undefined, [40, 100, 300, 160]],
  ["ean13", "590123412345", "5901234123457", [100, 200, 280, 270]],
  ["datamatrix", "DM-12345", undefined, [250, 50, 340, 140]],
  ["pdf417", "PDF417 sample text", undefined, [50, 250, 350, 350]],
]) {
  test(`${kind}: drawn on a page, saved and read back`, () => {
    const code = createBarcode(kind, text);
    assert.equal(code.kind, kind);
    assert.equal(code.text, encoded ?? text);
    assert.equal(code.modules.length, code.width * code.height);
    using pdf = page([[code, rect]]);
    const found = only(readPageBarcodes(pdf, 0));
    assert.deepEqual([found.kind, found.text], [kind, encoded ?? text]);
    // A 2D symbol is square-moduled and centred, so it may be narrower than `rect`.
    if (code.height > 1) {
      const module = Math.min((rect[2] - rect[0]) / code.width, (rect[3] - rect[1]) / code.height);
      const [w, h] = [module * code.width, module * code.height];
      const x = (rect[0] + rect[2] - w) / 2, y = (rect[1] + rect[3] - h) / 2;
      near(found.rect, [x, y, x + w, y + h]);
    } else {
      near(found.rect, rect);
    }
  });
}

test("drawOn: 2D keeps square modules, centred; bars fill the rect; one black fill", () => {
  const calls = [];
  const recorder = Object.fromEntries(["save", "fillColor", "rect", "fill", "restore"]
    .map((name) => [name, (...args) => { calls.push([name, ...args]); }]));
  const rects = () => calls.filter((c) => c[0] === "rect").map((c) => c.slice(1));
  const bounds = () => [
    Math.min(...rects().map(([x]) => x)), Math.min(...rects().map(([, y]) => y)),
    Math.max(...rects().map(([x, , w]) => x + w)), Math.max(...rects().map(([, y, , h]) => y + h)),
  ];
  const close = (got, want) => got.forEach((v, i) => assert.ok(Math.abs(v - want[i]) < 1e-9, `${got} != ${want}`));

  const qr = createBarcode("qrcode", "square", { quietZone: 0 });
  assert.equal(qr.drawOn(recorder, [10, 20, 310, 120]), recorder);
  assert.deepEqual(calls.slice(0, 2), [["save"], ["fillColor", 0]]);
  assert.deepEqual(calls.slice(-2), [["fill"], ["restore"]]);
  assert.equal(calls.length, rects().length + 4);
  close(bounds(), [110, 20, 210, 120]);

  calls.length = 0;
  createBarcode("code128", "bars", { quietZone: 0 }).drawOn(recorder, [10, 20, 310, 120]);
  close(bounds(), [10, 20, 310, 120]);
});

test("the options change the symbol", () => {
  const bare = createBarcode("qrcode", "options", { quietZone: 0 });
  assert.equal(createBarcode("qrcode", "options").width, bare.width + 8);
  assert.equal(createBarcode("qrcode", "options", { quietZone: 100 }).width, bare.width + 200);
  const long = "correction ".repeat(10);
  assert.ok(createBarcode("qrcode", long, { correction: "high" }).width > createBarcode("qrcode", long, { correction: "low" }).width);
  assert.equal(createBarcode("code128", "x").height, 1);
});

test("readBarcodes: modules scaled up by hand, rects in pixels", () => {
  for (const [kind, text] of [["qrcode", "by hand"], ["code128", "BY-HAND"], ["aztec", "by hand"], ["itf", "1234567890"]]) {
    const img = image(createBarcode(kind, text));
    const found = only(readBarcodes(img));
    assert.deepEqual([found.kind, found.text], [kind, text]);
    near(found.rect, [20, 20, img.width - 20, img.height - 20]);
    const clamped = { ...img, data: new Uint8ClampedArray(img.data) };
    assert.deepEqual(readBarcodes(clamped), [found]);
  }
  assert.deepEqual(readBarcodes({ data: new Uint8Array(100 * 100).fill(255), width: 100, height: 100 }), []);
  assert.deepEqual(readBarcodes({ data: new Uint8Array(), width: 0, height: 0 }), []);
});

test("kinds and max", () => {
  using pdf = page([
    [createBarcode("qrcode", "first"), [50, 40, 150, 140]],
    [createBarcode("code128", "SECOND"), [50, 250, 300, 310]],
  ]);
  const texts = (opts) => readPageBarcodes(pdf, 0, opts).map((b) => b.text);
  assert.deepEqual(texts(), ["first", "SECOND"]); // top to bottom
  assert.deepEqual(texts({ kinds: [] }), ["first", "SECOND"]);
  assert.deepEqual(texts({ kinds: ["code128"] }), ["SECOND"]);
  assert.deepEqual(texts({ kinds: ["qrcode", "code128"] }), ["first", "SECOND"]);
  assert.deepEqual(texts({ kinds: ["ean8"] }), []);
  assert.deepEqual(texts({ max: 1 }), ["first"]);
  assert.deepEqual(texts({ max: 0 }), []);
  assert.deepEqual(texts({ max: 2 ** 40 }), ["first", "SECOND"]);
  assert.equal(readBarcodes(image(createBarcode("qrcode", "x")), { max: 0 }).length, 0);
  assert.equal(readBarcodes(image(createBarcode("qrcode", "x")), { kinds: ["aztec"] }).length, 0);
});

test("non-ASCII text", () => {
  for (const [kind, text] of [["qrcode", "Héllo, 世界 🎉"], ["aztec", "Héllo, 世界"], ["pdf417", "Héllo, 世界"], ["datamatrix", "Grüße"]]) {
    const code = createBarcode(kind, text);
    assert.equal(code.text, text);
    assert.equal(only(readBarcodes(image(code))).text, text, kind);
  }
});

test("rects are in points whatever the dpi, and on a page over 5,000 pixels", () => {
  const rect = [100, 100, 220, 220];
  const code = createBarcode("qrcode", "scale", { quietZone: 0 });
  using pdf = page([[code, rect]]);
  for (const dpi of [72, 150.5, 600]) near(only(readPageBarcodes(pdf, 0, { dpi })).rect, rect);
  // 3,000 pt at 200 dpi would be 8,333 pixels: rendered at 5,000.
  const far = [2800, 100, 2920, 220];
  using wide = page([[code, far]], { width: 3000, height: 400 });
  near(only(readPageBarcodes(wide, 0)).rect, far);
});

test("a rotated page: rects are as shown", () => {
  const code = createBarcode("qrcode", "rotated", { quietZone: 0 });
  const size = { width: 200, height: 300 };
  // Drawn on the rotated page, which is shown 300 by 200.
  const rect = [170, 40, 270, 140];
  using after = page([[code, rect]], size, (pdf) => pdf.rotate([1], 90));
  assert.equal(after.pageInfo(0).width, 300);
  near(only(readPageBarcodes(after, 0)).rect, rect);
  // Drawn first, then rotated: (x, y) is shown at (300 - y, x).
  using before = page([[code, [20, 30, 120, 130]]], size);
  before.rotate([1], 90);
  near(only(readPageBarcodes(before, 0)).rect, [170, 20, 270, 120]);
});

test("createBarcode argument errors", () => {
  const rejects = (args, re) => assert.throws(() => createBarcode(...args), invalidArgument(re));
  rejects([], /kind/);
  rejects([1, "x"], /kind/);
  rejects(["qr", "x"], /unknown barcode kind 'qr'/);
  rejects(["qrcode"], /text/);
  rejects(["qrcode", 1], /text/);
  rejects(["qrcode", ""], /empty/);
  rejects(["qrcode", "x".repeat(4301)], /too long/);
  rejects(["datamatrix", "世界"], /Latin-1/);
  rejects(["ean13", "5901234123450"], /check digit/);
  rejects(["qrcode", "x", null], /object/);
  rejects(["qrcode", "x", "high"], /object/);
  rejects(["qrcode", "x", { margin: 1 }], /margin/);
  rejects(["qrcode", "x", { correction: "H" }], /correction/);
  rejects(["qrcode", "x", { correction: 3 }], /correction/);
  rejects(["code128", "x", { correction: "low" }], /correction/);
  for (const quietZone of [-1, 101, 1.5, "4", NaN, null]) rejects(["qrcode", "x", { quietZone }], /quietZone/);
  for (const kind of ["databar", "databarexpanded", "maxicode", "microqrcode", "rmqrcode"]) {
    assert.throws(() => createBarcode(kind, "1"), (e) => e.name === "QuireError" && e.code === "unsupported", kind);
  }
});

test("drawOn argument errors", () => {
  const code = createBarcode("qrcode", "x");
  for (const drawing of [undefined, null, {}]) {
    assert.throws(() => code.drawOn(drawing, [0, 0, 10, 10]), invalidArgument(/drawing/));
  }
  const drawing = new Drawing();
  for (const rect of [undefined, [0, 0, 10], [0, 0, 10, "10"], [0, 0, NaN, 10], [0, 0, Infinity, 10]]) {
    assert.throws(() => code.drawOn(drawing, rect), invalidArgument(/rect/), String(rect));
  }
  for (const rect of [[0, 0, 0, 10], [10, 0, 0, 10], [0, 10, 10, 0], [-1e308, 0, 1e308, 10]]) {
    assert.throws(() => code.drawOn(drawing, rect), invalidArgument(/positive width and height/), String(rect));
  }
  assert.deepEqual(drawing.encoded()[0].length, 0);
});

test("readBarcodes argument errors", () => {
  const img = { data: new Uint8Array(100), width: 10, height: 10 };
  const rejects = (args, re) => assert.throws(() => readBarcodes(...args), invalidArgument(re));
  rejects([], /image/);
  rejects([null], /image/);
  rejects([{ ...img, data: undefined }], /image\.data/);
  rejects([{ ...img, data: Array(100).fill(0) }], /image\.data/);
  rejects([{ ...img, data: new Uint16Array(100) }], /image\.data/);
  for (const width of [undefined, -1, 1.5, "10", 2 ** 32 + 10]) rejects([{ ...img, width }], /width and height/);
  rejects([{ ...img, height: -10 }], /width and height/);
  rejects([{ ...img, width: 11 }], /width × height/);
  rejects([{ data: img.data, width: 100_000, height: 100_000 }], /too large/);
  rejects([img, null], /object/);
  rejects([img, 1], /object/);
  rejects([img, { dpi: 200 }], /dpi/);
  rejects([img, { kinds: "qrcode" }], /kinds/);
  rejects([img, { kinds: null }], /kinds/);
  rejects([img, { kinds: [1] }], /kinds/);
  rejects([img, { kinds: Array(1) }], /kinds/);
  rejects([img, { kinds: ["qr"] }], /unknown barcode kind 'qr'/);
  for (const max of [-1, 1.5, "1", Infinity, null]) rejects([img, { max }], /max/);
});

test("readPageBarcodes argument errors", () => {
  using pdf = page([]);
  const rejects = (args, re) => assert.throws(() => readPageBarcodes(...args), invalidArgument(re));
  rejects([], /pdf/);
  rejects([{}, 0], /pdf/);
  for (const n of [undefined, -1, 1.5]) rejects([pdf, n], /page/);
  assert.throws(() => readPageBarcodes(pdf, 1), (e) => e.name === "QuireError" && e.code !== "internal");
  rejects([pdf, 0, null], /object/);
  rejects([pdf, 0, { scale: 2 }], /scale/);
  rejects([pdf, 0, { kinds: {} }], /kinds/);
  rejects([pdf, 0, { max: -1 }], /max/);
  for (const dpi of [35, 601, NaN, "200", null]) rejects([pdf, 0, { dpi }], /dpi/);
  assert.deepEqual(readPageBarcodes(pdf, 0, { dpi: 36 }), []);
});

/** Run an ES module in its own Node process, so nothing is loaded yet. */
function fresh(code) {
  const r = spawnSync(process.execPath, ["--input-type=module", "--eval", code], { cwd: codecsPkg, encoding: "utf8" });
  assert.equal(r.status, 0, r.stderr);
  return r.stdout;
}

test("the web entry loads from bytes", () => {
  assert.equal(fresh(`
    import assert from "node:assert/strict";
    import { readFileSync } from "node:fs";
    import { loadBarcodes } from "./barcodes.js";
    const loading = loadBarcodes(readFileSync("quire_barcodes_bg.wasm"));
    const { createBarcode } = await loading;
    assert.equal(await loadBarcodes(), await loading); // loaded once
    assert.equal(createBarcode("ean8", "1234567").text, "12345670");
    assert.throws(() => createBarcode("ean8", "1", { bogus: 1 }), (e) => e.code === "invalid-argument");
    process.stdout.write("ok");
  `), "ok");
});

test("every export of the package is a file in it", () => {
  const pkg = JSON.parse(readFileSync(join(codecsPkg, "package.json"), "utf8"));
  assert.ok(pkg.exports["./barcodes"] && pkg.exports["./quire_barcodes_bg.wasm"]);
  for (const target of Object.values(pkg.exports).flatMap((v) => typeof v === "string" ? v : Object.values(v))) {
    assert.ok(existsSync(join(codecsPkg, target)), target);
  }
  for (const file of pkg.files.filter((f) => !f.includes("*"))) assert.ok(existsSync(join(codecsPkg, file)), file);
});

test("the package exports ./barcodes, and \".\" does not load it", () => {
  assert.equal(fresh(`
    import assert from "node:assert/strict";
    import fs from "node:fs";
    import { syncBuiltinESMExports } from "node:module";
    const read = [];
    const readFileSync = fs.readFileSync;
    fs.readFileSync = (path, ...rest) => { read.push(String(path)); return readFileSync(path, ...rest); };
    syncBuiltinESMExports();
    const { loadCodecs } = await import("@sahil_fruitwala/quire-pdf-codecs");
    await loadCodecs();
    assert.ok(!read.some((p) => p.includes("barcodes")), read.join());
    const { loadBarcodes } = await import("@sahil_fruitwala/quire-pdf-codecs/barcodes");
    await loadBarcodes();
    assert.ok(read.some((p) => p.endsWith("quire_barcodes_bg.wasm")));
    assert.match(import.meta.resolve("@sahil_fruitwala/quire-pdf-codecs/quire_barcodes_bg.wasm"), /quire_barcodes_bg\\.wasm$/);
    process.stdout.write("ok");
  `), "ok");
  for (const file of ["index.js", "node.js", "quire_codecs.js"]) {
    assert.doesNotMatch(readFileSync(join(codecsPkg, file), "utf8"), /barcode/i, file);
  }
});

test("layers are chosen as for renderPage", () => {
  const code = createBarcode("qrcode", "layered");
  const n = code.width;
  const rects = Array.from(code.modules, (m, i) => (m ? `${i % n} ${n - 1 - Math.floor(i / n)} 1 1 re ` : "")).join("");
  // The code is in layer 5, which is off by default.
  const content = `/OC /A BDC 5 0 0 5 20 20 cm ${rects}f EMC`;
  let out = "%PDF-1.7\n";
  const offsets = [
    "<</Type /Catalog /Pages 2 0 R /OCProperties <</OCGs [5 0 R] /D <</OFF [5 0 R]>>>>>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1>>",
    "<</Type /Page /Parent 2 0 R /MediaBox [0 0 250 250] /Contents 4 0 R /Resources <</Properties <</A 5 0 R>>>>>>",
    `<</Length ${content.length}>>\nstream\n${content}\nendstream`,
    "<</Type /OCG /Name (Code)>>",
  ].map((body, i) => { const at = out.length; out += `${i + 1} 0 obj\n${body}\nendobj\n`; return at; });
  const xref = out.length;
  out += `xref\n0 6\n0000000000 65535 f \n${offsets.map((o) => `${String(o).padStart(10, "0")} 00000 n \n`).join("")}`;
  out += `trailer\n<</Size 6 /Root 1 0 R>>\nstartxref\n${xref}\n%%EOF\n`;
  using pdf = Pdf.open(new TextEncoder().encode(out));
  assert.deepEqual(readPageBarcodes(pdf, 0), []);
  assert.equal(only(readPageBarcodes(pdf, 0, { layers: { 5: true } })).text, "layered");
});
