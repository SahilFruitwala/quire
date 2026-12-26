// Node tests for the optional shaping module (D273), run against the built
// packages (scripts/build-wasm.sh). Node runs each test file in its own
// process, so the once-per-process warning can be counted here.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { Pdf, Drawing, registerShaper, clearShaper } from "../pkg/node.js";
import { loadShaper } from "../../codecs/pkg/shaping-node.js";

const data = (name) => readFileSync(new URL(`../../core/tests/data/${name}`, import.meta.url));
const corpus = (name) => readFileSync(new URL(`../../../tests/corpus/generated/${name}`, import.meta.url));

const warnings = [];
const warn = console.warn;
console.warn = (m) => warnings.push(String(m));
process.on("exit", () => { console.warn = warn; });

const scripts = [
  ["text-arabic.ttf", "مرحبا بالعالم"],
  ["text-hebrew.ttf", "שָׁלוֹם עוֹלָם"],
  ["text-devanagari.ttf", "हिन्दी किताब"],
  ["text-thai.ttf", "ที่นี่ น้ำ"],
];

/** Each script drawn on its own page of a new copy of a corpus file. */
function draw(font, text) {
  using pdf = Pdf.open(corpus("classic.pdf"));
  const handle = pdf.addFont(data(font));
  const result = pdf.drawText(0, text, [20, 20, 400, 80], { font: handle, size: 14 });
  return { result, text: pdf.pageText(0), found: pdf.search(text).length, bytes: pdf.save() };
}

test("without a shaper the text is drawn unshaped and one warning says so", () => {
  draw("text-latin.ttf", "Latin needs no shaping");
  assert.deepEqual(warnings, []);
  for (const [font, text] of scripts) assert.equal(draw(font, text).result.missing, 0, text);
  assert.equal(warnings.length, 1);
  assert.match(warnings[0], /loadShaper\(\).*@sahil_fruitwala\/quire-pdf-codecs\/shaping.*registerShaper\(\)/);
});

test("registerShaper shapes later draws, in open documents too; clearShaper stops it", async () => {
  const before = scripts.map(([font, text]) => draw(font, text).bytes);
  const latin = draw("text-latin.ttf", "Latin needs no shaping").bytes;

  using open = Pdf.open(corpus("classic.pdf"));
  const arabic = open.addFont(data("text-arabic.ttf"));

  const shaper = await loadShaper();
  assert.equal(await loadShaper(), shaper);
  registerShaper(shaper);
  try {
    scripts.forEach(([font, text], i) => {
      const d = draw(font, text);
      assert.equal(d.result.missing, 0, text);
      assert.ok(d.text.includes(text), `${text} in ${d.text}`);
      assert.equal(d.found, 1, text);
      assert.notDeepEqual(d.bytes, before[i], text);
    });
    assert.deepEqual(draw("text-latin.ttf", "Latin needs no shaping").bytes, latin);

    open.drawText(0, "سلام", [20, 20, 400, 80], { font: arabic });
    const drawing = new Drawing().text(20, 120, "مرحبا", { font: arabic, size: 20 });
    assert.deepEqual(open.draw(0, drawing), { missing: 0 });
    assert.ok(open.pageText(0).includes("سلام"));
    assert.ok(open.pageText(0).includes("مرحبا"));

    // Lines break between words, and each is ordered on its own.
    const wrapped = open.drawText(0, "مرحبا بالعالم مرحبا بالعالم", [20, 200, 110, 400], { font: arabic, size: 14 });
    assert.ok(wrapped.lines > 1 && wrapped.fits);
  } finally {
    clearShaper();
  }
  scripts.forEach(([font, text], i) => assert.deepEqual(draw(font, text).bytes.length, before[i].length, text));
  assert.equal(warnings.length, 1);
});

test("registerShaper takes a shaper; one that throws is dropped", () => {
  for (const bad of [undefined, null, {}, { shape: 1 }]) {
    assert.throws(() => registerShaper(bad), { code: "invalid-argument" });
  }
  let calls = 0;
  registerShaper({ shape() { calls++; throw new Error("trap"); } });
  try {
    const [font, text] = scripts[0];
    assert.equal(draw(font, text).result.missing, 0);
    draw(font, text);
    assert.equal(calls, 1);
    assert.equal(warnings.length, 2);
    assert.match(warnings[1], /shaping module failed/);
    // Bytes that are no shaped text are an error.
    registerShaper({ shape: () => new Uint8Array([1, 2, 3]) });
    assert.throws(() => draw(font, text), { code: "invalid-argument", message: /shaper's answer is damaged/ });
    registerShaper({ shape: () => undefined });
    assert.equal(draw(font, text).result.missing, 0);
  } finally {
    clearShaper();
  }
});
