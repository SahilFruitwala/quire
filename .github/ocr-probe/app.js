// Runs the OCR package's features in a browser and posts what it got to /result.
import init, { Pdf, Drawing, imagesToPdf } from "@sahil_fruitwala/quire-pdf";
import { loadOcr } from "@sahil_fruitwala/quire-pdf-ocr";

const out = { ua: navigator.userAgent, steps: {}, digests: {}, ms: {} };
const bytes = async (u) => new Uint8Array(await (await fetch(u)).arrayBuffer());
const digest = async (v) => {
  const d = v instanceof Uint8Array ? v : new TextEncoder().encode(JSON.stringify(v));
  let h = 0xcbf29ce484222325n; // FNV-1a: no crypto.subtle on plain http
  for (const b of d) h = BigInt.asUintN(64, (h ^ BigInt(b)) * 0x100000001b3n);
  return h.toString(16);
};
const ok = (c, m) => { if (!c) throw new Error(m); };
async function step(name, run) {
  const t = performance.now();
  try { const r = await run(); out.steps[name] = "ok"; if (r !== undefined) out.digests[name] = await digest(r); }
  catch (e) { out.steps[name] = `FAIL ${e?.name}: ${e?.message}\n${e?.stack}`; }
  out.ms[name] = Math.round(performance.now() - t);
  document.querySelector("#log").textContent += `${name}: ${out.steps[name]} ${out.ms[name]} ms\n`;
}
const rejects = async (p, re) => { try { await p; } catch (e) { ok(re.test(`${e.name}: ${e.message}`), `wrong error: ${e.name}: ${e.message}`); return; } throw new Error("did not reject"); };

const LINES = ["The quick brown fox jumps over the lazy dog.", "Optical character recognition turns a scanned page", "into text that can be selected, searched and copied.", "Invoice 2024-117 totals 1,284.50 EUR, due in May."];
const HEBREW = ["כל בני האדם נולדו בני חורין", "כולם חוננו בתבונה ובמצפון", "לנהוג איש ברעהו ברוח של אחוה"];
let latin, hebrewFont, ocr;
function page(lines, font, w = 420, h = 200) {
  const pdf = Pdf.create();
  pdf.insertBlankPage(1, { width: w, height: h });
  const f = pdf.addFont(font);
  lines.forEach((l, i) => pdf.drawText(0, l, [40, 40 + i * 30, w - 20, 70 + i * 30], { size: 12, font: f }));
  return pdf.renderPageImage(0, { dpi: 300, format: "gray" }).data;
}
const scan = (...images) => Pdf.open(imagesToPdf(images, { dpi: 300 }).bytes);
function turned(image, degrees) {
  const a = degrees * Math.PI / 180, c = Math.cos(a), s = Math.sin(a), W = 420, H = 200;
  const w = Math.ceil(W * Math.abs(c) + H * Math.abs(s) - 1e-6), h = Math.ceil(W * Math.abs(s) + H * Math.abs(c) - 1e-6);
  const pdf = Pdf.create(); pdf.insertBlankPage(1, { width: w, height: h });
  pdf.draw(0, new Drawing().transform([c, s, -s, c, (w - c * W + s * H) / 2, (h - s * W - c * H) / 2]).image(image, [0, 0, W, H], { fit: "fill" }));
  return pdf;
}
let png;
const T = `${location.origin}/models`;
await step("start core", async () => { await init(); latin = await bytes("/text-latin.ttf"); hebrewFont = await bytes("/text-hebrew.ttf"); png = page(LINES, latin); return png; });
await step("load OCR", async () => { ocr = await loadOcr(); });
await step("recognize", async () => { const r = await ocr.recognize(scan(png), 0); ok(r.text === LINES.join("\n"), r.text); return r; });
await step("text layer, save, reopen, search", async () => {
  const pdf = scan(png); await ocr.addTextLayer(pdf); const saved = pdf.save(); const again = Pdf.open(saved, { strict: true });
  ok(again.pageText(0).replace(/\s+/g, " ").trim() === LINES.join(" "), again.pageText(0));
  ok(again.search("Invoice", { page: 0 }).length === 1, "search"); return again.search("Invoice", { page: 0 });
});
for (const d of [90, 180, 3]) await step(`turned ${d}`, async () => { const r = await ocr.recognize(turned(png, d), 0); ok(Math.abs(r.angle - d) <= 0.3 && /Optical character recognition/.test(r.text), `${r.angle} ${r.text}`); return r; });
await step("skips pages with text", async () => { const pdf = scan(png); await ocr.addTextLayer(pdf); const [r] = await ocr.addTextLayer(pdf); ok(r.skipped === "has-text", JSON.stringify(r)); });
await step("abort, then read again", async () => {
  const pdf = scan(png), before = await digest(pdf.save()), c = new AbortController();
  const p = ocr.addTextLayer(pdf, { signal: c.signal }); setTimeout(() => c.abort(), 80);
  await rejects(p, /AbortError/); ok(await digest(pdf.save()) === before, "document changed");
  const r = await ocr.recognize(pdf, 0); ok(r.text === LINES.join("\n"), r.text);
});
await step("Hebrew from a folder", async () => {
  const o = await loadOcr({ language: "heb", tessdata: T }); const img = page(HEBREW.map((l) => [...l].reverse().join("")), hebrewFont);
  const pdf = scan(img); await o.addTextLayer(pdf); ok(pdf.pageText(0).split("\n").filter(Boolean).join("|") === HEBREW.join("|"), pdf.pageText(0)); const r = pdf.pageText(0); await o.close(); return r;
});
await step("English and German, from bytes", async () => {
  const o = await loadOcr({ language: "eng+deu", tessdata: { deu: await bytes("/models/deu.traineddata") } });
  const r = await o.recognize(scan(page(["Zwölf Boxkämpfer jagen Viktor quer über", "The quick brown fox jumps over it"], latin)), 0); await o.close(); ok(/Zwölf Boxk.mpfer/.test(r.text) && /quick brown/.test(r.text), r.text); return r;
});
await step("missing model and engine are reported", async () => {
  await rejects(loadOcr({ language: "fra", tessdata: T }), /could not read the 'fra' model.*404/);
  await rejects(loadOcr({ wasmUrl: `${location.origin}/nothing.wasm` }), /404/);
  await rejects(loadOcr({ tessdata: { eng: `${location.origin}/app.js` } }), /model did not load/);
  await rejects(loadOcr({ wasmUrl: `${location.origin}/app.js` }), /could not start the OCR engine/);
});
const dense = Array.from({ length: 22 }, (_, i) => LINES[i % 4] + " " + LINES[(i + 1) % 4]);
await step("4 full A4 pages, 3 workers", async () => {
  const o = await loadOcr({ workers: 3 }); const pdf = scan(...Array(4).fill(page(dense, latin, 595, 842)));
  let frames = 0, run = true; (function tick() { frames++; if (run) setTimeout(tick, 50); })();
  const r = await o.addTextLayer(pdf); run = false; ok(r.length === 4 && r.every((p) => p.words > 300), JSON.stringify(r)); out.frames = frames; await o.close(); return r;
});
await step("load and close 12 times", async () => { for (let i = 0; i < 12; i++) { const o = await loadOcr(); const r = await o.recognize(scan(png), 0); ok(r.text === LINES.join("\n"), r.text); await o.close(); } });
await step("close", async () => { const p = ocr.recognize(scan(png), 0); await ocr.close(); await rejects(p, /closed/); await rejects(ocr.recognize(scan(png), 0), /closed/); });
out.done = true;
await fetch("/result", { method: "POST", body: JSON.stringify(out) });
