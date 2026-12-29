// Tests of the built OCR package (run scripts/build-wasm.sh and
// scripts/build-ocr.mjs first). The scans are pages Quire writes and renders.
import { after, before, test } from "node:test";
import assert from "node:assert/strict";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const at = (path) => new URL(`../../${path}`, import.meta.url);

// The package imports its peer by name: link the built core where it looks.
const peer = fileURLToPath(at("target/ocr/node_modules/@sahil_fruitwala/quire-pdf"));
if (!existsSync(peer)) {
  mkdirSync(fileURLToPath(at("target/ocr/node_modules/@sahil_fruitwala")), { recursive: true });
  symlinkSync(fileURLToPath(at("crates/wasm/pkg")), peer, "junction");
}
const { Pdf, PdfName, Drawing, imagesToPdf } = await import(at("crates/wasm/pkg/node.js"));
const { loadOcr } = await import(at("target/ocr/quire-ocr/node.js"));
const { findSkew, rotate, rotateQuarter, apply, compose, downsample, toRgba } = await import(at("target/ocr/quire-ocr/image.js"));
const { markSpaces, mergeReadings, parseHocr, visualOrder } = await import(at("target/ocr/quire-ocr/hocr.js"));

const FONT = readFileSync(at("crates/core/tests/data/text-latin.ttf"));
const LINES = [
  "The quick brown fox jumps over the lazy dog.",
  "Optical character recognition turns a scanned page",
  "into text that can be selected, searched and copied.",
  "Invoice 2024-117 totals 1,284.50 EUR, due in May.",
];
const WORDS = ["quick", "Optical", "recognition", "selected", "Invoice", "1,284.50"];
const [WIDTH, HEIGHT] = [420, 200];
/** Where scripts/build-ocr.mjs puts the models of the other languages. */
const MODELS = fileURLToPath(at("target/ocr/test-models"));
const model = (name) => join(MODELS, `${name}.traineddata`);

/** A page of text (English, unless told), as a PDF with real text. */
function original(lines = LINES, bytes = FONT) {
  const pdf = Pdf.create();
  pdf.insertBlankPage(1, { width: WIDTH, height: HEIGHT });
  const font = pdf.addFont(bytes);
  lines.forEach((line, i) => pdf.drawText(0, line, [40, 40 + i * 30, 400, 70 + i * 30], { size: 12, font }));
  return pdf;
}

/** `pdf`'s first page as a PDF of one image of it. */
function scanned(pdf) {
  const image = pdf.renderPageImage(0, { dpi: 300, format: "gray" }).data;
  return Pdf.open(imagesToPdf([image], { dpi: 300 }).bytes);
}

let png;
let scanBytes;
/** The original page as a scan: one image, no text. */
const scan = () => Pdf.open(scanBytes);

/** The middle of the box round the one place `query` is on page 0. */
function spot(pdf, query) {
  const hits = pdf.search(query, { page: 0 });
  assert.equal(hits.length, 1, `'${query}' in ${JSON.stringify(pdf.pageText(0))}`);
  const quads = hits[0].quads.flat();
  const xs = quads.filter((_, i) => i % 2 === 0), ys = quads.filter((_, i) => i % 2 === 1);
  return [(Math.min(...xs) + Math.max(...xs)) / 2, (Math.min(...ys) + Math.max(...ys)) / 2, Math.max(...xs) - Math.min(...xs), Math.max(...ys) - Math.min(...ys)];
}

/** Each word is found where `map` puts its place on the original page. */
function assertPlaces(got, want, map = (x, y) => [x, y], label = "") {
  for (const word of WORDS) {
    const [x, y] = spot(want, word);
    const [gx, gy] = spot(got, word);
    const [wx, wy] = map(x, y);
    assert.ok(Math.hypot(gx - wx, gy - wy) < 2, `${label} ${word}: at ${gx.toFixed(1)},${gy.toFixed(1)}, not ${wx.toFixed(1)},${wy.toFixed(1)}`);
  }
}

let ocr;
before(async () => {
  using pdf = original();
  png = pdf.renderPageImage(0, { dpi: 300, format: "gray" }).data;
  scanBytes = imagesToPdf([png], { dpi: 300 }).bytes;
  ocr = await loadOcr();
});
after(() => ocr.close());

