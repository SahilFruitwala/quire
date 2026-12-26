// Comic book archives and images as documents (#143, D145), run against the
// built package.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { Pdf, Drawing, QuireError, detectFormat, imagesToPdf, registerCodecs, clearCodecs } from "../pkg/node.js";
import { loadCodecs } from "../../codecs/pkg/node.js";

const fixture = (name) => readFileSync(new URL(`../../core/tests/data/images/${name}`, import.meta.url));
const throwsCode = (fn, code) =>
  assert.throws(fn, (e) => e instanceof QuireError && e.code === code, `expected QuireError ${code}`);

// Runs first: the tests after it use the registered codecs module.
test("WebP needs the codecs module", async () => {
  throwsCode(() => Pdf.open(fixture("lossless.webp")), "unsupported");
  throwsCode(() => imagesToPdf([fixture("lossy.webp")]), "unsupported");
  registerCodecs(await loadCodecs());
  { using pdf = Pdf.open(fixture("lossless.webp")); assert.equal(pdf.pageCount, 1); }
  clearCodecs();
  throwsCode(() => Pdf.open(fixture("lossless.webp")), "unsupported");
  registerCodecs(await loadCodecs());
});

test("detectFormat", () => {
  assert.equal(detectFormat(fixture("comic.cbz")), "cbz");
  assert.equal(detectFormat(fixture("comic.cbt")), "cbt");
  assert.equal(detectFormat(fixture("multi.tif")), "image");
  assert.equal(detectFormat(fixture("lzw.pdf")), "pdf");
  assert.equal(detectFormat(new Uint8Array(4)), "pdf");
});

test("a CBZ opens with a page per image and saves", () => {
  using pdf = Pdf.open(fixture("comic.cbz"));
  assert.equal(pdf.pageCount, 3);
  assert.deepEqual(pdf.warnings.map((w) => w.code), ["unreadable-image"]);
  const px = pdf.renderPage(1, { scale: 0.5 });
  assert.ok(px.width > 0 && px.height > 0);
  using back = Pdf.open(pdf.save(), { strict: true });
  assert.equal(back.pageCount, 3);
  throwsCode(() => Pdf.open(fixture("comic.cbz"), { strict: true }), "unreadable-image");
});

test("images open as documents, TIFF a page per image", () => {
  for (const [name, pages] of [["multi.tif", 3], ["lossless.webp", 1], ["pal.gif", 1], ["rgb24.bmp", 1], ["comic.cbt", 4]]) {
    using pdf = Pdf.open(fixture(name));
    assert.equal(pdf.pageCount, pages, name);
  }
});

test("format forces a reader", () => {
  // A ZIP read as an image fails; a PDF read as a PDF still opens.
  throwsCode(() => Pdf.open(fixture("comic.cbz"), { format: "image" }), "unsupported");
  using pdf = Pdf.open(fixture("lzw.pdf"), { format: "pdf" });
  assert.equal(pdf.pageCount, 1);
  throwsCode(() => Pdf.open(fixture("lzw.pdf"), { format: "docx" }), "invalid-argument");
});

test("imagesToPdf takes the new formats", () => {
  const { bytes } = imagesToPdf([fixture("rle8.bmp"), fixture("multi.tif"), fixture("lossy.webp")]);
  using pdf = Pdf.open(bytes);
  assert.equal(pdf.pageCount, 5);
});

const blank = () => {
  const pdf = Pdf.create();
  pdf.insertBlankPage(1, { width: 100, height: 100 });
  return pdf;
};

for (const [name, make] of [
  ["Pdf.create", blank],
  ["a merge of created documents", () => { using a = blank(); using b = blank(); return Pdf.merge([a, b]); }],
  ["pagesToPdf output", () => { using a = blank(); return Pdf.pagesToPdf(a); }],
]) {
  test(`${name} takes WebP with the codecs module (D237)`, () => {
    const webp = fixture("lossless.webp");
    for (const place of [
      (pdf) => pdf.placeImage(0, webp, [10, 10, 90, 90]),
      (pdf) => pdf.addAnnotation(0, { type: "stamp", image: webp, rect: [10, 10, 90, 90] }),
      (pdf) => pdf.draw(0, new Drawing().image(webp, [10, 10, 90, 90])),
    ]) {
      using pdf = make();
      place(pdf);
      assert.ok(pdf.renderPage(0).data.some((v) => v !== 255), "the image is drawn");
    }
  });
}

// Three pages, each of its own size and colour; the last has an annotation
// and the first a layer (object 7).
const book = () => {
  const stream = (dict, data) => `<<${dict} /Length ${data.length}>>\nstream\n${data}\nendstream`;
  const objects = [
    "<</Type /Catalog /Pages 2 0 R /OCProperties <</OCGs [7 0 R] /D <<>>>>>>",
    "<</Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3>>",
    "<</Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Contents 6 0 R /Resources <</Properties <</L 7 0 R>>>>>>",
    "<</Type /Page /Parent 2 0 R /MediaBox [0 0 250 120] /Rotate 90 /Contents 8 0 R>>",
    "<</Type /Page /Parent 2 0 R /MediaBox [0 0 150 100] /Annots [9 0 R]>>",
    stream("", "/OC /L BDC 1 0 0 rg 10 10 60 40 re f EMC"),
    "<</Type /OCG /Name (Box)>>",
    stream("", "0 1 0 rg 10 10 60 40 re f"),
    "<</Type /Annot /Subtype /Square /Rect [10 10 90 90] /AP <</N 10 0 R>>>>",
    stream("/Type /XObject /Subtype /Form /BBox [0 0 80 80]", "0 0 1 rg 0 0 80 80 re f"),
  ];
  let out = "%PDF-1.7\n";
  objects.forEach((o, i) => { out += `${i + 1} 0 obj\n${o}\nendobj\n`; });
  return new TextEncoder().encode(out + "trailer\n<</Root 1 0 R>>\n%%EOF\n");
};

