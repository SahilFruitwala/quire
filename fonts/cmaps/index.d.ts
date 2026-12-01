export type CidCollection = "Adobe-Japan1" | "Adobe-GB1" | "Adobe-CNS1" | "Adobe-Korea1" | "Adobe-KR";

/** CMap file per character collection. */
export const manifest: Record<CidCollection, string>;
/** Load the CMaps for `registerCidMaps`; `collections` limits which. */
export function loadCidMaps(opts?: { collections?: CidCollection[] }): Promise<Uint8Array[]>;
