// Layers (optional content, D283), run against the built package.
import { test } from "node:test";
import assert from "node:assert/strict";
import { Pdf, RenderPool, QuireError, PdfName, PdfRef } from "../pkg/node.js";

const throwsInvalid = (fn) =>
  assert.throws(fn, (e) => e instanceof QuireError && e.code === "invalid-argument", "expected invalid-argument");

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

const RED = [255, 0, 0, 255], GREEN = [0, 255, 0, 255], BLUE = [0, 0, 255, 255], WHITE = [255, 255, 255, 255];

/**
 * As in crates/core/tests/layers.rs: layers A, B and C are objects 5, 6 and
 * 7. Left to right, 10 pt red strips in A, in B, in C and in a membership
 * dictionary (A and B both), a blue strip in no layer, and at 60 a green
 * annotation in C. `catalog` follows `/Pages`; `extra` objects start at 11.
 */
function file(catalog, extra = []) {
  const content = "/OC /A BDC 1 0 0 rg 0 0 10 50 re f EMC /OC /B BDC 1 0 0 rg 10 0 10 50 re f EMC " +
    "/OC /C BDC 1 0 0 rg 20 0 10 50 re f EMC /OC /M BDC 1 0 0 rg 30 0 10 50 re f EMC 0 0 1 rg 40 0 10 50 re f";
  return buildPdf([
    `<</Type /Catalog /Pages 2 0 R ${catalog}>>`,
    "<</Type /Pages /Kids [3 0 R] /Count 1>>",
    "<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 50] /Contents 4 0 R /Annots [9 0 R] /Resources <</Properties <</A 5 0 R /B 6 0 R /C 7 0 R /M 8 0 R>>>>>>",
    stream("", content),
    "<</Type /OCG /Name (Alpha)>>",
    "<</Type /OCG /Name <FEFF004200EA0074006100202713>>>",
    "<</Type /OCG /Name (Gamma)>>",
    "<</Type /OCMD /OCGs [5 0 R 6 0 R] /P /AllOn>>",
    "<</Type /Annot /Subtype /Square /OC 7 0 R /Rect [60 0 70 50] /AP <</N 10 0 R>>>>",
    stream("/BBox [0 0 10 50]", "0 1 0 rg 0 0 10 50 re f"),
    ...extra,
  ]);
}

const OCGS = "/OCGs [5 0 R 6 0 R 7 0 R]";
const withConfig = (d) => file(`/OCProperties <<${OCGS} /D <<${d}>>>>`);

/** The middle of the strips A, B, C, M, blue and the annotation. */
const strips = (img) => [5, 15, 25, 35, 45, 65].map((x) => [...img.data.subarray(25 * img.stride + x * 4, 25 * img.stride + x * 4 + 4)]);
const render = (pdf, opts) => strips(pdf.renderPage(0, opts));
const shown = (pdf) => pdf.layers.map((l) => l.visible);

const DEFAULT = [RED, WHITE, RED, WHITE, BLUE, GREEN];
// B on (so M, which needs A and B, shows too), C off (and its annotation).
const CHOICES = { 6: true, 7: false };
const CHOSEN = [RED, RED, WHITE, RED, BLUE, WHITE];

test("layers are listed as the default configuration shows them", () => {
  using pdf = Pdf.open(file(
    "/OCProperties <</OCGs [5 0 R 6 0 R 7 0 R 5 0 R 8 0 R 4 0 R 99 0 R 42 /X <<>>] /D <</OFF [6 0 R] /Locked [7 0 R 42]>>>>",
  ));
  assert.deepEqual(pdf.layers, [
    { id: 5, name: "Alpha", visible: true, locked: false },
    { id: 6, name: "Bêta ✓", visible: false, locked: false },
    { id: 7, name: "Gamma", visible: true, locked: true },
  ]);
  const states = (bytes) => { using p = Pdf.open(bytes); return shown(p); };
  assert.deepEqual(states(withConfig("/BaseState /OFF /ON [5 0 R]")), [true, false, false]);
  assert.deepEqual(states(withConfig("/BaseState /Unchanged /OFF [7 0 R]")), [true, true, false]);
  assert.deepEqual(states(withConfig("/OFF 3 /ON (x) /Locked <<>> /RBGroups [1 [2] 5 0 R]")), [true, true, true]);
  assert.deepEqual(states(file("")), []);
  assert.deepEqual(states(file("/OCProperties 5")), []);
  using bare = Pdf.open(file("/OCProperties <</OCGs [11 0 R]>>", ["<</Type /OCG>>"]));
  assert.deepEqual(bare.layers, [{ id: 11, name: "", visible: true, locked: false }]);
});

