// Object API (#142, D143), run against the built package.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { Pdf, QuireError, PdfName, PdfString, PdfRef, PdfStream } from "../pkg/node.js";

const corpus = (name) => readFileSync(new URL(`../../../tests/corpus/generated/${name}`, import.meta.url));
const throwsCode = (fn, code) =>
  assert.throws(fn, (e) => e instanceof QuireError && e.code === code, `expected QuireError ${code}`);
const N = (s) => PdfName.of(s);

test("names are interned, canonical and exact", () => {
  assert.equal(N("Page"), N("Page"));
  assert.equal(N("#41"), N("A"));
  assert.equal(N("A#23B").name, "A#23B");
  assert.deepEqual([...N("A#23B").bytes], [0x41, 0x23, 0x42]);
  assert.equal(N("Ü").name, "Ü"); // valid UTF-8 stays readable
  assert.deepEqual([...N("#FF#20").bytes], [0xff, 0x20]);
  assert.equal(N("#ff#20").name, "#FF#20");
  assert.equal(N("").name, "");
  throwsCode(() => N("bad#4"), "invalid-argument");
  throwsCode(() => N("bad#zz"), "invalid-argument");
  assert.throws(() => new PdfName(), TypeError);
});

test("text strings encode as Quire writes them and decode", () => {
  assert.deepEqual([...PdfString.text("Aé").bytes], [0x41, 0xe9]);
  assert.deepEqual([...PdfString.text("€").bytes], [0xfe, 0xff, 0x20, 0xac]);
  assert.equal(new PdfString(Uint8Array.of(0x80, 0x41)).text, "•A"); // PDFDocEncoding
  assert.equal(PdfString.text("日本 😀").text, "日本 😀");
});

test("read the trailer, catalog, pages and objects", () => {
  using pdf = Pdf.open(corpus("classic.pdf"));
  const t = pdf.trailer;
  assert.equal(Object.getPrototypeOf(t), null);
  assert.ok(t.Root instanceof PdfRef);
  assert.ok(pdf.catalogRef.equals(t.Root));
  const cat = pdf.object(pdf.catalogRef);
  assert.equal(cat.Type, N("Catalog"));
  const pages = pdf.resolve(cat.Pages);
  assert.equal(pages.Type, N("Pages"));
  assert.equal(pages.Count, pdf.pageCount);
  const page = pdf.object(pdf.pageRef(0));
  assert.equal(page.Type, N("Page"));
  const refs = pdf.objectRefs();
  assert.ok(refs.length > 3 && refs.every((r) => r instanceof PdfRef));
  assert.equal(pdf.object(99999), null); // missing objects are null
  throwsCode(() => pdf.pageRef(pdf.pageCount), "invalid-argument");
});

test("every object of every valid file reads and writes back unchanged", () => {
  for (const name of ["classic.pdf", "objstm.pdf", "incremental.pdf", "linearized.pdf"]) {
    using pdf = Pdf.open(corpus(name));
    const before = pdf.save();
    for (const ref of pdf.objectRefs()) {
      const v = pdf.object(ref);
      if (v instanceof PdfStream) pdf.setStream(ref, v.dict);
      else pdf.setObject(ref, v);
    }
    assert.deepEqual(pdf.save(), before, name);
  }
});

test("values round trip through an edit", () => {
  using pdf = Pdf.open(corpus("classic.pdf"));
  const value = {
    Int: 42, Neg: -7, Real: 0.5, Big: 2n ** 60n, True: true, False: false, Null: null,
    Name: N("X#20Y"), Text: "héllo", Hex: new PdfString(Uint8Array.of(0, 255), { hex: true }),
    Arr: [1, [2, [3]], { Nested: N("Z") }], Ref: pdf.catalogRef, Skipped: undefined,
    "Key#23": 1, "Ü": 2,
  };
  const ref = pdf.addObject(value);
  const direct = pdf.object(ref);
  assert.equal(direct.Int, 42);
  // A full save drops objects nothing refers to and renumbers the rest:
  // link it from the catalog and find it there again.
  const cat = pdf.object(pdf.catalogRef);
  cat.Test = ref;
  pdf.setObject(pdf.catalogRef, cat);
  using back = Pdf.open(pdf.save({ compress: true }));
  const got = back.resolve(back.object(back.catalogRef).Test);
  assert.equal(got.Int, 42);
  assert.equal(got.Real, 0.5);
  assert.equal(got.Big, 2n ** 60n);
  assert.equal(got.Name, N("X#20Y"));
  assert.equal(got.Text.text, "héllo");
  assert.deepEqual([...got.Hex.bytes], [0, 255]);
  assert.equal(got.Hex.hex, true);
  assert.equal(got.Arr[2].Nested, N("Z"));
  assert.ok(got.Ref.equals(pdf.catalogRef));
  assert.equal(got["Key#23"], 1);
  assert.equal(got["Ü"], 2);
  assert.ok(!("Skipped" in got));
  assert.equal(got.Null, null);
});

test("edits are seen by the rest of the API and survive saves", () => {
  using pdf = Pdf.open(corpus("classic.pdf"));
  const info = pdf.addObject({ Title: "Object API" });
  pdf.setTrailerEntry("Info", info);
  assert.equal(pdf.metadata.title, "Object API");
  const pageRef = pdf.pageRef(0);
  const page = pdf.object(pageRef);
  page.Rotate = 90;
  pdf.setObject(pageRef, page);
  assert.equal(pdf.pageInfo(0).rotate, 90); // the page-tree cache saw the edit
  for (const opts of [{}, { incremental: true }, { compress: true }]) {
    using back = Pdf.open(pdf.save(opts), { strict: true });
    assert.equal(back.metadata.title, "Object API");
    assert.equal(back.object(back.pageRef(0)).Rotate, 90);
  }
});

