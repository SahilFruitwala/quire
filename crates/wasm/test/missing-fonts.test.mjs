// Node tests for loading substitute fonts as pages need them
// (`loadMissingFonts`, `RenderPool`'s `loadFonts`), run against the built
// package (scripts/build-wasm.sh).
import { beforeEach, test } from "node:test";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { existsSync, readFileSync } from "node:fs";
import { inflateSync } from "node:zlib";
import { Worker } from "node:worker_threads";
import { Pdf, RenderPool, QuireError, clearFonts, fontSlots, registerFont, registerFonts } from "../pkg/node.js";
import { slotsFor } from "../pkg/api.js";
import { CDN_FONTS } from "../pkg/cdn-fonts.js";

const read = (path) => readFileSync(new URL(path, import.meta.url));

/** The TrueType program embedded in a corpus file: Latin, with "H" and "i". */
function corpusTrueType() {
  const bytes = read("../../../tests/corpus/generated/fonts-truetype-simple.pdf");
  const text = bytes.toString("latin1");
  for (const m of text.matchAll(/stream\r?\n/g)) {
    const from = m.index + m[0].length;
    let data = bytes.subarray(from, text.indexOf("endstream", from));
    try { data = inflateSync(data); } catch {}
    if (data[0] === 0 && data[1] === 1 && data[2] === 0 && data[3] === 0) return new Uint8Array(data);
  }
  throw new Error("no TrueType program");
}
const TTF = corpusTrueType();
/** A font with one glyph, "H": a box. */
const BOX = new Uint8Array(read("../../core/src/render/fonts/testdata/box.cff"));

const simple = (base, extra = "") => `<</Type /Font /Subtype /Type1 /BaseFont /${base} ${extra}>>`;
const named = (...glyphs) => `/Encoding <</Differences [65 ${glyphs.map((g) => `/${g}`).join(" ")}]>>`;
const FONTS = {
  H: simple("Helvetica"),
  T: simple("Times-Roman"),
  S: simple("Symbol"),
  // A: Hangul, B: hiragana, C: Han, D: an arrow, E: Greek; in Helvetica.
  U: simple("Helvetica", named("uniAC00", "uni3042", "uni4E00", "uni2192", "uni03B1")),
  J: "<</Type /Font /Subtype /Type0 /BaseFont /MS-Mincho /Encoding /UniJIS-UCS2-H /DescendantFonts [<</Type /Font /Subtype /CIDFontType2 /BaseFont /MS-Mincho /CIDSystemInfo <</Registry (Adobe) /Ordering (Japan1) /Supplement 6>>>>]>>",
};

/** A document with a page per content stream, all with the fonts of `FONTS`. */
function doc(...contents) {
  const fonts = Object.entries(FONTS).map(([n, d]) => `/${n} ${d}`).join(" ");
  const bodies = ["<</Type /Catalog /Pages 2 0 R>>", ""];
  const kids = [];
  for (const c of contents) {
    kids.push(`${bodies.length + 1} 0 R`);
    bodies.push(`<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 50] /Resources <</Font <<${fonts}>>>> /Contents ${bodies.length + 2} 0 R>>`);
    bodies.push(`<</Length ${c.length}>>\nstream\n${c}\nendstream`);
  }
  bodies[1] = `<</Type /Pages /Kids [${kids.join(" ")}] /Count ${contents.length}>>`;
  let out = "%PDF-1.7\n";
  const offs = [];
  bodies.forEach((b, i) => { offs.push(out.length); out += `${i + 1} 0 obj\n${b}\nendobj\n`; });
  const x = out.length;
  out += `xref\n0 ${bodies.length + 1}\n0000000000 65535 f \n` + offs.map((o) => `${String(o).padStart(10, "0")} 00000 n \n`).join("");
  out += `trailer\n<</Size ${bodies.length + 1} /Root 1 0 R>>\nstartxref\n${x}\n%%EOF\n`;
  return new TextEncoder().encode(out);
}

