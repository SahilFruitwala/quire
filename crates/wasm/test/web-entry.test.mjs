// The browser/bundler entry: calls before init throw, `await init()` then everything is sync.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import init, { Pdf, PdfDownload, QuireError } from "../pkg/index.js";

test("web entry requires init", async () => {
  assert.throws(() => Pdf.open(new Uint8Array()), (e) => e instanceof QuireError && e.code === "not-initialized");
  await assert.rejects(PdfDownload.open("http://x/"), (e) => e instanceof QuireError && e.code === "not-initialized");
  await init(readFileSync(new URL("../pkg/quire_bg.wasm", import.meta.url)));
  await init(); // second call is cheap
  using pdf = Pdf.open(readFileSync(new URL("../../../tests/corpus/generated/classic.pdf", import.meta.url)));
  assert.ok(pdf.pageCount > 0);
});