// The members of a stored ZIP, in archive order.
const members = (zip) => {
  const v = new DataView(zip.buffer, zip.byteOffset, zip.byteLength);
  const out = [];
  let at = 0;
  while (v.getUint32(at, true) === 0x04034b50) {
    assert.equal(v.getUint16(at + 8, true), 0, "stored");
    const size = v.getUint32(at + 18, true);
    const start = at + 30 + v.getUint16(at + 26, true) + v.getUint16(at + 28, true);
    out.push({ name: new TextDecoder().decode(zip.subarray(at + 30, start)), data: zip.subarray(start, start + size) });
    at = start + size;
  }
  assert.equal(v.getUint32(at, true), 0x02014b50);
  return out;
};
const size = (pdf, i) => { const p = pdf.pageInfo(i); return [p.width, p.height]; };

test("renderCbz writes a CBZ that opens with the same page sizes (D294)", () => {
  using pdf = Pdf.open(book());
  for (const opts of [{}, { scale: 2 }, { dpi: 150, format: "rgb" }]) {
    const cbz = pdf.renderCbz(opts);
    assert.ok(cbz instanceof Uint8Array);
    assert.equal(detectFormat(cbz), "cbz");
    assert.deepEqual(members(cbz).map((m) => m.name), ["0001.png", "0002.png", "0003.png"]);
    using back = Pdf.open(cbz);
    assert.equal(back.pageCount, 3);
    for (let i = 0; i < 3; i++) {
      size(back, i).forEach((v, k) => assert.ok(Math.abs(v - size(pdf, i)[k]) < 0.05, `${JSON.stringify(opts)} page ${i}: ${v}`));
    }
  }
});

test("renderCbz takes pages in the order given, as JPEG too", () => {
  using pdf = Pdf.open(book());
  const want = (page, opts) => Array.from(pdf.renderPageImage(page, opts).data);
  // PNG members are renderPageImage's files with a pHYs chunk after IHDR.
  const noPhys = (png) => [...png.subarray(0, 33), ...png.subarray(33 + 21)];
  for (const pages of [[3, 1, 3], "3,1,3"]) {
    const got = members(pdf.renderCbz({ pages }));
    assert.deepEqual(got.map((m) => m.name), ["0001.png", "0002.png", "0003.png"]);
    [2, 0, 2].forEach((page, i) => assert.deepEqual(noPhys(got[i].data), want(page)));
  }
  const jpg = members(pdf.renderCbz({ pages: "2-3", type: "jpeg", quality: 60, dpi: 150 }));
  assert.deepEqual(jpg.map((m) => m.name), ["0001.jpg", "0002.jpg"]);
  // JPEG members differ from renderPageImage's only in the JFIF density.
  jpg.forEach((m, i) => {
    const plain = want(i + 1, { type: "jpeg", quality: 60, dpi: 150 });
    assert.deepEqual(Array.from(m.data.subarray(18)), plain.slice(18));
    assert.deepEqual(Array.from(m.data.subarray(13, 18)), [1, 0, 150, 0, 150]);
  });
  using back = Pdf.open(pdf.renderCbz({ type: "jpeg", dpi: 144 }));
  assert.deepEqual(size(back, 1), size(pdf, 1));
});

test("renderCbz passes render options on", () => {
  using pdf = Pdf.open(book());
  const first = (opts) => Array.from(members(pdf.renderCbz(opts))[0].data);
  const layer = pdf.layers[0].id;
  assert.notDeepEqual(first({ pages: [1], layers: { [layer]: false } }), first({ pages: [1] }));
  // The choice was for that call only.
  assert.deepEqual(first({ pages: [1] }), first({ pages: [1] }));
  assert.notDeepEqual(first({ pages: [3], annotations: false }), first({ pages: [3] }));
  assert.notDeepEqual(first({ pages: [1], background: [0, 0, 0] }), first({ pages: [1] }));
  const view = pdf.renderPageView(0);
  pdf.renderCbz({ pages: [1] });
  throwsCode(() => view.data, "stale");
});

test("renderCbz refuses what it can't write", () => {
  using pdf = Pdf.open(book());
  for (const opts of [
    { region: [0, 0, 10, 10] }, { colour: "red" }, { type: "pnm" }, { type: "pixels" }, { quality: 0 }, { quality: 101 },
    { type: "jpeg", transparent: true }, { pages: [] }, { pages: "" }, { pages: [0] }, { pages: [4] }, { pages: 1 },
    { scale: 0 }, { layers: { 999: true } }, { maxBytes: 100 }, null,
  ]) {
    throwsCode(() => pdf.renderCbz(opts), "invalid-argument");
  }
  assert.ok(pdf.renderCbz({ transparent: true }).length > 0);
});
