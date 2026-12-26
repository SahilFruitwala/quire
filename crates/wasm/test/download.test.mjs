// PdfDownload (D292): pages of a file read while it downloads, run against
// the built package and a local server that behaves in the ways servers do.
import { test, before, after } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { readdirSync, readFileSync } from "node:fs";
import { gzipSync } from "node:zlib";
import { setTimeout as sleep, setImmediate as tick } from "node:timers/promises";
import { Pdf, PdfDownload, QuireError } from "../pkg/node.js";

const generated = new URL("../../../tests/corpus/generated/", import.meta.url);
const corpus = (name) => readFileSync(new URL(name, generated));
const image = (name) => readFileSync(new URL(`../../core/tests/data/images/${name}`, import.meta.url));
const code = (want) => (e) => e instanceof QuireError && e.code === want;

/** A 24-bit BMP of noise, which doesn't compress. */
function noise(seed, side = 200) {
  const row = (side * 3 + 3) & ~3;
  const b = Buffer.alloc(54 + row * side);
  b.write("BM");
  for (const [at, v] of [[2, b.length], [10, 54], [14, 40], [18, side], [22, side], [34, row * side]]) b.writeUInt32LE(v, at);
  b.writeUInt16LE(1, 26);
  b.writeUInt16LE(24, 28);
  for (let i = 54, x = seed + 1; i < b.length; i++) {
    x ^= x << 13; x ^= x >>> 17; x ^= x << 5;
    b[i] = x & 255;
  }
  return b;
}

// About 5 MB: 40 pages, each a noise image.
const PAGES = 40;
let big, bigLocked;
{
  using pdf = Pdf.fromImages(Array.from({ length: PAGES }, (_, i) => noise(i)));
  for (let i = 0; i < PAGES; i++) pdf.drawText(i, `page ${i}`, [10, 10, 140, 40]);
  big = Buffer.from(pdf.save());
  bigLocked = Buffer.from(pdf.save({ encrypt: { userPassword: "s3cret" } }));
}

const files = { big, bigLocked };
let server, base;
/** Requests, as `[path, Range header, bytes sent]`. */
const log = [];
let inFlight = 0, mostInFlight = 0;
/** Lets the "hold" mode send its last bytes. */
let release;

async function serve(req, res) {
  const url = new URL(req.url, "http://x");
  const [, mode, name] = url.pathname.split("/");
  const body = files[name] ?? corpus(name);
  const m = /^bytes=(\d+)-(\d+)$/.exec(req.headers.range ?? "");
  const entry = [url.pathname, req.headers.range, 0];
  log.push(entry);
  const send = (status, headers, data) => {
    entry[2] = data.length;
    res.writeHead(status, headers);
    res.end(data);
  };
  const part = (headers = {}) => {
    const start = Number(m[1]), end = Math.min(Number(m[2]) + 1, body.length);
    send(206, { "content-range": `bytes ${start}-${end - 1}/${body.length}`, etag: '"1"', ...headers }, body.subarray(start, end));
  };
  const whole = (headers = {}) => send(200, { "content-length": body.length, ...headers }, body);
  switch (mode) {
    case "ranges":
      inFlight++;
      mostInFlight = Math.max(mostInFlight, inFlight);
      await sleep(2);
      inFlight--;
      return m ? part() : whole();
    case "plain": return whole();
    case "chunked": res.writeHead(200); res.write(body.subarray(0, 100)); return res.end(body.subarray(100));
    case "hidden": return m ? send(206, {}, body.subarray(0, 10)) : whole();
    case "star": return m ? send(206, { "content-range": "bytes 0-9/*" }, body.subarray(0, 10)) : whole();
    case "416": return m ? send(416, {}, Buffer.alloc(0)) : whole();
    case "gzip": {
      const z = gzipSync(body);
      return send(200, { "content-encoding": "gzip", "content-length": z.length }, z);
    }
    case "changed": return m ? part({ etag: m[1] === "0" ? '"1"' : '"2"' }) : whole();
    case "forgets": return m && m[1] === "0" ? part() : whole();
    case "missing": return send(404, {}, Buffer.from("no"));
    case "cut":
      res.writeHead(200, { "content-length": body.length });
      res.write(body.subarray(0, body.length >> 1));
      await sleep(10);
      return res.destroy();
    case "hold": {
      res.writeHead(200, { "content-length": body.length });
      const last = body.length - 64;
      const held = new Promise((resolve) => { release = resolve; });
      for (let at = 0; at < last; at += 64) {
        res.write(body.subarray(at, Math.min(at + 64, last)));
        await sleep(1);
      }
      await held;
      return res.end(body.subarray(last));
    }
  }
}

