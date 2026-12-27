import "./dispose-polyfill.js";
import rawInit from "./quire.js";
import { markReady } from "./api.js";

export { Pdf, RenderPool, Drawing, QuireError, PdfName, PdfString, PdfRef, PdfStream, merge, compress, compressAsync, compressToTarget, compressToTargetAsync, targetLadder, imagesToPdf, version, looksLikePdf, detectFormat, imageInfo, webCryptoSigner,
  registerFont, registerFonts, clearFonts, fontSlots,
  registerCidMap, registerCidMaps, clearCidMaps,
  registerCodecs, clearCodecs,
  registerShaper, clearShaper,
  registerFontInstructions, clearFontInstructions,
} from "./api.js";
export { PdfDownload } from "./download.js";

let pending;
/** Initialise the WASM module once; later calls are cheap. */
export default function init(input) {
  pending ??= rawInit(input === undefined ? undefined : { module_or_path: input }).then((exports) => { markReady(exports); });
  return pending;
}
