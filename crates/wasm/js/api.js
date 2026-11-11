// Public JS API (D17). Wraps the raw wasm-bindgen exports from quire.js.
import { RawPdf, RawMerge, version as rawVersion, looksLikePdf as rawLooks } from "./quire.js";

let ready = false;
/** @internal Called by the entry points once the WASM module is initialised. */
export function markReady() { ready = true; }

export class QuireError extends Error {
  constructor(code, message, objId, offset) {
    super(message);
    this.name = "QuireError";
    this.code = code;
    if (objId !== undefined) this.objId = objId;
    if (offset !== undefined) this.offset = offset;
  }
}

function guard() {
  if (!ready) throw new QuireError("not-initialized", "call `await init()` before using Quire");
}

function rethrow(e) {
  if (typeof e === "string" && e.startsWith("{")) {
    let d;
    try { d = JSON.parse(e); } catch { throw new QuireError("internal", e); }
    throw new QuireError(d.code, d.msg, d.objId, d.offset);
  }
  if (e instanceof QuireError) throw e;
  throw new QuireError("internal", String(e?.message ?? e));
}

function call(fn) {
  guard();
  try { return fn(); } catch (e) { rethrow(e); }
}

const invalid = (msg) => new QuireError("invalid-argument", msg);

function checkKeys(obj, allowed, what) {
  if (obj === undefined) return;
  if (obj === null || typeof obj !== "object") throw invalid(`${what} must be an object`);
  for (const k of Object.keys(obj)) {
    if (!allowed.includes(k)) throw invalid(`unknown ${what} key '${k}'`);
  }
}

const LIMIT_KEYS = [
  "maxFileSize", "maxObjects", "maxDecodedPerStream", "maxDecodedPerDocument",
  "maxNestingDepth", "maxRefChainDepth", "maxXrefSections", "maxWarningsPerCode",
];
const OPEN_KEYS = ["strict", "limits", "password"];
const SAVE_KEYS = ["xref", "compress", "images"];
const IMAGE_KEYS = ["quality", "maxDpi"];

function toBytes(data) {
  if (data instanceof Uint8Array) return data;
  if (data instanceof ArrayBuffer) return new Uint8Array(data);
  throw invalid("data must be a Uint8Array or ArrayBuffer");
}

function openArgs(opts) {
  checkKeys(opts, OPEN_KEYS, "open option");
  const strict = opts?.strict ?? false;
  if (typeof strict !== "boolean") throw invalid("strict must be a boolean");
  let limits;
  if (opts?.limits !== undefined) {
    checkKeys(opts.limits, LIMIT_KEYS, "limit");
    limits = new Float64Array(LIMIT_KEYS.map((k) => {
      const v = opts.limits[k];
      if (v === undefined) return NaN;
      if (!Number.isSafeInteger(v) || v < 0) throw invalid(`limit ${k} must be a non-negative integer`);
      return v;
    }));
  }
  const password = opts?.password;
  if (password !== undefined && typeof password !== "string") throw invalid("password must be a string");
  return [strict, limits, password];
}

function saveArg(opts) {
  checkKeys(opts, SAVE_KEYS, "save option");
  const x = opts?.xref ?? "stream";
  if (x !== "stream" && x !== "classic") throw invalid("xref must be 'stream' or 'classic'");
  const compress = opts?.compress ?? false;
  if (typeof compress !== "boolean") throw invalid("compress must be a boolean");
  // images: false/undefined = never touch image data; true = defaults;
  // { quality = 75, maxDpi = 150 }, maxDpi null = keep pixel sizes (D23).
  const images = opts?.images ?? false;
  if (images === false) return [x === "classic", compress, undefined, 0];
  if (images !== true && (typeof images !== "object" || images === null)) {
    throw invalid("images must be a boolean or { quality?, maxDpi? }");
  }
  const io = images === true ? {} : images;
  checkKeys(io, IMAGE_KEYS, "images option");
  const quality = io.quality ?? 75;
  if (!Number.isInteger(quality) || quality < 1 || quality > 100) throw invalid("images.quality must be an integer 1-100");
  const maxDpi = io.maxDpi === undefined ? 150 : io.maxDpi;
  if (maxDpi !== null && (!Number.isInteger(maxDpi) || maxDpi < 1 || maxDpi > 0xffffffff)) {
    throw invalid("images.maxDpi must be a positive integer or null");
  }
  return [x === "classic", compress, quality, maxDpi ?? 0];
}

