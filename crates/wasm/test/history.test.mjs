// Undo and redo (D297), run against the built package.
import { test } from "node:test";
import assert from "node:assert/strict";
import { Pdf, QuireError } from "../pkg/node.js";

const throwsCode = (fn, code) =>
  assert.throws(fn, (e) => e instanceof QuireError && e.code === code, `expected ${code}`);
const throwsInvalid = (fn) => throwsCode(fn, "invalid-argument");

/** One blank page with two text fields. */
function form() {
  const pdf = Pdf.create();
  pdf.insertBlankPage(1, { width: 300, height: 200 });
  pdf.addField(0, { type: "text", name: "first", rect: [10, 10, 150, 30] });
  pdf.addField(0, { type: "text", name: "last", rect: [10, 40, 150, 60] });
  return pdf;
}

const values = (pdf) => pdf.fields.map((f) => f.value.join());
const steps = (pdf) => [pdf.undoSteps, pdf.redoSteps];

/** One page and one hidden layer (object 4). */
function layered() {
  const bodies = [
    "<</Type /Catalog /Pages 2 0 R /OCProperties <</OCGs [4 0 R] /D <</OFF [4 0 R]>>>>>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1>>",
    "<</Type /Page /Parent 2 0 R /MediaBox [0 0 100 50]>>",
    "<</Type /OCG /Name (A)>>",
  ];
  let out = "%PDF-1.7\n";
  const offs = [];
  bodies.forEach((b, i) => { offs.push(out.length); out += `${i + 1} 0 obj\n${b}\nendobj\n`; });
  const x = out.length;
  out += `xref\n0 ${bodies.length + 1}\n0000000000 65535 f \n` + offs.map((o) => `${String(o).padStart(10, "0")} 00000 n \n`).join("");
  out += `trailer\n<</Size ${bodies.length + 1} /Root 1 0 R>>\nstartxref\n${x}\n%%EOF\n`;
  return new TextEncoder().encode(out);
}

test("undo is off until enabled", () => {
  using pdf = form();
  pdf.rotate("1", 90);
  assert.deepEqual(steps(pdf), [0, 0]);
  assert.equal(pdf.undo(), false);
  assert.equal(pdf.redo(), false);
  throwsInvalid(() => pdf.edit(() => assert.fail("not run")));
  pdf.enableUndo();
  assert.equal(pdf.undo(), false);
});

test("enableUndo checks its options", () => {
  using pdf = form();
  for (const maxSteps of [-1, 1.5, 2 ** 32, NaN, "3"]) throwsInvalid(() => pdf.enableUndo({ maxSteps }));
  throwsInvalid(() => pdf.enableUndo({ steps: 3 }));
  throwsInvalid(() => pdf.enableUndo(null));
  throwsInvalid(() => pdf.enableUndo(5));
  pdf.enableUndo({ maxSteps: 2 ** 32 - 1 });

  // 100 steps by default.
  pdf.enableUndo();
  for (let i = 0; i < 101; i++) pdf.rotate("1", 90);
  assert.equal(pdf.undoSteps, 100);
  pdf.enableUndo({ maxSteps: 3 });
  assert.equal(pdf.undoSteps, 3);
  pdf.enableUndo({ maxSteps: 0 });
  assert.equal(pdf.undoSteps, 0);
  assert.equal(pdf.undo(), false);
});

test("each editing call is one step, and saves come back byte for byte", () => {
  using pdf = form();
  pdf.enableUndo();
  const edits = [
    () => pdf.rotate("1", 90),
    () => pdf.setField("first", "Ada"),
    () => pdf.addAnnotation(0, { type: "square", rect: [20, 20, 60, 60] }),
    () => pdf.drawText(0, "hello", [20, 80, 200, 120]),
    () => { pdf.metadata = { title: "Undone" }; },
    () => pdf.insertBlankPage(2),
    () => pdf.addAttachment("a.txt", new TextEncoder().encode("a")),
    () => pdf.addObject([1, 2]),
    () => pdf.flatten(),
  ];
  const saves = [pdf.save()];
  for (const edit of edits) {
    edit();
    saves.push(pdf.save());
  }
  assert.equal(pdf.undoSteps, edits.length);
  for (let i = edits.length - 1; i >= 0; i--) {
    assert.equal(pdf.undo(), true);
    assert.deepEqual(pdf.save(), saves[i], `undo to ${i}`);
  }
  assert.deepEqual(steps(pdf), [0, edits.length]);
  for (let i = 1; i <= edits.length; i++) {
    assert.equal(pdf.redo(), true);
    assert.deepEqual(pdf.save(), saves[i], `redo to ${i}`);
  }
  assert.equal(pdf.redo(), false);
  pdf.undo();
  pdf.rotate("1", 90);
  assert.equal(pdf.redoSteps, 0);
  assert.equal(pdf.redo(), false);
});

test("fill is one step, also when it stops half way", () => {
  using pdf = form();
  pdf.enableUndo();
  pdf.fill({ first: "Ada", last: "Lovelace" });
  assert.deepEqual(steps(pdf), [1, 0]);
  pdf.undo();
  assert.deepEqual(values(pdf), ["", ""]);
  pdf.redo();
  assert.deepEqual(values(pdf), ["Ada", "Lovelace"]);

  // As without undo, what was set before the error stays, as one step.
  throwsInvalid(() => pdf.fill({ first: "Grace", nobody: "x" }));
  assert.deepEqual(values(pdf), ["Grace", "Lovelace"]);
  assert.equal(pdf.undoSteps, 2);
  pdf.undo();
  assert.deepEqual(values(pdf), ["Ada", "Lovelace"]);

  // Inside edit it is part of the edit.
  pdf.edit(() => {
    pdf.rotate("1", 90);
    pdf.fill({ first: "Alan", last: "Turing" });
  });
  assert.equal(pdf.undoSteps, 2);
  pdf.undo();
  assert.deepEqual(values(pdf), ["Ada", "Lovelace"]);
  assert.equal(pdf.pageInfo(0).rotate, 0);

  // Off, it works as before.
  pdf.enableUndo({ maxSteps: 0 });
  pdf.fill({ first: "Off" });
  assert.equal(values(pdf)[0], "Off");
});

