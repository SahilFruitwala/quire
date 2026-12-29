// What the browser and Node entries share: the queue over the workers, page
// rendering, and the text layer. An entry gives `env`: where the engine and
// the English model are, how to read them, and how to start a thread running
// worker.js.
import { Drawing } from "@sahil_fruitwala/quire-pdf";
import { FONT } from "./font.js";
import { rightToLeft, visualOrder } from "./hocr.js";

const MAX_PIXELS = 40e6;
/** The engine takes no side over 32767. */
const MAX_SIDE = 32000;
const PAGE_OPTIONS = ["dpi", "straighten", "signal"];
const TOKEN = Symbol();

function checkOptions(opts, keys, what) {
  if (opts === null || typeof opts !== "object") throw new TypeError(`${what} options must be an object`);
  for (const key of Object.keys(opts)) {
    if (!keys.includes(key)) throw new TypeError(`unknown ${what} option '${key}'`);
  }
}

/** `OcrOptions`, checked and with their defaults. */
function pageOptions({ dpi = 300, straighten = true, signal }) {
  if (typeof dpi !== "number" || !(dpi > 0 && Number.isFinite(dpi))) throw new RangeError("dpi must be a positive number");
  if (typeof straighten !== "boolean") throw new TypeError("straighten must be true or false");
  if (signal !== undefined && typeof signal?.addEventListener !== "function") throw new TypeError("signal must be an AbortSignal");
  return { dpi, straighten, signal };
}

/** The 0-based pages a selection names, each once, with `Pdf`'s rules. */
function selectPages(pages, count) {
  if (pages === undefined) return Array.from({ length: count }, (_, i) => i);
  const index = (n) => {
    if (n < 1 || n > count) throw new RangeError(`page ${n} is out of range 1-${count}`);
    return n - 1;
  };
  const list = [];
  if (typeof pages === "string") {
    const number = (s) => {
      if (!/^\+?\d+$/.test(s.trim())) throw new RangeError(`'${s.trim()}' is not a page number`);
      return index(Number(s.trim()));
    };
    for (const part of pages.split(",")) {
      if (!part.trim()) continue;
      const dash = part.indexOf("-");
      const from = number(dash < 0 ? part : part.slice(0, dash));
      const to = dash < 0 ? from : number(part.slice(dash + 1));
      const step = from <= to ? 1 : -1;
      for (let page = from; page !== to + step; page += step) list.push(page);
    }
  } else if (Array.isArray(pages)) {
    for (const n of pages) {
      if (!Number.isInteger(n) || n < 1) throw new RangeError("page numbers must be integers ≥ 1");
      list.push(index(n));
    }
  } else {
    throw new TypeError("pages must be a range string or an array of page numbers");
  }
  if (list.length === 0) throw new RangeError("empty page selection");
  return [...new Set(list)];
}

/**
 * The page as a gray image with no padding, and the dpi it was rendered at.
 * `white` when nothing was drawn.
 */
function render(pdf, page, wanted) {
  const { width, height } = pdf.pageInfo(page);
  const dpi = Math.min(wanted, Math.sqrt((MAX_PIXELS * 72 * 72) / (width * height)), (MAX_SIDE * 72) / Math.max(width, height));
  const p = pdf.renderPage(page, { dpi, format: "gray" });
  let data = p.data;
  if (p.stride !== p.width) {
    data = new Uint8Array(p.width * p.height);
    for (let y = 0; y < p.height; y++) data.set(p.data.subarray(y * p.stride, y * p.stride + p.width), y * p.width);
  }
  let i = 0;
  while (i < data.length && data[i] === 255) i++;
  return { image: { data, width: p.width, height: p.height }, dpi, white: i === data.length };
}

/** An `OcrPage` from a worker's reply, `k` points to the pixel. */
function ocrPage(page, { lines = [], angle = 0 } = {}, k = 1) {
  const out = lines.map((line) => {
    const words = line.words.map((w) => ({ text: w.text, confidence: w.confidence, space: w.space, quad: w.quad.map((v) => v * k) }));
    const text = words.map((w, i) => (i && w.space ? " " : "") + w.text).join("");
    return { words, text, baseline: line.baseline.map((v) => v * k), angle: line.angle, size: line.size * k };
  });
  const words = out.flatMap((line) => line.words);
  return {
    page,
    text: out.map((line) => line.text).join("\n"),
    lines: out,
    confidence: words.length ? words.reduce((sum, w) => sum + w.confidence, 0) / words.length : 0,
    angle: words.length ? angle : 0,
  };
}