before(async () => {
  server = createServer(serve);
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  base = `http://127.0.0.1:${server.address().port}`;
});
after(() => {
  server.closeAllConnections();
  server.close();
});

const source = (bytes, seen = []) => ({
  size: bytes.length,
  async read(start, end) {
    seen.push([start, end]);
    await tick();
    return bytes.subarray(start, end);
  },
});

/** A `fetch` whose 200 body arrives `step` bytes at a time. */
const trickle = (bytes, step, length = bytes.length) => async () => {
  let at = 0;
  const body = new ReadableStream({
    async pull(controller) {
      await tick();
      if (at >= bytes.length) return controller.close();
      controller.enqueue(new Uint8Array(bytes.subarray(at, (at += step))));
    },
  });
  return new Response(body, { headers: length === null ? {} : { "content-length": String(length) } });
};

/** What a call gives: its result, or the code it fails with. */
async function outcome(f) {
  try {
    return await f();
  } catch (e) {
    assert.ok(e instanceof QuireError, String(e));
    return `error ${e.code}`;
  }
}

/** Everything read from `pages` of `doc`, a `Pdf` or a `PdfDownload`. */
async function reading(doc, pages) {
  const out = [];
  for (const i of pages) {
    out.push([
      await outcome(() => doc.pageInfo(i)),
      await outcome(() => doc.renderPage(i, { scale: 0.5 })),
      await outcome(() => doc.pageText(i)),
      await outcome(() => doc.textPage(i)),
    ]);
  }
  return out;
}

const passwords = [undefined, "user", "caf\u00e9 \u65e5\u672c"];
/** `[options, what Pdf.open(bytes) reads]` for a corpus file that opens. */
async function reference(bytes) {
  for (const password of passwords) {
    let pdf;
    try { pdf = Pdf.open(bytes, { password }); } catch { continue; }
    try {
      const count = pdf.pageCount;
      return [{ password }, count, await reading(pdf, [...Array(Math.min(count, 4)).keys()])];
    } finally {
      pdf.free();
    }
  }
  return null;
}

test("every corpus page reads as from the whole file, however it arrives", async () => {
  let files = 0;
  for (const name of readdirSync(generated).filter((n) => n.endsWith(".pdf"))) {
    const bytes = corpus(name);
    const ref = await reference(bytes);
    if (!ref) continue;
    files++;
    const [opts, count, want] = ref;
    const pages = [...want.keys()];
    // By ranges, and in small pieces so that pages are read from a part.
    const step = Math.max(200, bytes.length >> 6);
    for (const [from, extra] of [[source(bytes), {}], ["http://x/", { fetch: trickle(bytes, step) }]]) {
      using d = await PdfDownload.open(from, { ...opts, ...extra });
      assert.equal(await d.pageCount(), count, name);
      assert.deepEqual(await reading(d, pages), want, name);
      assert.equal(d.loaded <= bytes.length, true);
    }
  }
  assert.ok(files >= 25, `${files}`);
});

test("a page in the middle of a large file takes a small part of it", async () => {
  using pdf = Pdf.open(big);
  const want = await reading(pdf, [20]);
  log.length = 0;
  const seen = [];
  using d = await PdfDownload.open(`${base}/ranges/big`, { onProgress: (p) => { seen.push(p); throw new Error("ignored"); } });
  assert.deepEqual([d.ranges, d.size, d.loaded], [true, big.length, 65536]);
  assert.equal(await d.pageCount(), PAGES);
  assert.deepEqual(await reading(d, [20]), want);
  const sent = log.reduce((n, e) => n + e[2], 0);
  assert.equal(sent, d.loaded);
  assert.ok(sent < big.length / 5, `${sent} of ${big.length}`);
  assert.deepEqual(seen.at(-1), { loaded: d.loaded, total: big.length });
  await assert.rejects(d.pageInfo(PAGES), code("invalid-argument"));
});

test("pages read at once all come out right, six requests at a time", async () => {
  using pdf = Pdf.open(big);
  log.length = 0;
  mostInFlight = 0;
  using d = await PdfDownload.open(new URL(`${base}/ranges/big`));
  const pages = [...Array(PAGES).keys()];
  const got = await Promise.all(pages.map((i) => d.renderPageImage(i, { width: 50 })));
  got.forEach((image, i) => assert.deepEqual(image, pdf.renderPageImage(i, { width: 50 }), `page ${i}`));
  assert.ok(mostInFlight > 1 && mostInFlight <= 6, `${mostInFlight}`);
  // No block was fetched twice.
  assert.equal(log.reduce((n, e) => n + e[2], 0), d.loaded);
  assert.ok(d.loaded <= big.length);
});