test("a render chooses layers without touching the document", () => {
  using pdf = Pdf.open(withConfig("/OFF [6 0 R]"));
  using same = Pdf.open(withConfig("/OFF [7 0 R]"));
  assert.deepEqual(render(pdf), DEFAULT);
  const before = pdf.save();

  assert.deepEqual(render(pdf, { layers: CHOICES }), CHOSEN);
  assert.deepEqual(render(pdf, { layers: { 5: false } }), [WHITE, WHITE, RED, WHITE, BLUE, GREEN]);
  assert.deepEqual(render(pdf, { layers: {} }), DEFAULT);
  assert.deepEqual(strips(pdf.renderPageView(0, { layers: CHOICES })), CHOSEN);

  const region = pdf.renderPage(0, { layers: CHOICES, region: [10, 20, 20, 10] });
  const at = (x) => [...region.data.subarray(5 * region.stride + x * 4, 5 * region.stride + x * 4 + 4)];
  assert.deepEqual([at(5), at(15)], [RED, WHITE]);

  for (const type of ["png", "jpeg"]) {
    const image = pdf.renderPageImage(0, { type, layers: CHOICES }).data;
    assert.deepEqual(image, same.renderPageImage(0, { type }).data);
    assert.notDeepEqual(image, pdf.renderPageImage(0, { type }).data);
  }
  const svg = pdf.renderPageSvg(0, { layers: CHOICES });
  assert.equal(svg, same.renderPageSvg(0));
  assert.notEqual(svg, pdf.renderPageSvg(0));
  {
    using out = Pdf.pagesToPdf(pdf, { layers: CHOICES });
    assert.deepEqual(render(out), CHOSEN);
    using plain = Pdf.pagesToPdf(pdf);
    assert.deepEqual(render(plain), DEFAULT);
  }

  assert.deepEqual(render(pdf), DEFAULT);
  assert.deepEqual(pdf.save(), before);
  assert.deepEqual(shown(pdf), [true, false, true]);
});

test("nothing is read from the document without a choice", () => {
  using pdf = Pdf.open(withConfig("/OFF [6 0 R]"));
  const read = () => { throw new Error("read"); };
  pdf.object = read;
  pdf.resolve = read;
  Object.defineProperty(pdf, "trailer", { get: read });
  assert.deepEqual(render(pdf), DEFAULT);
  assert.deepEqual(render(pdf, { layers: {} }), DEFAULT);
  pdf.renderPageImage(0);
  pdf.renderPageSvg(0);
  Pdf.pagesToPdf(pdf).free();
});

test("radio button groups", () => {
  using pdf = Pdf.open(withConfig("/OFF [6 0 R 7 0 R] /RBGroups [[5 0 R 6 0 R 7 0 R] 99 0 R 5]"));
  // B on turns A off; C is off already.
  assert.deepEqual(render(pdf, { layers: { 6: true } }), [WHITE, RED, WHITE, WHITE, BLUE, WHITE]);
  // Members the caller chose keep their state.
  assert.deepEqual(render(pdf, { layers: { 6: true, 5: true } }), [RED, RED, WHITE, RED, BLUE, WHITE]);
  // Choosing off implies nothing.
  assert.deepEqual(render(pdf, { layers: { 5: false } }), [WHITE, WHITE, WHITE, WHITE, BLUE, WHITE]);
  pdf.setDefaultLayers({ 7: true });
  assert.deepEqual(shown(pdf), [false, false, true]);
});