/** Where the text of an `OcrPage` goes in the invisible layer, and how many words that is. */
function textLayer({ lines }) {
  let count = 0;
  const layout = lines.map(({ words, baseline: [bx, by], angle, size: em }) => {
    const cos = Math.cos((angle * Math.PI) / 180), sin = Math.sin((angle * Math.PI) / 180);
    const size = Math.min(10000, Math.max(1, em));
    // The words in the order shown, along the baseline; `index` is the order read.
    const shown = words.map(({ text, space, quad }, index) => {
      const along = [0, 2, 4, 6].map((i) => (quad[i] - bx) * cos + (quad[i + 1] - by) * sin);
      return { text, space, index, from: Math.min(...along), to: Math.max(...along) };
    }).filter((w) => w.to > w.from).sort((a, b) => a.from - b.from);
    count += shown.length;
    const rtl = rightToLeft(words.map((w) => w.text).join(""));
    const runs = [];
    let run = null;
    shown.forEach((word, i) => {
      const next = shown[i + 1], text = visualOrder(word.text, rtl);
      // Of two neighbours, the one read later says whether a space parts them.
      const space = next && (next.index > word.index ? next : word).space;
      let { to } = word;
      // No space: end where the next word starts, so that readers don't see
      // one in a small gap, and boxes that overlap don't break the line.
      if (next && !space && next.from > word.from && next.from - to < size) to = next.from;
      // PDFium loses a character written by itself unless a space parts it
      // from the others, so it goes with the word before or after it.
      if (run && (run.lone || [...text].length === 1)) {
        run.text += text;
        run.to = Math.max(run.to, to);
        run.lone = false;
      } else {
        run = { from: word.from, to, text, lone: [...text].length === 1 };
        runs.push(run);
      }
      if (space) {
        // A space of its own: justified text leaves gaps too narrow to be
        // taken for one.
        runs.push({ from: run.to, to: run.to + Math.min(size, Math.max(0.1, next.from - run.to)), text: " " });
        run = null;
      }
    });
    // Along the line from here on: x runs with the baseline.
    return { matrix: [cos, sin, -sin, cos, bx, by], size, runs };
  });
  return { layout, count };
}

/** The drawing of a `textLayer`'s layout, in `font`. */
function draw(layout, font) {
  const drawing = new Drawing();
  for (const { matrix, size, runs } of layout) {
    drawing.save().transform(matrix);
    for (const { from, to, text } of runs) drawing.text(from, 0, text, { font, size, hidden: { width: to - from } });
    drawing.restore();
  }
  return drawing;
}

/** Run `edit` as one edit, which undoes itself on error, with undo on or off. */
function atomically(pdf, edit) {
  let ran = false;
  const run = () => {
    ran = true;
    edit();
  };
  try {
    return pdf.edit(run);
  } catch (e) {
    if (ran || !/undo is not enabled/.test(e?.message)) throw e;
  }
  pdf.enableUndo({ maxSteps: 1 });
  try {
    pdf.edit(run);
  } finally {
    // Off again, forgetting the step.
    pdf.enableUndo({ maxSteps: 0 });
  }
}

/** A started worker with the engine loaded, one message at a time. */
async function startWorker(env, files) {
  let waiting = null, dead = null;
  const settle = (how, value) => {
    const p = waiting;
    waiting = null;
    p?.[how](value);
  };
  const fail = (e) => {
    dead ??= e;
    settle("reject", dead);
  };
  const thread = env.thread((m) => settle("resolve", m), fail);
  /** Send `message`, if any, and resolve to the next one back. */
  const ask = (message, transfer) => new Promise((resolve, reject) => {
    if (dead) return reject(dead);
    waiting = { resolve, reject };
    if (message) thread.post(message, transfer);
  });
  const worker = {
    ask,
    terminate() {
      fail(new Error("the OCR worker was stopped"));
      return thread.terminate();
    },
  };
  try {
    await ask(); // "ready"
    const reply = await ask({ op: "init", ...files }, []);
    if (reply.error !== undefined) throw new Error(`could not start the OCR engine: ${reply.error}`);
  } catch (e) {
    worker.terminate();
    throw e;
  }
  return worker;
}

