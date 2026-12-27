// Node tests for the optional TrueType instructions module (D303), run
// against the built packages (scripts/build-wasm.sh).
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { Pdf, RenderPool, registerFontInstructions, clearFontInstructions } from "../pkg/node.js";
import { loadFontInstructions } from "../../codecs/pkg/instructions-node.js";

// Made by scripts/gen-tricky-font.py, which says what each glyph does.
const font = readFileSync(new URL("../../core/tests/data/tricky.ttf", import.meta.url));
const module_ = new URL("../../codecs/pkg/instructions-node.js", import.meta.url);

const warnings = [];
const warn = console.warn;
console.warn = (m) => warnings.push(String(m));
process.on("exit", () => { console.warn = warn; });

/**
 * A page with "A", two squares of 20 points once its instructions run and one
 * as stored.
 */
function page() {
  using pdf = Pdf.create();
  pdf.insertBlankPage(1, { width: 200, height: 200 });
  pdf.drawText(0, "A", [20, 20, 180, 180], { font: pdf.addFont(font), size: 100 });
  return pdf.save();
}

const dark = (rendered) => rendered.data.filter((v) => v < 128).length;
const gray = { format: "gray" };

test("registerFontInstructions draws open documents as instructed; clearFontInstructions stops it", async () => {
  using pdf = Pdf.open(page());
  assert.equal(dark(pdf.renderPage(0, gray)), 400);

  const instructions = await loadFontInstructions();
  assert.equal(await loadFontInstructions(), instructions);
  registerFontInstructions(instructions);
  try {
    // Fonts the Pdf kept from the render before are loaded again.
    assert.equal(dark(pdf.renderPage(0, gray)), 800);
    assert.ok(pdf.renderPageSvg(0).includes("<path"));
  } finally {
    clearFontInstructions();
  }
  assert.equal(dark(pdf.renderPage(0, gray)), 400);
  // A font that needs none, or is no font, isn't opened.
  assert.equal(instructions.open(readFileSync(new URL("../../core/tests/data/text-cjk.ttf", import.meta.url))), undefined);
  assert.equal(instructions.open(new Uint8Array([1, 2, 3])), undefined);
  const placer = instructions.open(font);
  // "A" is glyph 2: two contours. Glyph 3 never ends and 7 is past the last.
  assert.deepEqual([...placer.glyph(2).subarray(0, 2)], [0, 2]);
  assert.equal(placer.glyph(0).length, 0);
  assert.equal(placer.glyph(3), undefined);
  assert.equal(placer.glyph(7), undefined);
  placer.free();
  assert.deepEqual(warnings, []);
});

/** `real` with what it opened, was asked for and freed counted in `log`. */
function counted(real, log) {
  return {
    open(data) {
      const placer = real.open(data);
      if (!placer) return undefined;
      log.opened++;
      return {
        glyph(gid) {
          log.glyphs++;
          return placer.glyph(gid);
        },
        free() {
          log.freed++;
          placer.free();
        },
      };
    },
  };
}

test("a font is opened once a document, asked for what is drawn, and freed with it", async () => {
  const real = await loadFontInstructions();
  const log = { opened: 0, glyphs: 0, freed: 0 };
  registerFontInstructions(counted(real, log));
  try {
    {
      using pdf = Pdf.open(page());
      for (let i = 0; i < 2; i++) assert.equal(dark(pdf.renderPage(0, gray)), 800);
      assert.deepEqual(log, { opened: 1, glyphs: 1, freed: 0 });
    }
    assert.deepEqual(log, { opened: 1, glyphs: 1, freed: 1 });
    // Kept nowhere after an SVG either.
    using pdf = Pdf.open(page());
    pdf.renderPageSvg(0);
    assert.deepEqual(log, { opened: 2, glyphs: 2, freed: 2 });
  } finally {
    clearFontInstructions();
  }
});

test("clearing drops the fonts a document kept, and another module is asked afresh", async () => {
  const real = await loadFontInstructions();
  const first = { opened: 0, glyphs: 0, freed: 0 };
  const second = { opened: 0, glyphs: 0, freed: 0 };
  using pdf = Pdf.open(page());
  registerFontInstructions(counted(real, first));
  try {
    assert.equal(dark(pdf.renderPage(0, gray)), 800);
    clearFontInstructions();
    assert.equal(dark(pdf.renderPage(0, gray)), 400);
    assert.deepEqual(first, { opened: 1, glyphs: 1, freed: 1 });
    registerFontInstructions(counted(real, second));
    assert.equal(dark(pdf.renderPage(0, gray)), 800);
    assert.deepEqual(first, { opened: 1, glyphs: 1, freed: 1 });
    assert.deepEqual(second, { opened: 1, glyphs: 1, freed: 0 });
  } finally {
    clearFontInstructions();
  }
  assert.equal(dark(pdf.renderPage(0, gray)), 400);
  assert.equal(second.freed, 1);
});

test("registerFontInstructions takes the module; one that traps is dropped with its fonts", () => {
  for (const bad of [undefined, null, {}, { open: 1 }, { place() {} }]) {
    assert.throws(() => registerFontInstructions(bad), { code: "invalid-argument" });
  }
  const trap = () => { throw new Error("trap"); };
  for (const [name, module] of [
    ["open", { open: trap }],
    ["glyph", { open: () => ({ glyph: trap, free: trap }) }],
    ["free", { open: () => ({ glyph: () => undefined, free: trap }) }],
  ]) {
    warnings.length = 0;
    let opened = 0;
    registerFontInstructions({ open: (data) => (opened++, module.open(data)) });
    try {
      for (let i = 0; i < 2; i++) {
        using pdf = Pdf.open(page());
        assert.equal(dark(pdf.renderPage(0, gray)), 400, name);
      }
      assert.equal(opened, 1, name);
      assert.equal(warnings.length, 1, name);
      assert.match(warnings[0], /font instructions module failed/);
    } finally {
      clearFontInstructions();
    }
  }
  warnings.length = 0;
});

test("RenderPool takes the module's URL", async () => {
  const bytes = page();
  for (const workers of [1, 0]) {
    try {
      {
        await using pool = await RenderPool.open(bytes, { workers });
        assert.equal(dark(await pool.renderPage(0, gray)), 400, `workers ${workers}`);
      }
      await using pool = await RenderPool.open(bytes, { workers, fontInstructions: module_ });
      assert.equal(pool.workers, workers);
      assert.equal(dark(await pool.renderPage(0, gray)), 800, `workers ${workers}`);
    } finally {
      // With no worker it was registered on this thread.
      clearFontInstructions();
    }
  }
  await assert.rejects(RenderPool.open(bytes, { fontInstructions: 1 }), { code: "invalid-argument" });
});