/** The scan (or `image`) drawn turned `degrees` clockwise, and where a point of it goes. */
function turned(degrees, image = png) {
  const a = (degrees * Math.PI) / 180, cos = Math.cos(a), sin = Math.sin(a);
  const width = Math.ceil(WIDTH * Math.abs(cos) + HEIGHT * Math.abs(sin) - 1e-6);
  const height = Math.ceil(WIDTH * Math.abs(sin) + HEIGHT * Math.abs(cos) - 1e-6);
  const matrix = [cos, sin, -sin, cos, (width - cos * WIDTH + sin * HEIGHT) / 2, (height - sin * WIDTH - cos * HEIGHT) / 2];
  const pdf = Pdf.create();
  pdf.insertBlankPage(1, { width, height });
  pdf.draw(0, new Drawing().transform(matrix).image(image, [0, 0, WIDTH, HEIGHT], { fit: "fill" }));
  return { pdf, map: (x, y) => apply(matrix, x, y) };
}

test("hocr: lines, words, entities and what is left out", () => {
  const lines = parseHocr(`<?xml version="1.0"?><!DOCTYPE html><html><head><meta name='a' content='b' /></head><body>
    <div class='ocr_page' title='image "x"; bbox 0 0 100 100'><p class='ocr_par'>
    <span class='ocr_line' title="bbox 1 2 90 20; baseline 0.01 -5; x_size 18; x_descenders 4">
      <span class='ocrx_word' title='bbox 1 2 40 20; x_wconf 96'><strong>A&amp;B</strong></span>
      <span class='ocrx_word' title='bbox 41 2 50 20; x_wconf 3'>  </span>
      <span class='ocrx_word' title='bbox 51 2 90 20; x_wconf 40'>&lt;&#39;&#x41;&quot;</span>
    </span>
    <span class='ocr_caption' title="bbox 1 30 9 90; textangle 90; x_size 9"><span class='ocrx_word' title='bbox 1 30 9 90; x_wconf 50'><em>up</em></span></span>
    <span class='ocr_header' title="bbox 1 2 3 4"></span></span></p></div></body></html>`);
  assert.equal(lines.length, 2);
  assert.deepEqual(lines[0].baseline, [0.01, -5]);
  assert.deepEqual([lines[0].size, lines[0].descent, lines[0].textangle], [18, 4, 0]);
  assert.deepEqual(lines[0].words, [{ text: "A&B", confidence: 0.96, bbox: [1, 2, 40, 20] }, { text: "<'A\"", confidence: 0.4, bbox: [51, 2, 90, 20] }]);
  assert.deepEqual([lines[1].textangle, lines[1].baseline, lines[1].words[0].text], [90, null, "up"]);
  assert.deepEqual(parseHocr("<div class='ocr_page' title='bbox 0 0 1 1'></div>"), []);
});

test("hocr: direction marks are left out of words", () => {
  const word = (text) => `<span class='ocrx_word' title='bbox 1 2 9 9; x_wconf 90'>${text}</span>`;
  const [line] = parseHocr(`<span class='ocr_line' title='bbox 1 2 9 9'>${word("\u200f&#x5d0;\u202c")}${word("\u200e\u2069")}</span>`);
  assert.deepEqual(line.words.map((w) => w.text), ["א"]);
});

test("spaces come from the engine's text", () => {
  const words = (...texts) => texts.map((text) => ({ text }));
  const lines = [{ words: words("日本", "語", "ab", "cd") }, { words: words("ef", "lost", "gh", "i") }];
  assert.equal(markSpaces(lines, "日本語 \u200fab\u200ecd\nef gh i\n"), lines);
  assert.deepEqual(lines.map((l) => l.words.map((w) => w.space)), [[false, false, true, false], [true, true, true, true]]);
});

test("words are written in the order they are shown", () => {
  assert.equal(visualOrder("Quire"), "Quire");
  assert.equal(visualOrder("2024."), "2024.");
  assert.equal(visualOrder("שלום,"), ",םולש");
  assert.equal(visualOrder("(עולם)"), ")םלוע(");
  // Numbers and Latin letters keep their direction, Arabic digits too.
  assert.equal(visualOrder("ב-12.5abc"), "12.5abc-ב");
  assert.equal(visualOrder("ع٢٠٢٤،"), "،٢٠٢٤ع");
  // In a right-to-left line, the punctuation round a number changes sides.
  assert.equal(visualOrder("2024.", true), ".2024");
  assert.equal(visualOrder("(12.5%),", true), ",)12.5%(");
  assert.equal(visualOrder("Quire.", true), "Quire.");
  assert.equal(visualOrder("—", true), "—");
});

