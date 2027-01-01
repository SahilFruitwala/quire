// Word documents (D315) through the optional module of quire-pdf-codecs,
// against the native converter run through the command line tool.
import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { inflateRawSync } from "node:zlib";
import { Drawing, Pdf, QuireError } from "../pkg/node.js";
import { loadWord } from "../../codecs/pkg/word-node.js";

const root = fileURLToPath(new URL("../../../", import.meta.url));
const corpus = join(root, "tests/corpus/generated");
const { toDocx } = await loadWord();

const throwsInvalid = (fn) =>
  assert.throws(fn, (e) => e.name === "QuireError" && e.code === "invalid-argument", "expected invalid-argument");

/** The members of a ZIP, by name. */
function unzip(zip) {
  const b = Buffer.from(zip);
  const out = new Map();
  for (let at = 0; b.readUInt32LE(at) === 0x04034b50; ) {
    const method = b.readUInt16LE(at + 8), size = b.readUInt32LE(at + 18);
    const name = b.subarray(at + 30, at + 30 + b.readUInt16LE(at + 26)).toString();
    const from = at + 30 + b.readUInt16LE(at + 26) + b.readUInt16LE(at + 28);
    const data = b.subarray(from, from + size);
    out.set(name, method === 0 ? data : inflateRawSync(data));
    at = from + size;
  }
  return out;
}

const part = (docx, name) => unzip(docx).get(name)?.toString();
const body = (docx) => part(docx, "word/document.xml");
/** The text of the body, paragraph by paragraph. */
const words = (docx) =>
  body(docx).split("</w:p>").map((p) => [...p.matchAll(/<w:t(?: [^>]*)?>([^<]*)<\/w:t>/g)].map((m) => m[1]).join("")).filter(Boolean).join("\n");
const media = (docx) => [...unzip(docx).keys()].filter((n) => n.startsWith("word/media/"));

