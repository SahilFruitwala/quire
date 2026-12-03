// PDF object values for the object API (#142, D143), and their binary form
// (`quire_pdf::wire`) across the WASM boundary.
//
// Values are copies: reading an object never gives a handle into the
// document, so nothing here can outlive or corrupt it.
import { QuireError } from "./api.js";

const invalid = (msg) => new QuireError("invalid-argument", msg);
const TOKEN = Symbol("quire-internal");
const utf8 = new TextEncoder();
const utf8Strict = new TextDecoder("utf-8", { fatal: true });

// ---- names ----------------------------------------------------------------

/** Name bytes as a string: UTF-8 where valid, `#xx` for `#`, whitespace,
 * controls and (in invalid UTF-8) every byte past 0x7f. Exact both ways. */
function nameText(b) {
  let plain = true;
  for (const x of b) if (x < 0x21 || x > 0x7e || x === 0x23) { plain = false; break; }
  if (plain) return String.fromCharCode(...b);
  let valid = true;
  try { utf8Strict.decode(b); } catch { valid = false; }
  let s = "";
  let run = [];
  const flush = () => { if (run.length) { s += utf8Strict.decode(new Uint8Array(run)); run = []; } };
  for (const x of b) {
    if (x < 0x21 || x === 0x7f || x === 0x23 || (x > 0x7f && !valid)) {
      flush();
      s += "#" + x.toString(16).toUpperCase().padStart(2, "0");
    } else run.push(x);
  }
  flush();
  return s;
}

/** The bytes `nameText` stands for. */
function nameBytes(s) {
  if (!s.includes("#")) return utf8.encode(s);
  const out = [];
  for (let i = 0; i < s.length;) {
    if (s[i] === "#") {
      const h = s.slice(i + 1, i + 3);
      if (!/^[0-9a-fA-F]{2}$/.test(h)) throw invalid(`'#' in a name must be followed by two hex digits: ${JSON.stringify(s)}`);
      out.push(parseInt(h, 16));
      i += 3;
    } else {
      const cp = s.codePointAt(i);
      const ch = String.fromCodePoint(cp);
      out.push(...utf8.encode(ch));
      i += ch.length;
    }
  }
  return new Uint8Array(out);
}

// Interned without leaking: a server reading many untrusted files would
// otherwise keep every distinct name forever.
const names = new Map();
const unname = new FinalizationRegistry((key) => {
  if (names.get(key)?.deref() === undefined) names.delete(key);
});