test("setDefaultLayers is one step", () => {
  using pdf = Pdf.open(layered());
  pdf.enableUndo();
  const before = pdf.save();
  pdf.setDefaultLayers({ 4: true });
  assert.equal(pdf.layers[0].visible, true);
  assert.equal(pdf.undoSteps, 1);
  assert.equal(pdf.undo(), true);
  assert.equal(pdf.layers[0].visible, false);
  assert.deepEqual(pdf.save(), before);
});

test("edit makes one step and returns what the function returns", () => {
  using pdf = form();
  pdf.enableUndo();
  const before = pdf.save();
  const out = pdf.edit(() => {
    pdf.rotate("1", 90);
    pdf.insertBlankPage(1);
    return "done";
  });
  assert.equal(out, "done");
  assert.deepEqual(steps(pdf), [1, 0]);
  pdf.undo();
  assert.deepEqual(pdf.save(), before);
});

test("edit reverts when the function throws", () => {
  using pdf = form();
  pdf.enableUndo();
  pdf.rotate("1", 90);
  pdf.undo();
  const before = pdf.save();
  const mine = new Error("mine");
  assert.throws(() => pdf.edit(() => {
    pdf.fill({ first: "Ada" });
    pdf.insertBlankPage(1);
    throw mine;
  }), (e) => e === mine);
  assert.deepEqual(pdf.save(), before);
  assert.deepEqual(steps(pdf), [0, 1], "what could be redone still can");
  throwsInvalid(() => pdf.edit(() => { pdf.insertBlankPage(1); pdf.fill({ nobody: "" }); }));
  assert.equal(pdf.pageCount, 1);
  assert.equal(pdf.redo(), true);
  assert.equal(pdf.pageInfo(0).rotate, 90);
  throwsInvalid(() => pdf.edit("not a function"));
});

test("edit takes a synchronous function", async () => {
  using pdf = form();
  pdf.enableUndo();
  const before = pdf.save();
  // A rejection nobody handles would fail the test run.
  throwsInvalid(() => pdf.edit(async () => { pdf.rotate("1", 90); throw new Error("later"); }));
  throwsInvalid(() => pdf.edit(() => { pdf.rotate("1", 90); return { then() {} }; }));
  assert.deepEqual(pdf.save(), before);
  assert.deepEqual(steps(pdf), [0, 0]);
  await new Promise((done) => setImmediate(done));
  // The group is over.
  pdf.rotate("1", 90);
  assert.equal(pdf.undo(), true);
});

test("edit refuses what would not fit in one step", async () => {
  using pdf = form();
  pdf.enableUndo();
  pdf.rotate("1", 90);
  pdf.edit(() => {
    throwsInvalid(() => pdf.edit(() => assert.fail("not run")));
    throwsInvalid(() => pdf.undo());
    throwsInvalid(() => pdf.redo());
    throwsInvalid(() => pdf.enableUndo());
    throwsInvalid(() => pdf.enableUndo({ maxSteps: 0 }));
    pdf.rotate("1", 90);
  });
  assert.equal(pdf.undoSteps, 2);
  // saveAsync would hold the document past the end of the group.
  let refused;
  pdf.edit(() => { refused = pdf.saveAsync({ images: { quality: 50 } }); });
  await assert.rejects(refused, (e) => e.code === "invalid-argument");
  assert.equal(pdf.undo(), true);
});

test("undo fails while the document is in use", async () => {
  using pdf = form();
  pdf.enableUndo();
  pdf.rotate("1", 90);
  const saving = pdf.saveAsync({ images: { quality: 50 }, workers: 1 });
  throwsInvalid(() => pdf.undo());
  throwsInvalid(() => pdf.redo());
  throwsInvalid(() => pdf.enableUndo());
  throwsInvalid(() => pdf.edit(() => assert.fail("not run")));
  await saving;
  assert.equal(pdf.undo(), true);
});

test("a Pdf freed inside edit throws `freed`", () => {
  const pdf = form();
  pdf.enableUndo();
  throwsCode(() => pdf.edit(() => pdf.free()), "freed");
  throwsCode(() => pdf.undo(), "freed");
  throwsCode(() => pdf.undoSteps, "freed");
  const other = form();
  other.enableUndo();
  const mine = new Error("mine");
  assert.throws(() => other.edit(() => { other.free(); throw mine; }), (e) => e === mine);
  const third = form();
  third.enableUndo();
  throwsCode(() => third.edit(() => { third.free(); third.rotate("1", 90); }), "freed");
});

test("fonts stay usable and redaction comes back", () => {
  using pdf = form();
  pdf.drawText(0, "SECRET", [20, 80, 250, 120]);
  pdf.enableUndo();
  pdf.redact(0, [[0, 70, 300, 140]]);
  assert.ok(!pdf.pageText(0).includes("SECRET"));
  pdf.undo();
  assert.ok(pdf.pageText(0).includes("SECRET"));
  pdf.redo();
  assert.ok(!pdf.pageText(0).includes("SECRET"));
});