const text = (font, string = "(Hi)") => `0 g BT /${font} 30 Tf 5 12 Td ${string} Tj ET`;
const HELVETICA = text("H"), TIMES = text("T"), KANA = text("U", "(B)");

const ALL = ["sans", "serif", "mono", "symbol", "dingbats", "cjk-japanese", "cjk-korean", "cjk-simplified", "cjk-traditional"];

/** A loader giving `font` for the slots in `has`, which records what it was asked. */
function fake(has = ALL, font = TTF) {
  const load = async ({ slots }) => {
    load.calls.push(slots);
    return Object.fromEntries(slots.filter((s) => has.includes(s)).map((s) => [s, font]));
  };
  load.calls = [];
  return load;
}

/** A loader that answers when `open()` is called. */
function gated(loader = fake()) {
  let open, asked;
  const gate = new Promise((r) => { open = r; });
  const first = new Promise((r) => { asked = r; });
  const load = async (opts) => { asked(); await gate; return loader(opts); };
  return Object.assign(load, { open, asked: first, calls: loader.calls });
}

/** The documented loop; returns the last picture. */
async function complete(pdf, loader, page = 0) {
  let image, rounds = 0;
  do {
    image = pdf.renderPage(page);
    assert.ok(++rounds < 20, "the loop doesn't end");
  } while (await pdf.loadMissingFonts(loader));
  return image;
}

/** `page` of `bytes` drawn with `fonts` registered; leaves none registered. */
function drawnWith(fonts, bytes, page = 0) {
  clearFonts();
  registerFonts(fonts);
  using pdf = Pdf.open(bytes);
  const image = pdf.renderPage(page);
  clearFonts();
  return image;
}
const everything = Object.fromEntries(ALL.map((s) => [s, TTF]));

const invalidArgument = (e) => e instanceof QuireError && e.code === "invalid-argument";

beforeEach(() => clearFonts());

test("slotsFor routes each script, a step at a time", () => {
  const SLOTS = ["sans", "sans-bold", "sans-italic", "sans-bolditalic", "serif", "serif-bold", "serif-italic", "serif-bolditalic", "mono", "mono-bold", "mono-italic", "mono-bolditalic", "symbol", "dingbats", "cjk-japanese", "cjk-korean", "cjk-simplified", "cjk-traditional"];
  const entry = (slot, u) => (SLOTS.indexOf(slot) << 16) | (u >> 6);
  /** The rounds of slots asked for, when nothing ever draws anything. */
  const rounds = (...entries) => {
    const had = new Set(), out = [];
    for (;;) {
      const now = slotsFor(entries, (s) => had.has(s));
      if (now.length === 0) return out.map((r) => r.join(" ")).join(", ");
      for (const s of now) had.add(s);
      out.push(now);
    }
  };
  assert.equal(rounds(), "");
  assert.equal(rounds(entry("sans", 0x41)), "sans");
  assert.equal(rounds(entry("serif-bold", 0x41), entry("serif-bold", 0x141)), "serif-bold");
  // Symbol blocks go on to the symbol fonts.
  assert.equal(rounds(entry("sans", 0x2192)), "sans, symbol, dingbats");
  assert.equal(rounds(entry("symbol", 0x3b1)), "serif symbol, dingbats");
  // Hangul, kana and Han in a Latin font.
  for (const u of [0xac00, 0xd7b0, 0x1100, 0x3131, 0x314b, 0xa960]) assert.match(rounds(entry("sans", u)), /cjk-korean/, u.toString(16));
  assert.equal(rounds(entry("sans", 0xac00)), "cjk-korean");
  for (const u of [0x3042, 0x30a2, 0x31f0, 0xff71]) assert.match(rounds(entry("serif", u)), /^cjk-japanese, cjk-simplified, cjk-traditional$/, u.toString(16));
  for (const u of [0x4e00, 0x3000, 0x20000, 0xff01]) assert.equal(rounds(entry("sans", u)), "cjk-simplified, cjk-traditional, cjk-japanese", u.toString(16));
  // Kana settles which Han font goes first.
  assert.equal(rounds(entry("sans", 0x4e00), entry("sans", 0x3042)), "cjk-japanese, cjk-simplified, cjk-traditional");
  // Each kind advances on its own, in the order of the slots.
  assert.equal(rounds(entry("sans", 0x41), entry("sans", 0x4e00), entry("sans", 0xac00)), "sans cjk-korean cjk-simplified, cjk-traditional, cjk-japanese");
  // A CJK font: Latin alone is for sans.
  assert.equal(rounds(entry("cjk-japanese", 0x41), entry("cjk-japanese", 0x200)), "sans");
  assert.equal(rounds(entry("cjk-japanese", 0x41), entry("cjk-japanese", 0x3042)), "cjk-japanese");
  assert.equal(rounds(entry("cjk-simplified", 0xac00)), "cjk-simplified, cjk-korean");
  assert.equal(rounds(entry("cjk-korean", 0xac00)), "cjk-korean");
  // A slot this version doesn't know.
  assert.equal(rounds(0x630000), "");
});