test("bad choices are refused, and leave nothing behind", () => {
  using pdf = Pdf.open(withConfig("/OFF [6 0 R]"));
  const view = pdf.renderPageView(0);
  const bad = [
    null, 5, "6", [true], new Map([[6, true]]), { a: true }, { "06": true }, { 0: true }, { "-1": true },
    { 4294967296: true }, { 6: 1 }, { 6: "on" }, { 6: undefined }, { 8: true }, { 99: false }, { 6: true, 8: true },
  ];
  for (const layers of bad) {
    throwsInvalid(() => pdf.renderPage(0, { layers }));
    throwsInvalid(() => pdf.renderPageView(0, { layers }));
    throwsInvalid(() => pdf.renderPageImage(0, { layers }));
    throwsInvalid(() => pdf.renderPageSvg(0, { layers }));
    throwsInvalid(() => Pdf.pagesToPdf(pdf, { layers }));
    throwsInvalid(() => pdf.setDefaultLayers(layers));
  }
  throwsInvalid(() => pdf.setDefaultLayers());
  // None of them rendered or wrote anything.
  assert.deepEqual(strips(view), DEFAULT);
  assert.deepEqual(shown(pdf), [true, false, true]);
  // A render that fails in the engine doesn't pass its choices on.
  throwsInvalid(() => Pdf.pagesToPdf(pdf, { pages: "9", layers: CHOICES }));
  assert.deepEqual(render(pdf), DEFAULT);
  throwsInvalid(() => pdf.renderPage(9, { layers: CHOICES }));
  assert.deepEqual(render(pdf), DEFAULT);
});

const N = (s) => PdfName.of(s);
/** The object numbers that differ between `pdf` and a fresh open of `bytes`. */
function changed(pdf, bytes) {
  using was = Pdf.open(bytes);
  return pdf.objectRefs().filter((ref) => {
    try { assert.deepStrictEqual(pdf.object(ref), was.object(ref)); return false; } catch { return true; }
  }).map((ref) => ref.num);
}
/** `/OCProperties /D`. */
const config = (pdf) => pdf.resolve(pdf.resolve(pdf.object(pdf.catalogRef).OCProperties).D);
const nums = (pdf, v) => (pdf.resolve(v) ?? []).map((r) => r.num);

/** The layers' states in the saved and reopened document, by name. */
function reopened(pdf, opts) {
  using out = Pdf.open(pdf.save(opts));
  return [out.layers.map((l) => [l.name, l.visible]), render(out)];
}

test("a new default is saved wherever the configuration is held", () => {
  const d = "<</Name (Mine) /OFF [6 0 R] /Order [5 0 R]>>";
  // [catalog, objects from 11, the object rewritten]
  const cases = [
    [`/OCProperties <<${OCGS} /D ${d}>>`, [], 1],
    ["/OCProperties 11 0 R", [`<<${OCGS} /D ${d}>>`], 11],
    [`/OCProperties <<${OCGS} /D 11 0 R>>`, [d], 11],
    ["/OCProperties 11 0 R", [`<<${OCGS} /D 12 0 R>>`, "13 0 R", d], 13],
  ];
  for (const [catalog, extra, written] of cases) {
    const bytes = file(catalog, extra);
    using pdf = Pdf.open(bytes);
    pdf.setDefaultLayers(CHOICES);
    assert.deepEqual(changed(pdf, bytes), [written], catalog);
    const cfg = config(pdf);
    assert.deepEqual(nums(pdf, cfg.OFF), [7]);
    assert.equal(cfg.ON, undefined);
    assert.ok(cfg.Name && cfg.Order, "other keys stay");
    assert.deepEqual(shown(pdf), [true, true, false]);
    assert.deepEqual(render(pdf), CHOSEN);
    const want = [[["Alpha", true], ["Bêta ✓", true], ["Gamma", false]], CHOSEN];
    assert.deepEqual(reopened(pdf), want);
    assert.deepEqual(reopened(pdf, { incremental: true }), want);
  }
  for (const entry of ["", "/D 99 0 R", "/D 7"]) {
    const bytes = file(`/OCProperties <<${OCGS} ${entry}>>`);
    using pdf = Pdf.open(bytes);
    pdf.setDefaultLayers({ 5: false });
    assert.deepEqual(changed(pdf, bytes), [1]);
    assert.deepEqual(nums(pdf, config(pdf).OFF), [5]);
    assert.deepEqual(shown(pdf), [false, true, true]);
  }
  // No choices: nothing is written.
  using pdf = Pdf.open(withConfig("/OFF [6 0 R]"));
  const before = pdf.save({ incremental: true });
  pdf.setDefaultLayers({});
  assert.deepEqual(pdf.save({ incremental: true }), before);
});