let built = false;
/** The same conversion by the native engine: `quire to-docx`. */
function native(data, args = []) {
  if (!built) {
    const build = spawnSync("cargo", ["build", "-q", "-p", "quire-cli"], { cwd: root, encoding: "utf8" });
    assert.equal(build.status, 0, build.stderr);
    built = true;
  }
  const dir = mkdtempSync(join(tmpdir(), "quire-word-"));
  try {
    const input = join(dir, "in.pdf"), output = join(dir, "out.docx");
    writeFileSync(input, data);
    const run = spawnSync("cargo", ["run", "-q", "-p", "quire-cli", "--", "to-docx", input, "-o", output, ...args], { cwd: root, encoding: "utf8" });
    assert.equal(run.status, 0, run.stderr);
    return readFileSync(output);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

/**
 * `ours` is `theirs`. The browser reads positions to 0.001 pt (`textPage`),
 * so a large number, a length in EMU, may be 13 out; all else is exact.
 */
function same(ours, theirs, label) {
  const [a, b] = [ours, theirs].map((s) => s.split(/(\d+)/));
  const at = a.findIndex((x, i) => x !== b[i] && !(i % 2 && Number(x) >= 1000 && Math.abs(x - b[i]) <= 13));
  const near = (parts) => parts.slice(Math.max(0, at - 8), at + 8).join("");
  assert.ok(at < 0 && a.length === b.length, `${label}: ${near(a)}\n  native: ${near(b)}`);
}

function buildPdf(bodies) {
  let out = "%PDF-1.7\n";
  const offs = [];
  bodies.forEach((b, i) => { offs.push(out.length); out += `${i + 1} 0 obj\n${b}\nendobj\n`; });
  const x = out.length;
  out += `xref\n0 ${bodies.length + 1}\n0000000000 65535 f \n` + offs.map((o) => `${String(o).padStart(10, "0")} 00000 n \n`).join("");
  out += `trailer\n<</Size ${bodies.length + 1} /Root 1 0 R>>\nstartxref\n${x}\n%%EOF\n`;
  return new TextEncoder().encode(out);
}

const stream = (dict, data) => `<<${dict} /Length ${data.length}>>\nstream\n${data}\nendstream`;

const ALPHA = "abcdefghij klmnopqrs tuvwxyz ".repeat(4);

/**
 * Two pages with what a conversion has to carry over: headings, paragraphs,
 * a ruled table, a picture, links, an outline, metadata, form fields and a
 * free text annotation. The fonts are not embedded.
 */
function rich() {
  using pdf = Pdf.create();
  for (const at of [1, 2]) pdf.insertBlankPage(at, { width: 400, height: 500 });
  for (const page of [0, 1]) {
    pdf.drawText(page, "Running header", [40, 15, 360, 30], { size: 8 });
    pdf.drawText(page, page ? "Second part" : "First part", [40, 40, 360, 70], { font: "Helvetica-Bold", size: 18 });
    pdf.drawText(page, ALPHA, [40, 80, 360, 140], { font: "Times-Roman", size: 11 });
  }
  const table = new Drawing();
  for (const y of [170, 190, 210]) table.moveTo(40, y).lineTo(300, y);
  for (const x of [40, 170, 300]) table.moveTo(x, 170).lineTo(x, 210);
  table.stroke();
  for (const [x, y, text] of [[46, 184, "Name"], [176, 184, "Count"], [46, 204, "Pear"], [176, 204, "3"]]) {
    table.text(x, y, text, { size: 10 });
  }
  pdf.draw(0, table);
  const shape = new Drawing();
  shape.moveTo(60, 260).lineTo(200, 380).lineTo(60, 380).close().fill();
  pdf.draw(0, shape);
  pdf.addField(0, { type: "text", name: "who", rect: [40, 230, 240, 250], value: "Typed by hand" });
  pdf.addAnnotation(1, { type: "freetext", rect: [40, 150, 300, 175], text: "Noted in the margin" });
  // Link rects are in PDF points from the bottom: over the body text and
  // over the title.
  pdf.addLink(0, { rect: [40, 360, 360, 420], uri: "https://example.com/quire" });
  pdf.addLink(0, { rect: [40, 430, 200, 460], page: 1 });
  pdf.outline = [{ title: "First part", page: 0, children: [{ title: "Second part", page: 1 }] }];
  pdf.metadata = { title: "A report", author: "Someone" };
  return pdf.save();
}

for (const [name, args, options] of [
  ["auto", [], {}],
  ["flow", ["--mode", "flow", "--no-page-breaks", "--no-headers", "--keep-fonts"], { mode: "flow", pageBreaks: false, headers: false, keepFonts: true }],
  ["fixed", ["--mode", "fixed", "--borderless", "--dpi", "72"], { mode: "fixed", borderless: true, pictureDpi: 72 }],
  ["one page", ["-p", "2"], { pages: "2" }],
]) {
  test(`as the native converter writes it: ${name}`, () => {
    const data = rich();
    using pdf = Pdf.open(data);
    const ours = toDocx(pdf, options).data;
    const theirs = native(data, args);
    same(body(ours), body(theirs), "word/document.xml");
    assert.deepEqual([...unzip(ours).keys()], [...unzip(theirs).keys()]);
    for (const xml of ["word/styles.xml", "word/_rels/document.xml.rels", "docProps/core.xml"]) {
      same(part(ours, xml), part(theirs, xml), xml);
    }
  });
}

test("as the native converter writes it: the generated corpus", () => {
  const files = readdirSync(corpus).filter((f) => f.endsWith(".pdf"));
  assert.ok(files.length > 20);
  for (const file of files) {
    const data = readFileSync(join(corpus, file));
    // `encrypted-aes256.pdf` has an empty user password.
    const password = file.includes("unicode") ? "caf\u00e9 \u65e5\u672c"
      : file.startsWith("encrypted") && file !== "encrypted-aes256.pdf" ? "user" : undefined;
    using pdf = Pdf.open(data, { password });
    same(body(toDocx(pdf).data), body(native(data, password ? ["--password", password] : [])), file);
  }
});

test("text, form values, annotations and parts of the document come over", () => {
  using pdf = Pdf.open(rich());
  const { data, warnings } = toDocx(pdf);
  assert.deepEqual(warnings, []);
  const text = words(data);
  for (const s of ["First part", "Second part", "abcdefghij", "Name", "Pear", "Typed by hand", "Noted in the margin"]) {
    assert.ok(text.includes(s), s);
  }
  assert.match(body(data), /<w:tbl>/);
  assert.match(part(data, "word/_rels/document.xml.rels"), /example\.com\/quire/);
  assert.match(part(data, "docProps/core.xml"), /A report/);
  assert.equal(media(data).length, 1, "the triangle becomes a picture");
});

test("many pictures of one page are cut from one drawing, as natively", () => {
  using made = Pdf.create();
  made.insertBlankPage(1, { width: 400, height: 500 });
  made.drawText(0, ALPHA, [40, 20, 360, 60], { size: 11 });
  const shapes = new Drawing();
  for (const [x, y] of [[40, 90], [240, 90], [40, 300], [240, 300]]) {
    shapes.moveTo(x, y).lineTo(x + 100, y + 90).lineTo(x, y + 90).close().fill();
  }
  made.draw(0, shapes);
  const data = made.save();
  using pdf = Pdf.open(data);
  const ours = toDocx(pdf).data, theirs = native(data);
  same(body(ours), body(theirs), "word/document.xml");
  assert.equal(media(ours).length, 4);
  // A PNG's width and height.
  const sizes = (docx) => media(docx).map((n) => [...unzip(docx).get(n).subarray(16, 24)]);
  assert.deepEqual(sizes(ours), sizes(theirs));
});

test("the caller's document is not changed", () => {
  using pdf = Pdf.open(rich());
  const before = pdf.save();
  toDocx(pdf);
  assert.deepEqual(pdf.save(), before);
  assert.equal(pdf.fields.length, 1);
  assert.equal(pdf.annotations(1).length, 1);
});

test("a changed field is read as it is shown now", () => {
  using pdf = Pdf.open(rich());
  pdf.setField("who", "Changed since");
  assert.ok(words(toDocx(pdf).data).includes("Changed since"));
});

test("pages are picked 1-based, and progress and warnings name them", () => {
  using pdf = Pdf.open(rich());
  pdf.insertBlankPage(3, { width: 200, height: 200 });
  const box = new Drawing();
  box.rect(0, 0, 200, 200).fill();
  pdf.draw(2, box);
  const steps = [];
  const { data, warnings } = toDocx(pdf, { pages: [3, 2], onProgress: (p) => steps.push([p.done, p.total]) });
  assert.deepEqual(steps, [[1, 2], [2, 2]]);
  assert.deepEqual(warnings.map((w) => [w.code, w.page]), [["page-as-picture", 2]]);
  assert.equal(typeof warnings[0].msg, "string");
  const text = words(data);
  assert.ok(text.includes("Second part") && !text.includes("First part"), text);
  assert.equal(media(data).length, 1);
});

test("a hidden layer's text is left out unless it is asked for", () => {
  const data = buildPdf([
    "<</Type /Catalog /Pages 2 0 R /OCProperties <</OCGs [6 0 R] /D <</OFF [6 0 R]>>>>>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1>>",
    "<</Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R /Resources <</Font <</F1 5 0 R>> /Properties <</H 6 0 R>>>>>>",
    stream("", "BT /F1 12 Tf 20 150 Td (Seen) Tj ET /OC /H BDC BT /F1 12 Tf 20 100 Td (Layered) Tj ET EMC"),
    "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica>>",
    "<</Type /OCG /Name (Extra)>>",
  ]);
  using pdf = Pdf.open(data);
  assert.equal(words(toDocx(pdf).data), "Seen");
  const shown = words(toDocx(pdf, { layers: { [pdf.layers[0].id]: true } }).data);
  assert.ok(shown.includes("Layered"), shown);
});

test("bad options are refused", () => {
  using pdf = Pdf.open(rich());
  for (const options of [
    5, null, [], { mode: "words" }, { page: [0] }, { pages: [] }, { pages: [0] }, { pages: [3] }, { pages: [0.5] }, { pages: "0" }, { pages: "3" }, { pages: "" }, { pages: 1 },
    { pageBreaks: 1 }, { headers: "no" }, { borderless: null }, { keepFonts: 0 },
    { pictureDpi: 35 }, { pictureDpi: 601 }, { pictureDpi: NaN }, { pictureDpi: "200" }, { onProgress: true }, { layers: 5 },
  ]) {
    throwsInvalid(() => toDocx(pdf, options));
  }
  throwsInvalid(() => toDocx({}));
  throwsInvalid(() => toDocx(undefined));
  // The document still works.
  assert.ok(words(toDocx(pdf).data).includes("First part"));
});

test("an error from onProgress comes out as it was thrown", () => {
  using pdf = Pdf.open(rich());
  const stop = new Error("stop");
  assert.throws(() => toDocx(pdf, { onProgress: () => { throw stop; } }), (e) => e === stop);
});

test("a freed document is refused", () => {
  const pdf = Pdf.open(rich());
  pdf.free();
  assert.throws(() => toDocx(pdf), (e) => e instanceof QuireError);
});

test("renderPage draws without text on request", () => {
  // Embedded fonts: without them no text is drawn to leave out.
  using pdf = Pdf.open(readFileSync(join(corpus, "fonts-truetype-simple.pdf")));
  const dark = (img) => img.data.filter((v, i) => i % 4 !== 3 && v < 128).length;
  const with_ = pdf.renderPage(0), without = pdf.renderPage(0, { text: false });
  assert.ok(dark(with_) > dark(without), `${dark(with_)} > ${dark(without)}`);
  assert.deepEqual(without.data, pdf.renderPage(0, { text: false, region: [0, 0, without.width, without.height] }).data);
  for (const type of ["png", "jpeg"]) {
    assert.notDeepEqual(pdf.renderPageImage(0, { type, text: false }).data, pdf.renderPageImage(0, { type }).data, type);
  }
  throwsInvalid(() => pdf.renderPage(0, { text: "no" }));
});

test("the codecs package exports the module", () => {
  const pkg = JSON.parse(readFileSync(join(root, "crates/codecs/js/package.json"), "utf8"));
  assert.ok(pkg.exports["./word"]);
  assert.ok(pkg.exports["./quire_word_bg.wasm"]);
  assert.ok(pkg.files.includes("quire_word_bg.wasm"));
});
