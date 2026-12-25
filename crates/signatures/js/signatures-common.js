// Shared by the browser and Node entries of the signatures module: checks the
// arguments, and turns the JSON and errors of the WASM into JS values.

/** The same shape as the main package's `QuireError`. */
class QuireError extends Error {
  constructor(code, message, objId, offset) {
    super(message);
    this.name = "QuireError";
    this.code = code;
    if (objId !== undefined) this.objId = objId;
    if (offset !== undefined) this.offset = offset;
  }
}

const invalid = (msg) => new QuireError("invalid-argument", msg);

const KEYS = ["password", "trustedRoots", "intermediates", "at"];

function toBytes(v, message) {
  if (v instanceof Uint8Array) return v;
  if (v instanceof ArrayBuffer) return new Uint8Array(v);
  throw invalid(message);
}

/** One certificate or an array of them, back to back, and their lengths. */
function certificates(value, what) {
  const list = value === undefined ? [] : Array.isArray(value) ? value : [value];
  const items = Array.from(list, (c) => typeof c === "string"
    ? new TextEncoder().encode(c)
    : toBytes(c, `${what} must be a PEM string, DER or PEM bytes, or an array of them`));
  const data = new Uint8Array(items.reduce((n, c) => n + c.length, 0));
  let at = 0;
  for (const c of items) { data.set(c, at); at += c.length; }
  return [data, Uint32Array.from(items, (c) => c.length)];
}

function rethrow(e) {
  if (typeof e === "string" && e.startsWith("{")) {
    let d;
    try { d = JSON.parse(e); } catch { throw new QuireError("internal", e); }
    throw new QuireError(d.code, d.msg, d.objId, d.offset);
  }
  throw new QuireError("internal", String(e?.message ?? e));
}

const date = (seconds) => new Date(seconds * 1000);

function fromBase64(text) {
  const s = atob(text);
  const out = new Uint8Array(s.length);
  for (let i = 0; i < s.length; i++) out[i] = s.charCodeAt(i);
  return out;
}

// Only these fields are times: `claims.time` is the signer's own string.
function reviveSigner(signer) {
  if (!signer) return;
  signer.notBefore = date(signer.notBefore);
  signer.notAfter = date(signer.notAfter);
  signer.certificate = fromBase64(signer.certificate);
}

function reviveTrust(trust) {
  if (trust.checkedAt !== undefined) trust.checkedAt = date(trust.checkedAt);
}

function revive(report) {
  reviveSigner(report.signer);
  reviveTrust(report.trust);
  const t = report.timestamp;
  if (t) {
    if (t.time !== undefined) t.time = date(t.time);
    reviveTrust(t.trust);
    reviveSigner(t.signer);
  }
  if (report.timestampTime !== undefined) report.timestampTime = date(report.timestampTime);
  return report;
}

/** The public `verifySignatures` over the WASM export. */
export function wrap(raw) {
  return function verifySignatures(bytes, options) {
    const data = toBytes(bytes, "bytes must be a Uint8Array or ArrayBuffer");
    if (options !== undefined) {
      if (options === null || typeof options !== "object") throw invalid("verify option must be an object");
      for (const k of Object.keys(options)) {
        if (!KEYS.includes(k)) throw invalid(`unknown verify option key '${k}'`);
      }
    }
    const password = options?.password;
    if (password !== undefined && typeof password !== "string") throw invalid("password must be a string");
    const roots = certificates(options?.trustedRoots, "trustedRoots");
    const intermediates = certificates(options?.intermediates, "intermediates");
    const at = options?.at === undefined ? new Date() : options.at;
    if (!(at instanceof Date) || Number.isNaN(at.getTime())) throw invalid("at must be a valid Date");
    let json;
    try {
      json = raw(data, password, ...roots, ...intermediates, Math.floor(at.getTime() / 1000));
    } catch (e) {
      rethrow(e);
    }
    return JSON.parse(json).map(revive);
  };
}
