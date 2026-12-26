export type BarcodeKind =
  | "aztec" | "codabar" | "code39" | "code93" | "code128" | "databar" | "databarexpanded"
  | "datamatrix" | "ean8" | "ean13" | "itf" | "maxicode" | "microqrcode" | "pdf417"
  | "qrcode" | "rmqrcode" | "upca" | "upce";

/** The kinds that can be made; the others are only read. */
export type CreatableBarcodeKind = Exclude<BarcodeKind, "databar" | "databarexpanded" | "maxicode" | "microqrcode" | "rmqrcode">;

export interface BarcodeOptions {
  /**
   * How much of the symbol can be lost and still be read, for `qrcode`,
   * `aztec` and `pdf417` only. Default `"medium"`.
   */
  correction?: "low" | "medium" | "quartile" | "high";
  /**
   * Blank margin in modules, 0-100; for linear kinds, left and right only.
   * Default: what the symbology recommends.
   */
  quietZone?: number;
}

/** What `drawOn` needs of the main package's `Drawing`. */
export interface BarcodeDrawing {
  save(): unknown;
  fillColor(gray: number): unknown;
  rect(x: number, y: number, w: number, h: number): unknown;
  fill(): unknown;
  restore(): unknown;
}

/** What `readPageBarcodes` needs of the main package's `Pdf`. */
export interface BarcodePdf {
  pageInfo(page: number): { width: number; height: number };
  renderPage(page: number, opts: { scale: number; format: "gray" }): {
    width: number;
    height: number;
    data: Uint8Array | Uint8ClampedArray;
  };
}

export interface Barcode {
  readonly kind: CreatableBarcodeKind;
  /**
   * The text as encoded: with the check digit for EAN and UPC, and the start
   * and stop letters for Codabar.
   */
  readonly text: string;
  /** Width in modules, quiet zone included. */
  readonly width: number;
  /** Height in modules, quiet zone included; 1 for linear kinds. */
  readonly height: number;
  /** The modules row by row, 1 for dark and 0 for light. */
  readonly modules: Uint8Array;
  /**
   * Add the barcode to `drawing`, in black, in `rect` (`[x0, y0, x1, y1]`),
   * and return `drawing`. 2D kinds keep square modules and are centred in it;
   * linear kinds fill it. No background is painted, so `rect` should be on a
   * light part of the page.
   */
  drawOn<D extends BarcodeDrawing>(drawing: D, rect: [number, number, number, number]): D;
}

export interface FoundBarcode {
  kind: BarcodeKind;
  text: string;
  /** Where it is, `[x0, y0, x1, y1]`: a bounding box, approximate. */
  rect: [number, number, number, number];
}

export interface ReadOptions {
  /**
   * Kinds to look for; default, or empty, all. An EAN-13 number starting with
   * 0 is reported as UPC-A when both are looked for.
   */
  kinds?: BarcodeKind[];
  /** Most barcodes returned. Default 256. */
  max?: number;
}

export interface Barcodes {
  /**
   * A barcode of `kind` holding `text`. QR, Aztec and PDF417 take any
   * Unicode; Data Matrix Latin-1; Code 128 and Code 93 ASCII; Code 39 digits,
   * upper-case letters and `-. $/+%`; Codabar digits and `-$:/.+`, optionally
   * between start and stop letters; ITF an even number of digits (only 6 or
   * more are read back); EAN and UPC the digits, with or without the check
   * digit.
   */
  createBarcode(kind: CreatableBarcodeKind, text: string, opts?: BarcodeOptions): Barcode;
  /**
   * The barcodes in a gray image of at most 64 million pixels, one byte per
   * pixel, row by row (0 black). Rects are in pixels. Sorted top to bottom,
   * then left to right.
   */
  readBarcodes(image: { data: Uint8Array | Uint8ClampedArray; width: number; height: number }, opts?: ReadOptions): FoundBarcode[];
  /**
   * The barcodes on page `page` (0-based), found by rendering it in gray with
   * the main package at `dpi` (36-600, default 200; less for a page that
   * would be over 5,000 pixels on its longer side). Rects are in points of
   * the page as shown, origin top left, as `Drawing` takes them. `layers`
   * are shown or hidden as `renderPage`'s option says.
   */
  readPageBarcodes(pdf: BarcodePdf, page: number, opts?: ReadOptions & { dpi?: number; layers?: Record<number, boolean> }): FoundBarcode[];
}

/**
 * Load the barcodes module once (D298). The functions throw an `Error` named
 * `QuireError` with a `code` (`invalid-argument`, `unsupported`, `internal`),
 * as the main package does; it is not an `instanceof` the main package's
 * `QuireError`. In browsers `input` is where to fetch `quire_barcodes_bg.wasm`
 * from (default: next to this module).
 */
export function loadBarcodes(input?: string | URL | Request | Response | BufferSource | WebAssembly.Module): Promise<Barcodes>;