test("document() is what Pdf.open gives, and the page methods read from it", async () => {
  using pdf = Pdf.open(big);
  for (const mode of ["ranges", "plain", "chunked"]) {
    const d = await PdfDownload.open(`${base}/${mode}/big`);
    const early = d.pageText(30);
    const promise = d.document();
    assert.equal(d.document(), promise);
    const whole = await promise;
    assert.equal(await early, pdf.pageText(30));
    assert.deepEqual(whole.save(), pdf.save(), mode);
    assert.deepEqual([d.loaded, d.size], [big.length, big.length], mode);
    assert.equal(await d.pageText(3), pdf.pageText(3));
    d.free();
    assert.equal(whole.pageCount, PAGES, "the Pdf is the caller's");
    await assert.rejects(d.pageCount(), code("freed"));
    whole.free();
  }
  using d = await PdfDownload.open(source(big));
  (await d.document()).free();
  await assert.rejects(d.pageText(0), code("freed"));
});

test("a linearized file's first page is ready before the end, without ranges", async () => {
  const bytes = corpus("linearized.pdf");
  using pdf = Pdf.open(bytes);
  using d = await PdfDownload.open(`${base}/hold/linearized.pdf`);
  assert.deepEqual([d.ranges, d.size], [false, bytes.length]);
  assert.deepEqual(await reading(d, [0]), await reading(pdf, [0]));
  assert.ok(d.loaded < bytes.length, `${d.loaded}`);
  assert.equal(await d.pageCount(), pdf.pageCount);
  release();
  assert.deepEqual(await reading(d, [1]), await reading(pdf, [1]));
});

test("servers that don't do ranges, or not so that it shows", async () => {
  using pdf = Pdf.open(big);
  const want = pdf.pageText(20);
  for (const mode of ["plain", "chunked", "hidden", "star", "416", "gzip"]) {
    log.length = 0;
    using d = await PdfDownload.open(`${base}/${mode}/big`);
    assert.equal(d.ranges, false, mode);
    assert.equal(d.size, mode === "chunked" || mode === "gzip" ? undefined : big.length, mode);
    assert.equal(await d.pageText(20), want, mode);
    assert.equal(log.length, ["hidden", "star", "416"].includes(mode) ? 2 : 1, mode);
    await d.pageCount();
    assert.equal(d.loaded, big.length, mode);
  }
  // A Content-Length that is wrong: what really came counts.
  for (const length of [big.length - 1000, 100_000, big.length + 1000]) {
    using d = await PdfDownload.open("http://x/", { fetch: trickle(big, 50_000, length) });
    assert.equal(await d.pageText(20), want, `${length}`);
    assert.equal(d.size, big.length);
  }
});

test("failures of the server", async () => {
  await assert.rejects(PdfDownload.open(`${base}/missing/big`), (e) => code("download")(e) && /404/.test(e.message));
  await assert.rejects(PdfDownload.open("http://127.0.0.1:1/x"), (e) => code("download")(e) && e.cause !== undefined);
  for (const [mode, said] of [["changed", /changed/], ["forgets", /ranges/]]) {
    using d = await PdfDownload.open(`${base}/${mode}/big`);
    await assert.rejects(d.pageText(20), (e) => code("download")(e) && said.test(e.message), mode);
  }
  using d = await PdfDownload.open(`${base}/cut/big`);
  await assert.rejects(d.pageText(20), code("download"));
  await assert.rejects(d.document(), code("download"));
  await assert.rejects(d.pageCount(), code("download"));
  await assert.rejects(PdfDownload.open(`${base}/plain/big`, { limits: { maxFileSize: 1000 } }), code("limit:file-size"));
  await assert.rejects(PdfDownload.open(`${base}/ranges/big`, { limits: { maxFileSize: 1000 } }), code("limit:file-size"));
  using unsized = await PdfDownload.open(`${base}/chunked/big`, { limits: { maxFileSize: 1000 } });
  await assert.rejects(unsized.pageCount(), code("limit:file-size"));
});

test("a request that failed is made again", async () => {
  let fail = false;
  const flaky = source(big);
  const read = flaky.read;
  flaky.read = async (start, end) => {
    if (fail) throw new Error("offline");
    return read(start, end);
  };
  using d = await PdfDownload.open(flaky);
  fail = true;
  const both = [d.pageText(20), d.pageText(20)];
  for (const p of both) await assert.rejects(p, (e) => code("download")(e) && e.cause.message === "offline");
  await assert.rejects(d.document(), code("download"));
  fail = false;
  using pdf = Pdf.open(big);
  assert.equal(await d.pageText(20), pdf.pageText(20));
  using whole = await d.document();
  assert.equal(whole.pageCount, PAGES);
  await assert.rejects(
    PdfDownload.open({ size: 100, read: async () => new Uint8Array(99) }),
    code("download"),
  );
});

