import type { FontSlot } from "@sahil_fruitwala/quire-pdf";

/** Font files per slot, tried in order. */
export const manifest: Partial<Record<FontSlot, string[]>>;
/** Load the fonts as `{ slot: Uint8Array[] }` for `registerFonts`; `slots` limits which. */
export function loadFonts(opts?: { slots?: FontSlot[] }): Promise<Partial<Record<FontSlot, Uint8Array[]>>>;