const isBytes = (v) => v instanceof Uint8Array || v instanceof ArrayBuffer;
const isPlace = (v) => typeof v === "string" || v instanceof URL;

/** Each language `language` names, once, and where its model is. */
function modelSources(env, language, tessdata) {
  if (typeof language !== "string") throw new TypeError("language must be a string");
  const folder = isPlace(tessdata);
  if (!folder && tessdata !== undefined && Object.prototype.toString.call(tessdata) !== "[object Object]") {
    throw new TypeError("tessdata must be a folder or an object of models");
  }
  return [...new Set(language.split("+"))].map((name) => {
    if (!/^\w+(\/\w+)*$/.test(name)) throw new RangeError(`'${name}' is not a language name`);
    let from;
    if (folder) from = `${String(tessdata).replace(/\/?$/, "/")}${name}.traineddata`;
    else if (tessdata && Object.hasOwn(tessdata, name)) from = tessdata[name];
    if (from === undefined && !folder && name === "eng") from = env.modelUrl;
    if (from === undefined) throw new Error(`no model for '${name}': give its ${name}.traineddata in tessdata`);
    if (!isPlace(from) && !isBytes(from)) throw new TypeError(`tessdata['${name}'] must be a URL, a path or bytes`);
    return { name, from };
  });
}

async function readModel(env, { name, from }) {
  // A copy of given bytes: the view's alone, and safe from later changes.
  if (isBytes(from)) return { name, data: new Uint8Array(from instanceof ArrayBuffer ? from.slice(0) : from) };
  try {
    return { name, data: await env.read(from) };
  } catch (e) {
    throw new Error(`could not read the '${name}' model: ${e?.message ?? e}`, { cause: e });
  }
}

export async function open(env, opts = {}) {
  checkOptions(opts, ["workers", "language", "tessdata", "wasmUrl"], "loadOcr");
  const { workers = 1, language = "eng", tessdata, wasmUrl = env.wasmUrl } = opts;
  if (!Number.isInteger(workers) || workers < 1 || workers > 64) throw new RangeError("workers must be an integer 1-64");
  const sources = modelSources(env, language, tessdata);
  const [wasm, ...models] = await Promise.all([env.read(wasmUrl), ...sources.map((s) => readModel(env, s))]);
  const files = { wasm, models };
  const started = await Promise.allSettled(Array.from({ length: workers }, () => startWorker(env, files)));
  const failed = started.find((s) => s.status === "rejected");
  if (failed) {
    for (const s of started) s.value?.terminate();
    throw failed.reason;
  }
  return new Ocr(TOKEN, env, files, started.map((s) => s.value));
}

export class Ocr {
  #env;
  /** The engine and models, for workers started later. */
  #files;
  /** `{ worker, job }`; `worker` is null after one failed or was stopped. */
  #slots;
  #queue = [];
  #closed = false;

  constructor(token, env, files, workers) {
    if (token !== TOKEN) throw new TypeError("use loadOcr");
    this.#env = env;
    this.#files = files;
    this.#slots = workers.map((worker) => ({ worker, job: null }));
  }

  #check() {
    if (this.#closed) throw new Error("this Ocr is closed");
  }