/** A line of words, each `[text, from, to, confidence]`, running along x. */
function line(words, { y = 10, textangle = 0 } = {}) {
  return {
    bbox: [Math.min(...words.map((w) => w[1])), y, Math.max(...words.map((w) => w[2])), y + 10],
    textangle,
    size: 10,
    words: words.map(([text, from, to, confidence]) => ({ text, confidence, bbox: [from, y, to, y + 10] })),
  };
}
const texts = (lines) => lines.map((l) => l.words.map((w) => w.text).join(" "));

test("readings: of the words in one place, the surest language's", () => {
  const only = [line([["a", 0, 10, 0.5]])];
  assert.equal(mergeReadings([only]), only);

  // One language surer everywhere: its own line, however the other split it,
  // and in its own order.
  const poor = line([["x", 0, 4, 0.2], ["y", 5, 30, 0.3], ["z", 45, 70, 0.1]]);
  const good = line([["אב", 40, 70, 0.9], ["Hello", 20, 30, 0.9], ["!", 0, 10, 0.9]]);
  assert.equal(mergeReadings([[poor], [good]])[0], good);
  assert.equal(mergeReadings([[good], [poor]])[0], good);

  // A left-to-right line with two right-to-left words, which read backwards.
  const english = line([["Say", 0, 30, 0.95], ["uoy", 40, 60, 0.2], ["ih", 70, 90, 0.3], ["twice", 100, 150, 0.95]]);
  const hebrew = line([["vvv", 100, 150, 0.1], ["שלום", 70, 90, 0.9], ["לך", 40, 60, 0.9], ["ppp", 0, 30, 0.2]]);
  assert.deepEqual(texts(mergeReadings([[english], [hebrew]])), ["Say שלום לך twice"]);
  assert.deepEqual(texts(mergeReadings([[hebrew], [english]])), ["Say שלום לך twice"]);

  // A right-to-left line with a left-to-right run.
  const latin = line([["x7", 0, 40, 0.2], ["New", 50, 80, 0.95], ["York", 90, 120, 0.95], ["qq", 130, 200, 0.2]]);
  const rtl = line([["ראשון", 130, 200, 0.9], ["ימ", 90, 120, 0.2], ["תמ", 50, 80, 0.2], ["אחרון", 0, 40, 0.9]]);
  assert.deepEqual(texts(mergeReadings([[latin], [rtl]])), ["ראשון New York אחרון"]);

  // As sure as each other: the language named first.
  const one = line([["one", 0, 30, 0.8], ["1", 40, 60, 0.9]]), two = line([["two", 0, 30, 0.8], ["2", 40, 60, 0.95]]);
  assert.deepEqual(texts(mergeReadings([[one], [two]])), ["one 2"]);
});

test("readings: lines only some languages saw", () => {
  const first = [line([["top", 0, 90, 0.9]], { y: 0 }), line([["end", 0, 90, 0.9]], { y: 80 })];
  const second = [
    line([["tqp", 0, 90, 0.5]], { y: 1 }),
    line([["middle", 0, 90, 0.8]], { y: 40 }),
    // Over the last line, but too little to be the same: dropped.
    line([["junk", 60, 150, 0.9]], { y: 82 }),
  ];
  const third = [line([["muddle", 0, 90, 0.6]], { y: 40 }), line([["side", 0, 90, 0.6]], { y: 40, textangle: 90 })];
  assert.deepEqual(texts(mergeReadings([first, second, third])), ["top", "middle", "end"]);
  assert.deepEqual(texts(mergeReadings([[], second])), ["tqp", "middle", "junk"]);
});

/** Rows of short dark dashes, like lines of text. */
function ruled(width = 800, height = 600) {
  const data = new Uint8Array(width * height).fill(255);
  for (let y = 80; y < height - 80; y += 40) {
    for (let x = 80; x < width - 80; x++) if (x % 30 < 22) for (let j = 0; j < 8; j++) data[(y + j) * width + x] = 0;
  }
  return { data, width, height };
}