test("loadMissingFonts asks only for what the undrawn text needs", async () => {
  const bytes = doc(HELVETICA);
  const want = drawnWith({ sans: TTF }, bytes);
  const blank = drawnWith({}, bytes);
  assert.notDeepEqual(want, blank);
  const load = fake();
  using pdf = Pdf.open(bytes);
  assert.equal(await pdf.loadMissingFonts(load), false, "nothing rendered yet");
  assert.deepEqual(pdf.renderPage(0), blank);
  assert.equal(await pdf.loadMissingFonts(load), true);
  assert.deepEqual(pdf.renderPage(0), want);
  assert.equal(await pdf.loadMissingFonts(load), false);
  assert.deepEqual(load.calls, [["sans"]]);
  assert.deepEqual(fontSlots(), ["sans"]);
});

test("Times drawn in sans still asks for serif, on the same or a later page", async () => {
  const load = fake();
  using pdf = Pdf.open(doc(HELVETICA, TIMES));
  await complete(pdf, load, 0);
  await complete(pdf, load, 1);
  assert.deepEqual(load.calls, [["sans"], ["serif"]]);
  // With sans alone registered to begin with.
  clearFonts();
  registerFont("sans", TTF);
  const again = fake();
  using other = Pdf.open(doc(TIMES));
  await complete(other, again);
  assert.deepEqual(again.calls, [["serif"]]);
});

test("Hangul, kana, Han, symbols and CJK fonts go to their slots", async () => {
  for (const [content, calls] of [
    [text("U", "(A)"), [["cjk-korean"]]],
    [KANA, [["cjk-japanese"], ["cjk-simplified"], ["cjk-traditional"]]],
    [text("U", "(C)"), [["cjk-simplified"], ["cjk-traditional"], ["cjk-japanese"]]],
    [text("S", "(a)"), [["serif", "symbol"], ["dingbats"]]],
    [text("J", "<3042>"), [["cjk-japanese"]]],
    // A Latin-only page in a CJK font needs no CJK font.
    [text("J", "<00480069>"), [["sans"]]],
  ]) {
    clearFonts();
    const load = fake();
    using pdf = Pdf.open(doc(content));
    await complete(pdf, load);
    assert.deepEqual(load.calls, calls, content);
  }
});

test("the loop ends with loaders that have nothing, or fonts without the glyphs", async () => {
  const content = `${text("U", "(ABCDE)")} ${text("J", "<304200480069>")} ${text("T")}`;
  for (const has of [[], ["sans"], ALL]) {
    clearFonts();
    const load = fake(has);
    using pdf = Pdf.open(doc(content));
    await complete(pdf, load);
    const asked = load.calls.flat();
    assert.ok(asked.length > 3, String(asked));
    assert.equal(new Set(asked).size, asked.length, `asked twice: ${asked}`);
    assert.equal(await pdf.loadMissingFonts(load), false);
  }
});

