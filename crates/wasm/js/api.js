// Public JS API (D17). Wraps the raw wasm-bindgen exports from quire.js.
import {
  RawPdf, RawMerge, RawEncrypt, version as rawVersion, looksLikePdf as rawLooks, detectFormat as rawDetect, imageInfo as rawImageInfo, runImageJob as rawRunImageJob,
  registerFont as rawRegisterFont, clearFonts as rawClearFonts, fontSlotsJson as rawFontSlots, targetLadderJson as rawTargetLadder,
  registerCidMap as rawRegisterCidMap, clearCidMaps as rawClearCidMaps,
  setJbig2Codec as rawSetJbig2Codec, setJpxCodec as rawSetJpxCodec, setWebpCodec as rawSetWebpCodec,
  setRenderLayer as rawSetRenderLayer, setFontInstructions as rawSetFontInstructions,
} from "./quire.js";
import { setCodecs, setShaper, setInstructions } from "./codecs-hook.js";
import { loadCdnFonts } from "./cdn-fonts.js";
import { PdfName, PdfString, PdfRef, PdfStream, toRef, decodeValue, encodeValue } from "./objects.js";
import * as extract from "./extract.js";
import { textSearch } from "./search.js";
import { findTables, pageChars } from "./tables.js";
import { linkBoxes, writeMarkdown } from "./markdown.js";

export { PdfName, PdfString, PdfRef, PdfStream };

let ready = false;
/** The instance's `WebAssembly.Memory`, for reading pixels in place (D159). */
let wasmMemory;
/** Moves whenever the registered substitute fonts change. */
let fontsStamp = 0;
/** What a Pdf's renders lacked fonts for, drained from the engine. */
let takeMissing;
/**
 * @internal Called by the entry points once the WASM module is initialised,
 * with the instance's exports.
 */
export function markReady(exports) { ready = true; wasmMemory = exports.memory; }

/** @internal What download.js needs of this module; the entry points don't export it. */
export let partialPdf;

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
const OPEN_KEYS = ["strict", "limits", "password", "format"];
const SAVE_KEYS = ["xref", "compress", "images", "incremental", "subsetFonts", "trimVectors", "clean", "grayscaleContent", "grayscale", "stripHidden", "encrypt"];
const ENCRYPT_KEYS = ["userPassword", "ownerPassword", "method", "permissions"];
// Permission names and their bits in RawEncrypt (D118).
const PERMISSIONS = ["print", "printHighQuality", "modify", "copy", "annotate", "fillForms", "accessibility", "assemble"];
const IMAGE_KEYS = ["quality", "maxDpi", "grayscale", "bilevel", "minSsim", "minQuality", "minPalettePsnr"];
// `addAnnotation` spec keys (D32, D186): those `updateAnnotation` changes,
// those only a new annotation takes, and those `annotations()` adds to an
// entry, which are ignored so that it can be passed back as a copy.
const ANNOT_GEOM_KEYS = ["at", "quads", "rects", "paths", "rect", "from", "to", "points", "text", "fontSize", "name", "paragraph", "callout"];
const ANNOT_STYLE_KEYS = ["color", "fill", "opacity", "width", "lineEnds", "cloud", "dash"];
const ANNOT_TEXT_KEYS = ["contents", "author", "date"];
const ANNOT_CHANGE_KEYS = [...ANNOT_GEOM_KEYS, ...ANNOT_STYLE_KEYS, ...ANNOT_TEXT_KEYS];
const ANNOT_NEW_KEYS = ["type", "mode", "image", "fit", "parent", "open", "replyTo", "group", "file", "fileName", "icon", "mime"];
const ANNOT_LISTED_KEYS = ["id", "subtype", "flags", "modified", "created", "popup"];
const SIGN_KEYS = [
  "certificate", "chain", "signer", "timestamp", "field", "fieldName", "page", "rect",
  "digest", "date", "name", "reason", "location", "contactInfo", "contentsSize",
];

/** A certificate as DER bytes or a PEM string. */
function certBytes(c, what) {
  if (typeof c === "string") return new TextEncoder().encode(c);
  if (c instanceof Uint8Array || c instanceof ArrayBuffer) return toBytes(c);
  throw invalid(`${what} must be DER bytes or a PEM string`);
}

/** A `Date` as a UTC PDF date; strings pass through. */
function pdfDate(date) {
  if (typeof date === "string") return date;
  if (!(date instanceof Date) || Number.isNaN(date.getTime())) throw invalid("date must be a valid Date or a PDF date string");
  const z = (n, w = 2) => String(n).padStart(w, "0");
  return `D:${z(date.getUTCFullYear(), 4)}${z(date.getUTCMonth() + 1)}${z(date.getUTCDate())}${z(date.getUTCHours())}${z(date.getUTCMinutes())}${z(date.getUTCSeconds())}Z`;
}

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
  const format = opts?.format ?? "auto";
  if (!["auto", "pdf", "cbz", "cbt", "image"].includes(format)) {
    throw invalid("format must be auto, pdf, cbz, cbt or image");
  }
  return [strict, limits, password, format];
}

/**
 * The `encrypt` save option, checked: null for none, else what RawEncrypt
 * needs apart from the seed (D118).
 */
function encryptArg(e) {
  if (e === undefined || e === false) return null;
  if (typeof e !== "object" || e === null) throw invalid("encrypt must be { userPassword?, ownerPassword?, method?, permissions? }");
  checkKeys(e, ENCRYPT_KEYS, "encrypt option");
  const user = e.userPassword ?? "";
  if (typeof user !== "string") throw invalid("encrypt.userPassword must be a string");
  const owner = e.ownerPassword;
  if (owner !== undefined && typeof owner !== "string") throw invalid("encrypt.ownerPassword must be a string");
  const method = e.method ?? "aes-256";
  if (method !== "aes-256" && method !== "aes-128") throw invalid("encrypt.method must be 'aes-256' or 'aes-128'");
  let bits = 0;
  const p = e.permissions ?? {};
  if (typeof p !== "object" || p === null) throw invalid("encrypt.permissions must be an object");
  checkKeys(p, PERMISSIONS, "permission");
  PERMISSIONS.forEach((k, i) => {
    const v = p[k] ?? true;
    if (typeof v !== "boolean") throw invalid(`encrypt.permissions.${k} must be a boolean`);
    if (v) bits |= 1 << i;
  });
  return { aes128: method === "aes-128", user, owner, bits };
}

/** A RawEncrypt for one save, with 32 fresh random bytes. */
function rawEncrypt(spec) {
  if (spec === null) return undefined;
  const c = globalThis.crypto;
  if (typeof c?.getRandomValues !== "function") throw invalid("encrypt needs crypto.getRandomValues");
  const seed = c.getRandomValues(new Uint8Array(32));
  return call(() => new RawEncrypt(spec.aes128, spec.user, spec.owner, spec.bits, seed));
}

