// The codecs module's decoders, the shaping module's shaper and the
// instructions module, as the core module calls them (D68, D112, D113, D273,
// D303). `registerCodecs`, `registerShaper` and `registerFontInstructions` in
// api.js set them.
let codecs = null;
let warned = false;
let shaper = null;
let unshaped = false;
let instructions = null;
// Fonts the instructions module has open, by id. An id is never used again,
// and keeps the module that made it, so another module is never asked for it.
const fonts = new Map();
let lastFont = 0;

/** @internal */
export function setCodecs(c) { codecs = c; }

/** @internal */
export function setShaper(s) { shaper = s; }

/** @internal */
export function setInstructions(i) { instructions = i; }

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

/**
 * @internal A font file, a paragraph, the widest a line may be and the size
 * to the encoded lines, or undefined: the text is then written unshaped. A
 * shaper that traps is dropped, as a decoder is.
 */
export function shapeText(font, index, text, max, size) {
  if (shaper === null) {
    if (!unshaped) {
      unshaped = true;
      console.warn('quire: this text needs shaping and was written unshaped; register loadShaper() from "@sahil_fruitwala/quire-pdf-codecs/shaping" with registerShaper()');
    }
    return undefined;
  }
  try {
    return shaper.shape(font, index, text, max, size) ?? undefined;
  } catch (e) {
    shaper = null;
    unshaped = true;
    console.warn(`quire: the shaping module failed and is no longer used: ${e}`);
    return undefined;
  }
}

// A module that traps is dropped, as the shaper is, and so are the fonts it
// opened: their glyphs are drawn as stored, silently. Its objects aren't freed:
// that would call it again.
function dropInstructions(module, e) {
  if (instructions === module) instructions = null;
  for (const [id, font] of fonts) if (font.module === module) fonts.delete(id);
  console.warn(`quire: the font instructions module failed and is no longer used: ${e}`);
}

/**
 * @internal A TrueType font file to the id its glyphs are asked for by, or 0:
 * they are then drawn as stored.
 */
export function openFont(data) {
  const module = instructions;
  if (module === null) return 0;
  try {
    const placer = module.open(data);
    if (!placer) return 0;
    fonts.set(++lastFont, { module, placer });
    return lastFont;
  } catch (e) {
    dropInstructions(module, e);
    return 0;
  }
}

/** @internal A glyph of an open font as a `glyf` entry, or undefined to draw the stored one. */
export function placeGlyph(id, gid) {
  const font = fonts.get(id);
  if (font === undefined) return undefined;
  try {
    return font.placer.glyph(gid) ?? undefined;
  } catch (e) {
    dropInstructions(font.module, e);
    return undefined;
  }
}

/** @internal The core has dropped the font. */
export function freeFont(id) {
  const font = fonts.get(id);
  if (font === undefined) return;
  fonts.delete(id);
  try {
    font.placer.free();
  } catch (e) {
    dropInstructions(font.module, e);
  }
}

/** @internal JBIG2 data and globals to `[width, height]` (u32 LE) and rows, or undefined. */
export function jbig2Decode(data, globals) { return call("jbig2", [data, globals]); }

/** @internal JPEG 2000 data to the encoded image (see `Codecs` in api.d.ts), or undefined. */
export function jpxDecode(data, palette, scale) { return call("jpx", [data, palette, scale]); }

/** @internal A WebP file and the most bytes its pixels may take to the encoded image (as jpx), or undefined. */
export function webpDecode(data, max) { return call("webp", [data, max]); }