test("image: quarter turns and rotation, and their way back", () => {
  const img = { data: Uint8Array.from([1, 2, 3, 4, 5, 6]), width: 3, height: 2 };
  const turns = [1, 2, 3].map((k) => rotateQuarter(img, k));
  assert.deepEqual(turns.map((t) => [t.width, t.height, ...t.data]), [[2, 3, 4, 1, 5, 2, 6, 3], [3, 2, 6, 5, 4, 3, 2, 1], [2, 3, 3, 6, 2, 5, 1, 4]]);
  for (const t of turns) {
    for (let y = 0; y < t.height; y++) {
      for (let x = 0; x < t.width; x++) {
        const [u, v] = apply(t.back, x + 0.5, y + 0.5);
        assert.equal(img.data[Math.floor(v) * 3 + Math.floor(u)], t.data[y * t.width + x]);
      }
    }
  }
  assert.equal(rotateQuarter(img, 4).data, img.data);

  // A dark square goes where `back` says, on a canvas that keeps the corners.
  const square = { data: new Uint8Array(100 * 60).fill(255), width: 100, height: 60 };
  for (let y = 10; y < 20; y++) square.data.fill(0, y * 100 + 70, y * 100 + 80);
  const r = rotate(square, 30);
  assert.deepEqual([r.width, r.height], [117, 102]);
  let sx = 0, sy = 0, n = 0;
  for (let y = 0; y < r.height; y++) {
    for (let x = 0; x < r.width; x++) {
      if (r.data[y * r.width + x] < 128) [sx, sy, n] = [sx + x + 0.5, sy + y + 0.5, n + 1];
    }
  }
  const [x, y] = apply(r.back, sx / n, sy / n);
  assert.ok(Math.abs(x - 75) < 0.6 && Math.abs(y - 15) < 0.6, `${x},${y}`);
  assert.deepEqual(apply(compose([2, 0, 0, 2, 1, 1], [0, 1, -1, 0, 5, 0]), 1, 2), [7, 3]);
  assert.deepEqual([...downsample({ data: Uint8Array.from([0, 100, 200, 100]), width: 2, height: 2 }, 2).data], [100]);
  assert.deepEqual([...toRgba({ data: Uint8Array.from([7]), width: 1, height: 1 }).data], [7, 7, 7, 255]);
});

test("image: tilt", () => {
  assert.equal(findSkew(ruled()), 0);
  assert.equal(findSkew({ data: new Uint8Array(400 * 300).fill(255), width: 400, height: 300 }), 0);
  for (const degrees of [-4, -1.3, 0.7, 3]) {
    const found = findSkew(rotate(ruled(), degrees));
    assert.ok(Math.abs(found - degrees) <= 0.2, `${degrees}: ${found}`);
  }
});

test("a scan gets a text layer where the words are, and looks as before", async () => {
  using want = original();
  using pdf = scan();
  assert.equal(pdf.pageText(0).trim(), "");
  const looks = pdf.renderPage(0, { dpi: 150 }).data;

  const read = await ocr.recognize(pdf, 0);
  assert.equal(pdf.pageText(0).trim(), "");
  assert.equal(read.page, 0);
  assert.equal(read.text, LINES.join("\n"));
  assert.equal(read.lines.length, LINES.length);
  assert.ok(read.confidence > 0.9, `${read.confidence}`);
  assert.equal(read.angle, 0);
  const [first] = read.lines;
  assert.ok(Math.abs(first.size - 11) < 1.5 && Math.abs(first.angle) < 0.3, `${first.size} ${first.angle}`);
  assert.equal(first.words[0].quad.length, 8);
  assert.ok(Math.abs(first.words[0].quad[0] - 40) < 2 && Math.abs(first.baseline[0] - 40) < 2);

  const seen = [];
  const report = await ocr.addTextLayer(pdf, { onPage: (r) => seen.push(r) });
  assert.deepEqual(seen, report);
  const words = LINES.join(" ").split(" ").length;
  assert.deepEqual(report, [{ page: 0, words, confidence: read.confidence, angle: 0 }]);
  assert.equal(pdf.pageText(0).trim(), want.pageText(0).trim());
  assertPlaces(pdf, want);
  assert.deepEqual(pdf.renderPage(0, { dpi: 150 }).data, looks);
  using saved = Pdf.open(pdf.save(), { strict: true });
  assertPlaces(saved, want);

  // A page with text is left alone, unless told otherwise.
  const bytes = pdf.save();
  assert.deepEqual(await ocr.addTextLayer(pdf), [{ page: 0, words: 0, confidence: 0, angle: 0, skipped: "has-text" }]);
  assert.deepEqual(pdf.save(), bytes);
  const [again] = await ocr.addTextLayer(pdf, { force: true });
  assert.equal(again.words, words);
});