test("an array of loaders: the first with a slot gives it", async () => {
  const bytes = doc(HELVETICA);
  const want = drawnWith({ sans: BOX }, bytes);
  const none = fake([]), box = fake(["sans"], BOX), ttf = fake(["sans"]);
  using pdf = Pdf.open(bytes);
  // Only "H" is in the box font, so the rest goes on to the symbol fonts.
  pdf.renderPage(0);
  assert.equal(await pdf.loadMissingFonts([none, box, ttf]), true);
  assert.deepEqual(pdf.renderPage(0), want);
  assert.deepEqual([none.calls, box.calls, ttf.calls], [[["sans"]], [["sans"]], [["sans"]]]);
});

test("a rejected load can be tried again", async () => {
  const load = fake();
  let fail = true;
  const flaky = async (opts) => { if (fail) throw new Error("offline"); return load(opts); };
  using pdf = Pdf.open(doc(HELVETICA));
  pdf.renderPage(0);
  await assert.rejects(pdf.loadMissingFonts(flaky), /offline/);
  fail = false;
  assert.equal(await pdf.loadMissingFonts(flaky), true);
  assert.deepEqual(load.calls, [["sans"]]);
});

test("a loader that isn't one, or gives no font, is invalid-argument", async () => {
  using pdf = Pdf.open(doc(HELVETICA));
  pdf.renderPage(0);
  const load = fake();
  for (const bad of [undefined, null, {}, "sans", [], [load, 1]]) {
    await assert.rejects(pdf.loadMissingFonts(bad), invalidArgument, String(bad));
  }
  assert.deepEqual(load.calls, [], "checked before any work");
  for (const data of ["a path", new Uint8Array([1, 2, 3, 4, 5])]) {
    await assert.rejects(pdf.loadMissingFonts(async () => ({ sans: data })), invalidArgument);
  }
  assert.equal(await pdf.loadMissingFonts(load), true, "nothing was marked as tried");
  await assert.rejects(RenderPool.open(doc(HELVETICA), { loadFonts: 1 }), invalidArgument);
});

test("a Pdf freed during a load resolves false and registers nothing", async () => {
  const load = gated();
  const pdf = Pdf.open(doc(HELVETICA));
  pdf.renderPage(0);
  const more = pdf.loadMissingFonts(load);
  pdf.free();
  load.open();
  assert.equal(await more, false);
  assert.deepEqual(fontSlots(), []);
  await assert.rejects(pdf.loadMissingFonts(load), (e) => e.code === "freed");
});

test("two Pdfs loading at once register a slot once", async () => {
  const bytes = doc(HELVETICA);
  // If both registered, the second font would fill in the "i" the box lacks.
  const want = drawnWith({ sans: BOX }, bytes);
  assert.notDeepEqual(want, drawnWith({ sans: [BOX, TTF] }, bytes));
  const first = gated(fake(["sans"], BOX)), second = gated(fake(["sans"]));
  using a = Pdf.open(bytes);
  using b = Pdf.open(bytes);
  a.renderPage(0);
  b.renderPage(0);
  const one = a.loadMissingFonts(first), two = b.loadMissingFonts(second);
  first.open();
  assert.equal(await one, true);
  second.open();
  assert.equal(await two, true);
  assert.deepEqual(a.renderPage(0), want);
});