test("encrypted files and wrong passwords", async () => {
  using pdf = Pdf.open(big);
  for (const from of [source(bigLocked), `${base}/plain/bigLocked`]) {
    using d = await PdfDownload.open(from, { password: "s3cret" });
    assert.equal(await d.pageText(20), pdf.pageText(20));
  }
  // The corpus file has an empty user password, so only a wrong one fails.
  for (const [bytes, password] of [[bigLocked, undefined], [bigLocked, "nope"], [corpus("encrypted-aes256.pdf"), "nope"]]) {
    using d = await PdfDownload.open(source(bytes), { password });
    await assert.rejects(d.pageText(0), code("password"));
    await assert.rejects(d.document(), code("password"));
  }
});

test("what isn't a PDF, or is damaged, is read once it has all arrived", async () => {
  let page;
  {
    using pdf = Pdf.open(big);
    page = Buffer.from(pdf.renderPageImage(0).data);
  }
  // A damaged file: its startxref leads nowhere.
  const damaged = Buffer.from(big);
  damaged.fill("9", damaged.lastIndexOf("startxref") + 10, damaged.lastIndexOf("startxref") + 13);
  const cases = [[image("comic.cbz")], [image("comic.cbz"), "cbz"], [page], [page, "image"], [damaged], [corpus("bad-startxref.pdf")], [big, "pdf"]];
  for (const [bytes, format] of cases) {
    using pdf = Pdf.open(bytes, { format });
    const want = await reading(pdf, [0]);
    for (const [from, extra] of [[source(bytes), {}], ["http://x/", { fetch: trickle(bytes, Math.max(100, bytes.length >> 5)) }]]) {
      using d = await PdfDownload.open(from, { format, ...extra });
      assert.equal(await d.pageCount(), pdf.pageCount);
      assert.deepEqual(await reading(d, [0]), want);
    }
  }
  using empty = await PdfDownload.open(source(Buffer.alloc(0)));
  await assert.rejects(empty.pageCount(), (e) => e instanceof QuireError);
  // The same, streamed with `Content-Length: 0`.
  using streamed = await PdfDownload.open("http://x/", { fetch: trickle(Buffer.alloc(0), 1) });
  await assert.rejects(streamed.pageCount(), (e) => e instanceof QuireError);
});

test("abort and free end what is waiting", async () => {
  const stuck = { size: big.length, read: (start, end) => (start ? new Promise(() => {}) : Promise.resolve(big.subarray(start, end))) };
  const controller = new AbortController();
  using d = await PdfDownload.open(stuck, { signal: controller.signal });
  const waiting = [d.pageText(20), d.document()];
  const why = new Error("enough");
  controller.abort(why);
  for (const p of waiting) await assert.rejects(p, (e) => e === why);
  await assert.rejects(d.pageCount(), (e) => e === why);
  await assert.rejects(PdfDownload.open(stuck, { signal: controller.signal }), (e) => e === why);

  const e = await PdfDownload.open(stuck);
  const reads = [e.renderPage(20), e.document()];
  e.free();
  e.free();
  for (const p of reads) await assert.rejects(p, code("freed"));
  await assert.rejects(e.loadMissingFonts("cdn"), code("freed"));

  // While `open` waits for the server, and while a body streams.
  const early = new AbortController();
  const opening = PdfDownload.open({ size: 10, read: () => new Promise(() => {}) }, { signal: early.signal });
  early.abort(why);
  await assert.rejects(opening, (x) => x === why);
  const f = await PdfDownload.open(`${base}/hold/linearized.pdf`);
  const rest = f.document();
  f.free();
  await assert.rejects(rest, code("freed"));
  release();
});

test("arguments", async () => {
  for (const from of [42, {}, { size: -1, read() {} }, { size: 1.5, read() {} }, { size: 1 }, new Response("x")]) {
    await assert.rejects(PdfDownload.open(from), code("invalid-argument"));
  }
  for (const opts of [{ nope: 1 }, { strict: 1 }, { format: "doc" }, { fetch: 1 }, { onProgress: 1 }, { signal: 1 }, { headers: 1 }]) {
    await assert.rejects(PdfDownload.open(`${base}/plain/big`, opts), code("invalid-argument"));
  }
  assert.throws(() => new PdfDownload(), TypeError);
  using d = await PdfDownload.open(source(corpus("classic.pdf")));
  for (const page of [-1, 1.5, "0", undefined, 3]) await assert.rejects(d.renderPage(page), code("invalid-argument"));
  await assert.rejects(d.renderPage(0, { scale: -1 }), code("invalid-argument"));
  assert.equal(await d.loadMissingFonts(async () => ({})), false);
});
