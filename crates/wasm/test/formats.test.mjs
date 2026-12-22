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