test("pages turned by quarter turns and tilted are read and placed", async () => {
  using want = original();
  for (const degrees of [90, 180, 270, 3, -3, 93]) {
    const { pdf, map } = turned(degrees);
    const [report] = await ocr.addTextLayer(pdf);
    assert.ok(Math.abs(report.angle - degrees) <= 0.3, `${degrees}: ${report.angle}`);
    assert.ok(report.confidence > 0.85, `${degrees}: ${report.confidence}`);
    assertPlaces(pdf, want, map, `${degrees}°`);
    pdf.free();
  }
});

test("too little text to tell which way up: read as it lies", async () => {
  // The engine answers 270° for these, as for a page it can't tell about.
  for (const lines of [["Hello world"], ["ANNUAL REPORT", "NOTICE TO MEMBERS"], ["4567 8901 2345"]]) {
    using want = original(lines);
    using pdf = scanned(want);
    const read = await ocr.recognize(pdf, 0);
    assert.equal(read.angle, 0, lines[0]);
    assert.equal(read.text, lines.join("\n"));
  }
});

test("vertical text in a margin is placed up the page", async () => {
  using want = original();
  want.draw(0, new Drawing().transform([0, -1, 1, 0, 24, 180]).text(0, 0, "Vertical margin label", { font: want.addFont(FONT), size: 12 }));
  using pdf = scanned(want);
  const read = await ocr.recognize(pdf, 0);
  assert.equal(read.angle, 0);
  const margin = read.lines.find((line) => line.text === "Vertical margin label");
  assert.equal(margin?.angle, -90, read.text);
  // The first corner is the top left as read: here, the lower left.
  const [x0, y0, x1, y1] = margin.words[0].quad;
  assert.ok(Math.abs(y0 - 180) < 2 && y1 < y0 - 20 && Math.abs(x1 - x0) < 1, `${margin.words[0].quad}`);
  await ocr.addTextLayer(pdf);
  for (const word of ["Vertical", "margin", "label", "quick"]) {
    const [x, y] = spot(want, word);
    const [gx, gy] = spot(pdf, word);
    assert.ok(Math.hypot(gx - x, gy - y) < 2, `${word}: ${gx},${gy}, not ${x},${y}`);
  }
});

test("straighten: false reads the page as it lies", async () => {
  const { pdf } = turned(2);
  const read = await ocr.recognize(pdf, 0, { straighten: false });
  assert.equal(read.angle, 0);
  assert.ok(Math.abs(read.lines[0].angle - 2) < 0.5, `${read.lines[0].angle}`);
  pdf.free();
});

test("a page with /Rotate and an offset CropBox", async () => {
  using want = original();
  using pdf = scan();
  for (const p of [want, pdf]) {
    p.setPageBox([1], "crop", [20, 15, 415, 190]);
    p.rotate([1], 90);
  }
  const [report] = await ocr.addTextLayer(pdf);
  assert.equal(report.angle, 90);
  assertPlaces(pdf, want);
});

