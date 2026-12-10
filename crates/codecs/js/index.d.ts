/** The decoders, for `registerCodecs` from @sahil_fruitwala/quire-pdf. */
export interface Codecs {
  /** JBIG2 data and globals (empty if none) to `[width, height]` (u32 LE) and the page's rows, or undefined. */
  jbig2(data: Uint8Array, globals: Uint8Array): Uint8Array | undefined;
  /** JPEG 2000 data to the encoded image (see `Codecs` in @sahil_fruitwala/quire-pdf), or undefined. */
  jpx(data: Uint8Array, palette: boolean): Uint8Array | undefined;
  /** A WebP file to the encoded image (as `jpx`), or undefined; `max` caps the pixels' bytes. */
  webp(data: Uint8Array, max: number): Uint8Array | undefined;
}
/**
 * Load the codecs module once (D68, D112). In browsers `input` is where to
 * fetch `quire_codecs_bg.wasm` from (default: next to this module).
 */
export function loadCodecs(input?: string | URL | Request | Response | BufferSource | WebAssembly.Module): Promise<Codecs>;