test("fonts registered or cleared since a render", async () => {
  const load = fake();
  using pdf = Pdf.open(doc(KANA, HELVETICA));
  // What page 0 lacked with no fonts says nothing once there are some.
  pdf.renderPage(0);
  registerFont("sans", TTF);
  assert.equal(await pdf.loadMissingFonts(load), true, "another call registered fonts");
  pdf.renderPage(1);
  assert.equal(await pdf.loadMissingFonts(load), false);
  assert.deepEqual(load.calls, []);
  // Cleared again, they are asked for again.
  clearFonts();
  await complete(pdf, load, 1);
  assert.deepEqual(load.calls, [["sans"]]);
  clearFonts();
  await complete(pdf, load, 1);
  assert.deepEqual(load.calls, [["sans"], ["sans"]]);
});

test("a render after fonts came and went still says what it lacks", async () => {
  using pdf = Pdf.open(doc(HELVETICA));
  pdf.renderPage(0);
  // Back to the set the engine's render cache was made with.
  registerFont("sans", TTF);
  clearFonts();
  pdf.renderPage(0);
  assert.equal(await pdf.loadMissingFonts(fake()), true);
});

test("every kind of render records what it lacked", async () => {
  for (const render of [
    (pdf) => pdf.renderPageImage(0),
    (pdf) => pdf.renderPageSvg(0),
    (pdf) => pdf.renderPageView(0),
    (pdf) => Pdf.pagesToPdf(pdf).free(),
  ]) {
    clearFonts();
    const load = fake();
    using pdf = Pdf.open(doc(HELVETICA));
    render(pdf);
    assert.equal(await pdf.loadMissingFonts(load), true, String(render));
    assert.deepEqual(load.calls, [["sans"]]);
  }
});

const PAGES = [HELVETICA, TIMES, text("S", "(a)"), KANA, text("J", "<00480069>"), "1 0 0 rg 0 0 50 25 re f", HELVETICA];

async function poolSameAsPdf(workers) {
  const bytes = doc(...PAGES);
  const want = PAGES.map((_, i) => drawnWith(everything, bytes, i));
  assert.notDeepEqual(want[0], drawnWith({}, bytes, 0));
  const load = fake();
  await using pool = await RenderPool.open(bytes, { workers, loadFonts: load });
  const got = [];
  for await (const { page, ...r } of pool.render(PAGES.map((_, i) => i))) got[page] = r;
  assert.deepEqual(got, want);
  const asked = load.calls.flat();
  assert.equal(new Set(asked).size, asked.length, `loaded twice: ${asked}`);
  // Later pages draw with what is loaded.
  const calls = load.calls.length;
  for (let i = 0; i < PAGES.length; i++) assert.deepEqual(await pool.renderPage(i), want[i], `page ${i}`);
  assert.equal(load.calls.length, calls);
  const png = await pool.renderPage(0, { type: "png" });
  assert.equal(png.type, "image/png");
}

test("RenderPool with loadFonts renders as Pdf with the fonts, on workers", () => poolSameAsPdf(2));
test("RenderPool with loadFonts renders as Pdf with the fonts, without workers", () => poolSameAsPdf(0));

test("RenderPool pages share a load", async () => {
  const bytes = doc(HELVETICA, HELVETICA, HELVETICA, HELVETICA);
  for (const workers of [2, 0]) {
    clearFonts();
    const load = gated();
    await using pool = await RenderPool.open(bytes, { workers, loadFonts: load });
    const pages = [0, 1, 2, 3].map((i) => pool.renderPage(i));
    await load.asked;
    setTimeout(load.open, 50);
    const got = await Promise.all(pages);
    assert.deepEqual(load.calls, [["sans"]], `workers ${workers}`);
    for (const image of got) assert.deepEqual(image, got[0]);
    clearFonts();
    assert.notDeepEqual(got[0], drawnWith({}, bytes));
  }
});

test("RenderPool does not load what `fonts` gave", async () => {
  for (const workers of [2, 0]) {
    clearFonts();
    const load = fake();
    await using pool = await RenderPool.open(doc(HELVETICA, TIMES), { workers, fonts: { sans: TTF }, loadFonts: load });
    await pool.renderPage(0);
    await pool.renderPage(1);
    assert.deepEqual(load.calls, [["serif"]], `workers ${workers}`);
  }
});