test("an empty page, and one whose images can't be decoded", async () => {
  using pdf = Pdf.create();
  pdf.insertBlankPage(1, { width: 200, height: 200 });
  pdf.insertBlankPage(2, { width: 200, height: 200 });
  pdf.draw(1, new Drawing().image(png, [0, 0, 200, 100]));
  const [image] = pdf.images(1);
  // JBIG2 data, and no codecs registered: nothing draws.
  pdf.setStream(image.ref, {
    Type: PdfName.of("XObject"), Subtype: PdfName.of("Image"), Width: 8, Height: 8,
    ColorSpace: PdfName.of("DeviceGray"), BitsPerComponent: 1, Filter: PdfName.of("JBIG2Decode"),
  }, new Uint8Array([0, 1, 2]));
  const before = pdf.save();
  assert.deepEqual(await ocr.recognize(pdf, 0), { page: 0, text: "", lines: [], confidence: 0, angle: 0 });
  assert.deepEqual(await ocr.addTextLayer(pdf), [
    { page: 0, words: 0, confidence: 0, angle: 0 },
    { page: 1, words: 0, confidence: 0, angle: 0, skipped: "blank" },
  ]);
  assert.deepEqual(pdf.save(), before);
});

test("page selections, and arguments that are refused", async () => {
  using pdf = Pdf.create();
  for (let i = 1; i <= 3; i++) pdf.insertBlankPage(i, { width: 100, height: 100 });
  const pages = async (selection) => (await ocr.addTextLayer(pdf, { pages: selection })).map((r) => r.page);
  assert.deepEqual(await pages(undefined), [0, 1, 2]);
  assert.deepEqual(await pages(" 3-1, 2,"), [2, 1, 0]);
  assert.deepEqual(await pages([2, 2]), [1]);
  await assert.rejects(pages("4"), /page 4 is out of range 1-3/);
  await assert.rejects(pages("1-2-3"), /'2-3' is not a page number/);
  await assert.rejects(pages(","), /empty page selection/);
  await assert.rejects(pages([0]), /page numbers must be integers/);
  await assert.rejects(pages(1), TypeError);
  await assert.rejects(ocr.recognize(pdf, 3), /page/);
  await assert.rejects(ocr.recognize(pdf, 0, { dpi: 0 }), RangeError);
  await assert.rejects(ocr.recognize(pdf, 0, { lang: "eng" }), /unknown recognize option 'lang'/);
  await assert.rejects(ocr.addTextLayer(pdf, { force: 1 }), TypeError);
  await assert.rejects(loadOcr({ workers: 0 }), RangeError);
  await assert.rejects(loadOcr({ modelUrl: at("LICENSE") }), /unknown loadOcr option 'modelUrl'/);
  await assert.rejects(loadOcr({ wasmUrl: "/no/such/file" }), /ENOENT/);
});

test("languages and models that are refused", async () => {
  await assert.rejects(loadOcr({ language: ["eng"] }), TypeError);
  for (const [language, name] of [["", ""], ["eng+", ""], ["../eng", "../eng"], ["eng deu", "eng deu"]]) {
    await assert.rejects(loadOcr({ language }), { name: "RangeError", message: `'${name}' is not a language name` });
  }
  await assert.rejects(loadOcr({ language: "eng+fra" }), /no model for 'fra': .*tessdata/);
  await assert.rejects(loadOcr({ language: "heb", tessdata: {} }), /no model for 'heb'/);
  await assert.rejects(loadOcr({ language: "constructor", tessdata: {} }), /no model for 'constructor'/);
  for (const tessdata of [5, null, [], new Map(), new Uint8Array(1)]) await assert.rejects(loadOcr({ tessdata }), TypeError);
  await assert.rejects(loadOcr({ tessdata: { eng: 5 } }), /tessdata\['eng'\] must be/);
  // A folder is read for every language, English too.
  await assert.rejects(loadOcr({ language: "eng", tessdata: MODELS }), (e) => /could not read the 'eng' model/.test(e.message) && e.cause.code === "ENOENT");
  await assert.rejects(loadOcr({ language: "heb", tessdata: { heb: "/no/such/file" } }), /could not read the 'heb' model: ENOENT/);
  await assert.rejects(loadOcr({ tessdata: { eng: at("LICENSE") } }), /could not start the OCR engine: the 'eng' model did not load/);
  const half = readFileSync(model("heb")).subarray(0, 1000);
  await assert.rejects(loadOcr({ language: "eng+heb", tessdata: { heb: half } }), /the 'heb' model did not load/);
});