test("a new default follows the base state", () => {
  const after = (d, choices) => {
    using pdf = Pdf.open(withConfig(d));
    pdf.setDefaultLayers(choices);
    const cfg = config(pdf);
    return [nums(pdf, cfg.ON), nums(pdf, cfg.OFF), shown(pdf)];
  };
  assert.deepEqual(after("/BaseState /OFF /ON [5 0 R 7 0 R] /OFF [6 0 R]", { 5: false, 6: true }), [[7, 6], [], [false, true, true]]);
  assert.deepEqual(after("/BaseState /Unchanged /ON [6 0 R] /OFF [5 0 R]", { 5: true, 6: false }), [[5], [6], [true, false, true]]);
  assert.deepEqual(after("/BaseState /ON /ON [5 0 R] /OFF [6 0 R]", { 6: true }), [[5], [], [true, true, true]]);
});

test("a new default leaves the view usage entries", () => {
  const bytes = file(`/OCProperties <<${OCGS} /D <</AS 11 0 R>>>>`, [
    "[12 0 R <</Event /Print /OCGs 13 0 R /Category [/Print]>> <</Event /View /OCGs 13 0 R /Category [/View]>> <</Event /Export /OCGs [5 0 R]>> <</Event /View /OCGs [7 0 R]>> 3]",
    "<</Event /View /OCGs [5 0 R 6 0 R] /Category [/View]>>",
    "[5 0 R 7 0 R]",
  ]);
  using pdf = Pdf.open(bytes);
  pdf.setDefaultLayers({ 5: false });
  assert.deepEqual(changed(pdf, bytes), [1]);
  const apps = config(pdf).AS;
  assert.ok(Array.isArray(apps), "/AS is inlined");
  assert.deepEqual(nums(pdf, apps[0].OCGs), [6]);
  assert.equal(apps[0].Category[0], N("View"));
  assert.ok(apps[1].OCGs instanceof PdfRef && apps[1].OCGs.num === 13);
  assert.deepEqual(nums(pdf, apps[2].OCGs), [7]);
  assert.deepEqual(nums(pdf, apps[3].OCGs), [5]);
  assert.deepEqual(nums(pdf, apps[4].OCGs), [7]);
  assert.equal(apps[5], 3);

  using other = Pdf.open(file("/OCProperties <</OCGs [5 0 R] /D <</AS 11 0 R>>>>", ["[<</Event /Print /OCGs [5 0 R]>>]"]));
  other.setDefaultLayers({ 5: false });
  assert.ok(config(other).AS instanceof PdfRef);
});

test("a reference with the wrong generation is still saved to", () => {
  const bytes = new TextDecoder("latin1").decode(withConfig("/OFF [6 0 R]"));
  using pdf = Pdf.open(new TextEncoder().encode(bytes.replace("/Root 1 0 R", "/Root 1 1 R")));
  pdf.setDefaultLayers({ 6: true });
  assert.deepEqual(shown(pdf), [true, true, true]);
});