function pagesArgs(pages) {
  if (pages === undefined) return [undefined, undefined];
  if (typeof pages === "string") return [pages, undefined];
  if (Array.isArray(pages)) {
    for (const n of pages) {
      if (!Number.isInteger(n) || n < 1 || n > 0xffffffff) throw invalid("page numbers must be integers ≥ 1");
    }
    return [undefined, new Uint32Array(pages)];
  }
  throw invalid("pages must be a range string or an array of page numbers");
}

export class Pdf {
  #raw;
  constructor(raw, token) {
    if (token !== TOKEN) throw new TypeError("use Pdf.open or Pdf.merge");
    this.#raw = raw;
  }

  #live() {
    guard();
    if (!this.#raw) throw new QuireError("freed", "this Pdf has been freed");
    return this.#raw;
  }

  /** Open a PDF. The bytes are copied; the caller's buffer is untouched. */
  static open(data, opts) {
    guard();
    const bytes = toBytes(data);
    const [strict, limits, password] = openArgs(opts);
    return new Pdf(call(() => RawPdf.open(bytes, strict, limits, password)), TOKEN);
  }

  /** Merge inputs into a new Pdf; inputs are left untouched. */
  static merge(inputs) {
    guard();
    if (!Array.isArray(inputs) || inputs.length === 0) throw invalid("merge needs a non-empty array of inputs");
    const m = new RawMerge();
    try {
      for (const input of inputs) {
        let pdf = input, pages;
        if (!(input instanceof Pdf)) {
          checkKeys(input, ["pdf", "pages"], "merge input");
          pdf = input?.pdf;
          pages = input.pages;
          if (!(pdf instanceof Pdf)) throw invalid("merge input must be a Pdf or { pdf, pages? }");
        }
        const [spec, list] = pagesArgs(pages);
        const raw = pdf.#live();
        call(() => m.add(raw, spec, list));
      }
      return new Pdf(call(() => m.run()), TOKEN);
    } finally {
      m.free();
    }
  }

  get pageCount() { const r = this.#live(); return call(() => r.pageCount()); }

  get warnings() { const r = this.#live(); return JSON.parse(r.warningsJson()); }

  /** Serialise to a fresh Uint8Array. */
  save(opts) {
    const r = this.#live();
    const [classic, compress, quality, maxDpi] = saveArg(opts);
    return call(() => r.save(classic, compress, quality, maxDpi));
  }

  free() {
    if (this.#raw) { this.#raw.free(); this.#raw = undefined; }
  }

  [Symbol.dispose]() { this.free(); }
}
const TOKEN = Symbol("Pdf");

/** One-shot merge: open, merge, save, free. */
export function merge(inputs, opts) {
  guard();
  if (!Array.isArray(inputs) || inputs.length === 0) throw invalid("merge needs a non-empty array of inputs");
  const { xref, compress, images, ...openOpts } = opts ?? {};
  const saveOpts = xref === undefined && compress === undefined && images === undefined
    ? undefined : { xref, compress, images };
  if (opts !== undefined) checkKeys(opts, [...OPEN_KEYS, ...SAVE_KEYS], "merge option");
  saveArg(saveOpts);
  const opened = [];
  let out;
  try {
    const mergeInputs = inputs.map((input) => {
      let data = input, pages, password;
      if (!(input instanceof Uint8Array) && !(input instanceof ArrayBuffer)) {
        checkKeys(input, ["data", "pages", "password"], "merge input");
        data = input?.data;
        pages = input.pages;
        password = input.password;
      }
      const pdf = Pdf.open(data, password === undefined ? openOpts : { ...openOpts, password });
      opened.push(pdf);
      return pages === undefined ? pdf : { pdf, pages };
    });
    out = Pdf.merge(mergeInputs);
    return { bytes: out.save(saveOpts), warnings: out.warnings };
  } finally {
    out?.free();
    for (const p of opened) p.free();
  }
}

/**
 * One-shot compress: open, save with `compress: true`, free. Lossless unless
 * `images` is given (lossy image recompression, D23).
 * Options are open options plus `xref` and `images`.
 */
export function compress(data, opts) {
  guard();
  if (opts !== undefined) checkKeys(opts, [...OPEN_KEYS, "xref", "images"], "compress option");
  const { xref, images, ...openOpts } = opts ?? {};
  const saveOpts = { xref, compress: true, images };
  saveArg(saveOpts);
  const pdf = Pdf.open(data, openOpts);
  try {
    return { bytes: pdf.save(saveOpts), warnings: pdf.warnings };
  } finally {
    pdf.free();
  }
}

export function version() { guard(); return rawVersion(); }
export function looksLikePdf(bytes) { guard(); return rawLooks(toBytes(bytes)); }
