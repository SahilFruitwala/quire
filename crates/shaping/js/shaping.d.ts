/** The shaper, for `registerShaper` from @sahil_fruitwala/quire-pdf. */
export interface Shaper {
  /**
   * The font file, the member's index in it, a paragraph, the widest a line may be in font
   * units and the size in points to the encoded lines (see `Shaper` in
   * @sahil_fruitwala/quire-pdf), or undefined.
   */
  shape(font: Uint8Array, index: number, text: string, max: number, size: number): Uint8Array | undefined;
}
/**
 * Load the shaping module once (D273). In browsers `input` is where to fetch
 * `quire_shaping_bg.wasm` from (default: next to this module).
 */
export function loadShaper(input?: string | URL | Request | Response | BufferSource | WebAssembly.Module): Promise<Shaper>;
