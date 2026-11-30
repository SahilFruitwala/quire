// The codecs module's decoders, as the core module calls them (D68, D112).
// `registerCodecs` in api.js sets them.
let codecs = null;

/** @internal */
export function setCodecs(c) { codecs = c; }

/** @internal JBIG2 data and globals to `[width, height]` (u32 LE) and rows, or undefined. */
export function jbig2Decode(data, globals) {
  return codecs?.jbig2?.(data, globals) ?? undefined;
}