test("models from a folder, a URL, a path or bytes", async () => {
  const lines = ["Zwölf Boxkämpfer jagen Viktor quer über", "den großen Sylter Deich. Schöne Grüße!"];
  using want = original(lines);
  using pdf = scanned(want);
  const folder = mkdtempSync(join(tmpdir(), "quire-ocr-"));
  try {
    mkdirSync(join(folder, "script"));
    copyFileSync(model("deu"), join(folder, "script", "Deu.traineddata"));
    const url = pathToFileURL(MODELS);
    const bytes = readFileSync(model("deu"));
    // A view into a larger buffer: only its own bytes are the model.
    const view = new Uint8Array(bytes.length + 16);
    view.set(bytes, 8);
    for (const [language, tessdata] of [
      ["deu", MODELS], ["deu+deu", `${MODELS}/`], ["deu", url], ["deu", `${url}/`], ["script/Deu", folder],
      ["deu", { deu: model("deu") }], ["deu", { deu: pathToFileURL(model("deu")) }],
      ["deu", { deu: view.subarray(8, 8 + bytes.length) }], ["deu", { deu: new Uint8Array(bytes).buffer }],
    ]) {
      const german = await loadOcr({ language, tessdata });
      assert.equal((await german.recognize(pdf, 0)).text, lines.join("\n"), `${language} ${tessdata}`);
      await german.close();
    }
  } finally {
    rmSync(folder, { recursive: true, force: true });
  }
});

/**
 * A right-to-left line as it is shown, left to right, which is how the test
 * page draws it: shaping, and so reordering, isn't in the core.
 */
const asShown = (text) => Array.from(text, (c) => ({ "(": ")", ")": "(" })[c] ?? c).reverse().join("")
  .replace(/[\dA-Za-z]+(?:[.,][\dA-Za-z]+)*/g, (run) => Array.from(run).reverse().join(""));

const HEBREW = [
  "כל בני האדם נולדו בני חורין",
  "ושווים בערכם ובזכויותיהם, שנת 2024.",
  "כולם חוננו בתבונה ובמצפון (לפיכך) חובה",
  "לנהוג איש ברעהו ברוח של אחוה",
];
const paragraphs = (pdf) => pdf.pageText(0).split("\n").filter(Boolean);

test("a Hebrew scan is read, and its layer reads back in order, upright or turned", async () => {
  using want = original(HEBREW.map(asShown), readFileSync(at("crates/core/tests/data/text-hebrew.ttf")));
  const image = want.renderPageImage(0, { dpi: 300, format: "gray" }).data;
  const hebrew = await loadOcr({ language: "heb", tessdata: MODELS });
  try {
    for (const degrees of [0, 180]) {
      const { pdf, map } = turned(degrees, image);
      const read = await hebrew.recognize(pdf, 0);
      assert.equal(read.angle, degrees);
      assert.equal(read.text, HEBREW.join("\n"));
      const [report] = await hebrew.addTextLayer(pdf);
      assert.equal(report.words, HEBREW.join(" ").split(" ").length);
      assert.deepEqual(paragraphs(pdf), HEBREW);
      // Words without punctuation, which the layer's one-width letters would shift.
      for (const word of ["האדם", "שנת", "ובמצפון", "חובה", "אחוה"]) {
        // The page it was made from is searched as drawn: the same places.
        const [x, y] = spot(want, word);
        const [gx, gy] = spot(pdf, word);
        const [wx, wy] = map(x, y);
        assert.ok(Math.hypot(gx - wx, gy - wy) < 2, `${degrees}° ${word}: ${gx},${gy}, not ${wx},${wy}`);
      }
      pdf.free();
    }
  } finally {
    await hebrew.close();
  }
});

test("a Russian scan is read the way up it is", async () => {
  const lines = ["Все люди рождаются свободными и равными", "в своем достоинстве и правах. Они наделены", "разумом и совестью и должны поступать"];
  using want = original(lines);
  using pdf = scanned(want);
  const russian = await loadOcr({ language: "rus", tessdata: MODELS });
  try {
    const [report] = await russian.addTextLayer(pdf);
    assert.equal(report.angle, 0);
    assert.deepEqual(paragraphs(pdf), lines);
  } finally {
    await russian.close();
  }
});

