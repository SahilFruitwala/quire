export type CidCollection = "Adobe-Japan1" | "Adobe-GB1" | "Adobe-CNS1" | "Adobe-Korea1" | "Adobe-KR";

/** CID → Unicode CMap file per character collection. */
export const manifest: Record<CidCollection, string>;
/** File of code → CID CMaps per character collection (Adobe-KR has none). */
export const encodings: Record<Exclude<CidCollection, "Adobe-KR">, string>;
/**
 * Load the CMaps for `registerCidMaps`: the CID → Unicode maps, then every
 * code → CID CMap on its own; `collections` limits which.
 */
export function loadCidMaps(opts?: { collections?: CidCollection[] }): Promise<Uint8Array[]>;