/** A PDF name. Interned: `PdfName.of("Page") === PdfName.of("Page")`. */
export class PdfName {
  #bytes;
  constructor(token, name, bytes) {
    if (token !== TOKEN) throw new TypeError("use PdfName.of(name)");
    this.name = name;
    this.#bytes = bytes;
    Object.freeze(this);
  }
  /** `name` without the slash; `#xx` stands for byte xx (`#23` for `#`). */
  static of(name) {
    if (name instanceof PdfName) return name;
    if (typeof name !== "string") throw invalid("a name must be a string");
    const hit = names.get(name)?.deref();
    if (hit) return hit;
    const bytes = nameBytes(name);
    const key = nameText(bytes); // canonical spelling, so "#41" and "A" are one name
    const canon = names.get(key)?.deref();
    if (canon) return canon;
    const n = new PdfName(TOKEN, key, bytes);
    names.set(key, new WeakRef(n));
    unname.register(n, key);
    return n;
  }
  /** The name's bytes (a copy). */
  get bytes() { return this.#bytes.slice(); }
  toString() { return "/" + this.name; }
  /** @internal */ static fromBytes(b) {
    const key = nameText(b);
    return names.get(key)?.deref() ?? PdfName.of(key);
  }
  /** @internal */ get rawBytes() { return this.#bytes; }
}

// ---- strings --------------------------------------------------------------

// PDFDocEncoding codes that differ from Latin-1 (ISO 32000-1 Annex D.2).
const DOC_LOW = "˘ˇˆ˙˝˛˚˜"; // 0x18–0x1f
const DOC_HIGH = "•†‡…—–ƒ⁄‹›−‰„“”‘’‚™ﬁﬂŁŒŠŸŽıłœšž\u009f€"; // 0x80–0xa0

/** A PDF string: `bytes` as stored, `hex` for `<…>` form. */
export class PdfString {
  constructor(bytes, opts) {
    if (!(bytes instanceof Uint8Array)) throw invalid("PdfString bytes must be a Uint8Array");
    this.bytes = bytes;
    this.hex = opts?.hex === true;
  }
  /** A text string: PDFDocEncoding when every character fits it as
   * Latin-1, else UTF-16BE with a byte-order mark (as Quire writes text). */
  static text(s) {
    if (typeof s !== "string") throw invalid("text must be a string");
    let latin = true;
    for (const ch of s) {
      const c = ch.codePointAt(0);
      if (!((c >= 0x20 && c <= 0x7e) || c === 9 || c === 10 || c === 13 || (c >= 0xa1 && c <= 0xff && c !== 0xad))) { latin = false; break; }
    }
    if (latin) return new PdfString(Uint8Array.from(s, (ch) => ch.charCodeAt(0)));
    const b = new Uint8Array(2 + s.length * 2);
    b[0] = 0xfe; b[1] = 0xff;
    for (let i = 0; i < s.length; i++) { const u = s.charCodeAt(i); b[2 + 2 * i] = u >> 8; b[3 + 2 * i] = u & 255; }
    return new PdfString(b);
  }
  /** The bytes read as a text string (UTF-16 or UTF-8 with a byte-order
   * mark, else PDFDocEncoding). */
  get text() {
    const b = this.bytes;
    if (b[0] === 0xfe && b[1] === 0xff) return new TextDecoder("utf-16be").decode(b.subarray(2));
    if (b[0] === 0xff && b[1] === 0xfe) return new TextDecoder("utf-16le").decode(b.subarray(2));
    if (b[0] === 0xef && b[1] === 0xbb && b[2] === 0xbf) return new TextDecoder().decode(b.subarray(3));
    let s = "";
    for (const x of b) s += x >= 0x18 && x <= 0x1f ? DOC_LOW[x - 0x18] : x >= 0x80 && x <= 0xa0 ? DOC_HIGH[x - 0x80] : String.fromCharCode(x);
    return s;
  }
  toString() { return this.text; }
}

// ---- references and streams ----------------------------------------------

/** An indirect reference. */
export class PdfRef {
  constructor(num, gen = 0) {
    // 0 is allowed: files refer to it, and it reads as null.
    if (!Number.isInteger(num) || num < 0 || num > 0xffffffff) throw invalid("an object number must be a non-negative integer");
    if (!Number.isInteger(gen) || gen < 0 || gen > 65535) throw invalid("a generation must be an integer from 0 to 65535");
    this.num = num;
    this.gen = gen;
    Object.freeze(this);
  }
  equals(other) { return other instanceof PdfRef && other.num === this.num && other.gen === this.gen; }
  toString() { return `${this.num} ${this.gen} R`; }
}

/** A stream as `object` reads it: the dictionary only. Read its data with
 * `Pdf.streamData` and write it with `Pdf.setStream`. */
export class PdfStream {
  constructor(dict) { this.dict = dict; }
}

/** `ref` as a `PdfRef`; a plain number means generation 0. */
export function toRef(ref) {
  if (ref instanceof PdfRef) return ref;
  if (typeof ref === "number") return new PdfRef(ref);
  throw invalid("expected a PdfRef or an object number");
}

// ---- binary form ----------------------------------------------------------

const MIN_I64 = -(2n ** 63n), MAX_I64 = 2n ** 63n - 1n;

/** Decode a value from Rust. */
export function decodeValue(bytes) {
  const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  let p = 0;
  const u32 = () => { const v = dv.getUint32(p, true); p += 4; return v; };
  const take = () => { const n = u32(); const b = bytes.subarray(p, p + n); p += n; return b; };
  const dict = () => {
    const d = Object.create(null);
    for (let n = u32(); n > 0; n--) { const k = nameText(take()); d[k] = value(); }
    return d;
  };
  function value() {
    const t = bytes[p++];
    switch (t) {
      case 0: return null;
      case 1: return false;
      case 2: return true;
      case 3: { const v = dv.getBigInt64(p, true); p += 8; return v >= -(2n ** 53n - 1n) && v <= 2n ** 53n - 1n ? Number(v) : v; }
      case 4: { const v = dv.getFloat64(p, true); p += 8; return v; }
      case 5: return PdfName.fromBytes(take());
      case 6: case 7: return new PdfString(take().slice(), { hex: t === 7 });
      case 8: { const a = []; for (let n = u32(); n > 0; n--) a.push(value()); return a; }
      case 9: return dict();
      case 10: { const num = u32(); const gen = u32(); return new PdfRef(num, gen); }
      case 11: return new PdfStream(dict());
      default: throw new QuireError("internal", `unknown object tag ${t}`);
    }
  }
  return value();
}

// Deeper than any limit Rust accepts (D14 nesting depth), and a guard
// against cyclic JS values.
const MAX_DEPTH = 1000;

/** Encode a JS value for Rust; `dictOnly` writes a dictionary's entries
 * without its tag (for stream dictionaries). */
export function encodeValue(v, dictOnly = false) {
  let buf = new Uint8Array(256);
  let dv = new DataView(buf.buffer);
  let p = 0;
  const room = (n) => {
    if (p + n <= buf.length) return;
    const next = new Uint8Array(Math.max(buf.length * 2, p + n));
    next.set(buf);
    buf = next;
    dv = new DataView(buf.buffer);
  };
  const tag = (t) => { room(1); buf[p++] = t; };
  const u32 = (n) => { room(4); dv.setUint32(p, n, true); p += 4; };
  const bytes = (b) => { u32(b.length); room(b.length); buf.set(b, p); p += b.length; };
  const int = (n) => { tag(3); room(8); dv.setBigInt64(p, n, true); p += 8; };
  const entries = (o, depth) => {
    const keys = Object.keys(o).filter((k) => o[k] !== undefined);
    u32(keys.length);
    for (const k of keys) { bytes(nameBytes(k)); value(o[k], depth); }
  };
  function value(x, depth) {
    if (depth > MAX_DEPTH) throw invalid("value nested too deeply (or cyclic)");
    const d = depth + 1;
    if (x === null) return tag(0);
    switch (typeof x) {
      case "boolean": return tag(x ? 2 : 1);
      case "number":
        if (!Number.isFinite(x)) throw invalid("a number must be finite");
        if (Number.isSafeInteger(x)) return int(BigInt(x));
        tag(4); room(8); dv.setFloat64(p, x, true); p += 8; return;
      case "bigint":
        if (x < MIN_I64 || x > MAX_I64) throw invalid("an integer must fit in 64 bits");
        return int(x);
      case "string": { const s = PdfString.text(x); tag(6); return bytes(s.bytes); }
      case "object": break;
      default: throw invalid(`a ${typeof x} can't be written to a PDF`);
    }
    if (x instanceof PdfName) { tag(5); return bytes(x.rawBytes); }
    if (x instanceof PdfString) {
      if (!(x.bytes instanceof Uint8Array)) throw invalid("PdfString bytes must be a Uint8Array");
      tag(x.hex ? 7 : 6); return bytes(x.bytes);
    }
    if (x instanceof PdfRef) { tag(10); u32(x.num); u32(x.gen); return; }
    if (x instanceof PdfStream) throw invalid("a stream must be its own object: write it with setStream or addStream");
    if (Array.isArray(x)) {
      tag(8); u32(x.length);
      for (const e of x) { if (e === undefined) throw invalid("an array can't hold undefined"); value(e, d); }
      return;
    }
    if (x instanceof Uint8Array || ArrayBuffer.isView(x) || x instanceof ArrayBuffer) throw invalid("bytes are ambiguous here: use new PdfString(bytes)");
    const proto = Object.getPrototypeOf(x);
    if (proto !== Object.prototype && proto !== null) throw invalid("a dictionary must be a plain object");
    tag(9);
    entries(x, d);
  }
  if (dictOnly) {
    if (v === null || typeof v !== "object" || Array.isArray(v) || (Object.getPrototypeOf(v) !== Object.prototype && Object.getPrototypeOf(v) !== null)) {
      throw invalid("a stream dictionary must be a plain object");
    }
    entries(v, 0);
  } else value(v, 0);
  return buf.subarray(0, p);
}