function saveArg(opts) {
  checkKeys(opts, SAVE_KEYS, "save option");
  const enc = encryptArg(opts?.encrypt);
  const x = opts?.xref ?? "stream";
  if (x !== "stream" && x !== "classic") throw invalid("xref must be 'stream' or 'classic'");
  // compress: false/undefined = off; true = level 6; { level } = zlib
  // level 1-9 (D92); { recompressFlate: false } keeps Flate streams as they
  // are (D93). Passed on as the level, 0 for off, and the flag.
  const c = opts?.compress ?? false;
  let compress = 0, flate = true;
  if (c === true) compress = 6;
  else if (c !== false) {
    if (typeof c !== "object" || c === null) throw invalid("compress must be a boolean or { level?, recompressFlate? }");
    checkKeys(c, ["level", "recompressFlate"], "compress option");
    compress = c.level ?? 6;
    if (!Number.isInteger(compress) || compress < 1 || compress > 9) throw invalid("compress.level must be an integer 1-9");
    flate = c.recompressFlate ?? true;
    if (typeof flate !== "boolean") throw invalid("compress.recompressFlate must be a boolean");
  }
  // images: false/undefined = never touch image data; true = defaults;
  // { quality = 75, maxDpi = 150, grayscale = false, bilevel = false },
  // maxDpi null = keep pixel sizes (D23); grayscale converts colour images
  // to gray (D134); bilevel (true = 300, or a dpi) stores black-and-white
  // scans as 1-bit (D135); minSsim (0-1) picks each JPEG's quality from
  // minQuality (default 30) up to quality by similarity (D136);
  // minPalettePsnr (dB) offers images a palette of up to 256 colours (D137).
  const incremental = opts?.incremental ?? false;
  if (typeof incremental !== "boolean") throw invalid("incremental must be a boolean");
  const fonts = opts?.subsetFonts ?? false;
  if (typeof fonts !== "boolean") throw invalid("subsetFonts must be a boolean");
  // trimVectors: round page content numbers to what can be seen (#108, D133).
  const trim = opts?.trimVectors ?? false;
  if (typeof trim !== "boolean") throw invalid("trimVectors must be a boolean");
  // clean: sanitize and combine page content, drop unused resources (#141, D142).
  const clean = opts?.clean ?? false;
  if (typeof clean !== "boolean") throw invalid("clean must be a boolean");
  // grayscaleContent: text, vector, shading and annotation colours to gray
  // (#207, D146). grayscale: that and images.grayscale (D134) together.
  const grayContent = opts?.grayscaleContent ?? false;
  if (typeof grayContent !== "boolean") throw invalid("grayscaleContent must be a boolean");
  const grayAll = opts?.grayscale ?? false;
  if (typeof grayAll !== "boolean") throw invalid("grayscale must be a boolean");
  // stripHidden: leave out editor data and thumbnails nothing shows (D219).
  const strip = opts?.stripHidden ?? false;
  if (typeof strip !== "boolean") throw invalid("stripHidden must be a boolean");
  // Passed on as flags: 1 trims vectors, 2 cleans, 4 turns content gray,
  // 8 strips hidden data.
  const content = (trim ? 1 : 0) | (clean ? 2 : 0) | (grayContent || grayAll ? 4 : 0) | (strip ? 8 : 0);
  let images = opts?.images ?? false;
  if (grayAll) {
    if (images !== false && images !== true && (typeof images !== "object" || images === null)) {
      throw invalid("images must be a boolean or { quality?, maxDpi?, grayscale?, bilevel?, minSsim?, minQuality?, minPalettePsnr? }");
    }
    if (typeof images === "object" && images.grayscale === false) throw invalid("grayscale cannot be combined with images.grayscale false");
    images = typeof images === "object" ? { ...images, grayscale: true } : { grayscale: true };
  }
  if (incremental && (compress || images !== false || content)) throw invalid("incremental cannot be combined with compress, images, trimVectors, clean, grayscaleContent, grayscale or stripHidden");
  if (incremental && enc) throw invalid("incremental cannot be combined with encrypt");
  if (images === false) return [x === "classic", compress, undefined, 0, incremental, fonts, flate, enc, content, false, 0, 0, 30, 0];
  if (images !== true && (typeof images !== "object" || images === null)) {
    throw invalid("images must be a boolean or { quality?, maxDpi?, grayscale?, bilevel?, minSsim?, minQuality?, minPalettePsnr? }");
  }
  const io = images === true ? {} : images;
  checkKeys(io, IMAGE_KEYS, "images option");
  const quality = io.quality ?? 75;
  if (!Number.isInteger(quality) || quality < 1 || quality > 100) throw invalid("images.quality must be an integer 1-100");
  const maxDpi = io.maxDpi === undefined ? 150 : io.maxDpi;
  if (maxDpi !== null && (!Number.isInteger(maxDpi) || maxDpi < 1 || maxDpi > 0xffffffff)) {
    throw invalid("images.maxDpi must be a positive integer or null");
  }
  const gray = io.grayscale ?? false;
  if (typeof gray !== "boolean") throw invalid("images.grayscale must be a boolean");
  const bl = io.bilevel ?? false;
  const bilevel = bl === true ? 300 : bl === false ? 0 : bl;
  if (!Number.isInteger(bilevel) || bilevel < 0 || bilevel > 0xffffffff || (bilevel === 0 && bl !== false)) {
    throw invalid("images.bilevel must be a boolean or a positive integer (dpi)");
  }
  const ms = io.minSsim ?? null;
  if (ms !== null && (typeof ms !== "number" || !(ms > 0 && ms <= 1))) {
    throw invalid("images.minSsim must be a number above 0 and at most 1, or null");
  }
  // Sent in thousandths; at least 1 so a tiny target still turns it on.
  const minSsim = ms === null ? 0 : Math.max(1, Math.round(ms * 1000));
  const minQuality = io.minQuality ?? 30;
  if (!Number.isInteger(minQuality) || minQuality < 1 || minQuality > 100) {
    throw invalid("images.minQuality must be an integer 1-100");
  }
  const mp = io.minPalettePsnr ?? null;
  if (mp !== null && (typeof mp !== "number" || !(mp > 0 && mp <= 100))) {
    throw invalid("images.minPalettePsnr must be a number above 0 and at most 100 (dB), or null");
  }
  // Sent in tenths of a dB; at least 1 so a tiny target still turns it on.
  const minPalettePsnr = mp === null ? 0 : Math.max(1, Math.round(mp * 10));
  return [x === "classic", compress, quality, maxDpi ?? 0, false, fonts, flate, enc, content, gray, bilevel, minSsim, minQuality, minPalettePsnr];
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

/** A 1-based insertion position (1..pageCount + 1) as a 0-based index. */
function insertAt(at, raw) {
  const count = call(() => raw.pageCount());
  if (!Number.isInteger(at) || at < 1 || at > count + 1) throw invalid(`at must be an integer 1-${count + 1}`);
  return at - 1;
}

function requiredPages(pages) {
  if (pages === undefined) throw invalid("pages are required");
  return pagesArgs(pages);
}

const PAPER = { a4: [595.276, 841.89], letter: [612, 792], legal: [612, 1008], a3: [841.89, 1190.551], a5: [419.528, 595.276] };
const IMAGES_KEYS = ["pageSize", "margin", "dpi", "strict", "limits"];

function imagesArgs(images, opts) {
  if (!Array.isArray(images) || images.length === 0) throw invalid("images must be a non-empty array");
  checkKeys(opts, IMAGES_KEYS, "images-to-pdf option");
  const { pageSize = "image", margin = 0, dpi = 96, ...open } = opts ?? {};
  let pw = NaN, ph = NaN;
  if (Array.isArray(pageSize)) {
    if (pageSize.length !== 2 || !pageSize.every((v) => typeof v === "number" && Number.isFinite(v) && v > 0)) {
      throw invalid("pageSize must be [width, height] in points");
    }
    [pw, ph] = pageSize;
  } else if (pageSize !== "image") {
    const p = PAPER[pageSize];
    if (!p) throw invalid(`pageSize must be "image", ${Object.keys(PAPER).map((k) => `"${k}"`).join(", ")} or [width, height]`);
    [pw, ph] = p;
  }
  if (typeof margin !== "number" || !Number.isFinite(margin) || margin < 0) throw invalid("margin must be a non-negative number");
  if (typeof dpi !== "number" || !Number.isFinite(dpi) || dpi <= 0) throw invalid("dpi must be a positive number");
  const parts = images.map(toBytes);
  const total = parts.reduce((n, p) => n + p.length, 0);
  const data = new Uint8Array(total);
  let at = 0;
  for (const p of parts) { data.set(p, at); at += p.length; }
  const [strict, limits] = openArgs(open);
  return [data, new Uint32Array(parts.map((p) => p.length)), pw, ph, margin, dpi, strict, limits];
}

/**
 * What `extractImage` opens its scratch document with: the limits on
 * decoding; the document's size and shape are ours.
 */
function scratchOptions(strict, limits) {
  const decode = ["maxDecodedPerStream", "maxDecodedPerDocument", "maxNestingDepth", "maxRefChainDepth"];
  return { strict, limits: Object.fromEntries(decode.map((k) => [k, limits?.[k]])) };
}

/** `len` bytes at `at` in engine memory, as a view (no copy). */
function engineBytes(at, len) {
  // `buffer` is fetched each time: growing the memory replaces it.
  return new Uint8Array(wasmMemory.buffer, at, len);
}

/**
 * A `layers` choice, `{ [id]: boolean }`, checked for shape only, as
 * `[id, shown]` pairs. The ids are checked against the document later.
 */
function layerPairs(v, what = "layers") {
  if (Object.prototype.toString.call(v) !== "[object Object]") throw invalid(`${what} must be an object of { [layer id]: boolean }`);
  return Object.entries(v).map(([key, shown]) => {
    const id = Number(key);
    if (!/^[1-9]\d*$/.test(key) || id > 0xffffffff) throw invalid(`${what} keys must be layer ids, not '${key}'`);
    if (typeof shown !== "boolean") throw invalid(`${what}[${key}] must be true or false`);
    return [id, shown];
  });
}

// As `crates/core/src/layers.rs` has them.
const MAX_LAYER_NAME = 4096;
const MAX_VIEW_GROUPS = 100_000;
/** The engine's default `maxRefChainDepth`. */
const MAX_LAYER_REFS = 64;

/**
 * `pdf`'s objects for one layer operation, each read once: a file can refer
 * to one large object many times. Values that are the same object in the
 * file are therefore the same value here.
 */
class LayerReader {
  #pdf;
  #read = new Map();
  constructor(pdf) { this.#pdf = pdf; }
  get trailer() { return this.#pdf.trailer; }
  object(ref) {
    const key = refKey(ref);
    if (!this.#read.has(key)) this.#read.set(key, this.#pdf.object(ref));
    return this.#read.get(key);
  }
}

/** `value` with references followed, or null where they lead nowhere. */
function follow(pdf, value) {
  try {
    for (let n = 0; value instanceof PdfRef; n++) {
      if (n === MAX_LAYER_REFS) return null;
      value = pdf.object(value);
    }
    return value ?? null;
  } catch {
    return null;
  }
}

/** The dictionary `value` is or refers to, or null. A stream gives its own. */
function dictOf(pdf, value) {
  const v = follow(pdf, value);
  if (v instanceof PdfStream) return v.dict;
  return v !== null && typeof v === "object" && Object.getPrototypeOf(v) === null ? v : null;
}

/** The array `value` is or refers to, else an empty one. */
function arrayOf(pdf, value) {
  const v = follow(pdf, value);
  return Array.isArray(v) ? v : [];
}

/** The name `value` is or refers to, or undefined. */
function nameOf(pdf, value) {
  const v = follow(pdf, value);
  return v instanceof PdfName ? v.name : undefined;
}

/** The text string `value` is or refers to, or "" (cut where the engine cuts it). */
function layerName(pdf, value) {
  const v = follow(pdf, value);
  return v instanceof PdfString ? new PdfString(v.bytes.subarray(0, MAX_LAYER_NAME)).text : "";
}

const refKey = (ref) => `${ref.num} ${ref.gen}`;

/** The references in the array `value`, as keys. */
function refKeys(pdf, value) {
  return new Set(arrayOf(pdf, value).filter((v) => v instanceof PdfRef).map(refKey));
}

/**
 * The layers as `Document::layers` in the engine lists them (D283), each
 * with its reference and its undecoded name, and `/OCProperties /D` (null
 * when there is none). `pdf` is a `LayerReader` here and below.
 */
function readLayers(pdf) {
  const catalog = dictOf(pdf, pdf.trailer.Root);
  const props = catalog && dictOf(pdf, catalog.OCProperties);
  if (!props) return { layers: [], config: null };
  const config = dictOf(pdf, props.D);
  const baseOff = config !== null && nameOf(pdf, config.BaseState) === "OFF";
  const listed = refKeys(pdf, config?.[baseOff ? "ON" : "OFF"]);
  const locked = refKeys(pdf, config?.Locked);
  const seen = new Set();
  const layers = [];
  for (const ref of arrayOf(pdf, props.OCGs)) {
    if (!(ref instanceof PdfRef) || seen.has(ref.num)) continue;
    seen.add(ref.num);
    const group = follow(pdf, ref);
    // A dictionary, and not a membership dictionary.
    if (group === null || typeof group !== "object" || Object.getPrototypeOf(group) !== null) continue;
    if (nameOf(pdf, group.Type) === "OCMD") continue;
    const key = refKey(ref);
    layers.push({
      ref,
      name: group.Name,
      visible: baseOff ? listed.has(key) : !listed.has(key),
      locked: locked.has(key),
    });
  }
  return { layers, config };
}

/**
 * `pairs` checked against the document's layers and expanded by its radio
 * button groups (`/D /RBGroups`), as `[ref, shown]` in the layers' order:
 * a layer chosen on turns off the other members of its groups that the
 * caller didn't choose.
 */
function chooseLayers(pdf, pairs) {
  if (pairs.length === 0) return [];
  const { layers, config } = readLayers(pdf);
  const byId = new Map(layers.map((l) => [l.ref.num, l]));
  const given = new Map();
  for (const [id, shown] of pairs) {
    const layer = byId.get(id);
    if (!layer) throw invalid(`object ${id} is not a layer`);
    given.set(refKey(layer.ref), shown);
  }
  const out = new Map(given);
  const keys = new Set(layers.map((l) => refKey(l.ref)));
  const seen = new Set();
  for (const group of arrayOf(pdf, config?.RBGroups)) {
    // A file can name one large array many times.
    const array = arrayOf(pdf, group);
    if (seen.has(array)) continue;
    seen.add(array);
    const members = [...refKeys(pdf, group)].filter((k) => keys.has(k));
    if (!members.some((k) => given.get(k) === true)) continue;
    for (const k of members) if (!given.has(k)) out.set(k, false);
  }
  return layers.filter((l) => out.has(refKey(l.ref))).map((l) => [l.ref, out.get(refKey(l.ref))]);
}

/** `choices` (from `chooseLayers`) written into the configuration `config`. */
function chooseInConfig(pdf, config, choices) {
  const keys = new Set(choices.map(([ref]) => refKey(ref)));
  const listed = (v) => v instanceof PdfRef && keys.has(refKey(v));
  const base = nameOf(pdf, config.BaseState);
  // A list is needed for the states `/BaseState` doesn't already give.
  const lists = [["ON", true, base !== undefined && base !== "ON"], ["OFF", false, base !== "OFF"]];
  for (const [key, shown, needed] of lists) {
    const old = arrayOf(pdf, config[key]);
    const kept = old.filter((v) => !listed(v));
    const added = needed ? choices.filter((c) => c[1] === shown).map((c) => c[0]) : [];
    // An unchanged list stays as it is, indirect or not.
    if (kept.length !== old.length || added.length) config[key] = [...kept, ...added];
  }
  let changed = false;
  let read = 0;
  const seen = new Set();
  const entries = [];
  for (const entry of arrayOf(pdf, config.AS)) {
    const app = dictOf(pdf, entry);
    if (!app || nameOf(pdf, app.Event) !== "View") { entries.push(entry); continue; }
    // A repeated entry says nothing new.
    if (seen.has(app)) { changed = true; continue; }
    seen.add(app);
    const groups = arrayOf(pdf, app.OCGs);
    read += groups.length;
    if (read > MAX_VIEW_GROUPS) throw new QuireError("limit:objects", "/AS lists too many groups");
    if (!groups.some(listed)) { entries.push(entry); continue; }
    changed = true;
    entries.push(Object.assign(Object.create(null), app, { OCGs: groups.filter((v) => !listed(v)) }));
  }
  if (changed) config.AS = entries;
}

/**
 * Run `render` with `choices` (from `chooseLayers`, or none) set in the
 * engine for it.
 */
function withLayers(choices, render) {
  if (!choices?.length) return call(render);
  try {
    for (const [ref, shown] of choices) call(() => rawSetRenderLayer(ref.num, ref.gen, shown));
    return call(render);
  } finally {
    // Object 0 drops the choices a failed render didn't take.
    call(() => rawSetRenderLayer(0, 0, false));
  }
}

/** Pixel formats, by the number the engine takes. */
const PIXEL_FORMATS = ["rgba", "rgb", "gray", "graya"];

/** Checked arguments for the engine's renderPage / renderPageImage. */
/** The default `maxBytes`, as `DEFAULT_MAX_RENDER_BYTES` in the engine. */
const MAX_BYTES = 256 * 1024 * 1024;

function checkMaxBytes(v) {
  if (v !== undefined && !(Number.isInteger(v) && v > 0 && v <= 0xffffffff)) throw invalid("maxBytes must be a whole number of bytes, 1–4294967295");
  return v;
}

function renderArgs(page, opts, usage) {
  if (!Number.isInteger(page) || page < 0 || page > 0xffffffff) throw invalid("page must be a non-negative integer");
  if (opts === null || typeof opts !== "object") throw invalid(usage);
  const pos = (v, name) => { if (v !== undefined && !(typeof v === "number" && Number.isFinite(v) && v > 0)) throw invalid(`${name} must be a positive number`); return v; };
  const px = (v, name) => { if (v !== undefined && !(Number.isInteger(v) && v > 0 && v <= 65535)) throw invalid(`${name} must be a whole number of pixels, 1–65535`); return v; };
  const scale = pos(opts.scale, "scale") ?? 1, dpi = pos(opts.dpi, "dpi");
  const width = px(opts.width, "width"), height = px(opts.height, "height");
  const format = PIXEL_FORMATS.indexOf(opts.format ?? "rgba");
  if (format < 0) throw invalid('format is "rgba", "rgb", "gray" or "graya"');
  let bg = [];
  if (opts.background !== undefined) {
    if (!Array.isArray(opts.background) || opts.background.length !== 3 || !opts.background.every((v) => typeof v === "number" && Number.isFinite(v))) throw invalid("background must be [r, g, b] with 0–1 components");
    bg = opts.background;
  }
  if (opts.annotations !== undefined && typeof opts.annotations !== "boolean") throw invalid("annotations must be true or false");
  if (opts.text !== undefined && typeof opts.text !== "boolean") throw invalid("text must be true or false");
  let region = [];
  if (opts.region !== undefined) {
    const r = opts.region;
    if (!Array.isArray(r) || r.length !== 4 || !r.every((v) => Number.isInteger(v) && v >= 0 && v <= 0xffffffff) || r[2] === 0 || r[3] === 0) {
      throw invalid("region must be [x, y, width, height] in whole pixels, with width and height above 0");
    }
    region = r;
  }
  const maxBytes = checkMaxBytes(opts.maxBytes);
  if (opts.layers !== undefined) layerPairs(opts.layers);
  // The engine takes "no text" as bit 2 of the format.
  const code = format + (opts.text === false ? 4 : 0);
  return [page, scale, dpi, width, height, code, Float64Array.from(bg), opts.transparent === true, opts.annotations !== false, Uint32Array.from(region), maxBytes];
}

/** The file types `renderPageImage` and `RenderPool` write. */
const IMAGE_TYPES = ["png", "jpeg", "pnm", "pam"];

/**
 * Check an image render's `type` (one of `types`), `quality` and
 * `transparent` together. Returns the quality and the number the engine
 * takes for the file: a JPEG's quality, else 0 PNG, 101 PNM or 102 PAM.
 */
function imageArgs(type, opts, types) {
  if (!types.includes(type)) {
    const names = types.map((t) => `"${t}"`);
    throw invalid(`type must be ${names.slice(0, -1).join(", ")} or ${names.at(-1)}`);
  }
  const quality = opts.quality ?? 85;
  if (!(Number.isInteger(quality) && quality >= 1 && quality <= 100)) throw invalid("quality must be a whole number, 1–100");
  if ((type === "jpeg" || type === "pnm") && opts.transparent === true) throw invalid(`${type.toUpperCase()} has no transparency; use type "${type === "pnm" ? "pam" : "png"}"`);
  return [quality, type === "jpeg" ? quality : type === "pnm" ? 101 : type === "pam" ? 102 : 0];
}

/** Checked `annotations` and `rasterDpi` for the vector outputs (D152). */
function vectorArgs(annotations, rasterDpi) {
  if (typeof annotations !== "boolean") throw invalid("annotations must be true or false");
  if (typeof rasterDpi !== "number" || !Number.isFinite(rasterDpi) || rasterDpi <= 0 || rasterDpi > 2400) throw invalid("rasterDpi must be a number greater than 0 and at most 2400");
  return [annotations, rasterDpi];
}

/** `search`'s `f`, whose pattern may be invalid or too long for the RegExp engine. */
function compiled(regex, f) {
  try { return f(); } catch (e) {
    if (e instanceof QuireError) throw e;
    throw invalid(regex ? `the pattern can't be compiled: ${e.message.slice(0, 200)}` : "query is too long to search ignoring accents");
  }
}

/** Checked arguments for the engine's pageText / textJson. */
function textArgs(page, opts, usage) {
  if (!Number.isInteger(page) || page < 0 || page > 0xffffffff) throw invalid("page must be a non-negative integer");
  if (opts === null || typeof opts !== "object") throw invalid(usage);
  for (const k of ["dedupe", "ligatures", "readingOrder"]) {
    if (opts[k] !== undefined && typeof opts[k] !== "boolean") throw invalid(`${k} must be true or false`);
  }
  return [page, opts.dedupe !== false, opts.ligatures === true, opts.readingOrder !== false];
}

const VIEW_TYPES = ["XYZ", "Fit", "FitH", "FitV", "FitR", "FitB", "FitBH", "FitBV"];
const VIEW_KEYS = { XYZ: ["left", "top", "zoom"], FitH: ["top"], FitV: ["left"], FitR: ["left", "bottom", "right", "top"], FitBH: ["top"], FitBV: ["left"] };

function optNum(v, what) {
  if (v === undefined || v === null) return NaN;
  if (typeof v !== "number" || !Number.isFinite(v)) throw invalid(`${what} must be a finite number or null`);
  return v;
}

/** `[kind, nums]` for a `view` object (default `{ type: "Fit" }`), as `setOutline` and `addLink` take them. */
function viewArgs(v, what) {
  v ??= { type: "Fit" };
  if (typeof v !== "object" || typeof v !== "object") throw invalid(`${what} must be an object`);
  const view = VIEW_TYPES.indexOf(v.type);
  if (view < 0) throw invalid(`unknown view type: ${v.type}`);
  const keys = VIEW_KEYS[v.type] ?? [];
  for (const k of Object.keys(v)) if (k !== "type" && !keys.includes(k)) throw invalid(`unknown ${v.type} view field: ${k}`);
  const nums = [NaN, NaN, NaN, NaN];
  keys.forEach((k, i) => { nums[i] = optNum(v[k], `view ${k}`); });
  return [view, nums];
}

const LINE_ENDS = ["None", "Square", "Circle", "Diamond", "OpenArrow", "ClosedArrow", "Butt", "ROpenArrow", "RClosedArrow", "Slash"];

/** `addAnnotation`'s arguments after `page`, from a spec (D32, D186). */
function annotationArgs(spec) {
  if (spec === null || typeof spec !== "object") throw invalid("annotation spec must be an object");
  const num = (v) => { if (typeof v !== "number" || !Number.isFinite(v)) throw invalid("annotation numbers must be finite"); return v; };
  const pt = (p) => { if (!Array.isArray(p) || p.length !== 2) throw invalid("points are [x, y]"); return [num(p[0]), num(p[1])]; };
  const nums = (a, n) => { if (!Array.isArray(a) || a.length !== n) throw invalid(`expected ${n} numbers`); return a.map(num); };
  const pts = (a) => { if (!Array.isArray(a)) throw invalid("points must be an array of [x, y]"); return a.flatMap(pt); };
  const color = (c, name) => {
    if (c === undefined) return undefined;
    if (!Array.isArray(c) || c.length !== 3) throw invalid(`${name} must be [r, g, b] with 0–1 components`);
    return Float64Array.from(c.map(num));
  };
  const type = spec.type;
  let geom = [], lens = [];
  // D186: the link target, bytes, label, mime and flag of the new types.
  let kind = type, parent = 0, data = new Uint8Array(0), label, mime, flag = false;
  const id = (v, name) => { if (!Number.isInteger(v) || v <= 0 || v > 0xffffffff) throw invalid(`${name} must be an annotation id`); return v; };
  switch (type) {
    case "note": geom = pt(spec.at); break;
    case "highlight": case "underline": case "strikeout": case "squiggly": {
      if (spec.quads !== undefined) geom = spec.quads.flatMap((q) => nums(q, 8));
      else if (Array.isArray(spec.rects)) geom = spec.rects.flatMap((q) => { const [x0, y0, x1, y1] = nums(q, 4); return [x0, y1, x1, y1, x0, y0, x1, y0]; });
      else throw invalid(`${type} needs quads or rects`);
      break;
    }
    case "ink":
      if (!Array.isArray(spec.paths)) throw invalid("ink needs paths");
      for (const p of spec.paths) { const f = pts(p); geom.push(...f); lens.push(f.length / 2); }
      break;
    case "square": case "circle": case "freetext": geom = nums(spec.rect, 4); break;
    case "line": geom = [...pt(spec.from), ...pt(spec.to)]; break;
    case "polygon": case "polyline": geom = pts(spec.points); break;
    case "stamp":
      geom = nums(spec.rect, 4);
      if (spec.image !== undefined) {
        if (spec.name !== undefined) throw invalid("a stamp takes a name or an image, not both");
        kind = "image"; data = toBytes(spec.image);
        if (spec.fit !== undefined && spec.fit !== "contain" && spec.fit !== "fill") throw invalid('fit is "contain" or "fill"');
        flag = spec.fit === "fill";
      } else if (typeof spec.name === "string") label = spec.name;
      else throw invalid("a stamp needs a standard name or an image");
      break;
    case "caret": geom = nums(spec.rect, 4); flag = spec.paragraph === true; break;
    case "popup": geom = nums(spec.rect, 4); parent = id(spec.parent, "parent"); flag = spec.open === true; break;
    case "reply": parent = id(spec.replyTo, "replyTo"); flag = spec.group === true; break;
    case "attachment":
      kind = "attachment"; geom = pt(spec.at); data = toBytes(spec.file);
      if (typeof spec.fileName !== "string" || spec.fileName === "") throw invalid("attachment needs a fileName");
      label = spec.icon ?? "PushPin"; mime = spec.mime;
      if (typeof label !== "string" || (mime !== undefined && typeof mime !== "string")) throw invalid("icon and mime must be strings");
      break;
    default: throw invalid(`unknown annotation type ${JSON.stringify(type)}`);
  }
  let ends = [];
  if (spec.lineEnds !== undefined) {
    if (!Array.isArray(spec.lineEnds) || spec.lineEnds.length > 2) throw invalid("lineEnds is [start, end]");
    ends = spec.lineEnds.map((e) => { if (e === undefined) return 0; const i = LINE_ENDS.indexOf(e); if (i < 0) throw invalid(`unknown line ending ${JSON.stringify(e)}`); return i; });
  }
  const cloud = spec.cloud === undefined ? 0 : spec.cloud;
  if (cloud !== 0 && cloud !== 1 && cloud !== 2) throw invalid("cloud is 1 or 2");
  const callout = spec.callout === undefined ? [] : pts(spec.callout);
  if (callout.length !== 0 && type !== "freetext") throw invalid("callout is for freetext");
  const dash = spec.dash === undefined ? [] : spec.dash;
  if (!Array.isArray(dash)) throw invalid("dash must be an array of lengths");
  const str = (v, name) => { if (v !== undefined && typeof v !== "string") throw invalid(`${name} must be a string`); return v; };
  let date = spec.date;
  if (date instanceof Date) {
    if (Number.isNaN(date.getTime())) throw invalid("date is invalid");
    const z = (n, w = 2) => String(n).padStart(w, "0");
    date = `D:${z(date.getUTCFullYear(), 4)}${z(date.getUTCMonth() + 1)}${z(date.getUTCDate())}${z(date.getUTCHours())}${z(date.getUTCMinutes())}${z(date.getUTCSeconds())}Z`;
  } else str(date, "date");
  if (type === "freetext" && typeof spec.text !== "string") throw invalid("freetext needs text");
  return [
    kind, Float64Array.from(geom), Uint32Array.from(lens),
    color(spec.color, "color") ?? new Float64Array(0), color(spec.fill, "fill"),
    spec.opacity === undefined ? 1 : num(spec.opacity),
    spec.width === undefined ? 1 : num(spec.width),
    str(spec.author, "author"), str(spec.contents, "contents"), date,
    type === "attachment" ? spec.fileName : spec.text, spec.fontSize === undefined ? 12 : num(spec.fontSize),
    // After `content` and `update`.
    parent, data, label, mime, flag, Uint8Array.from(ends), cloud, Float64Array.from(callout), Float64Array.from(dash.map(num)),
  ];
}

/** `r.addAnnotation` with `spec`'s arguments, `content` and `update` in place; the new id. */
function addAnnotationCall(r, page, spec, content, update) {
  const a = annotationArgs(spec);
  const rest = a.splice(12);
  return call(() => r.addAnnotation(page, ...a, content, update, ...rest));
}

/**
 * Commands to draw on a page with `Pdf.draw` (#139). Coordinates are
 * displayed-page points: origin at the top left of the page as shown, y
 * down. Build a path with `moveTo`, `lineTo`, `curveTo`, `close` and
 * `rect`, then `fill`, `stroke`, `fillStroke` or `clip` it. State lasts
 * until the `restore` matching a `save`, and can't change while a path is
 * open. Every method returns the drawing, so calls chain.
 */
export class Drawing {
  #codes = []; #nums = []; #strs = []; #blobs = [];
  #op(code, ...nums) {
    for (const v of nums) if (typeof v !== "number" || !Number.isFinite(v)) throw invalid("drawing numbers must be finite");
    this.#codes.push(code); this.#nums.push(...nums); return this;
  }
  static #rule(r) {
    if (r === undefined || r === "nonzero") return 0;
    if (r === "evenodd") return 1;
    throw invalid('rule is "nonzero" or "evenodd"');
  }
  static #color(c) {
    if (typeof c === "number") c = [c];
    if (!Array.isArray(c) || ![1, 3, 4].includes(c.length)) throw invalid("a colour is gray, [r, g, b] or [c, m, y, k], components 0–1");
    return [c.length, ...c];
  }
  moveTo(x, y) { return this.#op(1, x, y); }
  lineTo(x, y) { return this.#op(2, x, y); }
  curveTo(x1, y1, x2, y2, x, y) { return this.#op(3, x1, y1, x2, y2, x, y); }
  close() { return this.#op(4); }
  /** A rectangle from its top-left corner. */
  rect(x, y, w, h) { return this.#op(5, x, y, w, h); }
  fill(rule) { return this.#op(6, Drawing.#rule(rule)); }
  stroke() { return this.#op(7); }
  fillStroke(rule) { return this.#op(8, Drawing.#rule(rule)); }
  clip(rule) { return this.#op(9, Drawing.#rule(rule)); }
  save() { return this.#op(10); }
  restore() { return this.#op(11); }
  /** Transform later drawing by `[a, b, c, d, e, f]`. */
  transform(m) {
    if (!Array.isArray(m) || m.length !== 6) throw invalid("a transform is [a, b, c, d, e, f]");
    return this.#op(12, ...m);
  }
  /** Gray (a number), `[r, g, b]` or `[c, m, y, k]`, components 0–1. */
  fillColor(c) { return this.#op(13, ...Drawing.#color(c)); }
  strokeColor(c) { return this.#op(14, ...Drawing.#color(c)); }
  lineWidth(w) { return this.#op(15, w); }
  /** "butt", "round" or "square". */
  lineCap(cap) {
    const i = ["butt", "round", "square"].indexOf(cap);
    if (i < 0) throw invalid('lineCap is "butt", "round" or "square"');
    return this.#op(16, i);
  }
  /** "miter", "round" or "bevel". */
  lineJoin(join) {
    const i = ["miter", "round", "bevel"].indexOf(join);
    if (i < 0) throw invalid('lineJoin is "miter", "round" or "bevel"');
    return this.#op(17, i);
  }
  miterLimit(m) { return this.#op(18, m); }
  /** Dash lengths (`[]` for solid) and the phase to start at. */
  dash(lengths, phase = 0) {
    if (!Array.isArray(lengths)) throw invalid("dash lengths are an array of numbers");
    return this.#op(19, lengths.length, ...lengths, phase);
  }
  /** Fill and stroke opacity, 0–1; `stroke` defaults to `fill`. */
  opacity(fill, stroke = fill) { return this.#op(20, fill, stroke); }
  /** A PDF blend mode: "Normal", "Multiply", "Screen", … */
  blendMode(mode) {
    if (typeof mode !== "string") throw invalid("blendMode takes a blend mode name");
    this.#strs.push(mode); return this.#op(21);
  }
  /**
   * A JPEG or PNG image in `rect` (`[x0, y0, x1, y1]`), upright.
   * `opts.fit`: "contain" (default) or "fill".
   */
  image(image, rect, opts = {}) {
    const bytes = image instanceof Uint8Array ? image : image instanceof ArrayBuffer ? new Uint8Array(image) : null;
    if (!bytes) throw invalid("image must be a Uint8Array or ArrayBuffer");
    if (!Array.isArray(rect) || rect.length !== 4) throw invalid("rect is [x0, y0, x1, y1]");
    const fit = opts?.fit ?? "contain";
    if (fit !== "contain" && fit !== "fill") throw invalid('fit is "contain" or "fill"');
    this.#op(22, bytes.length, ...rect, fit === "fill" ? 1 : 0);
    this.#blobs.push(bytes); return this;
  }
  /**
   * One line of `text` with its baseline starting at (`x`, `y`), in the
   * fill colour. `opts.font`: a handle from `Pdf.addFont` or a standard font
   * name (default "Helvetica"); `opts.size` (12). `opts.hidden`
   * (`{ width }`): invisible text stretched to `width` points.
   */
  text(x, y, text, opts = {}) {
    if (typeof text !== "string") throw invalid("text must be a string");
    const f = opts?.font ?? "Helvetica", size = opts?.size ?? 12;
    let id = -1;
    if (f !== null && typeof f === "object" && Number.isInteger(f.font)) id = f.font;
    else if (typeof f !== "string") throw invalid("font must be a standard font name or a handle from addFont");
    const hidden = opts?.hidden;
    if (hidden === undefined) this.#op(23, x, y, size, id);
    else {
      if (hidden === null || typeof hidden !== "object") throw invalid("hidden takes { width }");
      this.#op(24, x, y, size, id, hidden.width);
    }
    this.#strs.push(text);
    if (id < 0) this.#strs.push(f);
    return this;
  }
  /** @internal */
  encoded() {
    const total = this.#blobs.reduce((n, b) => n + b.length, 0);
    const blob = new Uint8Array(total);
    let at = 0;
    for (const b of this.#blobs) { blob.set(b, at); at += b.length; }
    return [Uint8Array.from(this.#codes), Float64Array.from(this.#nums), this.#strs.slice(), blob];
  }
}

/** A `SaveReport` from the engine's eight counts, in field order (D212). */
function saveReport([imagesConsidered, imagesJpeg, imagesPalette, imagesLossless, imagesBilevel, fontsEmbedded, fontsSubset, streamsTrimmed]) {
  return { imagesConsidered, imagesJpeg, imagesPalette, imagesLossless, imagesBilevel, fontsEmbedded, fontsSubset, streamsTrimmed };
}

export class Pdf {
  static {
    takeMissing = (pdf, clear) => pdf.#live().takeMissingGlyphs(clear);
    partialPdf = {
      guard, call, invalid, checkKeys, openArgs,
      raw: (pdf) => pdf.#live(),
      /** A Pdf over a document of `size` bytes, none of which has arrived. */
      open(size, strict, limits, password, decodeLimits) {
        const pdf = new Pdf(call(() => RawPdf.openPartial(size, strict, limits, password)), TOKEN);
        pdf.#open = scratchOptions(strict, decodeLimits);
        return pdf;
      },
      /** Once it has every byte, make `pdf` an ordinary one. */
      finish(pdf, format) {
        const r = pdf.#live();
        // What renders lacked stays for `loadMissingFonts`.
        for (const entry of r.takeMissingGlyphs(false)) pdf.#missing.add(entry);
        call(() => r.finishPartial(format));
      },
    };
  }

  #raw;
  /** Engine entries for what renders had no substitute font for, until the fonts change. */
  #missing = new Set();
  /** `fontsStamp` at the last render: what was lacked with other fonts says nothing now. */
  #fontsStamp = fontsStamp;
  /** Slots a loader had nothing for. */
  #triedSlots = new Set();
  /** Renders so far: a `renderPageView` result is valid while unchanged. */
  #renders = 0;
  /** `strict` and `limits` as opened, for `extractImage`'s scratch document. */
  #open;
  /** Whether undo is on, and whether a group of edits is open. */
  #recording = false;
  #grouped = false;
  constructor(raw, token) {
    if (token !== TOKEN) throw new TypeError("use Pdf.open or Pdf.merge");
    this.#raw = raw;
  }

  #live() {
    guard();
    if (!this.#raw) throw new QuireError("freed", "this Pdf has been freed");
    return this.#raw;
  }

  /**
   * Open a PDF, a comic book archive (CBZ, CBT) or an image. The bytes are
   * copied; the caller's buffer is untouched.
   */
  static open(data, opts) {
    guard();
    const bytes = toBytes(data);
    const [strict, limits, password, format] = openArgs(opts);
    const pdf = new Pdf(call(() => RawPdf.open(bytes, strict, limits, password, format)), TOKEN);
    pdf.#open = scratchOptions(strict, opts?.limits);
    return pdf;
  }

  /**
   * Merge inputs into a new Pdf; inputs are left untouched. With
   * `{ bookmarks: true }`, each input gets a top-level outline item (its
   * `title`, else its metadata title, else "Document N") pointing at its
   * first page, with its own outline nested under it (D58). With
   * `{ dropStructureTree: true }`, the output has no tagging (structure
   * tree), as if the inputs were untagged: faster, and smaller on tagged
   * files (D190).
   */
  static merge(inputs, opts) {
    guard();
    if (!Array.isArray(inputs) || inputs.length === 0) throw invalid("merge needs a non-empty array of inputs");
    checkKeys(opts, ["bookmarks", "dropStructureTree"], "merge option");
    const bookmarks = opts?.bookmarks ?? false;
    if (typeof bookmarks !== "boolean") throw invalid("bookmarks must be a boolean");
    const dropStructureTree = opts?.dropStructureTree ?? false;
    if (typeof dropStructureTree !== "boolean") throw invalid("dropStructureTree must be a boolean");
    const m = new RawMerge();
    try {
      for (const input of inputs) {
        let pdf = input, pages, title;
        if (!(input instanceof Pdf)) {
          checkKeys(input, ["pdf", "pages", "title"], "merge input");
          pdf = input?.pdf;
          pages = input.pages;
          title = input.title;
          if (!(pdf instanceof Pdf)) throw invalid("merge input must be a Pdf or { pdf, pages?, title? }");
          if (title !== undefined && typeof title !== "string") throw invalid("title must be a string");
        }
        const [spec, list] = pagesArgs(pages);
        const raw = pdf.#live();
        call(() => m.add(raw, spec, list, title));
      }
      return new Pdf(call(() => m.run(bookmarks, dropStructureTree)), TOKEN);
    } finally {
      m.free();
    }
  }

  /** One page per image (JPEG or PNG), in order (D27). */
  /**
   * Lay pages of `pdf` onto sheets, `cols` × `rows` per sheet (D121):
   * `{ cols = 2, rows = 1, width?, height?, margin = 0, gap = 0, pages? }`.
   * Without `width`/`height` each cell is the first page's size. Returns a
   * new Pdf; `pdf` is unchanged. Annotations, form fields and tagging
   * aren't carried; outline entries and links lead to the sheet.
   */
  static impose(pdf, opts) {
    guard();
    if (!(pdf instanceof Pdf)) throw invalid("impose needs a Pdf");
    checkKeys(opts, ["cols", "rows", "width", "height", "margin", "gap", "pages"], "impose option");
    const { cols = 2, rows = 1, width, height, margin = 0, gap = 0, pages } = opts ?? {};
    for (const [k, v] of [["cols", cols], ["rows", rows]]) {
      if (!Number.isInteger(v) || v < 1 || v > 16) throw invalid(`${k} must be an integer 1-16`);
    }
    if ((width === undefined) !== (height === undefined)) throw invalid("give both width and height, or neither");
    for (const v of [width, height, margin, gap]) {
      if (v !== undefined && (typeof v !== "number" || !Number.isFinite(v))) throw invalid("width, height, margin and gap must be finite numbers");
    }
    const [spec, list] = pagesArgs(pages);
    const src = pdf.#live();
    return new Pdf(call(() => RawPdf.impose(src, spec, list, cols, rows, width, height, margin, gap)), TOKEN);
  }

  /**
   * Pages of `pdf` drawn into a new document as plain drawing commands
   * (#139, D152): `{ pages?, annotations = true, rasterDpi = 150 }`. Each
   * page is upright at its displayed size; text becomes glyph shapes, images
   * are re-encoded losslessly, and shadings and soft masks become images at
   * `rasterDpi`. Fonts, annotations, forms, links and the outline aren't
   * carried. Returns a new Pdf; `pdf` is unchanged.
   */
  static pagesToPdf(pdf, opts) {
    guard();
    if (!(pdf instanceof Pdf)) throw invalid("pagesToPdf needs a Pdf");
    checkKeys(opts, ["pages", "annotations", "rasterDpi", "layers"], "pagesToPdf option");
    const { pages, annotations = true, rasterDpi = 150, layers } = opts ?? {};
    const [spec, list] = pagesArgs(pages);
    const [ann, dpi] = vectorArgs(annotations, rasterDpi);
    const pairs = layers === undefined ? [] : layerPairs(layers);
    const src = pdf.#live();
    pdf.#syncFonts(src);
    const choices = chooseLayers(new LayerReader(pdf), pairs);
    return new Pdf(withLayers(choices, () => RawPdf.pagesToPdf(src, spec, list, ann, dpi)), TOKEN);
  }

  /**
   * A new, empty document (#139). Add pages with `insertBlankPage`, then
   * draw on them with `draw` or `drawText`.
   */
  static create() {
    guard();
    return new Pdf(RawPdf.create(), TOKEN);
  }

  static fromImages(images, opts) {
    guard();
    const [data, lengths, pw, ph, margin, dpi, strict, limits] = imagesArgs(images, opts);
    return new Pdf(call(() => RawPdf.fromImages(data, lengths, pw, ph, margin, dpi, strict, limits)), TOKEN);
  }

  /**
   * Document metadata (D54): `{ title, author, subject, keywords, creator,
   * producer, creationDate, modDate }`, absent fields left out. Dates are
   * ISO 8601 strings.
   */
  get metadata() { const r = this.#live(); return JSON.parse(call(() => r.metadataJson())); }

  /**
   * Replace the metadata: fields given are set, fields left out (or
   * `undefined`/`null`) are removed. To change one field, spread the
   * current value: `pdf.metadata = { ...pdf.metadata, title: "New" }`.
   */
  set metadata(m) {
    const r = this.#live();
    if (m === null || typeof m !== "object" || Array.isArray(m)) throw invalid("metadata must be an object");
    const keys = ["title", "author", "subject", "keywords", "creator", "producer", "creationDate", "modDate"];
    for (const k of Object.keys(m)) if (!keys.includes(k)) throw invalid(`unknown metadata field: ${k}`);
    const vals = keys.map((k) => {
      const v = m[k];
      if (v === undefined || v === null) return undefined;
      if (v instanceof Date) {
        if (Number.isNaN(v.getTime())) throw invalid(`${k} is an invalid Date`);
        return v.toISOString();
      }
      if (typeof v !== "string") throw invalid(`${k} must be a string`);
      return v;
    });
    call(() => r.setMetadata(...vals));
  }

  /**
   * The outline (bookmarks, D60) as a tree of `{ id, title, open, bold,
   * italic, color?, children }` items, each with `page` (0-based) and
   * `view`, `uri`, `other: true` (a target Quire keeps but does not
   * model), or none of these.
   */
  get outline() { const r = this.#live(); return JSON.parse(call(() => r.outlineJson())); }

  /**
   * Replace the outline with a tree shaped like the one `outline` returns;
   * `[]` removes it. Insert, delete, move and retitle by editing that tree.
   * Keep `id` on items read from this document so they keep what Quire
   * does not model; leave it out on new items. `view` defaults to
   * `{ type: "Fit" }`.
   */
  set outline(items) {
    const r = this.#live();
    const a = { titles: [], levels: [], ids: [], flags: [], colors: [], kinds: [], pages: [], views: [], nums: [], uris: [] };
    const itemKeys = ["id", "title", "page", "view", "uri", "other", "open", "bold", "italic", "color", "children"];
    const num = optNum;
    // Depth-first with an explicit stack (deep trees must not overflow JS).
    if (!Array.isArray(items)) throw invalid("outline must be an array");
    const stack = items.map((it) => [it, 0]).reverse();
    while (stack.length) {
      const [it, level] = stack.pop();
      if (it === null || typeof it !== "object" || Array.isArray(it)) throw invalid("outline items must be objects");
      for (const k of Object.keys(it)) if (!itemKeys.includes(k)) throw invalid(`unknown outline item field: ${k}`);
      if (typeof it.title !== "string") throw invalid("outline item title must be a string");
      const targets = ["page", "uri", "other"].filter((k) => it[k] !== undefined && it[k] !== null && it[k] !== false);
      if (targets.length > 1) throw invalid("an outline item has at most one of page, uri and other");
      a.titles.push(it.title);
      a.levels.push(level);
      if (it.id === undefined || it.id === null) a.ids.push(NaN);
      else if (Number.isInteger(it.id) && it.id > 0) a.ids.push(it.id);
      else throw invalid("outline item id must be a positive integer");
      let flags = 0;
      for (const [k, bit] of [["open", 1], ["bold", 2], ["italic", 4]]) {
        if (it[k] === undefined || it[k] === null) continue;
        if (typeof it[k] !== "boolean") throw invalid(`outline item ${k} must be a boolean`);
        if (it[k]) flags |= bit;
      }
      if (it.color !== undefined && it.color !== null) {
        if (!Array.isArray(it.color) || it.color.length !== 3) throw invalid("outline item color must be [r, g, b]");
        for (const c of it.color) a.colors.push(num(c, "color component"));
        if (a.colors.slice(-3).some(Number.isNaN)) throw invalid("outline item color must be [r, g, b]");
        flags |= 8;
      } else a.colors.push(0, 0, 0);
      a.flags.push(flags);
      let kind = 0, page = 0, view = 0, nums = [NaN, NaN, NaN, NaN], uri = "";
      if (targets[0] === "page") {
        if (!Number.isInteger(it.page) || it.page < 0) throw invalid("outline item page must be a 0-based page index");
        kind = 1; page = it.page;
        [view, nums] = viewArgs(it.view, "outline item view");
      } else if (it.view !== undefined && it.view !== null) {
        throw invalid("outline item view needs page");
      } else if (targets[0] === "uri") {
        if (typeof it.uri !== "string") throw invalid("outline item uri must be a string");
        kind = 2; uri = it.uri;
      } else if (targets[0] === "other") {
        if (it.other !== true) throw invalid("outline item other must be true");
        kind = 3;
      }
      a.kinds.push(kind); a.pages.push(page); a.views.push(view); a.nums.push(...nums); a.uris.push(uri);
      const kids = it.children ?? [];
      if (!Array.isArray(kids)) throw invalid("outline item children must be an array");
      for (let i = kids.length - 1; i >= 0; i--) stack.push([kids[i], level + 1]);
    }
    call(() => r.setOutline(a.titles, Uint32Array.from(a.levels), Float64Array.from(a.ids), Uint8Array.from(a.flags),
      Float64Array.from(a.colors), Uint8Array.from(a.kinds), Uint32Array.from(a.pages), Uint8Array.from(a.views),
      Float64Array.from(a.nums), a.uris));
  }

  /**
   * The links of page `page` (0-based, #130), in annotation order: `{ id?,
   * rect, … }` with `rect` `[x0, y0, x1, y1]` in PDF points (default user
   * space, as `addAnnotation` takes them) and the target fields of
   * `outline` items: `page` and `view`, `uri`, `other: true`, or none.
   * Named destinations are resolved to their page.
   */
  links(page) {
    const r = this.#live();
    if (!Number.isInteger(page) || page < 0) throw invalid("page must be a non-negative integer");
    return JSON.parse(call(() => r.linksJson(page)));
  }

  /**
   * Add a borderless link over `spec.rect` on page `page`, to `spec.uri` or
   * to page `spec.page` (0-based) shown as `spec.view` (default
   * `{ type: "Fit" }`). Returns the new link's `id`.
   */
  addLink(page, spec) {
    const r = this.#live();
    if (!Number.isInteger(page) || page < 0) throw invalid("page must be a non-negative integer");
    if (spec === null || typeof spec !== "object") throw invalid("link spec must be an object");
    checkKeys(spec, ["rect", "page", "view", "uri"], "link spec");
    if (!Array.isArray(spec.rect) || spec.rect.length !== 4 || !spec.rect.every((v) => typeof v === "number" && Number.isFinite(v))) {
      throw invalid("rect must be [x0, y0, x1, y1] of finite numbers");
    }
    const rect = Float64Array.from(spec.rect);
    if ((spec.uri === undefined) === (spec.page === undefined)) throw invalid("a link has exactly one of page and uri");
    if (spec.uri !== undefined) {
      if (typeof spec.uri !== "string") throw invalid("uri must be a string");
      if (spec.view !== undefined) throw invalid("view needs page");
      return call(() => r.addLink(page, rect, 0, 0, new Float64Array(4), spec.uri));
    }
    if (!Number.isInteger(spec.page) || spec.page < 0) throw invalid("link page must be a 0-based page index");
    const [view, nums] = viewArgs(spec.view, "link view");
    return call(() => r.addLink(page, rect, spec.page, view, Float64Array.from(nums), undefined));
  }

  /** Delete the link `id` (from `links`) from page `page`. */
  deleteLink(page, id) {
    const r = this.#live();
    if (!Number.isInteger(page) || page < 0) throw invalid("page must be a non-negative integer");
    if (!Number.isInteger(id) || id <= 0 || id > 0xffffffff) throw invalid("link id must be a positive integer");
    call(() => r.deleteLink(page, id));
  }

  /**
   * The named destination `name` as `{ page, view }`, or `null` when the
   * document has no such name or it leads to no page here.
   */
  destination(name) {
    const r = this.#live();
    if (typeof name !== "string") throw invalid("destination name must be a string");
    const j = call(() => r.destinationJson(name));
    return j === undefined ? null : JSON.parse(j);
  }

  /**
   * Page label ranges (#131), by first page: `{ page, style?, prefix?,
   * start }`. `page` is 0-based; `style` is "D" (1, 2), "R" (I, II), "r"
   * (i, ii), "A" (A … Z, AA) or "a", or absent for the prefix alone;
   * `start` is the number of the range's first page. `[]` when the
   * document has none.
   */
  get pageLabels() { const r = this.#live(); return JSON.parse(call(() => r.pageLabelsJson())); }

  /**
   * The label of page `page` (0-based): "iv", "A-3", … Without page labels
   * it is the page number ("1" for page 0). Pages before the first range
   * have an empty label.
   */
  pageLabel(page) {
    const r = this.#live();
    if (!Number.isInteger(page) || page < 0) throw invalid("page must be a non-negative integer");
    return call(() => r.pageLabel(page));
  }

  /**
   * Replace the page labels with `ranges`, shaped like `pageLabels`
   * (`start` defaults to 1); `[]` removes them. The first range starts at
   * page 0 and the pages increase.
   */
  setPageLabels(ranges) {
    const r = this.#live();
    if (!Array.isArray(ranges)) throw invalid("page label ranges must be an array");
    const pages = [], styles = [], prefixes = [], starts = [];
    for (const g of ranges) {
      if (g === null || typeof g !== "object") throw invalid("page label ranges must be objects");
      checkKeys(g, ["page", "style", "prefix", "start"], "page label range");
      if (!Number.isInteger(g.page) || g.page < 0 || g.page > 0xffffffff) throw invalid("page label range page must be a 0-based page index");
      if (g.style !== undefined && !["D", "R", "r", "A", "a"].includes(g.style)) throw invalid('page label style must be "D", "R", "r", "A" or "a"');
      if (g.prefix !== undefined && typeof g.prefix !== "string") throw invalid("page label prefix must be a string");
      const start = g.start ?? 1;
      if (!Number.isInteger(start) || start < 1 || start > 0xffffffff) throw invalid("page label start must be a positive integer");
      pages.push(g.page); styles.push(g.style ?? ""); prefixes.push(g.prefix ?? ""); starts.push(start);
    }
    call(() => r.setPageLabels(Uint32Array.from(pages), styles, prefixes, Uint32Array.from(starts)));
  }

  /**
   * Attached files (#132): `{ kind, name, fileName, … }` where `kind` is
   * "embedded" (the document's embedded files, by `name`), "annotation" (a
   * file attachment annotation: `page`, `id`) or "associated" (listed only
   * in the catalog's `/AF`: `id`). Also `description`, `mime`, `size`,
   * `created`, `modified` (ISO 8601), `relationship` when the file has
   * them, and `embedded` (false for a reference to an outside file).
   */
  get attachments() { const r = this.#live(); return JSON.parse(call(() => r.attachmentsJson())); }

  /**
   * An attachment's bytes: pass its `name` for an embedded file, or the
   * entry from `attachments` (`{ page, id }` or `{ id }`).
   */
  attachment(ref) {
    const r = this.#live();
    if (typeof ref === "string") return call(() => r.attachmentData(ref, 0, 0));
    if (ref === null || typeof ref !== "object") throw invalid("attachment takes a name or an entry from attachments");
    if (ref.kind === "embedded" && typeof ref.name === "string") return call(() => r.attachmentData(ref.name, 0, 0));
    if (!Number.isInteger(ref.id) || ref.id <= 0 || ref.id > 0xffffffff) throw invalid("attachment id must be a positive integer");
    if (ref.page === undefined) return call(() => r.attachmentData(undefined, 0xffffffff, ref.id));
    if (!Number.isInteger(ref.page) || ref.page < 0 || ref.page >= 0xffffffff) throw invalid("attachment page must be a 0-based page index");
    return call(() => r.attachmentData(undefined, ref.page, ref.id));
  }

  /**
   * Embed `data` (Uint8Array or ArrayBuffer) as the file `name`, replacing
   * an embedded file of that name. `opts`: `description`, `mime`
   * ("text/csv"), `modified` (Date or ISO 8601 string), and `relationship`
   * ("Source", "Data", "Alternative", "Supplement", "Unspecified"), which
   * also lists the file in the catalog's `/AF` as PDF/A-3 asks.
   */
  addAttachment(name, data, opts = {}) {
    const r = this.#live();
    if (typeof name !== "string" || name === "") throw invalid("attachment name must be a non-empty string");
    checkKeys(opts, ["description", "mime", "modified", "relationship"], "attachment option");
    const str = (k) => { const v = opts?.[k]; if (v !== undefined && typeof v !== "string") throw invalid(`${k} must be a string`); return v; };
    let modified = opts?.modified;
    if (modified instanceof Date) {
      if (Number.isNaN(modified.getTime())) throw invalid("modified is an invalid Date");
      modified = modified.toISOString();
    } else str("modified");
    if (opts?.mime !== undefined && !/^[\x21-\x7e]+\/[\x21-\x7e]+$/.test(String(opts.mime))) throw invalid('mime must look like "type/subtype"');
    if (opts?.relationship !== undefined && !/^[A-Za-z]+$/.test(String(opts.relationship))) throw invalid("relationship must be a name such as \"Source\"");
    call(() => r.addAttachment(name, toBytes(data), str("description"), str("mime"), modified, str("relationship")));
  }

  /** Remove the embedded file `name` (and its `/AF` entry). */
  removeAttachment(name) {
    const r = this.#live();
    if (typeof name !== "string") throw invalid("attachment name must be a string");
    call(() => r.removeAttachment(name));
  }

  /** Interactive form fields (D28). */
  get fields() { const r = this.#live(); return JSON.parse(call(() => r.fieldsJson())); }

  /**
   * Set one form field: a string (text, combo, radio option or one list
   * option), a boolean (check box; `false` clears a radio group), or an
   * array of strings (list box / combo choices).
   */
  setField(name, value) {
    const r = this.#live();
    if (typeof name !== "string") throw invalid("field name must be a string");
    if (typeof value === "string") call(() => r.setField(name, value, undefined, undefined));
    else if (typeof value === "boolean") call(() => r.setField(name, undefined, value, undefined));
    else if (Array.isArray(value) && value.every((v) => typeof v === "string")) call(() => r.setField(name, undefined, undefined, value));
    else throw invalid("field value must be a string, a boolean or an array of strings");
  }

  /** Set several fields: `{ name: value, … }` (see `setField`). */
  fill(values) {
    if (values === null || typeof values !== "object" || Array.isArray(values)) throw invalid("fill takes { name: value }");
    const entries = Object.entries(values);
    this.#oneStep(() => { for (const [k, v] of entries) this.setField(k, v); });
  }

  /**
   * Add a form field on page `page` (0-based) with generated appearances
   * (#137). `spec.type`: "text", "checkbox", "radio", "combo", "list",
   * "button" or "signature"; `spec.name` (no "."); `spec.rect`
   * (`[x0, y0, x1, y1]`, displayed-page coordinates as for `redact`), or
   * for a radio group `spec.options` as `[{ value, rect }, …]`. Optional:
   * `value` (text, combo value, selected radio option), `checked`,
   * `options` (choice strings), `selected` (list options), `caption`
   * (button), `multiline`, `password`, `maxLength`, `comb`, `editable`,
   * `multiSelect`, `fontSize` (0 = auto), `color`, `borderColor` (null for
   * none), `backgroundColor`, `borderWidth`, `align`, `readOnly`,
   * `required`, `tooltip`.
   */
  addField(page, spec) {
    const r = this.#live();
    if (!Number.isInteger(page) || page < 0) throw invalid("page must be a non-negative integer");
    if (spec === null || typeof spec !== "object") throw invalid("addField takes a field spec object");
    const type = spec.type;
    const types = ["text", "checkbox", "radio", "combo", "list", "button", "signature"];
    if (!types.includes(type)) throw invalid(`type is one of ${types.map((t) => `"${t}"`).join(", ")}`);
    if (typeof spec.name !== "string") throw invalid("name must be a string");
    const isRect = (v) => Array.isArray(v) && v.length === 4 && v.every((x) => typeof x === "number" && Number.isFinite(x));
    const isRgb = (v) => Array.isArray(v) && v.length === 3 && v.every((x) => typeof x === "number" && Number.isFinite(x));
    const strs = (k) => {
      const v = spec[k] ?? [];
      if (!Array.isArray(v) || !v.every((x) => typeof x === "string")) throw invalid(`${k} must be an array of strings`);
      return v;
    };
    const optStr = (k) => {
      const v = spec[k];
      if (v !== undefined && v !== null && typeof v !== "string") throw invalid(`${k} must be a string`);
      return v ?? undefined;
    };
    let rects, options = [], value;
    if (type === "radio") {
      const o = spec.options;
      if (!Array.isArray(o) || o.length === 0 || !o.every((x) => x && typeof x.value === "string" && isRect(x.rect))) throw invalid("radio options are [{ value, rect }, …]");
      rects = o.flatMap((x) => x.rect);
      options = o.map((x) => x.value);
      value = optStr("value");
    } else {
      if (!isRect(spec.rect)) throw invalid("rect is [x0, y0, x1, y1]");
      rects = spec.rect;
      if (type === "combo" || type === "list") options = strs("options");
      value = type === "button" ? optStr("caption") : optStr("value");
    }
    const colour = (k, dflt) => {
      const v = spec[k] === undefined ? dflt : spec[k];
      if (v === null) return [NaN, NaN, NaN];
      if (!isRgb(v)) throw invalid(`${k} is [r, g, b] (0–1)${k === "color" ? "" : " or null"}`);
      return v;
    };
    const colors = [...colour("color", [0, 0, 0]), ...colour("borderColor", [0.5, 0.5, 0.5]), ...colour("backgroundColor", null)];
    const num = (k, dflt) => {
      const v = spec[k] ?? dflt;
      if (typeof v !== "number" || !Number.isFinite(v)) throw invalid(`${k} must be a number`);
      return v;
    };
    const fontSize = num("fontSize", 0), borderWidth = num("borderWidth", 1);
    const align = spec.align ?? "left";
    if (!["left", "center", "right"].includes(align)) throw invalid('align is "left", "center" or "right"');
    const bits = [["readOnly", 1], ["required", 2], ["multiline", 4], ["password", 8], ["comb", 16], ["checked", 32], ["editable", 64], ["multiSelect", 128]];
    let flags = 0;
    for (const [k, b] of bits) {
      const v = spec[k];
      if (v !== undefined && typeof v !== "boolean") throw invalid(`${k} must be a boolean`);
      if (v) flags |= b;
    }
    const maxLength = spec.maxLength;
    if (maxLength !== undefined && !(Number.isInteger(maxLength) && maxLength > 0 && maxLength < 2 ** 32)) throw invalid("maxLength must be a positive integer");
    const selected = type === "list" ? strs("selected") : [];
    const tooltip = optStr("tooltip");
    call(() => r.addField(page, type, spec.name, Float64Array.from(rects), fontSize, borderWidth, Float64Array.from(colors), align, flags, maxLength, value, options, selected, tooltip));
  }

  /**
   * Reset form fields to their default values (`/DV`, else empty or off)
   * with new appearances: the fields named in `names`, or all. Returns how
   * many were reset.
   */
  resetFields(names) {
    const r = this.#live();
    if (names !== undefined && !(Array.isArray(names) && names.every((n) => typeof n === "string"))) throw invalid("names must be an array of strings");
    return call(() => r.resetFields(names));
  }

  /**
   * The form's calculation order (`/CO`) as field names. Quire runs no
   * JavaScript; viewers recalculate in this order.
   */
  get calculationOrder() { const r = this.#live(); return call(() => r.calculationOrder()); }

  /**
   * Flatten form fields into the page content (D31): every widget, or only
   * the fields named in `opts.fields`. Returns `{ drawn, removed }`.
   */
  flatten(opts = {}) {
    const r = this.#live();
    if (opts === null || typeof opts !== "object") throw invalid("flatten takes { fields?, annotations? }");
    const names = opts.fields;
    if (names !== undefined && !(Array.isArray(names) && names.every((n) => typeof n === "string"))) throw invalid("fields must be an array of strings");
    const a = opts.annotations ?? false;
    let mode = 0, subtypes = [];
    if (a === true) mode = 1;
    else if (Array.isArray(a) && a.every((n) => typeof n === "string")) { mode = 2; subtypes = a; }
    else if (a !== false) throw invalid("annotations must be a boolean or an array of subtype names");
    return JSON.parse(call(() => r.flatten(names, mode, subtypes)));
  }

  /**
   * Place an image (JPEG, PNG, BMP, GIF, TIFF, or WebP with the codecs module) on page `page` (0-based) in `rect`
   * (`[x0, y0, x1, y1]`, displayed-page coordinates as for `redact`), upright
   * as the page is shown (D53). `opts.fit`: "contain" (default) or "fill";
   * `opts.mode`: "content" (default, drawn into the page) or "annotation"
   * (a /Stamp annotation); `opts.opacity`: 0–1, default 1.
   */
  placeImage(page, image, rect, opts = {}) {
    const r = this.#live();
    if (!Number.isInteger(page) || page < 0) throw invalid("page must be a non-negative integer");
    const bytes = image instanceof Uint8Array ? image : image instanceof ArrayBuffer ? new Uint8Array(image) : null;
    if (!bytes) throw invalid("image must be a Uint8Array or ArrayBuffer");
    if (!Array.isArray(rect) || rect.length !== 4 || !rect.every((v) => typeof v === "number" && Number.isFinite(v))) throw invalid("rect is [x0, y0, x1, y1]");
    if (opts === null || typeof opts !== "object") throw invalid("placeImage takes { fit?, mode?, opacity? }");
    const fit = opts.fit ?? "contain", mode = opts.mode ?? "content", opacity = opts.opacity ?? 1;
    if (fit !== "contain" && fit !== "fill") throw invalid('fit is "contain" or "fill"');
    if (mode !== "content" && mode !== "annotation") throw invalid('mode is "content" or "annotation"');
    if (typeof opacity !== "number" || !(opacity >= 0 && opacity <= 1)) throw invalid("opacity must be between 0 and 1");
    call(() => r.placeImage(page, bytes, Float64Array.from(rect), fit, mode, opacity));
  }

  /**
   * Embed a TrueType font (`.ttf`, TrueType-flavoured `.otf`, or member
   * `opts.index` of a `.ttc`) for `drawText` (#138). Returns a handle for
   * this `Pdf`. Only the glyphs drawn are saved.
   */
  addFont(font, opts = {}) {
    const r = this.#live();
    const bytes = font instanceof Uint8Array ? font : font instanceof ArrayBuffer ? new Uint8Array(font) : null;
    if (!bytes) throw invalid("font must be a Uint8Array or ArrayBuffer");
    if (opts === null || typeof opts !== "object") throw invalid("addFont takes { index? }");
    const index = opts.index ?? 0;
    if (!Number.isInteger(index) || index < 0) throw invalid("index must be a non-negative integer");
    return { font: call(() => r.addFont(bytes, index)) };
  }

  /**
   * Write `text` on page `page` (0-based) in `rect` (`[x0, y0, x1, y1]`,
   * displayed-page coordinates as for `redact`), upright as the page is
   * shown, wrapped to the rect's width from its top (#138). `opts.font`: a
   * handle from `addFont`, or a standard font name (default "Helvetica");
   * `size` (12), `color` ([0, 0, 0]), `align` ("left", "center", "right"),
   * `lineHeight` (1.2 × size), `opacity` (1). Returns
   * `{ lines, fits, missing }`.
   */
  drawText(page, text, rect, opts = {}) {
    const r = this.#live();
    if (!Number.isInteger(page) || page < 0) throw invalid("page must be a non-negative integer");
    if (typeof text !== "string") throw invalid("text must be a string");
    if (!Array.isArray(rect) || rect.length !== 4 || !rect.every((v) => typeof v === "number" && Number.isFinite(v))) throw invalid("rect is [x0, y0, x1, y1]");
    if (opts === null || typeof opts !== "object") throw invalid("drawText takes { font?, size?, color?, align?, lineHeight?, opacity? }");
    const f = opts.font ?? "Helvetica";
    let id, standard = "";
    if (typeof f === "string") standard = f;
    else if (f !== null && typeof f === "object" && Number.isInteger(f.font)) id = f.font;
    else throw invalid("font must be a standard font name or a handle from addFont");
    const size = opts.size ?? 12, color = opts.color ?? [0, 0, 0], align = opts.align ?? "left";
    const lineHeight = opts.lineHeight ?? 1.2, opacity = opts.opacity ?? 1;
    for (const [k, v] of [["size", size], ["lineHeight", lineHeight], ["opacity", opacity]]) {
      if (typeof v !== "number" || !Number.isFinite(v)) throw invalid(`${k} must be a number`);
    }
    if (!Array.isArray(color) || color.length !== 3 || !color.every((v) => typeof v === "number")) throw invalid("color is [r, g, b]");
    if (typeof align !== "string") throw invalid('align is "left", "center" or "right"');
    return JSON.parse(call(() => r.drawText(page, text, Float64Array.from(rect), id, standard, size, Float64Array.from(color), align, lineHeight, opacity)));
  }

  /**
   * Draw `drawing` (a `Drawing`) on page `page` (0-based) (#139).
   * `opts.mode`: "append" (default, on top of the content), "behind" (under
   * it) or "replace" (instead of it). Returns `{ missing }`: characters
   * drawn that their font has no glyph for.
   */
  draw(page, drawing, opts = {}) {
    const r = this.#live();
    if (!Number.isInteger(page) || page < 0) throw invalid("page must be a non-negative integer");
    if (!(drawing instanceof Drawing)) throw invalid("drawing must be a Drawing");
    if (opts === null || typeof opts !== "object") throw invalid("draw takes { mode? }");
    const mode = opts.mode ?? "append";
    if (!["append", "behind", "replace"].includes(mode)) throw invalid('mode is "append", "behind" or "replace"');
    const [codes, nums, strs, blob] = drawing.encoded();
    return JSON.parse(call(() => r.draw(page, codes, nums, strs, blob, mode)));
  }

  /**
   * Redact page `page` (0-based) under `rects`, each `[x0, y0, x1, y1]` in
   * displayed-page coordinates (D52): text, image pixels, line art, forms,
   * annotations and widgets under them are removed and a box is drawn over
   * each. `opts.fill` is the box colour `[r, g, b]` (default black), or
   * `null` for no boxes.
   */
  redact(page, rects, opts = {}) {
    const r = this.#live();
    if (!Number.isInteger(page) || page < 0) throw invalid("page must be a non-negative integer");
    if (!Array.isArray(rects)) throw invalid("rects must be an array of [x0, y0, x1, y1]");
    if (opts === null || typeof opts !== "object") throw invalid("redact takes { fill? }");
    const num = (v) => { if (typeof v !== "number" || !Number.isFinite(v)) throw invalid("redaction numbers must be finite"); return v; };
    const flat = rects.flatMap((q) => {
      if (!Array.isArray(q) || q.length !== 4) throw invalid("each rect is [x0, y0, x1, y1]");
      return q.map(num);
    });
    let fill = [0, 0, 0];
    if (opts.fill === null) fill = [];
    else if (opts.fill !== undefined) {
      if (!Array.isArray(opts.fill) || opts.fill.length !== 3) throw invalid("fill must be [r, g, b] with 0–1 components, or null");
      fill = opts.fill.map(num);
    }
    return JSON.parse(call(() => r.redact(page, Float64Array.from(flat), Float64Array.from(fill))));
  }

  /**
   * Add a markup annotation to page `page` (0-based) (D32). Coordinates are
   * PDF points in the page's default user space. See `AnnotationSpec`.
   * `spec.mode`: "annotation" (default) or "content", which draws the same
   * appearance into the page content and leaves no annotation (D61).
   * Returns the new annotation's id (`annotations` lists it too), which a
   * pop-up (`parent`) or reply (`replyTo`) takes; 0 in "content" mode.
   * An unknown key in `spec` is `invalid-argument`. The keys `annotations`
   * adds to an entry (`id`, `subtype`, `flags`, `modified`, `created`,
   * `popup`) are ignored, so a listed entry can be passed back as a copy.
   */
  addAnnotation(page, spec) {
    const r = this.#live();
    if (!Number.isInteger(page) || page < 0) throw invalid("page must be a non-negative integer");
    checkKeys(spec, [...ANNOT_CHANGE_KEYS, ...ANNOT_NEW_KEYS, ...ANNOT_LISTED_KEYS], "annotation");
    const mode = spec.mode ?? "annotation";
    if (mode !== "annotation" && mode !== "content") throw invalid('mode is "annotation" or "content"');
    return addAnnotationCall(r, page, spec, mode === "content", 0);
  }

  /**
   * The annotations of page `page` (0-based, #135), in order: `{ id,
   * subtype, rect, flags, contents?, author?, modified?, created?, popup?,
   * replyTo? }`. For the types Quire draws, also the `addAnnotation` spec
   * fields (`type`, geometry, `color`, `fill`, `opacity`, `width`,
   * `dash`), so an entry can be edited and passed to `updateAnnotation`.
   * Coordinates are PDF user space; dates are ISO 8601.
   */
  annotations(page) {
    const r = this.#live();
    if (!Number.isInteger(page) || page < 0) throw invalid("page must be a non-negative integer");
    const list = JSON.parse(call(() => r.annotationsJson(page)));
    // Shape the flat geometry as addAnnotation takes it.
    for (const a of list) {
      const g = a.geom, lens = a.lens;
      delete a.geom; delete a.lens;
      if (!g) continue;
      const ends = a.ends, co = a.callout;
      delete a.ends;
      if (ends) a.lineEnds = ends.map((i) => LINE_ENDS[i]);
      if (co) a.callout = Array.from({ length: co.length >> 1 }, (_, i) => [co[2 * i], co[2 * i + 1]]);
      const pairs = (v) => { const out = []; for (let i = 0; i + 1 < v.length; i += 2) out.push([v[i], v[i + 1]]); return out; };
      switch (a.type) {
        case "note": a.at = [g[0], g[1]]; break;
        case "highlight": case "underline": case "strikeout": case "squiggly":
          a.quads = []; for (let i = 0; i + 7 < g.length; i += 8) a.quads.push(g.slice(i, i + 8)); break;
        case "ink": { a.paths = []; let at = 0; for (const n of lens ?? []) { a.paths.push(pairs(g.slice(at, at + 2 * n))); at += 2 * n; } break; }
        case "line": a.from = [g[0], g[1]]; a.to = [g[2], g[3]]; break;
        case "polygon": case "polyline": a.points = pairs(g); break;
        default: a.rect = g.slice(0, 4);
      }
    }
    return list;
  }

  /**
   * Change annotation `id` on page `page`. `changes` takes `addAnnotation`
   * spec fields. `contents`, `author` and `date` work on any annotation
   * (an empty string removes contents or author). Geometry, colours,
   * opacity, width, `dash` (empty for solid) and free text's `text` and
   * `fontSize` work on the types Quire draws, and regenerate the
   * appearance; the type can't change.
   */
  updateAnnotation(page, id, changes) {
    const r = this.#live();
    if (!Number.isInteger(id) || id <= 0 || id > 0xffffffff) throw invalid("annotation id must be a positive integer");
    if (changes === null || typeof changes !== "object") throw invalid("changes must be an object");
    checkKeys(changes, ANNOT_CHANGE_KEYS, "annotation change");
    const cur = this.annotations(page).find((a) => a.id === id);
    if (!cur) throw invalid("no annotation with that id on this page");
    const keys = Object.keys(changes).filter((k) => changes[k] !== undefined);
    if (keys.every((k) => ANNOT_TEXT_KEYS.includes(k)) && cur.type !== "freetext") {
      for (const k of ["contents", "author"]) if (changes[k] !== undefined && typeof changes[k] !== "string") throw invalid(`${k} must be a string`);
      const date = changes.date === undefined ? undefined : pdfDate(changes.date);
      call(() => r.setAnnotationText(page, id, changes.contents, changes.author, date));
      return;
    }
    if (!cur.type) throw invalid(`only contents, author and date can change on a ${cur.subtype} annotation`);
    const spec = { ...cur, ...changes };
    for (const k of [...ANNOT_LISTED_KEYS, "replyTo"]) delete spec[k];
    if (changes.rects !== undefined) delete spec.quads;
    // Free text draws its contents: they change together.
    if (cur.type === "freetext") {
      if (changes.text === undefined && changes.contents !== undefined) spec.text = changes.contents;
      if (changes.contents === undefined) spec.contents = spec.text;
    }
    if (spec.author === "") delete spec.author;
    addAnnotationCall(r, page, spec, false, id);
  }

  /**
   * Delete annotation `id` from page `page`, with its popup and the replies
   * to it. Form widgets can't be deleted.
   */
  deleteAnnotation(page, id) {
    const r = this.#live();
    if (!Number.isInteger(page) || page < 0) throw invalid("page must be a non-negative integer");
    if (!Number.isInteger(id) || id <= 0 || id > 0xffffffff) throw invalid("annotation id must be a positive integer");
    call(() => r.deleteAnnotation(page, id));
  }

  /**
   * Rotate the selected pages clockwise by `degrees`, a multiple of 90
   * (negative turns counter-clockwise), on top of their current rotation
   * (D42). `pages` is a 1-based range string ("1,3-5") or array.
   */
  rotate(pages, degrees) {
    const r = this.#live();
    if (!Number.isInteger(degrees) || degrees % 90 !== 0 || Math.abs(degrees) > 0x7fffffff) {
      throw invalid("degrees must be an integer multiple of 90");
    }
    const [spec, list] = requiredPages(pages);
    call(() => r.rotate(spec, list, degrees));
  }

  /**
   * Delete the selected pages (D42). `pages` is a 1-based range string or
   * array; at least one page must remain. Links, outline entries and named
   * destinations that pointed at a deleted page go nowhere afterwards.
   */
  deletePages(pages) {
    const r = this.#live();
    const [spec, list] = requiredPages(pages);
    call(() => r.deletePages(spec, list));
  }

  /**
   * Put the pages in a new order (D56): `order` names every page exactly
   * once, 1-based, new first page first, as a range string ("3-1") or
   * array ([3, 1, 2]). Outlines, links and form fields still point at the
   * same pages. To drop pages, call `deletePages` first.
   */
  reorder(order) {
    const r = this.#live();
    const [spec, list] = requiredPages(order);
    call(() => r.reorder(spec, list));
  }

  /**
   * Set one box of the selected pages (D121): `box` is "media", "crop",
   * "bleed", "trim" or "art"; `rect` is [x0, y0, x1, y1] in default user
   * space (as `pageInfo` reports), or null to remove it (not the media box).
   */
  setPageBox(pages, box, rect) {
    const r = this.#live();
    const kind = ["media", "crop", "bleed", "trim", "art"].indexOf(box);
    if (kind < 0) throw invalid("box must be 'media', 'crop', 'bleed', 'trim' or 'art'");
    if (rect !== null && (!Array.isArray(rect) || rect.length !== 4 || !rect.every((v) => typeof v === "number" && Number.isFinite(v)))) {
      throw invalid("rect must be [x0, y0, x1, y1] or null");
    }
    const [spec, list] = requiredPages(pages);
    call(() => r.setPageBox(spec, list, kind, rect === null ? undefined : new Float64Array(rect)));
  }

  /**
   * Resize the selected pages with their content (D121): `{ width, height }`
   * in points as shown, content scaled to fit and centred, or `{ scale }`.
   * Annotations and the bleed, trim and art boxes move with the content.
   */
  resizePages(pages, size) {
    const r = this.#live();
    checkKeys(size, ["width", "height", "scale"], "resize option");
    const { width, height, scale } = size ?? {};
    const num = (v) => typeof v === "number" && Number.isFinite(v);
    let args;
    if (scale !== undefined && width === undefined && height === undefined) {
      if (!num(scale) || scale <= 0) throw invalid("scale must be a positive number");
      args = [0, 0, scale];
    } else if (scale === undefined && num(width) && num(height)) {
      args = [width, height, 0];
    } else {
      throw invalid("give { width, height } or { scale }");
    }
    const [spec, list] = requiredPages(pages);
    call(() => r.resizePages(spec, list, ...args));
  }

  /**
   * Insert a blank page so it becomes page `at` (1-based; pageCount + 1
   * appends) (D119). `{ width, height }` in points; without them it takes
   * the displayed size of the page it goes before (the last when
   * appending).
   */
  insertBlankPage(at, opts) {
    const r = this.#live();
    const index = insertAt(at, r);
    checkKeys(opts, ["width", "height"], "insertBlankPage option");
    const { width, height } = opts ?? {};
    if ((width === undefined) !== (height === undefined)) throw invalid("give both width and height, or neither");
    for (const v of [width, height]) {
      if (v !== undefined && (typeof v !== "number" || !Number.isFinite(v))) throw invalid("width and height must be finite numbers");
    }
    call(() => r.insertBlankPage(index, width, height));
  }

  /**
   * Copy pages of `source` (a 1-based selection; all pages by default) so
   * the first becomes page `at` of this document (1-based; pageCount + 1
   * appends) (D119). `source` may be this Pdf: the copies then share the
   * originals' content. Content, fonts and images are copied once per
   * call; each copy gets its own annotations. Links to pages not copied,
   * and form widgets, are left out (see warnings).
   */
  insertPages(at, source, pages) {
    const r = this.#live();
    if (!(source instanceof Pdf)) throw invalid("source must be a Pdf");
    const index = insertAt(at, r);
    // All of the source's pages by default.
    const [spec, list] = pages === undefined ? [`1-${source.pageCount}`, undefined] : pagesArgs(pages);
    if (source === this) {
      call(() => r.copyPages(index, spec, list));
    } else {
      const s = source.#live();
      call(() => r.insertPagesFrom(index, s, spec, list));
    }
  }

  /**
   * Sign the document (D38): PAdES B-B, or B-T with `timestamp`. The
   * signature is appended as an incremental update, so earlier signatures
   * stay valid; edits already made to this Pdf are part of the update.
   * The private key never enters Quire: `signer(data, info)` signs `data`
   * (the DER signed attributes) and returns the raw signature. Resolves to
   * the signed file; this Pdf itself is unchanged.
   */
  async sign(opts) {
    const r = this.#live();
    checkKeys(opts, SIGN_KEYS, "sign option");
    if (!opts) throw invalid("sign needs { certificate, signer }");
    if (typeof opts.signer !== "function") throw invalid("signer must be a function");
    if (opts.timestamp !== undefined && typeof opts.timestamp !== "function") throw invalid("timestamp must be a function");
    const cert = certBytes(opts.certificate, "certificate");
    const chain = (opts.chain ?? []).map((c) => certBytes(c, "chain certificate"));
    if (!Array.isArray(opts.chain ?? [])) throw invalid("chain must be an array");
    const str = (v, name) => { if (v !== undefined && typeof v !== "string") throw invalid(`${name} must be a string`); return v; };
    const page = opts.page ?? 0;
    if (!Number.isInteger(page) || page < 0) throw invalid("page must be a non-negative integer");
    let rect = new Float64Array(0);
    if (opts.rect !== undefined) {
      if (!Array.isArray(opts.rect) || opts.rect.length !== 4 || !opts.rect.every((v) => typeof v === "number" && Number.isFinite(v))) throw invalid("rect must be [x1, y1, x2, y2]");
      rect = Float64Array.from(opts.rect);
    }
    const digest = opts.digest ?? "SHA-256";
    const size = opts.contentsSize ?? 0;
    if (!Number.isInteger(size) || size < 0) throw invalid("contentsSize must be a non-negative integer");
    const date = pdfDate(opts.date ?? new Date());
    const chainData = new Uint8Array(chain.reduce((n, c) => n + c.length, 0));
    let at = 0;
    for (const c of chain) { chainData.set(c, at); at += c.length; }
    const prep = call(() => r.prepareSignature(
      str(opts.field, "field"), str(opts.fieldName, "fieldName"), page, rect, cert, chainData,
      Uint32Array.from(chain.map((c) => c.length)), str(digest, "digest"), date,
      str(opts.name, "name"), str(opts.reason, "reason"), str(opts.location, "location"),
      str(opts.contactInfo, "contactInfo"), size, opts.timestamp !== undefined,
    ));
    try {
      const info = { digestAlgorithm: call(() => prep.digestAlgorithm()), keyType: call(() => prep.keyType()) };
      const data = call(() => prep.signedAttributes());
      const sig = toBytes(await opts.signer(data, info));
      let tsr;
      if (opts.timestamp) {
        const req = call(() => prep.timestampRequest(sig));
        tsr = toBytes(await opts.timestamp(req));
      }
      guard();
      return call(() => prep.finish(sig, tsr));
    } finally {
      prep.free();
    }
  }

  /**
   * Render page `page` (0-based) as shown (CropBox, after /Rotate, scaled by
   * /UserUnit; D62). Size: `scale` (default 1 = 72 dpi), or `dpi`, or
   * `width` and/or `height` to fit. `format`: "rgba" (default, ready for
   * `ImageData`), "rgb", "gray" or "graya". `background`: [r, g, b] 0–1,
   * default white; `transparent: true` leaves it clear (formats with alpha).
   * `annotations: false` leaves out annotations' appearances (drawn by
   * default, #122). Experimental: text in fonts that aren't embedded needs
   * substitutes from `registerFonts`, and output will change.
   */
  renderPage(page, opts = {}) {
    const p = this.#render(page, opts, "renderPage");
    // One copy, out of engine memory into an array the caller owns.
    return { width: p.width, height: p.height, stride: p.stride, format: p.format, data: engineBytes(p.at, p.len).slice() };
  }

  /**
   * `renderPage` without copying the pixels (D159): `data` is a view of
   * them in engine memory. It stays valid until the next `renderPage`,
   * `renderPageView`, `renderPageImage` or `renderCbz` of this Pdf, or
   * `free()`; after that reading `data` throws. Read `data` when you use it rather than
   * keeping the array across other Quire calls (they can grow engine
   * memory, which empties arrays taken before). To keep the pixels, copy
   * them: `data.slice()`, or `target.set(data)` into a buffer you reuse
   * (an `ImageData`'s, for example). Takes `renderPage`'s options.
   */
  renderPageView(page, opts = {}) {
    const p = this.#render(page, opts, "renderPageView");
    const n = this.#renders;
    const view = () => {
      if (!this.#raw || this.#renders !== n) throw new QuireError("stale", "these pixels were replaced by a later render of this Pdf, or it was freed");
      return engineBytes(p.at, p.len);
    };
    return { width: p.width, height: p.height, stride: p.stride, format: p.format, get data() { return view(); } };
  }

  /** Before a render with fonts: forget what was lacked with fonts since changed. */
  #syncFonts(r) {
    if (this.#fontsStamp === fontsStamp) return;
    // The engine's glyphs too: fonts cleared again leave it the old cache key.
    r.takeMissingGlyphs(true);
    this.#missing.clear();
    this.#fontsStamp = fontsStamp;
  }

  /** `opts.layers` checked and expanded; nothing is read without it. */
  #chooseLayers(opts) {
    return opts.layers === undefined ? undefined : chooseLayers(new LayerReader(this), layerPairs(opts.layers));
  }

  /** Renders into this Pdf's pixel buffer in engine memory (D159). */
  #render(page, opts, name) {
    const r = this.#live();
    const a = renderArgs(page, opts, `${name} takes { scale?, dpi?, width?, height?, format?, background?, transparent?, annotations?, text?, region?, maxBytes?, layers? }`);
    this.#syncFonts(r);
    const choices = this.#chooseLayers(opts);
    this.#renders++;
    const [at, len, w, h, ch] = withLayers(choices, () => r.renderPage(...a));
    return { at, len, width: w, height: h, stride: w * ch, format: PIXEL_FORMATS[a[5] & 3] };
  }

  /**
   * Render page `page` (0-based) as a PNG, JPEG, PNM or PAM file (#123,
   * D294). Takes `renderPage`'s options plus `type`: "png" (default),
   * "jpeg", "pnm" or "pam", and `quality` 1–100 for JPEG (default 85). PNG
   * and PAM keep `format` (gray, gray and alpha, RGB, RGBA). JPEG and PNM
   * (binary PGM or PPM) are gray for the gray formats, else RGB, with alpha
   * over white, and can't be `transparent`. Returns
   * `{ width, height, type, data }`, with `type` the MIME type and `data`
   * the file.
   */
  renderPageImage(page, opts = {}) {
    const r = this.#live();
    const a = renderArgs(page, opts, "renderPageImage takes { type?, quality?, scale?, dpi?, width?, height?, format?, background?, transparent?, annotations?, text?, region?, maxBytes?, layers? }");
    const type = opts.type ?? "png";
    const [, kind] = imageArgs(type, opts, IMAGE_TYPES);
    this.#syncFonts(r);
    const choices = this.#chooseLayers(opts);
    // It draws in the same pixel buffer, so earlier views end here too.
    this.#renders++;
    const out = withLayers(choices, () => r.renderPageImage(...a, kind));
    const head = new DataView(out.buffer, out.byteOffset, 12);
    // Formats 2 and 3 are the gray ones.
    const mime = type === "pnm" ? `image/x-portable-${(a[5] & 3) >= 2 ? "graymap" : "pixmap"}`
      : type === "pam" ? "image/x-portable-arbitrarymap" : `image/${type}`;
    return { width: head.getUint32(0, true), height: head.getUint32(4, true), type: mime, data: out.subarray(12) };
  }

  /**
   * Pages as a comic book archive (CBZ, D294): a ZIP holding one image a
   * page, named `0001.png`, `0002.png` and so on, each recording the
   * resolution that gives its page its size back. `pages` (1-based, a range
   * string or a list in the order wanted; default every page), `type` "png"
   * (default) or "jpeg", `quality` 1–100 for JPEG (default 85), and
   * `renderPage`'s options except `region`. Returns the file.
   */
  renderCbz(opts = {}) {
    const r = this.#live();
    checkKeys(opts, CBZ_KEYS, "renderCbz option");
    const [, scale, dpi, width, height, format, bg, transparent, annotations, , maxBytes] = renderArgs(0, opts, "renderCbz takes { pages?, type?, quality?, scale?, dpi?, width?, height?, format?, background?, transparent?, annotations?, text?, maxBytes?, layers? }");
    const [spec, list] = pagesArgs(opts.pages);
    const [, kind] = imageArgs(opts.type ?? "png", opts, ["png", "jpeg"]);
    this.#syncFonts(r);
    const choices = this.#chooseLayers(opts);
    this.#renders++;
    return withLayers(choices, () => r.renderCbz(spec, list, scale, dpi, width, height, format, bg, transparent, annotations, maxBytes, kind));
  }

  /**
   * Page `page` (0-based) as an SVG document string (#144, D152), as shown
   * and sized in points: `{ annotations = true, rasterDpi = 150,
   * selectableText = false }`. Paths are vectors, text is glyph shapes
   * (each glyph defined once), images are embedded PNGs, and shadings and
   * soft masks are images at `rasterDpi`. `selectableText` adds the text,
   * invisible, to select, search and read aloud.
   */
  renderPageSvg(page, opts = {}) {
    const r = this.#live();
    if (!Number.isInteger(page) || page < 0 || page > 0xffffffff) throw invalid("page must be a non-negative integer");
    checkKeys(opts, ["annotations", "rasterDpi", "maxBytes", "layers", "selectableText"], "renderPageSvg option");
    const [ann, dpi] = vectorArgs(opts.annotations ?? true, opts.rasterDpi ?? 150);
    const text = opts.selectableText ?? false;
    if (typeof text !== "boolean") throw invalid("selectableText must be true or false");
    this.#syncFonts(r);
    const maxBytes = checkMaxBytes(opts.maxBytes) ?? MAX_BYTES;
    const choices = this.#chooseLayers(opts);
    return withLayers(choices, () => r.renderPageSvg(page, ann, dpi, maxBytes, text));
  }

  /**
   * Load and register the substitute fonts that renders of this Pdf lacked:
   * only the slots the undrawn text needs. `loader` is a function, "cdn"
   * (which fetches the published font packages' files from jsDelivr), or an
   * array of these. A function is called as `loader({ slots })` and resolves
   * to `{ slot: bytes | bytes[] }`, as `loadFonts` from
   * @sahil_fruitwala/quire-pdf-fonts and -cjk do. Each slot is asked for on
   * its own, of the loaders in turn until one has it. Resolves to true when
   * rendering again may draw more, so
   * `do image = pdf.renderPageImage(0); while (await pdf.loadMissingFonts(loader));`
   * ends with the page as complete as the loaders can make it. The fonts are
   * registered as `registerFonts` does, for every Pdf. What fails doesn't
   * cost the other fonts: they are registered, then it rejects with the
   * first error, and calling again retries what failed.
   */
  async loadMissingFonts(loader) {
    const r = this.#live();
    const loaders = loaderList(loader);
    const stamp = this.#fontsStamp;
    for (const entry of r.takeMissingGlyphs(false)) this.#missing.add(entry);
    if (this.#missing.size === 0) return false;
    // Each round registers a font or throws, which ends it, or rules out its
    // slots.
    for (;;) {
      if (fontsStamp !== stamp) return true;
      const filled = fontSlots();
      const slots = slotsFor(this.#missing, (s) => filled.includes(s) || this.#triedSlots.has(s));
      if (slots.length === 0) return false;
      const loads = await Promise.allSettled(slots.map((slot) => loadSlot(loaders, slot)));
      if (!this.#raw) return false;
      // Another load may have filled a slot meanwhile.
      const now = fontSlots();
      let failed;
      loads.forEach(({ status, value, reason }, i) => {
        const slot = slots[i];
        if (status === "rejected") failed ??= { reason };
        else if (value.length === 0) this.#triedSlots.add(slot);
        else if (!now.includes(slot)) {
          for (const data of value) {
            try { registerFont(slot, data); } catch (e) { failed ??= { reason: e }; }
          }
        }
      });
      if (failed) throw failed.reason;
    }
  }

  /**
   * The text of page `page` (0-based, #126), in reading order: each line
   * followed by a newline, and a blank line after each block; or, with
   * `format: "html"`, an HTML fragment with each block, line and styled
   * span placed as on the page (#127). Options:
   * `dedupe` (default true) keeps text drawn twice over itself (fake bold)
   * once; `ligatures` (default false) keeps ﬁ-style ligature characters
   * instead of spelling them out; `readingOrder` (default true) orders
   * blocks by layout (columns) instead of the order the content draws them;
   * `dehyphenate` (default false, plain text only) joins words broken
   * across lines with a hyphen (D106).
   */
  pageText(page, opts = {}) {
    const r = this.#live();
    const a = textArgs(page, opts, "pageText takes { format?, dedupe?, ligatures?, readingOrder?, dehyphenate? }");
    const format = opts.format ?? "text";
    if (format !== "text" && format !== "html") throw invalid('format must be "text" or "html"');
    if (opts.dehyphenate !== undefined && typeof opts.dehyphenate !== "boolean") throw invalid("dehyphenate must be true or false");
    if (opts.dehyphenate && format === "html") throw invalid("dehyphenate applies to plain text only");
    return call(() => r.pageText(...a, format === "html" ? 1 : opts.dehyphenate ? 2 : 0));
  }

  /**
   * Find `query` in the text (#127): case-insensitive unless
   * `caseSensitive`, whitespace and line breaks matching a space, and a
   * hyphen that ends a line optional. Searches every page, or only `page`
   * (0-based). Returns `[{ page, quads }]` in page and reading order, one
   * quad per line a match touches (more where a line mixes directions and
   * other text stands between its parts), as `textPage` gives them.
   * `ignoreAccents` lets "cafe" find "Café". `query` may be a RegExp, which
   * sees the page as `pageText` with `dehyphenate` gives it, whitespace runs
   * as one space, and none after another line-end hyphen (with the `m`
   * flag, line breaks stay); its `i` flag, not
   * `caseSensitive`, sets its case.
   */
  search(query, opts = {}) {
    const r = this.#live();
    // By tag, not `instanceof`: a RegExp from another realm counts.
    const regex = Object.prototype.toString.call(query) === "[object RegExp]";
    if (typeof query !== "string" && !regex) throw invalid("query must be a string or a regular expression");
    if (opts === null || typeof opts !== "object") throw invalid("search takes { page?, caseSensitive?, ignoreAccents? }");
    for (const k of ["caseSensitive", "ignoreAccents"]) {
      if (opts[k] !== undefined && typeof opts[k] !== "boolean") throw invalid(`${k} must be true or false`);
    }
    if (regex && opts.caseSensitive !== undefined) throw invalid("a regular expression takes its case from the i flag, not caseSensitive");
    const n = call(() => r.pageCount());
    let pages;
    if (opts.page === undefined) pages = Array.from({ length: n }, (_, i) => i);
    else if (Number.isInteger(opts.page) && opts.page >= 0 && opts.page < n) pages = [opts.page];
    else throw invalid("page must be a page index (0-based)");
    let search;
    if (regex || opts.ignoreAccents) {
      search = compiled(regex, () => textSearch(query, regex, opts));
    }
    const out = [];
    for (const page of pages) {
      if (search) {
        const text = this.pageText(page, { dehyphenate: search.dehyphenate });
        const hits = compiled(regex, () => search.find(text, () => this.textPage(page, { chars: true })));
        for (const quads of hits) out.push({ page, quads });
        continue;
      }
      const v = call(() => r.searchPage(page, query, opts.caseSensitive === true));
      for (let i = 0; i < v.length; ) {
        const count = v[i++];
        const quads = [];
        for (let q = 0; q < count; q++, i += 8) quads.push(Array.from(v.subarray(i, i + 8)));
        out.push({ page, quads });
      }
    }
    return out;
  }

  /**
   * The structured text of page `page` (0-based, #126): blocks of lines of
   * spans (runs of one font, size and colour), with bounding boxes in
   * displayed-page coordinates (points, origin top-left, y down, after
   * rotation). Takes `pageText`'s options plus `chars: true` to include
   * every character with its quad and origin.
   */
  textPage(page, opts = {}) {
    const r = this.#live();
    const a = textArgs(page, opts, "textPage takes { dedupe?, ligatures?, readingOrder?, chars? }");
    if (opts.chars !== undefined && typeof opts.chars !== "boolean") throw invalid("chars must be true or false");
    return JSON.parse(call(() => r.textJson(...a, opts.chars === true ? 1 : 0)));
  }

  /**
   * @internal What the `word` module of quire-pdf-codecs reads a page's
   * text from (D315): as `textPage` with `chars`, with the text of
   * annotations and form fields and without that of hidden layers, which
   * `layers` chooses. Registered by symbol, so that it isn't part of the API.
   */
  [Symbol.for("quire.drawnText")](page, layers) {
    const r = this.#live();
    const a = textArgs(page, {}, "");
    const choices = this.#chooseLayers({ layers });
    return JSON.parse(withLayers(choices, () => r.textJson(...a, 2)));
  }

  /**
   * The tables of page `page` (0-based), top to bottom: ruled grids and
   * tables with horizontal rules only, and with `borderless: true` also
   * columns set apart by space alone. Takes `textPage`'s `dedupe` and
   * `ligatures`. See `Table`.
   */
  pageTables(page, opts = {}) {
    this.#live();
    textArgs(page, opts, "pageTables takes { dedupe?, ligatures?, borderless? }");
    checkKeys(opts, ["dedupe", "ligatures", "borderless"], "pageTables option");
    if (opts.borderless !== undefined && typeof opts.borderless !== "boolean") throw invalid("borderless must be true or false");
    const text = this.textPage(page, { dedupe: opts.dedupe, ligatures: opts.ligatures, chars: true });
    return this.#tables(page, text, opts.borderless === true).tables.map((t) => t.table);
  }

  /**
   * Page `page` (0-based) as GitHub Flavored Markdown: headings, paragraphs,
   * lists, tables, code blocks, bold, italic and web links. Takes
   * `textPage`'s options, `borderless` as `pageTables` does, and
   * `tables: false` to leave table text as paragraphs. "" for a page with
   * no text, else ending in one newline.
   */
  pageMarkdown(page, opts = {}) {
    this.#live();
    textArgs(page, opts, "pageMarkdown takes { dedupe?, ligatures?, readingOrder?, borderless?, tables? }");
    checkKeys(opts, ["dedupe", "ligatures", "readingOrder", "borderless", "tables"], "pageMarkdown option");
    for (const k of ["borderless", "tables"]) {
      if (opts[k] !== undefined && typeof opts[k] !== "boolean") throw invalid(`${k} must be true or false`);
    }
    const { dedupe, ligatures, readingOrder } = opts;
    const text = this.textPage(page, { dedupe, ligatures, readingOrder, chars: true });
    if (!text.blocks.length) return "";
    const found = opts.tables === false ? { tables: [], chars: pageChars(text) } : this.#tables(page, text, opts.borderless === true);
    return writeMarkdown(text, found, linkBoxes(this.links(page), this.pageInfo(page)));
  }

  /** What `findTables` makes of `text` and the lines page `page` draws. */
  #tables(page, text, borderless) {
    // A page with no text has no tables, and needs no drawing.
    if (!text.blocks.length) return { tables: [], chars: [] };
    let svg = "";
    try {
      svg = this.renderPageSvg(page, { annotations: false, rasterDpi: 1 });
    } catch (e) {
      // A drawing over the size limit is read as having no lines.
      if (!(e instanceof QuireError && /byte limit/.test(e.message))) throw e;
    }
    return findTables(text, svg, borderless);
  }

  /**
   * Geometry of page `page` (0-based, #110): the five page boxes as
   * `[x0, y0, x1, y1]` in default user space, the inherited `/Rotate`
   * (0, 90, 180 or 270), `/UserUnit`, and the displayed `width` and
   * `height` in points (crop box after rotation, as pdf.js shows it at
   * scale 1).
   */
  pageInfo(page) {
    const r = this.#live();
    if (!Number.isInteger(page) || page < 0 || page > 0xffffffff) throw invalid("page must be a non-negative integer");
    const v = call(() => r.pageInfo(page));
    const box = (i) => Array.from(v.subarray(i * 4, i * 4 + 4));
    return {
      mediaBox: box(0), cropBox: box(1), bleedBox: box(2), trimBox: box(3), artBox: box(4),
      rotate: v[20], userUnit: v[21], width: v[22], height: v[23],
    };
  }

  get pageCount() { const r = this.#live(); return call(() => r.pageCount()); }

  get warnings() { const r = this.#live(); return JSON.parse(r.warningsJson()); }

  /**
   * What the most recent successful `save`, `saveTo` or `saveAsync` of this
   * Pdf wrote (D212): counts of images re-encoded, fonts and trimmed
   * streams. `null` before any save; a save that throws leaves it as it was.
   */
  get lastSaveReport() {
    const r = this.#live();
    const a = r.lastSaveReport();
    return a ? saveReport(a) : null;
  }

  /**
   * Serialise to a fresh Uint8Array. The engine reports the exact size
   * first, so the result is allocated once and filled in place (#53).
   */
  save(opts) {
    let out, at = 0;
    this.saveTo({
      begin(total) { out = new Uint8Array(total); },
      write(chunk) { out.set(chunk, at); at += chunk.length; },
    }, opts);
    return out;
  }

  /**
   * Serialise into `sink` without building the file in memory (#53):
   * `sink.begin?.(total)` once with the exact size, then `sink.write(chunk)`
   * for each piece in order. Chunks are views into engine memory, valid only
   * during the call: copy or write them out before returning. Synchronous,
   * so it suits `fs.writeSync` or an OPFS `FileSystemSyncAccessHandle`.
   * Returns the size.
   */
  saveTo(sink, opts) {
    const r = this.#live();
    if (sink === null || typeof sink !== "object" || typeof sink.write !== "function") throw invalid("sink must be { begin?(total), write(chunk) }");
    const [classic, compress, quality, maxDpi, incremental, fonts, flate, enc, content, gray, bilevel, minSsim, minQuality, minPalettePsnr] = saveArg(opts);
    let thrown;
    const guarded = (fn) => (x) => { try { fn(x); } catch (e) { thrown = { e }; throw e; } };
    const bridge = {
      begin: guarded((total) => { if (typeof sink.begin === "function") sink.begin(total); }),
      write: guarded((chunk) => sink.write(chunk)),
    };
    try {
      return call(() => r.saveTo(classic, compress, flate, quality, maxDpi, gray, bilevel, minSsim, minQuality, minPalettePsnr, incremental, fonts, content, rawEncrypt(enc), bridge));
    } catch (e) {
      // The sink's own exception comes through unchanged.
      if (thrown) throw thrown.e;
      throw e;
    }
  }

  /**
   * Like `save`, but the lossy image work (`images`, D23) runs on a pool of
   * `workers` Web Workers (worker_threads in Node) (#54). Resolves to the
   * same bytes `save(opts)` returns. `workers` defaults to the number of
   * cores (at most 8); with 1, without `images`, or where workers cannot
   * start, the work runs on this thread. This Pdf cannot be edited until
   * the promise settles.
   */
  async saveAsync(opts) {
    const r = this.#live();
    const { workers, ...saveOpts } = opts ?? {};
    // Its image jobs hold the document, so the group couldn't be ended.
    if (this.#grouped) throw invalid("saveAsync can't be called inside edit");
    const [classic, compress, quality, maxDpi, , fonts, flate, enc, content, gray, bilevel, minSsim, minQuality, minPalettePsnr] = saveArg(saveOpts);
    const n = workers === undefined ? defaultWorkers() : workers;
    if (!Number.isInteger(n) || n < 1 || n > 64) throw invalid("workers must be an integer 1-64");
    if (quality === undefined) return this.save(saveOpts);
    const jobs = call(() => r.imageJobs(quality, maxDpi, gray, bilevel, minSsim, minQuality, minPalettePsnr));
    try {
      await runJobs(jobs, n);
      const live = this.#live();
      let out, at = 0;
      const sink = {
        begin(total) { out = new Uint8Array(total); },
        write(chunk) { out.set(chunk, at); at += chunk.length; },
      };
      call(() => live.saveToWithImages(classic, compress, flate, quality, maxDpi, gray, bilevel, minSsim, minQuality, minPalettePsnr, fonts, content, jobs, rawEncrypt(enc), sink));
      return out;
    } finally {
      jobs.free();
    }
  }

  /**
   * Save with the gentlest compress settings whose output fits `target`
   * bytes (#109, D141): lossless compress, then lossy steps from gentle to
   * strong (see `targetLadder()`), bisected, at most four saves of this
   * document. Returns `{ bytes, fit, step, tries, report }`: the gentlest
   * output that fits, or the smallest when none does (`fit` false); `step`
   * 0 is lossless, `n` is `targetLadder()[n - 1]`; `report` is what that
   * output's save wrote (`lastSaveReport`, D212). Options: `grayscale`
   * (every try converts images to gray, and lossless is skipped), and
   * `xref`, `subsetFonts`, `trimVectors`, `level`, `recompressFlate` and
   * `encrypt` for every try.
   */
  saveToTarget(target, opts) {
    this.#live();
    const plan = targetPlan(target, opts, TARGET_KEYS);
    return drive(fitSteps(target, plan.grayscale), (step) => {
      const bytes = this.save(plan.options(step));
      return { bytes, report: this.lastSaveReport };
    });
  }

  /** `saveToTarget` whose image work runs on a worker pool, as `saveAsync` (option `workers`). */
  async saveToTargetAsync(target, opts) {
    this.#live();
    const { workers, ...rest } = opts ?? {};
    const plan = targetPlan(target, rest, TARGET_KEYS);
    return driveAsync(fitSteps(target, plan.grayscale), async (step) => {
      const bytes = await this.saveAsync({ ...plan.options(step), workers });
      return { bytes, report: this.lastSaveReport };
    });
  }

  // ---- Undo (D297). ----

  /**
   * Record edits from now on so they can be undone, keeping at most
   * `maxSteps` steps (default 100); the oldest are dropped. Called again, it
   * changes the limit and keeps the newest steps; 0 turns undo off and
   * forgets all steps. Each editing call is one step (`edit` makes several
   * one). What a step replaced, redacted content included, stays in memory
   * while the step does. `addFont` and `sign` are not steps.
   */
  enableUndo(opts) {
    const r = this.#live();
    checkKeys(opts, ["maxSteps"], "enableUndo option");
    const max = opts?.maxSteps ?? 100;
    if (!Number.isInteger(max) || max < 0 || max > 0xffffffff) throw invalid("maxSteps must be a non-negative integer");
    call(() => r.enableUndo(max));
    this.#recording = max > 0;
  }

  /** Undo the last step; false when there is none. */
  undo() {
    const r = this.#live();
    return call(() => r.undo(false));
  }

  /** Redo the step last undone; false when there is none (a new edit forgets undone steps). */
  redo() {
    const r = this.#live();
    return call(() => r.undo(true));
  }

  /** How many steps `undo` can undo. */
  get undoSteps() { const r = this.#live(); return call(() => r.undoSteps()[0]); }

  /** How many steps `redo` can redo. */
  get redoSteps() { const r = this.#live(); return call(() => r.undoSteps()[1]); }

  /**
   * Run `fn` and make all its edits one undo step; returns what `fn`
   * returns. If `fn` throws, its edits are reverted and the error is thrown
   * on. `fn` must be synchronous: a returned promise is `invalid-argument`,
   * and the edits made before it are reverted. Needs `enableUndo`. Inside
   * `fn`, `edit`, `undo`, `redo`, `enableUndo` and `saveAsync` are refused.
   */
  edit(fn) {
    const r = this.#live();
    if (typeof fn !== "function") throw invalid("edit takes a function");
    return this.#group(r, () => {
      const result = fn();
      if (typeof result?.then === "function") {
        if (result instanceof Promise) result.catch(() => {});
        throw invalid("edit takes a synchronous function");
      }
      this.#live(); // `fn` may have freed this Pdf.
      return result;
    }, false);
  }

  /** `fn`'s edits as one group; when it throws, they are kept only with `keepFailed`. */
  #group(r, fn, keepFailed) {
    call(() => r.editGroup());
    this.#grouped = true;
    let keep = keepFailed;
    try {
      const result = fn();
      keep = true;
      return result;
    } finally {
      this.#grouped = false;
      // A Pdf freed in `fn` has no group left to end.
      if (this.#raw === r) call(() => r.editGroup(keep));
    }
  }

  /**
   * A method that edits more than once, as one step. What it did before
   * failing is kept, as without undo.
   */
  #oneStep(fn) {
    const r = this.#live();
    return this.#recording && !this.#grouped ? this.#group(r, fn, true) : fn();
  }

  // ---- Layers (optional content, D283), over the object API. ----

  /**
   * The document's layers, in `/OCProperties /OCGs` order:
   * `[{ id, name, visible, locked }]`, with `visible` as the default
   * configuration shows it.
   */
  get layers() {
    this.#live();
    const pdf = new LayerReader(this);
    return readLayers(pdf).layers.map(({ ref, name, visible, locked }) => ({ id: ref.num, name: layerName(pdf, name), visible, locked }));
  }

  /**
   * Make `choices`, `{ [id]: boolean }`, the default the document opens
   * with, once saved. The `layers` render option is for one render instead.
   */
  setDefaultLayers(choices) {
    this.#live();
    const pdf = new LayerReader(this);
    const chosen = chooseLayers(pdf, layerPairs(choices, "choices"));
    if (chosen.length === 0) return;
    // Rewrite one object: the innermost indirect one of the catalog,
    // `/OCProperties` and `/D`.
    let holder = pdf.trailer.Root;
    let path = [];
    let dict = dictOf(pdf, holder);
    for (const key of ["OCProperties", "D"]) {
      const entry = dict?.[key];
      const next = dictOf(pdf, entry);
      if (next && entry instanceof PdfRef) {
        for (let v = entry; v instanceof PdfRef; v = pdf.object(v)) holder = v;
        path = [];
      } else {
        path.push(key);
      }
      dict = next;
    }
    const object = pdf.object(holder);
    const stream = object instanceof PdfStream;
    let at = stream ? object.dict : object;
    for (const key of path.slice(0, -1)) at = at[key] instanceof PdfStream ? at[key].dict : at[key];
    // A missing or unreadable `/D` is replaced.
    const config = dict ?? Object.create(null);
    chooseInConfig(pdf, config, chosen);
    let whole = object;
    if (path.length === 0) {
      if (stream) object.dict = config;
      else whole = config;
    } else {
      at[path[path.length - 1]] = config;
    }
    // By the object's own generation: a file can refer to it by another,
    // and `setObject` wants the right one.
    const ref = this.objectRefs().find((r) => r.num === holder.num) ?? holder;
    if (stream) this.setStream(ref, whole.dict);
    else this.setObject(ref, whole);
  }

  // ---- Object API (#142, D143). Values are copies; see objects.js. ----

  /** Object `ref` one level deep: nested references stay `PdfRef`. */
  object(ref) {
    const r = this.#live(), id = toRef(ref);
    return decodeValue(call(() => r.objectWire(id.num, id.gen)));
  }

  /** Follow references from `value` until a direct object. */
  resolve(value) {
    const seen = new Set();
    while (value instanceof PdfRef) {
      const key = `${value.num} ${value.gen}`;
      if (seen.has(key) || seen.size >= 100) throw new QuireError("reference-cycle", `reference chain loops or is too long at ${value}`);
      seen.add(key);
      value = this.object(value);
    }
    return value;
  }

  /** The trailer dictionary. */
  get trailer() { const r = this.#live(); return decodeValue(call(() => r.trailerWire())); }

  /** The catalog's reference, or null when `/Root` is direct. */
  get catalogRef() { const root = this.trailer.Root; return root instanceof PdfRef ? root : null; }

  /** Page `page`'s dictionary reference. */
  pageRef(page) {
    const r = this.#live();
    if (!Number.isInteger(page) || page < 0) throw invalid("page must be a non-negative integer");
    const [num, gen] = call(() => r.pageRef(page));
    return new PdfRef(num, gen);
  }

  /** Every object in the file and the edits, ascending. */
  objectRefs() {
    const r = this.#live();
    const v = call(() => r.objectRefs());
    const out = new Array(v.length / 2);
    for (let i = 0; i < out.length; i++) out[i] = new PdfRef(v[2 * i], v[2 * i + 1]);
    return out;
  }

  /** Replace object `ref`, which must exist with that generation. */
  setObject(ref, value) {
    const r = this.#live(), id = toRef(ref), bytes = encodeValue(value);
    call(() => r.setObjectWire(id.num, id.gen, bytes));
  }

  /** Add an object; returns its reference. */
  addObject(value) {
    const r = this.#live(), bytes = encodeValue(value);
    return new PdfRef(call(() => r.addObjectWire(bytes)));
  }

  /** A stream's data: as stored, or with its filters undone (`decoded`). */
  streamData(ref, opts) {
    checkKeys(opts, ["decoded"], "streamData option");
    const r = this.#live(), id = toRef(ref);
    return call(() => r.streamData(id.num, id.gen, opts?.decoded === true));
  }

  /** Replace stream `ref`. `data` undefined keeps its data. With `encode`,
   * `data` is given decoded and is deflated on save. */
  setStream(ref, dict, data, opts) {
    checkKeys(opts, ["encode"], "setStream option");
    const r = this.#live(), id = toRef(ref);
    this.#putStream(r, id.num, id.gen, dict, data, opts);
  }

  /** Add a stream; returns its reference. */
  addStream(dict, data, opts) {
    checkKeys(opts, ["encode"], "addStream option");
    if (data === undefined) throw invalid("a new stream needs data");
    const r = this.#live();
    return new PdfRef(this.#putStream(r, 0, 0, dict, data, opts));
  }

  #putStream(r, num, gen, dict, data, opts) {
    const d = encodeValue(dict, true);
    const bytes = data === undefined ? undefined : toBytes(data);
    return call(() => r.setStreamWire(num, gen, d, bytes, opts?.encode === true));
  }

  /** Set `/Root`, `/Info` or `/ID` in the trailer; null removes. */
  setTrailerEntry(key, value) {
    const r = this.#live();
    if (typeof key !== "string") throw invalid("key must be a string");
    const bytes = value === null || value === undefined ? new Uint8Array(0) : encodeValue(value);
    call(() => r.setTrailerEntry(key.replace(/^\//, ""), bytes));
  }

  // ---- Images and fonts; see extract.js. ----

  /** The images the pages' resources lead to, or page `page`'s (0-based). */
  images(page) { this.#live(); return extract.listImages(this, page); }

  /** An image as a file: `{ type, ext, width, height, data, warnings }`. */
  extractImage(image, opts) {
    this.#live();
    checkKeys(opts, ["type", "maxBytes"], "extractImage option");
    const type = opts?.type ?? "auto";
    if (type !== "auto" && type !== "png") throw invalid('type must be "auto" or "png"');
    const maxBytes = checkMaxBytes(opts?.maxBytes) ?? MAX_BYTES;
    return extract.extractImage(this, image, { type, maxBytes }, this.#open);
  }

  /** The fonts the pages' resources lead to, or page `page`'s (0-based). */
  fonts(page) { this.#live(); return extract.listFonts(this, page); }

  /** An embedded font's program: `{ name, ext, data }`. */
  extractFont(font) { this.#live(); return extract.extractFont(this, font); }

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
  const { xref, compress, images, encrypt, trimVectors, clean, grayscaleContent, grayscale, stripHidden, bookmarks, dropStructureTree, ...openOpts } = opts ?? {};
  const saveOpts = xref === undefined && compress === undefined && images === undefined && encrypt === undefined && trimVectors === undefined && clean === undefined && grayscaleContent === undefined && grayscale === undefined && stripHidden === undefined
    ? undefined : { xref, compress, images, encrypt, trimVectors, clean, grayscaleContent, grayscale, stripHidden };
  if (opts !== undefined) checkKeys(opts, [...OPEN_KEYS, ...SAVE_KEYS, "bookmarks", "dropStructureTree"], "merge option");
  saveArg(saveOpts);
  const opened = [];
  let out;
  try {
    const mergeInputs = inputs.map((input) => {
      let data = input, pages, password, title;
      if (!(input instanceof Uint8Array) && !(input instanceof ArrayBuffer)) {
        checkKeys(input, ["data", "pages", "password", "title"], "merge input");
        data = input?.data;
        pages = input.pages;
        password = input.password;
        title = input.title;
      }
      const pdf = Pdf.open(data, password === undefined ? openOpts : { ...openOpts, password });
      opened.push(pdf);
      return pages === undefined && title === undefined ? pdf : { pdf, pages, title };
    });
    out = Pdf.merge(mergeInputs, bookmarks === undefined && dropStructureTree === undefined ? undefined : { bookmarks, dropStructureTree });
    return { bytes: out.save(saveOpts), warnings: out.warnings };
  } finally {
    out?.free();
    for (const p of opened) p.free();
  }
}

/**
 * One-shot compress: open, save with `compress: true`, free. Lossless unless
 * `images` is given (lossy image recompression, D23) or `trimVectors`
 * (page content numbers rounded to what can be seen, D133).
 * Options are open options plus `xref`, `images`, `subsetFonts`,
 * `trimVectors`, `stripHidden` (D219), `level` (zlib level 1-9, default 6; D92) and
 * `recompressFlate` (default true; false keeps Flate streams as they are,
 * D93). Returns `{ bytes, report, warnings }`; `report` is what the save
 * wrote (D212).
 */
export function compress(data, opts) {
  guard();
  if (opts !== undefined) checkKeys(opts, [...OPEN_KEYS, "xref", "images", "subsetFonts", "trimVectors", "clean", "grayscaleContent", "grayscale", "stripHidden", "level", "recompressFlate"], "compress option");
  const { xref, images, subsetFonts, trimVectors, clean, grayscaleContent, grayscale, stripHidden, level, recompressFlate, ...openOpts } = opts ?? {};
  const saveOpts = { xref, compress: { level, recompressFlate }, images, subsetFonts, trimVectors, clean, grayscaleContent, grayscale, stripHidden };
  saveArg(saveOpts);
  const pdf = Pdf.open(data, openOpts);
  try {
    const bytes = pdf.save(saveOpts);
    return { bytes, report: pdf.lastSaveReport, warnings: pdf.warnings };
  } finally {
    pdf.free();
  }
}

/**
 * One-shot `compress` whose image work runs on a worker pool (#54); see
 * `Pdf.saveAsync`. Same options as `compress`, plus `workers`.
 */
export async function compressAsync(data, opts) {
  guard();
  if (opts !== undefined) checkKeys(opts, [...OPEN_KEYS, "xref", "images", "subsetFonts", "trimVectors", "clean", "grayscaleContent", "grayscale", "stripHidden", "level", "recompressFlate", "workers"], "compress option");
  const { xref, images, subsetFonts, trimVectors, clean, grayscaleContent, grayscale, stripHidden, level, recompressFlate, workers, ...openOpts } = opts ?? {};
  const saveOpts = { xref, compress: { level, recompressFlate }, images, subsetFonts, trimVectors, clean, grayscaleContent, grayscale, stripHidden };
  saveArg(saveOpts);
  const pdf = Pdf.open(data, openOpts);
  try {
    const bytes = await pdf.saveAsync({ ...saveOpts, workers });
    return { bytes, report: pdf.lastSaveReport, warnings: pdf.warnings };
  } finally {
    pdf.free();
  }
}

// Saving to a target size (#109, D141).
const TARGET_KEYS = ["grayscale", "xref", "subsetFonts", "trimVectors", "clean", "stripHidden", "level", "recompressFlate", "encrypt"];
let ladder;

/**
 * The lossy steps `saveToTarget` tries after lossless compress, gentlest
 * first: `{ images, trimVectors }` each, in `images` option units.
 */
export function targetLadder() {
  guard();
  ladder ??= JSON.parse(rawTargetLadder());
  return structuredClone(ladder);
}

/** Validated target options, and the save options of each step. */
function targetPlan(target, opts, keys) {
  if (!Number.isSafeInteger(target) || target < 1) throw invalid("target must be a positive integer (bytes)");
  if (opts !== undefined) checkKeys(opts, keys, "target option");
  const { grayscale = false, xref, subsetFonts, trimVectors = false, clean, stripHidden, level, recompressFlate, encrypt } = opts ?? {};
  if (typeof grayscale !== "boolean") throw invalid("grayscale must be a boolean");
  const steps = targetLadder();
  const options = (step) => {
    // grayscale converts content colours too (D146).
    const o = { xref, compress: { level, recompressFlate }, subsetFonts, trimVectors, clean, stripHidden, grayscaleContent: grayscale, encrypt };
    const s = steps[step - 1];
    if (s) {
      o.images = { ...s.images, grayscale };
      o.trimVectors = trimVectors || s.trimVectors;
    }
    return o;
  };
  saveArg(options(0));
  return { grayscale, options };
}

/**
 * The search, as a generator: yields the step to try, receives its
 * `{ bytes, report }`, returns the result. Lossless (step 0) first unless
 * `grayscale`, then the lossy steps bisected. Mirrors the core's `target::fit`.
 */
function* fitSteps(target, grayscale) {
  let tries = 0, smallest, best;
  const keep = (step, { bytes, report }) => { if (!smallest || bytes.length < smallest.bytes.length) smallest = { step, bytes, report }; };
  if (!grayscale) {
    const saved = yield 0;
    tries++;
    if (saved.bytes.length <= target) return { bytes: saved.bytes, fit: true, step: 0, tries, report: saved.report };
    keep(0, saved);
  }
  let lo = 1, hi = targetLadder().length;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    const saved = yield mid;
    tries++;
    if (saved.bytes.length <= target) { best = { step: mid, bytes: saved.bytes, report: saved.report }; hi = mid - 1; }
    else { keep(mid, saved); lo = mid + 1; }
  }
  const { step, bytes, report } = best ?? smallest;
  return { bytes, fit: !!best, step, tries, report };
}

function drive(gen, save) {
  let r = gen.next();
  while (!r.done) r = gen.next(save(r.value));
  return r.value;
}

async function driveAsync(gen, save) {
  let r = gen.next();
  while (!r.done) r = gen.next(await save(r.value));
  return r.value;
}

/**
 * One-shot `saveToTarget`: open, save to fit `target` bytes, free.
 * Returns `{ bytes, fit, step, tries, report, warnings }`. Options are open
 * options plus `saveToTarget`'s.
 */
export function compressToTarget(data, target, opts) {
  guard();
  if (opts !== undefined) checkKeys(opts, [...OPEN_KEYS, ...TARGET_KEYS], "compress option");
  const { grayscale, xref, subsetFonts, trimVectors, clean, stripHidden, level, recompressFlate, encrypt, ...openOpts } = opts ?? {};
  const targetOpts = { grayscale, xref, subsetFonts, trimVectors, clean, stripHidden, level, recompressFlate, encrypt };
  targetPlan(target, targetOpts, TARGET_KEYS);
  const pdf = Pdf.open(data, openOpts);
  try {
    return { ...pdf.saveToTarget(target, targetOpts), warnings: pdf.warnings };
  } finally {
    pdf.free();
  }
}

/** One-shot `saveToTargetAsync`: as `compressToTarget`, plus `workers`. */
export async function compressToTargetAsync(data, target, opts) {
  guard();
  if (opts !== undefined) checkKeys(opts, [...OPEN_KEYS, ...TARGET_KEYS, "workers"], "compress option");
  const { grayscale, xref, subsetFonts, trimVectors, clean, stripHidden, level, recompressFlate, encrypt, workers, ...openOpts } = opts ?? {};
  const targetOpts = { grayscale, xref, subsetFonts, trimVectors, clean, stripHidden, level, recompressFlate, encrypt };
  targetPlan(target, targetOpts, TARGET_KEYS);
  const pdf = Pdf.open(data, openOpts);
  try {
    return { ...(await pdf.saveToTargetAsync(target, { ...targetOpts, workers })), warnings: pdf.warnings };
  } finally {
    pdf.free();
  }
}

const NODE = typeof process !== "undefined" && !!process.versions?.node;

function defaultWorkers() {
  const cores = globalThis.navigator?.hardwareConcurrency ?? 4;
  return Math.max(1, Math.min(8, cores));
}

/** One worker with a promise per job; `null` when it cannot start. */
async function startWorker() {
  let w;
  try {
    if (NODE) {
      // webpackIgnore, here and below: node: modules exist only in Node, and
      // module URLs are only known at run time, so the runtime imports them.
      const { Worker } = await import(/* webpackIgnore: true */ "node:worker_threads");
      w = new Worker(new URL("./worker.js", import.meta.url));
    } else if (typeof Worker !== "undefined") {
      w = new Worker(new URL("./worker.js", import.meta.url), { type: "module" });
    } else {
      return null;
    }
  } catch {
    return null;
  }
  const on = (ev, fn) => (NODE ? w.on(ev, fn) : w.addEventListener(ev, (e) => fn(ev === "message" ? e.data : e)));
  let waiting = null, dead = false;
  const fail = (e) => { dead = true; const p = waiting; waiting = null; p?.reject(e); };
  const ready = new Promise((resolve) => {
    on("message", (m) => {
      if (m === "ready") return resolve(true);
      const p = waiting; waiting = null; p?.resolve(m);
    });
    on("error", (e) => { resolve(false); fail(e); });
    // A Node worker that exits (out of memory, say) sends no error.
    if (NODE) on("exit", () => { resolve(false); fail(new Error("the worker exited")); });
  });
  if (!(await ready)) { w.terminate(); return null; }
  return {
    /** One message at a time; resolves to the worker's reply. */
    run(msg, transfer = []) {
      if (dead) return Promise.reject(new Error("the worker has stopped"));
      return new Promise((resolve, reject) => {
        waiting = { resolve, reject };
        w.postMessage(msg, transfer);
      });
    },
    terminate() { dead = true; w.terminate(); },
  };
}

/** Fill every job's result, on `n` workers when possible. */
async function runJobs(jobs, n) {
  const count = jobs.count();
  const size = Math.min(n, count);
  const pool = size > 1 ? (await Promise.all(Array.from({ length: size }, startWorker))).filter(Boolean) : [];
  try {
    if (pool.length === 0) {
      for (let i = 0; i < count; i++) jobs.setResult(i, rawRunImageJob(jobs.job(i)));
      return;
    }
    let next = 0;
    await Promise.all(pool.map(async (w) => {
      while (next < count) {
        const i = next++;
        let out;
        try { const job = jobs.job(i); out = await w.run(job, [job.buffer]); } catch { out = rawRunImageJob(jobs.job(i)); }
        jobs.setResult(i, out);
      }
    }));
  } finally {
    for (const w of pool) w.terminate();
  }
}

const RENDER_KEYS = ["scale", "dpi", "width", "height", "format", "background", "transparent", "annotations", "text", "region", "maxBytes", "layers"];
const POOL_RENDER_KEYS = [...RENDER_KEYS, "type", "quality", "signal"];
const CBZ_KEYS = [...RENDER_KEYS.filter((k) => k !== "region"), "pages", "type", "quality"];

/** A QuireError from its fields, as a worker sends them. */
const errorFrom = (e) => new QuireError(e.code, e.message, e.objId, e.offset);

/** Checked `RenderPool` render options: what a worker is sent. */
function poolRenderArgs(page, opts) {
  if (opts === null || typeof opts !== "object") throw invalid("render options must be an object");
  checkKeys(opts, POOL_RENDER_KEYS, "render option");
  renderArgs(page, opts, "");
  const type = opts.type ?? "pixels";
  const [quality] = imageArgs(type, opts, ["pixels", ...IMAGE_TYPES]);
  const signal = opts.signal;
  if (signal !== undefined && !(typeof signal === "object" && signal !== null && typeof signal.aborted === "boolean")) throw invalid("signal must be an AbortSignal");
  const render = {};
  for (const k of RENDER_KEYS) if (opts[k] !== undefined) render[k] = opts[k];
  // A copy: the page may wait, and a proxy can't be posted to a worker.
  if (render.layers !== undefined) render.layers = { ...render.layers };
  if (type !== "pixels") Object.assign(render, { type, quality });
  return { page, render, type, signal };
}

/** One page rendered with `pdf`, as a worker replies: the result and what to transfer. */
function renderWith(pdf, job) {
  if (job.type === "pixels") {
    const v = pdf.renderPageView(job.page, job.render);
    const data = v.data.slice();
    return [{ width: v.width, height: v.height, stride: v.stride, format: v.format, data }, [data.buffer]];
  }
  const r = pdf.renderPageImage(job.page, job.render);
  return [r, [r.data.buffer]];
}

/** An error as a worker sends it. */
function errorFields(e) {
  const q = e instanceof QuireError ? e : new QuireError("internal", String(e?.message ?? e));
  return { code: q.code, message: q.message, objId: q.objId, offset: q.offset };
}

/**
 * A render for a pool with a font loader, on a worker or this thread:
 * register `job.fonts`, the ones this thread hasn't had, render, and say
 * what the page lacked, which fonts it was drawn with and which the engine
 * refused (by their place in `job.fonts`).
 */
function renderLacking(pdf, job) {
  const rejected = [];
  // Only empty slots: this thread may have some of them.
  const had = fontSlots();
  job.fonts.forEach(([slot, bytes], i) => {
    if (had.includes(slot)) return;
    try { registerFont(slot, bytes); } catch (e) { rejected.push([i, errorFields(e)]); }
  });
  // What is left from earlier renders isn't this page's. `fresh`: this
  // thread's cache has glyphs it reported and still has no fonts for.
  takeMissing(pdf, job.fresh);
  const [ok, transfer] = renderWith(pdf, job);
  return [{ ok, missing: takeMissing(pdf, false), filled: fontSlots(), rejected }, transfer];
}

/** @internal The work behind worker.js's render messages. */
export async function poolWorkerMessage(state, m) {
  try {
    switch (m.op) {
      case "setup":
        for (const [slot, bytes] of m.fonts) registerFont(slot, bytes);
        for (const map of m.cidMaps) registerCidMap(map);
        if (m.codecs !== null) registerCodecs(await (await import(/* webpackIgnore: true */ m.codecs)).loadCodecs());
        if (m.fontInstructions !== null) registerFontInstructions(await (await import(/* webpackIgnore: true */ m.fontInstructions)).loadFontInstructions());
        return [{ ok: true }, []];
      case "open":
        state.pdf?.free();
        state.pdf = null;
        state.pdf = Pdf.open(m.data, m.options);
        return [{ ok: { pageCount: state.pdf.pageCount } }, []];
      case "render": {
        if (m.fonts !== undefined) return renderLacking(state.pdf, m);
        const [ok, transfer] = renderWith(state.pdf, m);
        return [{ ok }, transfer];
      }
      default:
        throw new QuireError("internal", `unknown worker message '${m.op}'`);
    }
  } catch (e) {
    return [{ error: errorFields(e) }, []];
  }
}

/**
 * Run `fn` as a new task. Not `setTimeout(fn, 0)`: timers wait 1 ms or
 * more, and browsers stretch nested ones to 4 ms.
 */
function nextTask(fn) {
  if (typeof setImmediate === "function") return void setImmediate(fn);
  const c = new MessageChannel();
  c.port1.onmessage = () => { c.port1.close(); fn(); };
  c.port2.postMessage(0);
}

function defaultRenderWorkers() {
  const cores = globalThis.navigator?.hardwareConcurrency ?? 4;
  return Math.max(1, Math.min(4, cores - 1));
}

/** Checked `fonts`, `cidMaps`, `codecs` and `fontInstructions` of `RenderPool.open`, as sent to each worker. */
function poolSetup(opts) {
  const fonts = [];
  if (opts.fonts !== undefined) {
    if (opts.fonts === null || typeof opts.fonts !== "object") throw invalid("fonts takes { slot: Uint8Array | Uint8Array[] }");
    for (const [slot, v] of Object.entries(opts.fonts)) {
      if (!FONT_SLOTS.includes(slot)) throw invalid(`unknown font slot '${slot}'; one of ${FONT_SLOTS.join(", ")}`);
      for (const data of Array.isArray(v) ? v : [v]) fonts.push([slot, toBytes(data)]);
    }
  }
  if (opts.cidMaps !== undefined && !Array.isArray(opts.cidMaps)) throw invalid("cidMaps takes an array of Uint8Array");
  const cidMaps = (opts.cidMaps ?? []).map(toBytes);
  const module = (value, name, what) => {
    if (value === undefined) return null;
    if (typeof value !== "string" && !(typeof URL !== "undefined" && value instanceof URL)) throw invalid(`${name} must be ${what}'s URL or package name`);
    return String(value);
  };
  const codecs = module(opts.codecs, "codecs", "the codecs module");
  const fontInstructions = module(opts.fontInstructions, "fontInstructions", "the instructions module");
  return { op: "setup", fonts, cidMaps, codecs, fontInstructions };
}

/**
 * Render pages of one document on Web Workers (worker_threads in Node) that
 * stay up (render-speed plan 3.1, D173). Each worker opens its own copy of
 * the document, so pages render side by side. Create with
 * `RenderPool.open`; `close()` (or `await using`) ends the workers.
 */
export class RenderPool {
  /** The document as given, for workers that start later. */
  #bytes;
  #options;
  #setup;
  /**
   * Live workers: `{ worker, restarted, had, stale }`. With a loader, `had`
   * numbers the last font sent to the worker, and `stale` says that its
   * glyph cache must go before the next page.
   */
  #slots = [];
  #idle = [];
  /** A Pdf on this thread, when no worker runs. */
  #local = null;
  #localBusy = false;
  /** As a worker's, but `had` stays 0: `clearFonts` here may drop fonts. */
  #localThread = { had: 0, stale: false };
  #queue = [];
  /** Jobs a worker is rendering. */
  #running = new Set();
  #closed = false;
  #pageCount;
  /** The `loadFonts` option as a list, or null. */
  #loader = null;
  /** The fonts it gave, as `[slot, bytes, number]`, numbered from 1. */
  #fonts = [];
  #loaded = 0;
  /** Slots loaded, or tried with nothing for them. */
  #have = new Set();
  /** Slot → the load under way for it. */
  #loading = new Map();
  /** Slot → why the engine refused the last font loaded for it. */
  #refused = new Map();
  /** Pages off the queue until a load settles. */
  #waiting = new Set();

  constructor(token) {
    if (token !== TOKEN) throw new TypeError("use RenderPool.open");
  }

  /**
   * Start the workers and open `data` in each. Takes `Pdf.open`'s options
   * plus `workers` (default: one less than the cores, 1–4; 0 renders on
   * this thread), and `fonts`, `cidMaps`, `codecs` and `fontInstructions` for
   * the workers (see `registerFonts`, `registerCidMaps`, `registerCodecs`,
   * `registerFontInstructions`; the last two are the URL or package name of
   * the codecs module and of its `./instructions` entry, which each worker
   * imports). Where no worker starts, pages render on this thread, and those
   * four are registered on it. `loadFonts` is what `Pdf.loadMissingFonts` takes: a
   * page that lacked fonts waits for them, holding no worker, and is
   * rendered again before it resolves. With no worker, the loaded fonts are
   * registered on this thread. What a page draws depends on the fonts loaded
   * so far. Rejects as `Pdf.open` throws when the document does not open.
   */
  static async open(data, opts = {}) {
    guard();
    if (opts === null || typeof opts !== "object") throw invalid("RenderPool.open options must be an object");
    checkKeys(opts, [...OPEN_KEYS, "workers", "fonts", "cidMaps", "codecs", "fontInstructions", "loadFonts"], "render pool option");
    const { workers, fonts, cidMaps, codecs, fontInstructions, loadFonts, ...options } = opts;
    openArgs(options);
    const n = workers === undefined ? defaultRenderWorkers() : workers;
    if (!Number.isInteger(n) || n < 0 || n > 64) throw invalid("workers must be an integer 0-64");
    const pool = new RenderPool(TOKEN);
    // A copy, so the caller can reuse their buffer. Not `slice()`: a Node
    // Buffer's is a view.
    pool.#bytes = new Uint8Array(toBytes(data));
    pool.#options = options;
    pool.#setup = poolSetup({ fonts, cidMaps, codecs, fontInstructions });
    if (loadFonts !== undefined) pool.#loader = loaderList(loadFonts);
    const started = await Promise.all(Array.from({ length: n }, () => pool.#startOne()));
    const failed = started.find((s) => s?.error);
    if (failed) {
      for (const s of started) s?.worker?.terminate();
      throw failed.error;
    }
    for (const s of started) {
      if (s === null) continue;
      pool.#pageCount = s.pageCount;
      const slot = { worker: s.worker, restarted: false, had: 0, stale: false };
      pool.#slots.push(slot);
      pool.#idle.push(slot);
    }
    if (pool.#slots.length === 0) await pool.#goLocal();
    return pool;
  }

  /** A started worker with the document open, `{ error }` if the document doesn't open, or null. */
  async #startOne() {
    const worker = await startWorker();
    if (worker === null) return null;
    try {
      const set = await worker.run(this.#setup);
      if (set.error) throw errorFrom(set.error);
      const data = new Uint8Array(this.#bytes);
      const opened = await worker.run({ op: "open", data, options: this.#options }, [data.buffer]);
      if (opened.error) { worker.terminate(); return { error: errorFrom(opened.error) }; }
      return { worker, pageCount: opened.ok.pageCount };
    } catch (e) {
      worker.terminate();
      // A setup that fails (a bad font, say) fails the same on this thread.
      if (e instanceof QuireError) return { error: e };
      return null;
    }
  }

  /** Render on this thread from now on. */
  async #goLocal() {
    if (this.#local !== null) return;
    const { fonts, cidMaps, codecs, fontInstructions } = this.#setup;
    for (const [slot, bytes] of fonts) registerFont(slot, bytes);
    for (const map of cidMaps) registerCidMap(map);
    if (codecs !== null) registerCodecs(await (await import(/* webpackIgnore: true */ codecs)).loadCodecs());
    if (fontInstructions !== null) registerFontInstructions(await (await import(/* webpackIgnore: true */ fontInstructions)).loadFontInstructions());
    this.#local = Pdf.open(this.#bytes, this.#options);
    this.#pageCount = this.#local.pageCount;
  }

  /** The number of pages. */
  get pageCount() { return this.#pageCount; }

  /** Workers running; 0 when pages render on this thread. */
  get workers() { return this.#slots.length; }

  #submit(job) {
    return new Promise((resolve, reject) => {
      if (this.#closed) throw new QuireError("freed", "this RenderPool is closed");
      if (job.signal?.aborted) throw job.signal.reason;
      const entry = { ...job, resolve, reject, asked: new Set() };
      // Aborting drops the page at once if it is still waiting.
      job.signal?.addEventListener("abort", () => {
        const i = this.#queue.indexOf(entry);
        if (i >= 0) this.#queue.splice(i, 1);
        else if (!this.#waiting.delete(entry)) return;
        reject(job.signal.reason);
      }, { once: true });
      this.#queue.push(entry);
      this.#pump();
    });
  }

  #pump() {
    if (this.#local !== null) {
      if (this.#localBusy || this.#queue.length === 0) return;
      this.#localBusy = true;
      // One page per task, so the thread can do other work between pages.
      nextTask(() => {
        this.#localBusy = false;
        const job = this.#next();
        if (job) {
          try {
            if (this.#loader === null) job.resolve(renderWith(this.#local, job)[0]);
            else this.#drawn(job, this.#localThread, renderLacking(this.#local, this.#message(job, this.#localThread))[0]);
          } catch (e) {
            job.reject(e);
          }
        }
        this.#pump();
      });
      return;
    }
    while (this.#idle.length > 0) {
      const job = this.#next();
      if (!job) return;
      this.#dispatch(this.#idle.pop(), job);
    }
  }

  /** What `thread` is sent to render `job`. */
  #message(job, thread) {
    const message = { op: "render", page: job.page, render: job.render, type: job.type };
    if (this.#loader === null) return message;
    message.fonts = job.sent = this.#fonts.filter((f) => f[2] > thread.had);
    job.had = this.#loaded;
    message.fresh = thread.stale;
    // Until the reply says otherwise: a failed render may have reported some.
    thread.stale = true;
    return message;
  }

  /** `job` was rendered by `thread` for a pool with a loader. */
  #drawn(job, thread, reply) {
    // Refused by the engine: forget them, so a page that needs them loads
    // them again. This page may only have carried them.
    for (const [i, e] of reply.rejected) {
      const font = job.sent[i];
      const at = this.#fonts.indexOf(font);
      if (at < 0) continue;
      this.#fonts.splice(at, 1);
      this.#have.delete(font[0]);
      this.#refused.set(font[0], errorFrom(e));
    }
    job.picture = reply.ok;
    job.missing = reply.missing;
    job.filled = reply.filled;
    // The cache keeps what it has reported: while fonts for that are still to
    // come, or failed, the next page starts afresh to report them again.
    thread.stale = reply.rejected.length > 0 || this.#wants(job).length > 0;
    this.#settle(job);
  }

  /** The slots to load now for what `job`'s picture lacked. */
  #wants(job) {
    return slotsFor(job.missing, (s) => this.#have.has(s) || job.filled.includes(s));
  }

  /**
   * Draw `job` again, ahead of the pages not yet drawn, if fonts have arrived
   * since it was; else load what it lacks, holding no worker; else resolve
   * it. After a failed load it is drawn once more at most.
   */
  #settle(job) {
    const again = !job.last && job.missing.length > 0 && this.#loaded > job.had;
    const wants = again || job.fontError !== undefined ? [] : this.#wants(job);
    // One load of a slot a page: what it got for the others was refused.
    const slots = wants.filter((s) => !job.asked.has(s));
    if (!again && slots.length === 0) {
      if (wants.length > 0) job.fontError = this.#refused.get(wants[0]);
      return job.resolve(job.fontError === undefined ? job.picture : { ...job.picture, fontError: job.fontError });
    }
    if (job.signal?.aborted) return job.reject(job.signal.reason);
    if (again) {
      job.last = job.fontError !== undefined;
      const at = this.#queue.findIndex((j) => !j.picture);
      this.#queue.splice(at < 0 ? this.#queue.length : at, 0, job);
      return;
    }
    for (const s of slots) job.asked.add(s);
    this.#waiting.add(job);
    // Closing or aborting takes it from `#waiting`: the load may never end.
    const resume = () => {
      if (!this.#waiting.delete(job)) return;
      this.#settle(job);
      this.#pump();
    };
    this.#load(slots).then(resume, (e) => {
      job.fontError = e ?? new QuireError("internal", "the font loader failed");
      resume();
    });
  }

  /** Load `slots`, each once however many pages ask; rejects if any fails. */
  async #load(slots) {
    const loads = await Promise.allSettled(slots.map((slot) => {
      let load = this.#loading.get(slot);
      if (load === undefined) {
        load = loadSlot(this.#loader, slot).then((fonts) => {
          this.#loading.delete(slot);
          this.#have.add(slot);
          for (const data of fonts) this.#fonts.push([slot, data, ++this.#loaded]);
        }, (e) => {
          this.#loading.delete(slot);
          throw e;
        });
        this.#loading.set(slot, load);
      }
      return load;
    }));
    const failed = loads.find((r) => r.status === "rejected");
    if (failed) throw failed.reason;
  }

  /** The next job not yet cancelled, or undefined. */
  #next() {
    for (;;) {
      const job = this.#queue.shift();
      if (!job || !job.signal?.aborted) return job;
      job.reject(job.signal.reason);
    }
  }

  async #dispatch(slot, job) {
    let reply, had;
    this.#running.add(job);
    try {
      const message = this.#message(job, slot);
      had = slot.had;
      if (message.fonts) {
        slot.had = job.had;
        // Copies, which the worker takes over.
        message.fonts = message.fonts.map(([name, data]) => [name, new Uint8Array(data)]);
      }
      reply = await slot.worker.run(message, message.fonts?.map(([, data]) => data.buffer));
    } catch (e) {
      this.#running.delete(job);
      if (this.#closed) return job.reject(new QuireError("freed", "this RenderPool is closed"));
      job.reject(new QuireError("internal", `the render worker stopped: ${e?.message ?? e}`));
      return this.#replace(slot);
    }
    this.#running.delete(job);
    // `close` has rejected the page.
    if (this.#closed) return;
    if (reply.error) {
      // It didn't say which fonts were refused: send them again.
      slot.had = had;
      job.reject(errorFrom(reply.error));
    } else if (this.#loader === null) job.resolve(reply.ok);
    else this.#drawn(job, slot, reply);
    this.#idle.push(slot);
    this.#pump();
  }

  /** A worker stopped: start another once per slot, else carry on without it. */
  async #replace(slot) {
    slot.worker.terminate();
    const again = slot.restarted ? null : await this.#startOne();
    if (this.#closed) { again?.worker?.terminate(); return; }
    if (again?.worker) {
      Object.assign(slot, { worker: again.worker, restarted: true, had: 0, stale: false });
      this.#idle.push(slot);
    } else {
      this.#slots.splice(this.#slots.indexOf(slot), 1);
      if (this.#slots.length === 0) {
        try {
          await this.#goLocal();
        } catch (e) {
          for (const job of [...this.#queue.splice(0), ...this.#waiting]) job.reject(e);
          this.#waiting.clear();
          return;
        }
      }
    }
    this.#pump();
  }

  /**
   * Render page `page` (0-based). Takes `renderPage`'s options plus `type`:
   * "pixels" (default, resolves as `renderPage`), "png", "jpeg", "pnm" or
   * "pam" (resolve as `renderPageImage`), `quality` for JPEG, and `signal`, an
   * `AbortSignal` that drops the page while it waits for a worker.
   */
  renderPage(page, opts = {}) {
    try {
      return this.#submit(poolRenderArgs(page, opts));
    } catch (e) {
      return Promise.reject(e);
    }
  }

  /**
   * Render `pages` (0-based), yielding `{ page, ...result }` for each in
   * the order they finish, or `{ page, error }` for a page that fails.
   * Takes `renderPage`'s options. Aborting `signal`, or leaving the loop
   * early, drops the pages not yet started; aborting throws its reason.
   */
  async *render(pages, opts = {}) {
    if (pages === null || typeof pages?.[Symbol.iterator] !== "function") throw invalid("pages must be an iterable of page numbers");
    const list = [...pages];
    const jobs = list.map((page) => poolRenderArgs(page, opts));
    const signal = jobs[0]?.signal;
    const mine = new AbortController();
    const done = [];
    let wake = null;
    const settle = (r) => { done.push(r); wake?.(); wake = null; };
    const onAbort = () => { mine.abort(signal.reason); wake?.(); wake = null; };
    signal?.addEventListener("abort", onAbort);
    try {
      for (const job of jobs) {
        this.#submit({ ...job, signal: mine.signal }).then((r) => settle({ page: job.page, ...r }), (error) => settle({ page: job.page, error }));
      }
      for (let n = 0; n < list.length; n++) {
        while (done.length === 0 && !signal?.aborted) await new Promise((r) => { wake = r; });
        if (signal?.aborted) throw signal.reason;
        yield done.shift();
      }
    } finally {
      signal?.removeEventListener("abort", onAbort);
      // Pages still queued are dropped; their rejections are already handled.
      if (!mine.signal.aborted) mine.abort();
    }
  }

  /** End the workers. Pages still waiting reject; later calls reject. */
  async close() {
    if (this.#closed) return;
    this.#closed = true;
    for (const slot of this.#slots) slot.worker.terminate();
    this.#slots = [];
    this.#idle = [];
    // A terminated Web Worker never replies, so pages it was rendering reject here.
    for (const job of [...this.#queue.splice(0), ...this.#running, ...this.#waiting]) job.reject(new QuireError("freed", "this RenderPool is closed"));
    this.#running.clear();
    this.#waiting.clear();
    this.#fonts = [];
    this.#local?.free();
    this.#local = null;
  }

  [Symbol.asyncDispose]() { return this.close(); }
}

/** One-shot images → PDF: build, save, free. Options: images options plus save options. */
export function imagesToPdf(images, opts) {
  guard();
  const { xref, compress, images: img, encrypt, trimVectors, clean, grayscaleContent, grayscale, stripHidden, ...rest } = opts ?? {};
  if (opts !== undefined) checkKeys(opts, [...IMAGES_KEYS, ...SAVE_KEYS], "images-to-pdf option");
  const saveOpts = { xref, compress, images: img, encrypt, trimVectors, clean, grayscaleContent, grayscale, stripHidden };
  saveArg(saveOpts);
  const pdf = Pdf.fromImages(images, rest);
  try {
    return { bytes: pdf.save(saveOpts), warnings: pdf.warnings };
  } finally {
    pdf.free();
  }
}

export function version() { guard(); return rawVersion(); }

const FONT_SLOTS = [
  "sans", "sans-bold", "sans-italic", "sans-bolditalic",
  "serif", "serif-bold", "serif-italic", "serif-bolditalic",
  "mono", "mono-bold", "mono-italic", "mono-bolditalic",
  "symbol", "dingbats", "cjk-japanese", "cjk-korean", "cjk-simplified", "cjk-traditional",
];

/**
 * Add a substitute font for text whose font isn't embedded (#116, D66):
 * `.ttf`/`.otf` or `.pfb`/`.pfa` bytes for one slot. A slot can hold several
 * fonts, tried in order. Applies to every later render in this WASM
 * instance (each worker registers its own).
 */
export function registerFont(slot, data) {
  if (!FONT_SLOTS.includes(slot)) throw invalid(`unknown font slot '${slot}'; one of ${FONT_SLOTS.join(", ")}`);
  const bytes = toBytes(data);
  call(() => rawRegisterFont(slot, bytes));
  fontsStamp++;
}

/**
 * `registerFont` for each entry of `{ slot: bytes | bytes[] }`, e.g. what
 * `loadFonts()` from @sahil_fruitwala/quire-pdf-fonts resolves to.
 */
export function registerFonts(fonts) {
  if (fonts === null || typeof fonts !== "object") throw invalid("registerFonts takes { slot: Uint8Array | Uint8Array[] }");
  for (const [slot, v] of Object.entries(fonts)) {
    for (const data of Array.isArray(v) ? v : [v]) registerFont(slot, data);
  }
}

/** Remove every registered substitute font. */
export function clearFonts() {
  call(() => rawClearFonts());
  fontsStamp++;
}

/** The slots holding at least one registered font. */
export function fontSlots() { return call(() => JSON.parse(rawFontSlots())); }

// The engine records what it had no font for as `slot << 16 | block`, a
// block being 64 code points. Which fonts a block needs goes by the scripts
// in it, as [first, last] ranges.
const HANGUL = [[0x1100, 0x11ff], [0x3140, 0x318f], [0xa960, 0xa97f], [0xac00, 0xd7ff]];
const KANA = [[0x3040, 0x30ff], [0x31f0, 0x31ff], [0xff80, 0xff9f]];
const HAN = [[0x2e80, 0x303f], [0x3100, 0x312f], [0x31a0, 0x31ef], [0x3200, 0x9fff], [0xf900, 0xfaff], [0xfe30, 0xfe4f], [0xff00, 0xffef], [0x20000, 0x323af]];
const SYMBOLS = [[0x0370, 0x03ff], [0x2000, 0x2bff], [0x1d400, 0x1d7ff], [0x1f000, 0x1fbff], [0xf6c0, 0xf8ff]];
const holds = (block, ranges) => ranges.some(([first, last]) => block <= last && block + 63 >= first);

/**
 * @internal The slots to load now for the engine's `missing` entries, given
 * `has(slot)`: registered, or tried already. For each slot the fonts asked
 * for, the text takes the first step of its kind with something left to
 * load: a later step is only for glyphs still missing after the earlier one.
 * No more than one CJK font of a kind at a time: each is 4.5–8 MB. A CJK
 * font's own slot comes before any other.
 */
export function slotsFor(missing, has) {
  const wanted = new Map();
  for (const entry of missing) {
    const slot = FONT_SLOTS[entry >>> 16];
    if (slot === undefined) continue;
    if (!wanted.has(slot)) wanted.set(slot, []);
    wanted.get(slot).push((entry & 0xffff) * 64);
  }
  const out = new Set();
  const take = (...steps) => {
    const left = steps.map((step) => step.filter((s) => !has(s))).find((step) => step.length > 0);
    for (const s of left ?? []) out.add(s);
  };
  for (const [slot, blocks] of wanted) {
    const any = (ranges) => blocks.some((b) => holds(b, ranges));
    if (slot.startsWith("cjk-")) {
      // Latin draws in sans: no reason to fetch a CJK font for it.
      if (blocks.every((b) => b < 0x250)) take(["sans"]);
      else if (!has(slot)) out.add(slot);
      else {
        if (any(SYMBOLS)) take(["symbol"], ["dingbats"]);
        if (any(HANGUL)) take(["cjk-korean"]);
        if (any(HAN)) take(["cjk-simplified"], ["cjk-traditional"]);
      }
      continue;
    }
    if (any(HANGUL)) take(["cjk-korean"]);
    if (any(KANA)) take(["cjk-japanese"], ["cjk-simplified"], ["cjk-traditional"]);
    else if (any(HAN)) take(["cjk-simplified"], ["cjk-traditional"], ["cjk-japanese"], ["cjk-korean"]);
    if (blocks.some((b) => !holds(b, HANGUL) && !holds(b, KANA) && !holds(b, HAN))) {
      // Symbol's Greek and text are drawn in the serif face first.
      const own = slot === "symbol" ? ["serif", "symbol"] : [slot];
      take(own, ...(any(SYMBOLS) ? [["symbol"], ["dingbats"]] : []));
    }
  }
  return FONT_SLOTS.filter((s) => out.has(s));
}

/** `loader` as a list of functions; "cdn" in it is `loadCdnFonts`. */
function loaderList(loader) {
  const list = (Array.isArray(loader) ? loader : [loader]).map((f) => (f === "cdn" ? loadCdnFonts : f));
  if (list.length === 0 || !list.every((f) => typeof f === "function")) throw invalid("the font loader must be a function, \"cdn\", or an array of them");
  return list;
}

/**
 * The fonts for `slot`, copied, from the first loader that has one; none if
 * no loader does. One that throws, rejects, or gives something that can't be
 * copied doesn't have it: if no other does, this rejects with the first such
 * error.
 */
async function loadSlot(loaders, slot) {
  let failed;
  for (const load of loaders) {
    try {
      const found = [(await load({ slots: [slot] }))?.[slot] ?? []].flat();
      if (found.length > 0) return found.map((data) => new Uint8Array(toBytes(data)));
    } catch (reason) {
      failed ??= { reason };
    }
  }
  if (failed) throw failed.reason;
  return [];
}

/**
 * Add one of Adobe's CMaps, from @sahil_fruitwala/quire-pdf-cmaps: a CID →
 * Unicode map for a character collection (#125, D107), such as
 * `Adobe-Japan1-UCS2`, or a predefined code → CID encoding, such as
 * `90ms-RKSJ-H` (#268). Text in a composite font of that collection with no
 * `/ToUnicode`, and an Identity encoding or an added one, then extracts (and
 * draws with substitute fonts) instead of giving U+FFFD. Applies to documents
 * opened later in this WASM instance. Returns the collection, e.g.
 * `"Adobe-Japan1"`, or the encoding's name.
 */
export function registerCidMap(data) {
  const bytes = toBytes(data);
  return call(() => rawRegisterCidMap(bytes));
}

/** `registerCidMap` for each map, e.g. what `loadCidMaps()` from @sahil_fruitwala/quire-pdf-cmaps resolves to. */
export function registerCidMaps(maps) {
  if (!Array.isArray(maps)) throw invalid("registerCidMaps takes an array of Uint8Array");
  return maps.map((m) => registerCidMap(m));
}

/** Remove every registered CMap. */
export function clearCidMaps() { call(() => rawClearCidMaps()); }

/**
 * Use the image decoders of the optional @sahil_fruitwala/quire-pdf-codecs
 * module (D68, D112, D113): what its `loadCodecs()` resolves to. Pages then
 * draw JBIG2 and JPEG 2000 images, which are otherwise left blank. Applies
 * to every later render in this WASM instance; each worker registers its
 * own.
 */
export function registerCodecs(codecs) {
  guard();
  if (codecs === null || typeof codecs !== "object" || typeof codecs.jbig2 !== "function") {
    throw invalid("registerCodecs takes what loadCodecs() from @sahil_fruitwala/quire-pdf-codecs resolves to");
  }
  setCodecs(codecs);
  rawSetJbig2Codec(true);
  rawSetJpxCodec(typeof codecs.jpx === "function");
  rawSetWebpCodec(typeof codecs.webp === "function");
}

/**
 * Stop using registered codecs: JBIG2 and JPEG 2000 images are left blank
 * again, and WebP files are refused.
 */
export function clearCodecs() {
  guard();
  setCodecs(null);
  rawSetJbig2Codec(false);
  rawSetJpxCodec(false);
  rawSetWebpCodec(false);
}

/**
 * Use the text shaper of the optional @sahil_fruitwala/quire-pdf-codecs
 * package (D273): what `loadShaper()` from its `./shaping` entry resolves
 * to. Arabic, Hebrew, Indic, Thai and other such text written with an
 * embedded font is then shaped and ordered right to left. Applies to every
 * later draw in this WASM instance.
 */
export function registerShaper(shaper) {
  guard();
  if (typeof shaper?.shape !== "function") {
    throw invalid("registerShaper takes what loadShaper() from @sahil_fruitwala/quire-pdf-codecs/shaping resolves to");
  }
  setShaper(shaper);
}

/** Stop using the registered shaper. */
export function clearShaper() {
  guard();
  setShaper(null);
}

/**
 * Run the TrueType instructions of fonts that can't be drawn without them
 * (DFKaiShu, MingLiU and such), with the optional
 * @sahil_fruitwala/quire-pdf-codecs package (D303): what
 * `loadFontInstructions()` from its `./instructions` entry resolves to.
 * Without it those fonts are drawn as they are stored, with parts of glyphs
 * missing or out of place. Applies to every later render in this WASM
 * instance.
 */
export function registerFontInstructions(instructions) {
  guard();
  if (typeof instructions?.open !== "function") {
    throw invalid("registerFontInstructions takes what loadFontInstructions() from @sahil_fruitwala/quire-pdf-codecs/instructions resolves to");
  }
  setInstructions(instructions);
  rawSetFontInstructions(true);
}

/** Stop using the registered TrueType instructions. */
export function clearFontInstructions() {
  guard();
  setInstructions(null);
  rawSetFontInstructions(false);
}
/**
 * The size of an image as `placeImage` draws it (D220, D229): a JPEG's or
 * PNG's header, or the decoded BMP, GIF, TIFF or WebP:
 * `{ width, height, format, orientation }`, `width` and `height` in
 * pixels with the EXIF orientation applied. Throws `QuireError` for anything
 * else.
 */
export function imageInfo(bytes) {
  guard();
  const data = toBytes(bytes);
  const [width, height, f, orientation] = call(() => rawImageInfo(data));
  const format = ["jpeg", "png", "bmp", "gif", "tiff", "webp"][f];
  return { width, height, format, orientation };
}
export function looksLikePdf(bytes) { guard(); return rawLooks(toBytes(bytes)); }
export function detectFormat(bytes) { guard(); return rawDetect(toBytes(bytes)); }

/**
 * A `signer` for `Pdf.sign` from a WebCrypto private key: RSASSA-PKCS1-v1_5
 * (imported with the same hash as the signature's digest) or ECDSA.
 */
export function webCryptoSigner(key, subtle = globalThis.crypto?.subtle) {
  if (!subtle) throw invalid("WebCrypto is not available");
  const alg = key?.algorithm?.name;
  return async (data, info) => {
    if (alg === "RSASSA-PKCS1-v1_5") {
      if (info.keyType !== "RSA") throw invalid("the key is RSA but the certificate is not");
      if (key.algorithm.hash?.name !== info.digestAlgorithm) throw invalid(`the RSA key was imported for ${key.algorithm.hash?.name}, not ${info.digestAlgorithm}`);
      return new Uint8Array(await subtle.sign({ name: alg }, key, data));
    }
    if (alg === "ECDSA") {
      if (info.keyType !== "ECDSA") throw invalid("the key is ECDSA but the certificate is not");
      return new Uint8Array(await subtle.sign({ name: "ECDSA", hash: info.digestAlgorithm }, key, data));
    }
    throw invalid("the key must be RSASSA-PKCS1-v1_5 or ECDSA");
  };
}
