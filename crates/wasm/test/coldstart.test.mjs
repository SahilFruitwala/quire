// The first `open` + `save` after import (D195, #267). V8 compiles a wasm
// function when it is first called, so what the first call costs follows the
// bytes of the functions it reaches. This counts them (the bytes, which do
// not vary between runs, not the time) through V8's compilation trace.
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";

const node = process.execPath;
const entry = new URL("../pkg/node.js", import.meta.url).href;
const script = `
  import { Pdf } from ${JSON.stringify(entry)};
  const body = "BT /F1 12 Tf 72 720 Td (Hello) Tj ET";
  const objs = [
    "<< /Type /Catalog /Pages 2 0 R >>",
    "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] >>",
    "<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>",
    "<< /Length " + body.length + " >>\\nstream\\n" + body + "\\nendstream",
    "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
  ];
  let out = "%PDF-1.7\\n"; const offs = [];
  objs.forEach((o, i) => { offs.push(out.length); out += (i + 1) + " 0 obj\\n" + o + "\\nendobj\\n"; });
  const x = out.length;
  out += "xref\\n0 6\\n0000000000 65535 f \\n" + offs.map((o) => String(o).padStart(10, "0") + " 00000 n \\n").join("") +
    "trailer\\n<< /Size 6 /Root 1 0 R >>\\nstartxref\\n" + x + "\\n%%EOF\\n";
  const pdf = Pdf.open(new TextEncoder().encode(out));
  pdf.save();
  pdf.free();
`;

test("the first open and save compiles under 200 KB of function bodies", (t) => {
  const r = spawnSync(node, ["--trace-wasm-compilation-times", "--input-type=module", "-e", script], { encoding: "utf8" });
  assert.equal(r.status, 0, r.stderr);
  const sizes = [...(r.stdout + r.stderr).matchAll(/bodysize (\d+)/g)].map((m) => Number(m[1]));
  if (sizes.length === 0) return t.skip("this V8 prints no compilation trace");
  const total = sizes.reduce((a, b) => a + b, 0);
  // 249 KB before D195, about 147 KB after. A save option or another format
  // inlined into `open` or `save` shows here, and as the first call's time.
  assert.ok(total < 200_000, `the first open and save compiled ${total} bytes of function bodies in ${sizes.length} functions`);
});
