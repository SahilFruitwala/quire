// Public types for @sahilfruitwala/quire (D17).

export type ErrorCode =
  | "syntax" | "xref" | "unsupported" | "encrypted" | "password" | "invalid-argument" | "internal"
  | "freed" | "not-initialized"
  | `limit:${"file-size" | "objects" | "decoded-per-stream" | "decoded-per-document" | "nesting-depth" | "ref-chain-depth" | "xref-sections"}`
  | (string & {}); // strict mode: an escalated warning keeps its warning code

export class QuireError extends Error {
  readonly name: "QuireError";
  readonly code: ErrorCode;
  readonly objId?: [num: number, gen: number];
  readonly offset?: number;
}

export interface Warning {
  code: string;
  msg: string;
  objId?: [num: number, gen: number];
  offset?: number;
}

export interface Limits {
  maxFileSize: number;
  maxObjects: number;
  maxDecodedPerStream: number;
  maxDecodedPerDocument: number;
  maxNestingDepth: number;
  maxRefChainDepth: number;
  maxXrefSections: number;
  maxWarningsPerCode: number;
}

export interface OpenOptions {
  strict?: boolean;
  limits?: Partial<Limits>;
  /**
   * User or owner password of an encrypted document. Omitted: the empty
   * user password is tried. A wrong or missing password throws code
   * `password`; an unsupported security handler throws `encrypted`.
   * Decrypted documents are always saved without encryption.
   */
  password?: string;
}

export interface SaveOptions {
  xref?: "stream" | "classic";
  /**
   * Lossless compression: recompress Flate streams at the highest level,
   * Flate-encode unfiltered streams and merge duplicate objects. Slower
   * than a plain save; images are not re-encoded. Default false.
   */
  compress?: boolean;
  /**
   * Lossy image recompression (D23, D36). Images drawn at more than
   * `maxDpi` are downsampled, and photo-like images (gray, RGB, CMYK, or
   * Indexed over those) are re-encoded as JPEG at `quality`, each only
   * when the result is smaller. 1-bit images and image masks are
   * re-encoded losslessly as CCITT G4 when smaller, never resampled.
   * `true` uses the defaults. Default false (image data is never changed).
   */
  images?: boolean | ImageOptions;
  /**
   * Incremental update: the original bytes are kept and only changed or
   * new objects are appended (keeps existing signatures intact). Cannot be
   * combined with `compress` or `images`; `xref` is ignored. Encrypted or
   * repaired files throw `unsupported` (save without it instead).
   */
  incremental?: boolean;
}

export interface ImageOptions {
  /** JPEG quality, integer 1–100. Default 75. */
  quality?: number;
  /** Downsample above this resolution on the page; `null` keeps pixel sizes. Default 150. */
  maxDpi?: number | null;
}

/** 1-based: a range string like `"1-3,7"` or an explicit list. */
export type PageSelection = string | number[];

export class Pdf implements Disposable {
  private constructor();
  static open(data: Uint8Array | ArrayBuffer, opts?: OpenOptions): Pdf;
  /**
   * Copy pages of several documents, in order, into a new one. Outlines,
   * named destinations and internal links are kept, pointing at the copied
   * pages; items and links whose page is not in the output are dropped with
   * a notice warning. Form fields with a widget on a kept page are kept; a
   * top-level field whose name an earlier input already used is renamed
   * `name_2`, `name_3`, … (`renamed-fields` notice). Attachments are kept
   * (clashing names get the same suffix, `renamed-attachments` notice).
   * Signed signature fields are kept empty, since merging invalidates the
   * signatures (`cleared-signatures` notice); XFA data is dropped.
   * Document JavaScript is dropped with a notice. The structure tree
   * (tagging) is kept, pruned to the selected pages.
   */
  static merge(inputs: (Pdf | { pdf: Pdf; pages?: PageSelection })[]): Pdf;
  /**
   * One page per image (JPEG or PNG), in order. JPEGs are embedded as they
   * are; EXIF orientation is honoured. See `ImagesToPdfOptions`.
   */
  static fromImages(images: (Uint8Array | ArrayBuffer)[], opts?: ImagesToPdfOptions): Pdf;
  /** Interactive form fields, in form order. */
  readonly fields: Field[];
  /**
   * Set a form field and regenerate its appearance. Text fields and combo
   * boxes take a string, check boxes a boolean, radio groups the option
   * name (or `false` to clear), list boxes a string or an array.
   * Unknown names, wrong value types and unknown options throw
   * `invalid-argument`; push buttons and signatures throw `unsupported`.
   */
  setField(name: string, value: string | boolean | string[]): void;
  /** `setField` for each entry. */
  fill(values: Record<string, string | boolean | string[]>): void;
  /**
   * Draw form widgets' appearances into the page content and remove the
   * widgets and fields: all of them, or the fields named in `fields`.
   * Hidden widgets and widgets without an appearance are removed without
   * drawing. Other annotations are untouched; `/AcroForm` goes when no
   * field is left. Unknown names throw `invalid-argument`.
   */
  flatten(opts?: { fields?: string[] }): { drawn: number; removed: number };
  /**
   * Add a markup annotation with a generated appearance to page `page`
   * (0-based). Coordinates are PDF points in the page's default user
   * space (origin bottom-left of the media box, before rotation).
   */
  addAnnotation(page: number, spec: AnnotationSpec): void;
  readonly pageCount: number;
  readonly warnings: Warning[];
  save(opts?: SaveOptions): Uint8Array;
  free(): void;
  [Symbol.dispose](): void;
}

