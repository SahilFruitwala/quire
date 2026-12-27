/** The glyphs of one font as its instructions place them. */
export interface FontPlacer {
  /**
   * A glyph as a simple `glyf` entry without instructions, empty for no outline, or undefined
   * to draw the outline the font stores.
   */
  glyph(gid: number): Uint8Array | undefined;
  /** Release the font. */
  free(): void;
}
/** The TrueType instructions, for `registerFontInstructions` from @sahil_fruitwala/quire-pdf. */
export interface FontInstructions {
  /** A TrueType font file to its glyphs, or undefined for a font that draws right without its instructions. */
  open(font: Uint8Array): FontPlacer | undefined;
}
/**
 * Load the instructions module once (D303). In browsers `input` is where to fetch
 * `quire_instructions_bg.wasm` from (default: next to this module).
 */
export function loadFontInstructions(input?: string | URL | Request | Response | BufferSource | WebAssembly.Module): Promise<FontInstructions>;