  /** Read the text on page `page` (0-based) of `pdf`. The document isn't changed. */
  async recognize(pdf, page, opts = {}) {
    checkOptions(opts, PAGE_OPTIONS, "recognize");
    return (await this.#submit(pdf, page, pageOptions(opts), false)).ocr;
  }

  /**
   * Add the text of the selected pages to `pdf`, invisible, so that it can be
   * selected and searched. Every page is read first and then all are drawn as
   * one edit: an abort or an error leaves the document as it was.
   */
  async addTextLayer(pdf, opts = {}) {
    checkOptions(opts, [...PAGE_OPTIONS, "pages", "force", "onPage"], "addTextLayer");
    this.#check();
    const { pages, force = false, onPage, ...rest } = opts;
    if (typeof force !== "boolean") throw new TypeError("force must be true or false");
    if (onPage !== undefined && typeof onPage !== "function") throw new TypeError("onPage must be a function");
    const options = pageOptions(rest);
    const { signal } = options;
    signal?.throwIfAborted();
    const list = selectPages(pages, pdf.pageCount);
    // Stops the other pages when one fails, as `signal` does.
    const stop = new AbortController();
    const abort = () => stop.abort(signal.reason);
    signal?.addEventListener("abort", abort);
    const report = [], layers = [];
    try {
      await Promise.all(list.map(async (page, i) => {
        const { ocr, hasText, white } = await this.#submit(pdf, page, { ...options, signal: stop.signal }, !force);
        const entry = { page, words: 0, confidence: 0, angle: 0 };
        if (hasText) entry.skipped = "has-text";
        else if (white && pdf.images(page).length > 0) entry.skipped = "blank";
        else {
          const { layout, count } = textLayer(ocr);
          Object.assign(entry, { words: count, confidence: ocr.confidence, angle: ocr.angle });
          if (count) layers[i] = [page, layout];
        }
        report[i] = entry;
        onPage?.(entry);
      }));
      signal?.throwIfAborted();
      const drawn = layers.filter(Boolean);
      if (drawn.length) {
        atomically(pdf, () => {
          const font = pdf.addFont(FONT);
          for (const [page, layout] of drawn) pdf.draw(page, draw(layout, font));
        });
      }
    } catch (e) {
      stop.abort(e);
      throw e;
    } finally {
      signal?.removeEventListener("abort", abort);
    }
    return report;
  }

  /** Queue a page; resolves to `{ ocr, white }`, or `{ hasText }` with `skipText`. */
  #submit(pdf, page, { dpi, straighten, signal }, skipText) {
    return new Promise((resolve, reject) => {
      this.#check();
      signal?.throwIfAborted();
      const job = { pdf, page, dpi, straighten, skipText, done: false, running: null };
      const end = (settle, value) => {
        if (job.done) return;
        job.done = true;
        signal?.removeEventListener("abort", abort);
        settle(value);
      };
      job.resolve = (value) => end(resolve, value);
      job.reject = (error) => end(reject, error);
      const abort = () => {
        const at = this.#queue.indexOf(job);
        if (at >= 0) this.#queue.splice(at, 1);
        job.reject(signal.reason);
        // The engine can't be interrupted; the next page gets a new worker.
        job.running?.terminate();
      };
      signal?.addEventListener("abort", abort, { once: true });
      this.#queue.push(job);
      this.#pump();
    });
  }

  #pump() {
    for (const slot of this.#slots) {
      if (slot.job === null && this.#queue.length > 0) this.#work(slot, this.#queue.shift());
    }
  }

  /**
   * One page on one worker. It is rendered only now, so no more pages are
   * held in memory than there are workers.
   */
  async #work(slot, job) {
    slot.job = job;
    try {
      // A task of its own, so that an abort, and the thread's other work, get
      // in between renders.
      await new Promise((resolve) => setTimeout(resolve));
      if (job.done) return;
      if (job.skipText && job.pdf.pageText(job.page).trim()) return job.resolve({ hasText: true });
      const { image, dpi, white } = render(job.pdf, job.page, job.dpi);
      // Too small for the engine to take, or nothing on it.
      if (white || image.width < 8 || image.height < 8) return job.resolve({ ocr: ocrPage(job.page), white });
      slot.worker ??= await startWorker(this.#env, this.#files);
      if (job.done) return;
      job.running = slot.worker;
      const message = { op: "page", image, straighten: job.straighten, dpi };
      let reply;
      try {
        reply = await slot.worker.ask(message, [image.data.buffer]);
      } catch (e) {
        reply = { error: e?.message ?? String(e) };
      }
      job.running = null;
      // Stopped by an abort or `close`, or failed, which may leave the engine
      // broken: the next page gets a new worker.
      if (job.done || reply.error !== undefined) {
        slot.worker.terminate();
        slot.worker = null;
      }
      if (reply.error !== undefined) job.reject(new Error(`OCR of page ${job.page} (0-based) failed: ${reply.error}`));
      else job.resolve({ ocr: ocrPage(job.page, reply.ok, 72 / dpi), white });
    } catch (e) {
      job.reject(e);
    } finally {
      // Closed while the worker was starting.
      if (this.#closed) slot.worker?.terminate();
      slot.job = null;
      this.#pump();
    }
  }

  /** End the workers. Pages still waiting reject; later calls reject. */
  async close() {
    if (this.#closed) return;
    this.#closed = true;
    const error = new Error("this Ocr is closed");
    for (const job of [...this.#queue.splice(0), ...this.#slots.map((s) => s.job)]) job?.reject(error);
    await Promise.all(this.#slots.map((s) => s.worker?.terminate()));
  }

  [Symbol.asyncDispose]() {
    return this.close();
  }
}