test("Japanese words have no spaces between them", async () => {
  const lines = ["日本語です。中文字", "日本で文字です、中日。", "かなで日本語です。", "文字で中日本です。"];
  using want = original(lines, readFileSync(at("crates/core/tests/data/text-cff-cjk.otf")));
  using pdf = scanned(want);
  const japanese = await loadOcr({ language: "jpn", tessdata: MODELS });
  try {
    const read = await japanese.recognize(pdf, 0);
    assert.equal(read.text, lines.join("\n"));
    assert.ok(read.lines.every((l) => l.words.length > 1 && l.words.slice(1).every((w) => !w.space)));
    await japanese.addTextLayer(pdf);
    assert.deepEqual(paragraphs(pdf), lines);
    assert.equal(pdf.search("中文字").length, 1);
  } finally {
    await japanese.close();
  }
});

test("two languages at once, on one page and in one line", async () => {
  const mixed = "הגרסה של Quire משנת 2024 מוכנה";
  const lines = ["The quick brown fox jumps over the lazy dog.", HEBREW[0], "Invoice 2024-117 totals 1,284.50 EUR.", mixed];
  const fonts = [FONT, readFileSync(at("crates/core/tests/data/text-hebrew.ttf"))];
  using want = Pdf.create();
  want.insertBlankPage(1, { width: WIDTH, height: HEIGHT });
  const [latin, hebrew] = fonts.map((f) => want.addFont(f));
  const drawing = new Drawing();
  lines.forEach((text, i) => {
    const rtl = i % 2 === 1;
    drawing.text(40, 50 + i * 30, rtl ? asShown(text) : text, { font: rtl ? hebrew : latin, size: 12 });
  });
  want.draw(0, drawing);
  using pdf = scanned(want);
  const both = await loadOcr({ language: "eng+heb", tessdata: { heb: model("heb") } });
  try {
    const read = await both.recognize(pdf, 0);
    assert.equal(read.text, lines.join("\n"));
    await both.addTextLayer(pdf);
    assert.deepEqual(paragraphs(pdf), lines);
  } finally {
    await both.close();
  }
});

/** Two pages, each a scan. */
function twoScans() {
  return Pdf.open(imagesToPdf([png, png], { dpi: 300 }).bytes);
}

test("an abort or an error leaves the document as it was, and the Ocr usable", async () => {
  using pdf = twoScans();
  const before = pdf.save();
  const reason = new Error("enough");
  // Before it starts, while the engine works, and after the first page.
  await assert.rejects(ocr.addTextLayer(pdf, { signal: AbortSignal.abort(reason) }), (e) => e === reason);
  const soon = new AbortController();
  setTimeout(() => soon.abort(reason), 100);
  const started = performance.now();
  await assert.rejects(ocr.recognize(pdf, 0, { signal: soon.signal }), (e) => e === reason);
  assert.ok(performance.now() - started < 600);
  const later = new AbortController();
  await assert.rejects(ocr.addTextLayer(pdf, { signal: later.signal, onPage: () => later.abort(reason) }), (e) => e === reason);
  await assert.rejects(ocr.addTextLayer(pdf, { onPage: () => { throw reason; } }), (e) => e === reason);
  assert.deepEqual(pdf.save(), before);
  assert.equal(pdf.undoSteps, 0);
  assert.equal((await ocr.recognize(pdf, 1)).lines.length, LINES.length);
});

test("with undo on, the text layer is one step", async () => {
  using pdf = twoScans();
  pdf.enableUndo();
  await ocr.addTextLayer(pdf);
  assert.equal(pdf.undoSteps, 1);
  assert.ok(pdf.search("quick").length === 2);
  assert.ok(pdf.undo());
  assert.equal(pdf.search("quick").length, 0);
});

test("two workers read what one does; close ends them", async () => {
  using pdf = twoScans();
  const two = await loadOcr({ workers: 2 });
  const pages = await Promise.all([0, 1].map((p) => two.recognize(pdf, p)));
  for (const p of pages) assert.deepEqual(p, await ocr.recognize(pdf, p.page));
  const waiting = [0, 1, 0].map((p) => assert.rejects(two.recognize(pdf, p), /this Ocr is closed/));
  await new Promise((resolve) => setTimeout(resolve, 50));
  await two.close();
  await two.close();
  await Promise.all(waiting);
  await assert.rejects(two.recognize(pdf, 0), /this Ocr is closed/);
  await assert.rejects(two.addTextLayer(pdf), /this Ocr is closed/);
  await two[Symbol.asyncDispose]();
});