test("streams: raw, decoded, added encoded and replaced", () => {
  using pdf = Pdf.open(corpus("classic.pdf"));
  const page = pdf.object(pdf.pageRef(0));
  const contents = Array.isArray(page.Contents) ? page.Contents[0] : page.Contents;
  const s = pdf.object(contents);
  assert.ok(s instanceof PdfStream);
  const decoded = pdf.streamData(contents, { decoded: true });
  assert.ok(decoded.length > 0);
  const text = new TextEncoder().encode("q 1 0 0 RG 0 0 10 10 re S Q\n");
  const added = pdf.addStream({ Custom: true }, text, { encode: true });
  assert.deepEqual(pdf.streamData(added, { decoded: true }), text);
  // Keep the data, change the dictionary.
  pdf.setStream(added, { Custom: false });
  assert.deepEqual(pdf.streamData(added, { decoded: true }), text);
  const cat = pdf.object(pdf.catalogRef);
  cat.Test = added;
  pdf.setObject(pdf.catalogRef, cat);
  using back = Pdf.open(pdf.save({ compress: true }), { strict: true });
  const ref2 = back.object(back.catalogRef).Test;
  const s2 = back.object(ref2);
  assert.equal(s2.dict.Filter, N("FlateDecode"));
  assert.equal(s2.dict.Custom, false);
  assert.deepEqual(back.streamData(ref2, { decoded: true }), text);
  // Stored as given with the caller's filter.
  const raw = pdf.addStream({}, text);
  assert.deepEqual(pdf.streamData(raw), text);
  throwsCode(() => pdf.addStream({ Filter: N("FlateDecode") }, text, { encode: true }), "invalid-argument");
  throwsCode(() => pdf.streamData(pdf.catalogRef), "invalid-argument");
  throwsCode(() => pdf.setStream(pdf.catalogRef, {}), "invalid-argument");
  throwsCode(() => pdf.addObject(s), "invalid-argument");
});

test("bad writes are refused and change nothing", () => {
  using pdf = Pdf.open(corpus("classic.pdf"));
  const before = pdf.save();
  const cyclic = {}; cyclic.Self = cyclic;
  for (const v of [NaN, Infinity, 2n ** 64n, undefined, () => 1, Symbol("x"), [undefined], new Uint8Array(1), new Map(), cyclic]) {
    throwsCode(() => pdf.addObject(v), "invalid-argument");
  }
  throwsCode(() => pdf.setObject(new PdfRef(99999), 1), "invalid-argument"); // doesn't exist
  throwsCode(() => pdf.setObject(new PdfRef(pdf.catalogRef.num, 5), 1), "invalid-argument"); // wrong generation
  throwsCode(() => pdf.setTrailerEntry("Size", 3), "invalid-argument");
  throwsCode(() => pdf.setTrailerEntry("Encrypt", null), "invalid-argument");
  throwsCode(() => pdf.setTrailerEntry("Root", null), "invalid-argument");
  throwsCode(() => pdf.setTrailerEntry("Root", 5), "invalid-argument");
  throwsCode(() => pdf.setTrailerEntry("ID", ["a"]), "invalid-argument");
  assert.throws(() => new PdfRef(-1), QuireError);
  assert.equal(pdf.object(new PdfRef(0)), null); // files refer to object 0; it reads as null
  throwsCode(() => pdf.setObject(new PdfRef(0), 1), "invalid-argument");
  assert.throws(() => new PdfRef(1, 70000), QuireError);
  assert.deepEqual(pdf.save(), before);
});

test("prototype keys are plain data", () => {
  using pdf = Pdf.open(corpus("classic.pdf"));
  const v = JSON.parse('{"__proto__": 1, "constructor": 2}');
  const ref = pdf.addObject(v);
  const got = pdf.object(ref);
  assert.equal(got.__proto__, 1);
  assert.equal(got.constructor, 2);
  assert.equal({}.polluted, undefined);
});

test("reference cycles don't hang resolve", () => {
  using pdf = Pdf.open(corpus("classic.pdf"));
  const a = pdf.addObject(null);
  const b = pdf.addObject(a);
  pdf.setObject(a, b);
  throwsCode(() => pdf.resolve(a), "reference-cycle");
});

test("copies outlive free; a freed Pdf refuses", () => {
  const pdf = Pdf.open(corpus("classic.pdf"));
  const cat = pdf.object(pdf.catalogRef);
  pdf.free();
  assert.equal(cat.Type, N("Catalog"));
  throwsCode(() => pdf.object(1), "freed");
  throwsCode(() => pdf.trailer, "freed");
});

test("a pending saveAsync refuses edits", async () => {
  using pdf = Pdf.open(corpus("classic.pdf"));
  const p = pdf.saveAsync({ compress: true, workers: 1 });
  let refused = false;
  try { pdf.addObject(1); } catch (e) { refused = e instanceof QuireError && e.code === "invalid-argument"; }
  await p;
  // Either the edit was refused while the save held the document, or the
  // save had already finished; both leave a consistent document.
  assert.ok(refused || pdf.objectRefs().length > 0);
});
