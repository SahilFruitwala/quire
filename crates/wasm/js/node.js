import "./dispose-polyfill.js";
import { readFileSync } from "node:fs";
import { initSync } from "./quire.js";
import { markReady } from "./api.js";

markReady(initSync({ module: readFileSync(new URL("./quire_bg.wasm", import.meta.url)) }));

export { Pdf, RenderPool, Drawing, QuireError, PdfName, PdfString, PdfRef, PdfStream, merge, compress, compressAsync, compressToTarget, compressToTargetAsync, targetLadder, imagesToPdf, version, looksLikePdf, detectFormat, imageInfo, webCryptoSigner,
  registerFont, registerFonts, clearFonts, fontSlots,
  registerCidMap, registerCidMaps, clearCidMaps,
  registerCodecs, clearCodecs,
  registerShaper, clearShaper,
  registerFontInstructions, clearFontInstructions,
} from "./api.js";
export { PdfDownload } from "./download.js";
/** No-op in Node: the module is initialised synchronously at import. */
export default async function init() {}