test("RenderPool: a failed load gives fontError, and a later page tries again", async () => {
  const bytes = doc(HELVETICA, HELVETICA);
  const want = drawnWith({ sans: TTF }, bytes);
  const blank = drawnWith({}, bytes);
  for (const workers of [2, 0]) {
    for (const [how, failure] of [
      [async () => { throw new Error("offline"); }, /offline/],
      [async () => ({ sans: new Uint8Array([1, 2, 3, 4, 5]) }), /font/],
      [async () => ({ sans: "a path" }), /Uint8Array/],
    ]) {
      clearFonts();
      const good = fake();
      let first = true;
      const flaky = async (opts) => { if (first) { first = false; return how(); } return good(opts); };
      await using pool = await RenderPool.open(bytes, { workers, loadFonts: flaky });
      const { fontError, ...got } = await pool.renderPage(0);
      assert.match(String(fontError), failure, `workers ${workers}`);
      assert.deepEqual(got, blank);
      assert.deepEqual(await pool.renderPage(1), want, `workers ${workers} ${failure}`);
      assert.deepEqual(good.calls, [["sans"]]);
    }
  }
});

test("RenderPool: closing during a load rejects the page and ends", async () => {
  for (const workers of [2, 0]) {
    const never = gated();
    const pool = await RenderPool.open(doc(HELVETICA, HELVETICA), { workers, loadFonts: never });
    const pages = [pool.renderPage(0), pool.renderPage(1)].map((p) => assert.rejects(p, (e) => e.code === "freed"));
    await never.asked;
    await pool.close();
    await Promise.all(pages);
  }
});

test("RenderPool: aborting a page that waits for fonts frees its worker", async () => {
  for (const workers of [1, 0]) {
    clearFonts();
    const never = gated();
    await using pool = await RenderPool.open(doc(HELVETICA, "1 0 0 rg 0 0 50 25 re f"), { workers, loadFonts: never });
    const abort = new AbortController();
    const page = assert.rejects(pool.renderPage(0, { signal: abort.signal }), /enough/);
    await never.asked;
    abort.abort(new Error("enough"));
    await page;
    assert.ok((await pool.renderPage(1)).data.length > 0);
    // Leaving the loop early does the same.
    for await (const r of pool.render([1, 0])) { assert.equal(r.page, 1); break; }
    assert.ok((await pool.renderPage(1)).data.length > 0);
  }
});

test("RenderPool: a restarted worker is sent the fonts again", async (t) => {
  const bytes = doc(HELVETICA);
  const want = drawnWith({ sans: TTF }, bytes);
  const load = fake();
  await using pool = await RenderPool.open(bytes, { workers: 1, loadFonts: load });
  assert.deepEqual(await pool.renderPage(0), want);
  const post = Worker.prototype.postMessage;
  let kill = true;
  t.mock.method(Worker.prototype, "postMessage", function (m, transfer) {
    if (kill && m.op === "render") { kill = false; this.terminate(); return; }
    post.call(this, m, transfer);
  });
  await assert.rejects(pool.renderPage(0), /the render worker stopped/);
  assert.deepEqual(await pool.renderPage(0), want);
  assert.equal(pool.workers, 1);
  assert.equal(load.calls.length, 1);
});

test("RenderPool without loadFonts sends and resolves what it did", async (t) => {
  const post = Worker.prototype.postMessage;
  const sent = [];
  t.mock.method(Worker.prototype, "postMessage", function (m, transfer) {
    if (m.op === "render") sent.push(Object.keys(m));
    post.call(this, m, transfer);
  });
  await using pool = await RenderPool.open(doc(HELVETICA), { workers: 1 });
  assert.deepEqual(Object.keys(await pool.renderPage(0)), ["width", "height", "stride", "format", "data"]);
  assert.deepEqual(sent, [["op", "page", "render", "type"]]);
});

