import type { PageSelection, Pdf } from "@sahil_fruitwala/quire-pdf";

export interface OcrWord {
  text: string;
  /** 0–1 */
  confidence: number;
  /** Whether a space comes before it: Chinese, Japanese and Thai words have none between them. */
  space: boolean;
  /** Corners in displayed-page points, clockwise from the word's top left as read: [x0,y0,…,x3,y3]. */
  quad: number[];
}

export interface OcrLine {
  words: OcrWord[];
  text: string;
  /** Where the baseline starts, in displayed-page points. */
  baseline: [number, number];
  /** Degrees clockwise the line runs on the page. */
  angle: number;
  /** The font size, in points. */
  size: number;
}

export interface OcrPage {
  /** 0-based. */
  page: number;
  /** The lines' text, one to a line. */
  text: string;
  /** In reading order. */
  lines: OcrLine[];
  /** Mean word confidence 0–1, 0 without words. */
  confidence: number;
  /** Degrees clockwise the page's text is turned (quarter turn plus tilt); 0 without words. */
  angle: number;
}

export interface OcrOptions {
  /** What the page is rendered at; default 300, lowered for pages over 40 megapixels. */
  dpi?: number;
  /** Find quarter turns and tilt; default true. */
  straighten?: boolean;
  signal?: AbortSignal;
}

export interface TextLayerPage {
  /** 0-based. */
  page: number;
  /** Words added. */
  words: number;
  confidence: number;
  angle: number;
  /**
   * "has-text": left alone. "blank": nothing was drawn although the page has
   * images, most often JBIG2 or JPEG 2000 without `registerCodecs`.
   */
  skipped?: "has-text" | "blank";
}

export interface TextLayerOptions extends OcrOptions {
  /** 1-based, `"1-3,7"` or a list; default every page. A page named twice is read once. */
  pages?: PageSelection;
  /** Read pages that have text too. */
  force?: boolean;
  /** Called as each page is read, before anything is written. */
  onPage?: (result: TextLayerPage) => void;
}

/** From `loadOcr`. */
export class Ocr {
  private constructor();
  /** Read the text on page `page` (0-based), as the page is shown. The document isn't changed. */
  recognize(pdf: Pdf, page: number, opts?: OcrOptions): Promise<OcrPage>;
  /**
   * Add the text of the selected pages to `pdf`, invisible, so that it can be
   * selected and searched. Every page is read first and then all are drawn as
   * one edit (one undo step, with undo on): an abort or an error leaves the
   * document as it was. Resolves to one entry per page, in the selection's
   * order.
   */
  addTextLayer(pdf: Pdf, opts?: TextLayerOptions): Promise<TextLayerPage[]>;
  /** End the workers. Pages still waiting reject; later calls reject. */
  close(): Promise<void>;
  [Symbol.asyncDispose](): Promise<void>;
}

export interface LoadOcrOptions {
  /** Workers, so pages read at once; 1–64, default 1. */
  workers?: number;
  /**
   * The Tesseract languages to read, joined by "+", such as "eng+ara" or
   * "script/Latin"; default "eng". Each needs its model in `tessdata`, except
   * "eng".
   */
  language?: string;
  /**
   * Where the models (`<name>.traineddata`) are: a folder with every named
   * language, "eng" included; or an object from name to a URL (in Node also a
   * path) or the bytes, where "eng" may be left out. A relative URL is resolved
   * as `fetch` resolves it.
   */
  tessdata?: string | URL | Record<string, string | URL | Uint8Array | ArrayBuffer>;
  /** Where the engine is, if not beside this package's modules. */
  wasmUrl?: string | URL;
}

/**
 * Load the engine and the models and start the workers. `close()` the
 * result when done: in Node the workers keep the process running.
 */
export function loadOcr(opts?: LoadOcrOptions): Promise<Ocr>;