/** One-shot merge (open each input, `Pdf.merge`, save, free); see `Pdf.merge`. */
export function merge(
  inputs: (Uint8Array | ArrayBuffer | { data: Uint8Array | ArrayBuffer; pages?: PageSelection; password?: string })[],
  opts?: OpenOptions & SaveOptions,
): { bytes: Uint8Array; warnings: Warning[] };

/** One-shot compress (open, `save({ compress: true, images })`, free). Lossless unless `images` is set. */
export function compress(
  data: Uint8Array | ArrayBuffer,
  opts?: OpenOptions & { xref?: "stream" | "classic"; images?: boolean | ImageOptions },
): { bytes: Uint8Array; warnings: Warning[] };

type Pt = [number, number];
type Rect = [number, number, number, number];

/** Options shared by every annotation type. */
export interface AnnotationCommon {
  /** Stroke/text colour, `[r, g, b]` 0–1. Default yellow `[1, 0.82, 0]`. */
  color?: [number, number, number];
  /** Interior colour (square, circle, polygon; background for freetext). */
  fill?: [number, number, number];
  /** 0–1, default 1. */
  opacity?: number;
  /** Border width in points, default 1. */
  width?: number;
  author?: string;
  /** Comment text shown in the viewer's popup. */
  contents?: string;
  /** Modification date: a `Date` (written in UTC) or a PDF date string. */
  date?: Date | string;
}

export type AnnotationSpec = AnnotationCommon & (
  | { type: "note"; at: Pt }
  /** `quads`: 8 numbers each (upper-left, upper-right, lower-left, lower-right), or axis-aligned `rects`. */
  | { type: "highlight" | "underline" | "strikeout"; quads?: number[][]; rects?: Rect[] }
  | { type: "ink"; paths: Pt[][] }
  | { type: "square" | "circle"; rect: Rect }
  | { type: "line"; from: Pt; to: Pt }
  | { type: "polygon" | "polyline"; points: Pt[] }
  /** Helvetica, wrapped to the box; `fontSize` default 12. */
  | { type: "freetext"; rect: Rect; text: string; fontSize?: number }
);

export interface Field {
  /** Fully qualified name (`parent.child`). */
  name: string;
  kind: "text" | "checkbox" | "radio" | "button" | "combo" | "list" | "signature" | "unknown";
  /** Text, selected option(s), or the on-state of a checked box / chosen radio. Empty when unset. */
  value: string[];
  /** Choice export values, or the on-state names of a check box / radio group. */
  options: string[];
  readOnly: boolean;
  required: boolean;
  maxLen?: number;
}

export interface ImagesToPdfOptions {
  /**
   * `"image"` (default): each page is the image's size at its resolution.
   * A paper name or `[width, height]` in points: the image is scaled to fit
   * inside the margins and centred, and the page turns to match the
   * image's orientation.
   */
  pageSize?: "image" | "a4" | "a3" | "a5" | "letter" | "legal" | [width: number, height: number];
  /** Margin on every side, in points. Default 0. */
  margin?: number;
  /** Resolution for images that do not state one (pixels per inch). Default 96. */
  dpi?: number;
  strict?: boolean;
  limits?: Partial<Limits>;
}

/** One-shot images → PDF (`Pdf.fromImages`, save, free). */
export function imagesToPdf(
  images: (Uint8Array | ArrayBuffer)[],
  opts?: ImagesToPdfOptions & SaveOptions,
): { bytes: Uint8Array; warnings: Warning[] };

export function version(): string;
export function looksLikePdf(bytes: Uint8Array | ArrayBuffer): boolean;

/** Initialise the WASM module (no-op in Node). Call once before anything else. */
export default function init(module?: RequestInfo | URL | BufferSource | WebAssembly.Module): Promise<void>;