const built = (name) => new URL(`../../../target/fonts/${name}/node.js`, import.meta.url);
const skip = !existsSync(built("quire-fonts")) || !existsSync(built("quire-fonts-cjk"));

test("the font packages load what a page needs", { skip: skip && "font packages not built" }, async () => {
  const { loadFonts } = await import(built("quire-fonts").href);
  const { loadFonts: loadCjk } = await import(built("quire-fonts-cjk").href);
  const bytes = doc(`${HELVETICA} ${TIMES}`, text("J", "<3042>"), text("U", "(A)"));
  const blank = [0, 1, 2].map((i) => drawnWith({}, bytes, i));
  using pdf = Pdf.open(bytes);
  for (let i = 0; i < 3; i++) assert.notDeepEqual(await complete(pdf, [loadFonts, loadCjk], i), blank[i], `page ${i}`);
  assert.deepEqual(fontSlots(), ["sans", "serif", "cjk-japanese", "cjk-korean"]);
  const want = [0, 1, 2].map((i) => pdf.renderPage(i));
  clearFonts();
  await using pool = await RenderPool.open(bytes, { workers: 2, loadFonts: [loadFonts, loadCjk] });
  for (let i = 0; i < 3; i++) assert.deepEqual(await pool.renderPage(i), want[i], `page ${i}`);
});

// ---- "cdn" -----------------------------------------------------------------

test('"cdn" names the files of the font packages at their versions', async () => {
  const want = {};
  for (const [dir, built] of [["latin", "quire-fonts"], ["cjk", "quire-fonts-cjk"]]) {
    const { name, version } = JSON.parse(read(`../../../fonts/${dir}/package.json`));
    const { manifest } = await import(new URL(`../../../fonts/${dir}/manifest.js`, import.meta.url));
    want[`${name}@${version}`] = manifest;
    const files = CDN_FONTS[`${name}@${version}`] ?? {};
    for (const [file, hash] of Object.values(files).flatMap((f) => Object.entries(f))) {
      const url = new URL(`../../../target/fonts/${built}/${file}`, import.meta.url);
      if (existsSync(url)) assert.equal(createHash("sha256").update(readFileSync(url)).digest("base64"), hash, file);
    }
  }
  const got = Object.fromEntries(Object.entries(CDN_FONTS).map(([pkg, slots]) => [pkg, Object.fromEntries(Object.entries(slots).map(([s, files]) => [s, Object.keys(files)]))]));
  assert.deepEqual(got, want);
});

test('"cdn" fetches only the needed files, checked by hash; a failure rejects', async (t) => {
  const asked = [];
  let ok = false;
  t.mock.method(globalThis, "fetch", async (url, opts) => {
    asked.push([url, opts]);
    return ok ? new Response(TTF) : new Response("", { status: 404 });
  });
  using pdf = Pdf.open(doc(TIMES));
  pdf.renderPage(0);
  assert.equal(asked.length, 0, "nothing is fetched until asked");
  await assert.rejects(pdf.loadMissingFonts("cdn"), /LiberationSerif-Regular.ttf from jsDelivr: 404/);
  ok = true;
  assert.equal(await pdf.loadMissingFonts("cdn"), true);
  assert.deepEqual(fontSlots(), ["serif"]);
  assert.equal(asked.length, 2);
  const [url, opts] = asked[1];
  assert.equal(url, "https://cdn.jsdelivr.net/npm/@sahil_fruitwala/quire-pdf-fonts@1.0.1/LiberationSerif-Regular.ttf");
  assert.match(opts.integrity, /^sha256-/);
  assert.equal(opts.credentials, "omit");
  assert.equal(opts.referrerPolicy, "no-referrer");
  await assert.rejects(pdf.loadMissingFonts("jsdelivr"), { code: "invalid-argument" });
});