test("layers of a document made with the object API", () => {
  using pdf = Pdf.create();
  pdf.insertBlankPage(1, { width: 40, height: 40 });
  const group = pdf.addObject({ Type: N("OCG"), Name: "Grid" });
  const root = pdf.catalogRef;
  pdf.setObject(root, { ...pdf.object(root), OCProperties: { OCGs: [group] } });
  const page = pdf.pageRef(0);
  const content = pdf.addStream({}, new TextEncoder().encode("/OC /G BDC 1 0 0 rg 0 0 40 40 re f EMC"));
  pdf.setObject(page, { ...pdf.object(page), Contents: content, Resources: { Properties: { G: group } } });
  assert.deepEqual(pdf.layers, [{ id: group.num, name: "Grid", visible: true, locked: false }]);
  const centre = (opts) => [...pdf.renderPage(0, opts).data.subarray(20 * 160 + 80, 20 * 160 + 84)];
  assert.deepEqual(centre(), RED);
  assert.deepEqual(centre({ layers: { [group.num]: false } }), WHITE);
  pdf.setDefaultLayers({ [group.num]: false });
  assert.deepEqual(centre(), WHITE);
  using out = Pdf.open(pdf.save({ compress: true }));
  assert.deepEqual(out.layers.map((l) => [l.name, l.visible]), [["Grid", false]]);
});

test("RenderPool renders with choices", async () => {
  const bytes = withConfig("/OFF [6 0 R]");
  for (const workers of [0, 2]) {
    await using pool = await RenderPool.open(bytes, { workers });
    assert.deepEqual(strips(await pool.renderPage(0, { layers: CHOICES })), CHOSEN);
    assert.deepEqual(strips(await pool.renderPage(0)), DEFAULT);
    for await (const r of pool.render([0, 0], { layers: CHOICES })) assert.deepEqual(strips(r), CHOSEN);
    const png = await pool.renderPage(0, { type: "png", layers: CHOICES });
    using pdf = Pdf.open(bytes);
    assert.deepEqual(png.data, pdf.renderPageImage(0, { layers: CHOICES }).data);
    for (const layers of [{ 6: 1 }, [true], { 8: true }]) {
      await assert.rejects(pool.renderPage(0, { layers }), (e) => e.code === "invalid-argument");
    }
    assert.deepEqual(strips(await pool.renderPage(0)), DEFAULT);
  }
});

test("objects a file repeats are read once and bounded", () => {
  const many = (r, n) => `[${Array(n).fill(r).join(" ")}]`;
  const props = "/OCProperties <</OCGs [5 0 R] /D <</AS 11 0 R>>>>";
  using pdf = Pdf.open(file(props, [many("12 0 R", 1000), "<</Event /View /OCGs [5 0 R 6 0 R]>>"]));
  pdf.setDefaultLayers({ 5: false });
  assert.equal(config(pdf).AS.length, 1);
  assert.deepEqual(nums(pdf, config(pdf).AS[0].OCGs), [6]);

  using shared = Pdf.open(file(props, [many("<</Event /View /OCGs 12 0 R>>", 400), many("5 0 R", 400)]));
  assert.throws(() => shared.setDefaultLayers({ 5: false }), (e) => e.code === "limit:objects");
  assert.deepEqual(config(shared).AS.num, 11);

  using long = Pdf.open(file("/OCProperties <</OCGs [11 0 R]>>", ["<</Type /OCG /Name 12 0 R>>", `(${"n".repeat(5000)})`]));
  assert.equal(long.layers[0].name.length, 4096);
});

test("a reference chain too long for the engine reads as it draws", () => {
  // /D behind n references: 11, 12, … each refer to the next.
  const chain = (n) => file("/OCProperties <</OCGs [5 0 R] /D 11 0 R>>", [...Array.from({ length: n - 1 }, (_, i) => `${12 + i} 0 R`), "<</OFF [5 0 R]>>"]);
  for (const [n, visible] of [[63, false], [64, false], [65, true], [70, true]]) {
    using pdf = Pdf.open(chain(n));
    assert.equal(pdf.layers[0].visible, visible, `${n} references`);
    assert.deepEqual(strips(pdf.renderPage(0))[0], strips(pdf.renderPage(0, { layers: { 5: visible } }))[0]);
  }
});
