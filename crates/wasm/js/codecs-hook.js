// The codecs module's decoders, as the core module calls them (D68, D112,
// D113). `registerCodecs` in api.js sets them.
let codecs = null;
let warned = false;

/** @internal */
export function setCodecs(c) { codecs = c; }

// A decoder that traps (a panic in the codecs module) has left that module
// in an unknown state, so it isn't called again: its images are left blank,
// as without the module, until codecs are registered afresh.
function call(name, args) {
  const f = codecs?.[name];
  if (typeof f !== "function") return undefined;
  try {
    return f(...args) ?? undefined;
  } catch (e) {
    codecs = { ...codecs, [name]: undefined };
    if (!warned) {
      warned = true;
      console.warn(`quire: the codecs module failed in ${name} and is no longer used for it: ${e}`);
    }
    return undefined;
  }
}

/** @internal JBIG2 data and globals to `[width, height]` (u32 LE) and rows, or undefined. */
export function jbig2Decode(data, globals) { return call("jbig2", [data, globals]); }

/** @internal JPEG 2000 data to the encoded image (see `Codecs` in api.d.ts), or undefined. */
export function jpxDecode(data, palette, scale) { return call("jpx", [data, palette, scale]); }

/** @internal A WebP file and the most bytes its pixels may take to the encoded image (as jpx), or undefined. */
export function webpDecode(data, max) { return call("webp", [data, max]); }
