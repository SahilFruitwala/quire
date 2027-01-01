// Public types for @sahil_fruitwala/quire-pdf (D17).

export type ErrorCode =
  | "syntax" | "xref" | "unsupported" | "encrypted" | "password" | "invalid-argument" | "internal"
  | "freed" | "not-initialized" | "stale" | "download"
  | `limit:${"file-size" | "objects" | "decoded-per-stream" | "decoded-per-document" | "nesting-depth" | "ref-chain-depth" | "xref-sections" | "work"}`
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
  /** Bytes one operation (a save, render or text extraction) may decode; each starts afresh (D140). */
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
   * Decrypted documents are saved without encryption unless `save` is
   * given `encrypt`.
   */
  password?: string;
  /**
   * What `data` is (#143, D145). `"auto"` (default) tells it from the bytes:
   * a file with `%PDF-` in its first 1024 bytes is a PDF; otherwise a ZIP is
   * a comic book archive (`"cbz"`), a TAR is `"cbt"`, and JPEG, PNG, BMP,
   * GIF, TIFF and WebP files are `"image"`; anything else is read as a PDF.
   *
   * An archive or image opens as a PDF with one page per image, sized as
   * `fromImages` sizes them: archive members in name order (case ignored,
   * numbers compared as numbers), images only, hidden files and `__MACOSX`
   * left out; a multi-page TIFF gives a page per image; a GIF or animated
   * WebP gives its first frame. A member that isn't a readable image is
   * skipped with warning `unreadable-image` (an error in strict mode).
   * `password` is ignored. The document renders, extracts and saves like
   * any other.
   */
  format?: "auto" | "pdf" | "cbz" | "cbt" | "image";
}

/** Bytes of a file fetched on demand, for `PdfDownload.open`. */
export interface PdfSource {
  /** The file's length in bytes. */
  readonly size: number;
  /**
   * The bytes from `start` up to, not including, `end`: exactly
   * `end - start` of them. `signal` aborts when the download is given up.
   */
  read(start: number, end: number, signal?: AbortSignal): Promise<Uint8Array | ArrayBuffer>;
}

export interface PdfDownloadOptions extends OpenOptions {
  /** Sent with every request for a URL. */
  headers?: HeadersInit;
  /** As `fetch`'s, for a URL. */
  credentials?: RequestCredentials;
  /** Used instead of the global `fetch`. */
  fetch?: typeof fetch;
  /** Gives everything up: pending and later calls reject with its reason. */
  signal?: AbortSignal;
  /**
   * Called after bytes arrive. `total` is undefined while the length isn't
   * known. What it throws is ignored.
   */
  onProgress?: (progress: { loaded: number; total: number | undefined }) => void;
}

/**
 * A PDF read while it downloads (D292). Each method resolves once the bytes
 * it needs have arrived, with what `Pdf` gives for the whole file.
 *
 * A URL is asked for in parts (`Range` requests) when the server allows; a
 * cross-origin server must also send
 * `Access-Control-Expose-Headers: Content-Range`. Otherwise the file is read
 * as it streams in, and only a linearized file's first page is ready early.
 *
 * Until the whole file is here, pages are counted as the file itself states,
 * so a damaged file (and a CBZ, CBT or image) shows once it has all arrived.
 * A failed request rejects the calls waiting for it, with code `download`;
 * calling again retries. A failed stream fails everything after.
 */
export class PdfDownload implements Disposable {
  private constructor();
  /**
   * `source` is a URL (not a `Response`) or a `PdfSource`. Resolves once the
   * server has answered, and for one that serves ranges, once the first
   * 64 KiB are here.
   */
  static open(source: string | URL | PdfSource, opts?: PdfDownloadOptions): Promise<PdfDownload>;
  /** The file's length in bytes, if known. */
  readonly size: number | undefined;
  /** The bytes that have arrived. */
  readonly loaded: number;
  /** Whether parts of the file can be asked for. */
  readonly ranges: boolean;
  pageCount(): Promise<number>;
  pageInfo(page: number): Promise<PageInfo>;
  renderPage(page: number, opts?: RenderOptions): Promise<RenderedPage>;
  renderPageImage(page: number, opts?: RenderImageOptions): Promise<RenderedImage>;
  pageText(page: number, opts?: TextOptions & { format?: "text" | "html"; dehyphenate?: boolean }): Promise<string>;
  textPage(page: number, opts?: TextOptions & { chars?: boolean }): Promise<TextPage>;
  /** `Pdf.loadMissingFonts`, for what the pages read here lacked. */
  loadMissingFonts(loader: FontLoader | "cdn" | (FontLoader | "cdn")[]): Promise<boolean>;
  /**
   * Fetch what is left and resolve to an ordinary `Pdf`, for everything not
   * listed above (links, outline, search, edits, save). It is then yours to
   * free: `free()` here leaves it alone, and the page methods read from it,
   * so they throw `freed` once you have freed it. The same promise on every
   * call, unless it rejected.
   */
  document(): Promise<Pdf>;
  /** Stop downloading. Frees the document unless `document()` has given it to you. */
  free(): void;
  [Symbol.dispose](): void;
}

export interface SaveOptions {
  xref?: "stream" | "classic";
  /**
   * Lossless compression: recompress Flate streams, Flate-encode
   * unfiltered streams and merge duplicate objects. Slower than a plain
   * save; images are not re-encoded. Default false. `true` uses zlib level
   * 6; `{ level }` picks 1 (fastest) to 9 (smallest, slowest) (D92).
   * `recompressFlate: false` keeps streams that are already Flate-encoded
   * byte for byte, as MuPDF does: much faster on files with weakly
   * compressed images, larger output (D93).
   */
  compress?: boolean | { level?: number; recompressFlate?: boolean };
  /**
   * With `compress`: subset embedded TrueType fonts to the glyphs the
   * document draws (D41). Glyph IDs are kept, so rendering and text
   * extraction are unchanged; fonts that a form field may draw with, or
   * whose use cannot be fully traced, are left alone. Off by default
   * because it walks every content stream; worth turning on after a split
   * or page extraction. Default false.
   */
  subsetFonts?: boolean;
  /**
   * Trim vector precision (#108, D133): numbers in page content streams
   * (path coordinates, line widths, text positions and kerning) are
   * rounded to the fewest decimals that keep what they position within
   * 0.01 pt on the page, measured through the page's transforms. Relative
   * text moves carry their rounding forward, so lines don't drift; dashed
   * strokes, and strokes whose short segments would turn, are kept exact.
   * Form XObjects and annotations are left alone. Cannot be combined with
   * `incremental`. Default false.
   */
  trimVectors?: boolean;
  /**
   * Clean (#141, D142): each page's content streams are combined into one
   * and sanitized, dropping what readers skip (unknown operators outside
   * `BX`/`EX`, operators with missing or wrong operands, unmatched `Q`,
   * `ET` and `EMC`) and closing what is left open, plus empty `q Q` and
   * `BT ET` and paths that are neither painted nor clip. Resources nothing
   * draws (fonts, images, forms, graphics states, colour spaces, patterns,
   * shadings, marked-content properties) are dropped from pages, forms and
   * annotation appearances, except from dictionaries something else in the
   * file also refers to. Cannot be combined with `incremental`. Default
   * false.
   */
  clean?: boolean;
  /**
   * Grayscale content (#207, D146): the colours of text, vector art,
   * shadings (including gradient meshes), coloured tiling patterns, Type 3
   * glyphs, form XObjects and annotation appearances become DeviceGray, as
   * do annotation `/C` and `/IC` colours and the colours in field `/DA`
   * strings. Gray is Rec. 601 luma of RGB, and CMYK goes through the
   * renderer's CMYK conversion, the same mapping as `images.grayscale`.
   * Images are left to `images.grayscale`. Left as written: uncoloured
   * tiling patterns' colours, inline images, and colorants that paint
   * nothing. Cannot be combined with `incremental`. Default false.
   */
  grayscaleContent?: boolean;
  /**
   * Leave out editor data and previews that nothing on a page shows (D219):
   * `/PieceInfo` of the catalog and pages, `/Thumb` of pages, and
   * `/Metadata`, `/PieceInfo`, `/Alternates` and `/OPI` of image and form
   * XObjects. The document's own XMP metadata (`/Metadata` in the catalog)
   * stays. Cannot be combined with `incremental`. Default false.
   */
  stripHidden?: boolean;
  /**
   * `grayscaleContent` and `images.grayscale` together, so that the whole
   * document reads as gray, as MuPDF's `recolor` does (images are then
   * recompressed: `images` defaults to `true`). Default false.
   */
  grayscale?: boolean;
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
  /**
   * Encrypt the output with the standard security handler (D118). Keys,
   * salts and IVs come from `crypto.getRandomValues`, so two saves never
   * give the same bytes. Cannot be combined with `incremental`.
   */
  encrypt?: EncryptOptions;
}

export interface EncryptOptions {
  /** Needed to open the document. Default "": it opens without a prompt, with `permissions` applied. */
  userPassword?: string;
  /** Gives full access whatever `permissions` says. Default: the user password. */
  ownerPassword?: string;
  /**
   * `"aes-256"` (the default; PDF 2.0, any Unicode password) or
   * `"aes-128"` (PDF 1.6, for older readers; Latin-1 passwords only,
   * others throw `invalid-argument`).
   */
  method?: "aes-256" | "aes-128";
  /**
   * What a reader may do when the document is opened with the user
   * password. Every one defaults to true. Readers enforce these, not the
   * file: anyone who can open it can, with other tools, ignore them.
   */
  permissions?: {
    print?: boolean;
    /** Print at full quality; needs `print`. */
    printHighQuality?: boolean;
    /** Changes other than the ones below. */
    modify?: boolean;
    /** Copy or extract text and graphics. */
    copy?: boolean;
    /** Add or change annotations, and fill forms. */
    annotate?: boolean;
    /** Fill existing form fields, even with `annotate` off. */
    fillForms?: boolean;
    /** Extract text and graphics for accessibility tools. */
    accessibility?: boolean;
    /** Insert, rotate or delete pages and build bookmarks. */
    assemble?: boolean;
  };
}

export interface ImageOptions {
  /** JPEG quality, integer 1–100 (with `minSsim`, the highest it may pick). Default 75. */
  quality?: number;
  /** Downsample above this resolution on the page; `null` keeps pixel sizes. Default 150. */
  maxDpi?: number | null;
  /**
   * Convert colour images (RGB, CMYK, Indexed) to gray (D134): photos
   * become gray JPEGs, line art becomes lossless gray, and palettes get
   * gray entries with their data kept. Every converted image is written
   * gray. Text and vector colours, and images this pass doesn't handle
   * (see `SaveOptions.images`), keep their colour. Default false.
   */
  grayscale?: boolean;
  /**
   * Store gray and colour images that are really black and white (scanned
   * text and line drawings) as 1-bit CCITT G4 (D135), at no more than this
   * resolution on the page; `true` means 300. Only images drawn at 200 dpi
   * or more, with at least 250,000 pixels, are considered. An image is
   * converted only when it is nearly colourless, its grays sit close to
   * one ink and one paper level, and no part of it is a gray area,
   * gradient or photo; then only when that saves at least 10%. Strokes
   * lose their anti-aliasing. Default false.
   */
  bilevel?: boolean | number;
  /**
   * Pick each JPEG's quality by similarity (D136): the lowest quality from
   * `minQuality` up to `quality` whose mean SSIM against the image it
   * encodes (8×8 blocks, on luma, after any downsampling) is at least
   * this, found in about four encodes. Busy photos keep more quality and
   * flat ones get less, so every image looks about equally good.
   * Rounded to thousandths. `null` (the default) uses `quality` for every
   * image.
   */
  minSsim?: number | null;
  /** The lowest quality `minSsim` may pick, 1–100. Default 30. */
  minQuality?: number;
  /**
   * Offer each colour or gray image a palette (D137): its colours cut to
   * at most 256 and stored as an Indexed image with Flate data, when that
   * keeps a PSNR (against the image it encodes, after any downsampling) of
   * at least this many dB. It replaces the JPEG when it is no more than
   * 10% larger, since it has no JPEG artefacts around edges and text, and
   * only when smaller than the original as the save would write it. Line
   * art that JPEG never touches gets an exact palette when it has 256
   * colours or fewer and that is smaller. Not used with `grayscale`, or on
   * images with a `/Decode`. Rounded to tenths. filemite's presets use 45
   * (light), 40 (balanced) and 36 (strong). `null` (the default) makes no
   * palettes.
   */
  minPalettePsnr?: number | null;
}

/** 1-based: a range string like `"1-3,7"` or an explicit list. */
export type PageSelection = string | number[];

/** A colour: gray (a number), `[r, g, b]` or `[c, m, y, k]`, components 0–1. */
export type Color = number | [number, number, number] | [number, number, number, number];

export type BlendMode =
  | "Normal" | "Multiply" | "Screen" | "Overlay" | "Darken" | "Lighten" | "ColorDodge" | "ColorBurn"
  | "HardLight" | "SoftLight" | "Difference" | "Exclusion" | "Hue" | "Saturation" | "Color" | "Luminosity";

/**
 * Commands to draw on a page with `Pdf.draw`. Coordinates are displayed-page
 * points, as for `drawText` and `placeImage`: origin at the top left of the
 * page as shown (after rotation and the CropBox), y down. Build a path with
 * `moveTo`, `lineTo`, `curveTo`, `close` and `rect`, then `fill`, `stroke`,
 * `fillStroke` or `clip` it. State (colours, line style, opacity, blend
 * mode, transform, clip) lasts until the `restore` matching a `save`, and
 * can't change while a path is open. Text and images use the current
 * transform and clip; text uses the fill colour. Methods chain.
 */
export class Drawing {
  constructor();
  moveTo(x: number, y: number): this;
  lineTo(x: number, y: number): this;
  /** A cubic Bézier curve through two control points to (`x`, `y`). */
  curveTo(x1: number, y1: number, x2: number, y2: number, x: number, y: number): this;
  close(): this;
  /** A rectangle from its top-left corner. */
  rect(x: number, y: number, w: number, h: number): this;
  fill(rule?: "nonzero" | "evenodd"): this;
  stroke(): this;
  fillStroke(rule?: "nonzero" | "evenodd"): this;
  /** Intersect the clip with the path; nothing is painted. */
  clip(rule?: "nonzero" | "evenodd"): this;
  save(): this;
  restore(): this;
  /** Transform later drawing by `[a, b, c, d, e, f]` (a PDF `cm`). */
  transform(m: [number, number, number, number, number, number]): this;
  fillColor(c: Color): this;
  strokeColor(c: Color): this;
  /** In points; 0 is the thinnest line the device can draw. */
  lineWidth(w: number): this;
  lineCap(cap: "butt" | "round" | "square"): this;
  lineJoin(join: "miter" | "round" | "bevel"): this;
  miterLimit(m: number): this;
  /** Dash lengths (`[]` for solid) and the phase to start at (default 0). */
  dash(lengths: number[], phase?: number): this;
  /** Fill and stroke opacity, 0–1; `stroke` defaults to `fill`. */
  opacity(fill: number, stroke?: number): this;
  blendMode(mode: BlendMode): this;
  /**
   * An image (JPEG, PNG, BMP, GIF, TIFF, or WebP with the codecs module) in
   * `rect` (`[x0, y0, x1, y1]`), upright.
   */
  image(image: Uint8Array | ArrayBuffer, rect: [number, number, number, number], opts?: { fit?: "contain" | "fill" }): this;
  /**
   * One line of `text`, baseline starting at (`x`, `y`), in the fill colour.
   * Line breaks become spaces; for wrapped text in a box use `drawText`.
   * `font`: a handle from `addFont` or a standard font name (default
   * "Helvetica"); `size` defaults to 12.
   *
   * With `hidden`, the text is invisible (text rendering mode 3) and
   * stretched horizontally to advance `width` points, above 0. It draws
   * nothing a render shows, but can be selected, searched and read by
   * `pageText`: a text layer over a scan. A font from `addFont` keeps the
   * characters it has no glyph for too, so any font does for any script. The
   * characters are placed as given, left to right: give right-to-left words
   * as they are shown, last letter first.
   */
  text(x: number, y: number, text: string, opts?: { font?: FontHandle | string; size?: number; hidden?: { width: number } }): this;
}

/**
 * A PDF value as the object API reads and writes it (#142, D143). Values
 * are copies: change one and write it back with `setObject`.
 *
 * Integers read as `number` (`bigint` past ±2⁵³), reals as `number`; a
 * whole number writes back as an integer. A plain JS string writes as a
 * text string. In a dictionary, `undefined` values are left out.
 */
export type PdfValue =
  | null | boolean | number | bigint | string
  | PdfName | PdfString | PdfRef | PdfValue[] | PdfDict;
/** A dictionary: keys are names without the slash, spelled as `PdfName.name`. */
export interface PdfDict { [key: string]: PdfValue | undefined }

/** A PDF name. Interned: `PdfName.of("Page") === PdfName.of("Page")`. */
export class PdfName {
  private constructor();
  /** `name` without the slash; `#xx` stands for byte xx (`#23` for `#`). */
  static of(name: string): PdfName;
  /** Canonical spelling: UTF-8, with `#xx` for `#`, whitespace, controls and invalid bytes. */
  readonly name: string;
  /** The name's bytes (a copy). */
  readonly bytes: Uint8Array;
}

/** A PDF string, as stored. */
export class PdfString {
  constructor(bytes: Uint8Array, opts?: { hex?: boolean });
  /** A text string: PDFDocEncoding when it fits, else UTF-16BE. */
  static text(s: string): PdfString;
  bytes: Uint8Array;
  /** Written as `<…>`. */
  hex: boolean;
  /** The bytes decoded as a text string. */
  readonly text: string;
}

/** An indirect reference. */
export class PdfRef {
  constructor(num: number, gen?: number);
  readonly num: number;
  readonly gen: number;
  equals(other: unknown): boolean;
}

/** A stream as `object` reads it: the dictionary only. */
export class PdfStream {
  constructor(dict: PdfDict);
  dict: PdfDict;
}

/** An image XObject, as `Pdf.images` lists it. */
export interface PdfImage {
  ref: PdfRef;
  /** `/Width`, in pixels. */
  width: number;
  /** `/Height`, in pixels. */
  height: number;
  /** `/BitsPerComponent`; null when the dictionary gives none (a stencil or JPEG 2000 image may leave it out). */
  bitsPerComponent: number | null;
  /** The colour space's family name, such as "DeviceRGB", "ICCBased" or "Indexed"; null when the dictionary gives none. */
  colorSpace: string | null;
  /** The last filter, which is the image's own, such as "DCTDecode" or "FlateDecode"; null when unfiltered. */
  filter: string | null;
  /** A stencil mask (`/ImageMask`): it has no colour of its own. */
  stencil: boolean;
  /** The soft mask (`/SMask`), or else the stencil `/Mask`: an image that `extractImage` also takes. */
  mask: PdfRef | null;
  /** The pages (0-based) whose resources lead to it; empty when only the form's (`/AcroForm /DR`) do. */
  pages: number[];
}

/** An image as a file, from `Pdf.extractImage`. */
export interface ExtractedImage {
  type: "image/jpeg" | "image/jp2" | "image/j2c" | "image/png";
  ext: "jpg" | "jp2" | "j2k" | "png";
  width: number;
  height: number;
  data: Uint8Array;
  /** Problems met while decoding, such as damaged data partly recovered, missing samples (`short-image-data`) or a mask that was left out (`undecoded-mask`). Empty for a stored file. */
  warnings: Warning[];
}

/** A font dictionary, as `Pdf.fonts` lists it. */
export interface PdfFont {
  /** Null for a font dictionary written directly in the resources. */
  ref: PdfRef | null;
  /** `/BaseFont` without its "ABCDEF+" subset tag. A Type3 font may have only `/Name`, or "". */
  name: string;
  /** The name had a subset tag: the font holds only some glyphs. */
  subset: boolean;
  /** `/Subtype`; for a Type0 font the descendant's ("CIDFontType0" or "CIDFontType2"). */
  type: string;
  /** `/Encoding` when it is a name; else null. */
  encoding: string | null;
  /** The embedded font program's format; null when not embedded. */
  format: "ttf" | "otf" | "cff" | "pfb" | null;
  /** The embedded font program's stream. */
  file: PdfRef | null;
  /** The pages (0-based) whose resources lead to it; empty when only the form's (`/AcroForm /DR`) do. */
  pages: number[];
}

/** An embedded font program, from `Pdf.extractFont`. */
export interface ExtractedFont {
  /** As `PdfFont.name`. */
  name: string;
  ext: "ttf" | "otf" | "ttc" | "cff" | "pfb";
  data: Uint8Array;
}

export class Pdf implements Disposable {
  private constructor();
  static open(data: Uint8Array | ArrayBuffer, opts?: OpenOptions): Pdf;
  /** A new document with no pages; add them with `insertBlankPage`. */
  static create(): Pdf;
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
  /**
   * Lay pages of `pdf` onto sheets, `cols` × `rows` per sheet in reading
   * order, each page scaled uniformly into its cell and centred as shown.
   * Without `width`/`height`, each cell is the first page's size. Returns a
   * new Pdf; `pdf` is unchanged. Each page becomes a form XObject on its
   * sheet; outline entries and links lead to the sheet. Annotations, form
   * fields and tagging aren't carried (warning `dropped-annotations` counts
   * the annotations).
   */
  static impose(pdf: Pdf, opts?: { cols?: number; rows?: number; width?: number; height?: number; margin?: number; gap?: number; pages?: PageSelection }): Pdf;
  /**
   * Pages of `pdf` drawn into a new document as plain drawing commands
   * (#139, D152): each page upright at its displayed size, text as glyph
   * shapes, images re-encoded losslessly, shadings and soft masks as images
   * at `rasterDpi` (default 150). Fonts, annotations, forms, links and the
   * outline aren't carried.
   */
  static pagesToPdf(pdf: Pdf, opts?: VectorOptions & { pages?: PageSelection }): Pdf;
  static merge(inputs: (Pdf | { pdf: Pdf; pages?: PageSelection; title?: string })[], opts?: MergeOptions): Pdf;
  /**
   * One page per image, in order: JPEG, PNG, BMP, GIF (first frame), TIFF
   * (a page per image) or WebP (first frame). JPEGs, and single-strip JPEG
   * and Group 4 TIFFs, are embedded as they are; EXIF and TIFF orientation
   * is honoured. See `ImagesToPdfOptions`.
   */
  static fromImages(images: (Uint8Array | ArrayBuffer)[], opts?: ImagesToPdfOptions): Pdf;
  /**
   * Document metadata from `/Info`, with XMP filling gaps. Setting it
   * replaces every field (missing ones are removed) in `/Info` and, if the
   * document has one, the XMP packet. Dates are ISO 8601; setting also
   * accepts `Date` objects.
   */
  get metadata(): Metadata;
  set metadata(m: MetadataInput);
  /**
   * The outline (bookmarks) as a tree. Setting it replaces the whole
   * outline (`[]` removes it): insert, delete, move or retitle items by
   * editing the tree you read. Items keep their `id` so what Quire does
   * not model (other actions, structure links) is kept.
   */
  get outline(): OutlineItem[];
  set outline(items: OutlineItemInput[]);
  /** Interactive form fields, in form order. */
  readonly fields: Field[];
  /**
   * The links of a page (0-based), in annotation order. `rect` is in PDF
   * points, default user space (as `addAnnotation` takes it); named
   * destinations are resolved to their page.
   */
  links(page: number): Link[];
  /** Add a borderless link to a URI or a page of this document; returns its `id`. */
  addLink(page: number, spec: LinkInput): number;
  /** Delete a link by the `id` that `links` gave. */
  deleteLink(page: number, id: number): void;
  /** A named destination's page and view, or null if unknown. */
  destination(name: string): { page: number; view: OutlineView } | null;
  /** Page label ranges by first page; `[]` when the document has none. */
  readonly pageLabels: PageLabelRange[];
  /** A page's label ("iv", "A-3"); without page labels, its page number. */
  pageLabel(page: number): string;
  /** Replace the page labels (`[]` removes them). The first range starts at page 0. */
  setPageLabels(ranges: PageLabelRangeInput[]): void;
  /**
   * Record edits from now on so they can be undone, keeping at most
   * `maxSteps` steps (default 100, up to 2**32 - 1); the oldest are dropped.
   * Called again, it changes the limit and keeps the newest steps; 0 turns
   * undo off and forgets all steps. Edits made before can't be undone.
   *
   * Each editing call is one step, `fill` included; `edit` makes several
   * calls one step. What a step replaced, redacted content included, stays
   * in memory while the step does. `addFont` and `sign` are not steps, and
   * `warnings` are not undone. A save never writes what was undone or
   * replaced, except that text drawn with an embedded font stays in the
   * font subset if the font is used again.
   */
  enableUndo(opts?: { maxSteps?: number }): void;
  /** Undo the last step; false when there is none or undo is off. */
  undo(): boolean;
  /** Redo the step last undone; false when there is none (a new edit forgets undone steps). */
  redo(): boolean;
  /** How many steps `undo` can undo. */
  readonly undoSteps: number;
  /** How many steps `redo` can redo. */
  readonly redoSteps: number;
  /**
   * Run `fn` and make all its edits one undo step; returns what `fn`
   * returns. If `fn` throws, its edits are reverted and the error is thrown
   * on. `fn` must be synchronous: returning a promise is
   * `invalid-argument`, and the edits made before it are reverted. Undo
   * must be on. Inside `fn`, `edit`, `undo`, `redo`, `enableUndo` and
   * `saveAsync` are `invalid-argument`.
   */
  edit<T>(fn: () => T): T;
  /**
   * The document's layers (D283), in `/OCProperties /OCGs` order; empty
   * when it has none. `visible` is the default, whatever a render chose.
   */
  readonly layers: LayerInfo[];
  /**
   * Change the default the document opens with (`/OCProperties /D`), for
   * `save` to keep; to choose layers for one render, pass `layers` to the
   * render instead. Radio button groups apply as there. The layers named
   * also leave `/AS`'s entries for viewing, which would override them.
   */
  setDefaultLayers(choices: LayerChoices): void;
  /** Embedded files, file attachment annotations and catalog associated files. */
  readonly attachments: AttachmentInfo[];
  /** An attachment's bytes, by embedded-file name or by an entry of `attachments`. */
  attachment(ref: string | AttachmentInfo | { page?: number; id: number }): Uint8Array;
  /** Embed a file, replacing an embedded file of the same name. */
  addAttachment(name: string, data: Uint8Array | ArrayBuffer, opts?: AttachmentOptions): void;
  /** Remove an embedded file and its `/AF` entry. */
  removeAttachment(name: string): void;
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
  /** Add a form field with generated appearances (#137). `page` is 0-based. */
  addField(page: number, spec: NewField): void;
  /** Reset the named fields (all when omitted) to their defaults; returns how many. */
  resetFields(names?: string[]): number;
  /** Field names in the form's calculation order (`/CO`). No JavaScript is run. */
  readonly calculationOrder: string[];
  /**
   * Draw form widgets' appearances into the page content and remove the
   * widgets and fields: all of them, or the fields named in `fields`
   * (`[]` for none). Hidden widgets and widgets without an appearance are
   * removed without drawing; `/AcroForm` goes when no field is left.
   * Unknown names throw `invalid-argument`.
   *
   * `annotations` also flattens other annotations (D61): `true` for all,
   * or a list of subtypes (`["Square", "Ink"]`); default `false`. A
   * flattened annotation's pop-up goes with it; links and pop-ups are
   * never drawn. The top-level counts are widgets.
   */
  flatten(opts?: { fields?: string[]; annotations?: boolean | string[] }): FlattenReport & { annotations: FlattenReport };
  /**
   * Place an image (JPEG, PNG, BMP, GIF, TIFF, or WebP with the codecs module) on page `page` (0-based) in `rect`
   * (`[x0, y0, x1, y1]` in displayed-page coordinates, as for `redact`),
   * upright as the page is shown. JPEG data is embedded as is, PNG alpha
   * becomes a soft mask, EXIF orientation is honoured. `fit`: "contain"
   * (default; keeps the aspect ratio, centred) or "fill". `mode`:
   * "content" (default; drawn into the page) or "annotation" (a /Stamp
   * annotation). `opacity`: 0–1, default 1.
   */
  placeImage(page: number, image: Uint8Array | ArrayBuffer, rect: [number, number, number, number], opts?: { fit?: "contain" | "fill"; mode?: "content" | "annotation"; opacity?: number }): void;
  /**
   * Embed a TrueType or OpenType font for `drawText`: a `.ttf`, an `.otf`,
   * or member `index` (default 0) of a `.ttc` or `.otc` collection. Only the
   * glyphs drawn are saved, as one subset however many calls use it.
   * Fonts whose licence forbids embedding, and variable fonts with
   * PostScript outlines (`CFF2`), are rejected (`unsupported`). The handle is valid for this
   * `Pdf` only.
   */
  addFont(font: Uint8Array | ArrayBuffer, opts?: { index?: number }): FontHandle;
  /**
   * Write `text` on page `page` (0-based) in `rect` (`[x0, y0, x1, y1]` in
   * displayed-page coordinates, as for `redact`), upright as the page is
   * shown. Text wraps to the rect's width from its top, at spaces and
   * between CJK characters; `\n` starts a new line. Lines that don't fit
   * the rect's height are left out (`fits: false`).
   *
   * `font`: a handle from `addFont` (any script the font covers: Latin,
   * Greek, Cyrillic, CJK, …; Arabic, Hebrew, Indic, Thai and other such
   * scripts need `registerShaper`, and without it are written unshaped,
   * left to right), or a standard font name
   * (default "Helvetica"; also "Helvetica-Bold", "Helvetica-Oblique",
   * "Helvetica-BoldOblique", "Times-Roman", "Times-Bold", "Times-Italic",
   * "Times-BoldItalic", "Courier", "Courier-Bold", "Courier-Oblique",
   * "Courier-BoldOblique"), which is not embedded and covers WinAnsi
   * (Western European) characters only. `missing` counts characters the
   * font has no glyph for. Latin, Greek, Cyrillic and CJK text gets no
   * kerning or ligatures.
   */
  drawText(
    page: number,
    text: string,
    rect: [number, number, number, number],
    opts?: {
      font?: FontHandle | string;
      size?: number;
      color?: [number, number, number];
      align?: "left" | "center" | "right";
      /** Baseline-to-baseline distance as a multiple of `size`; default 1.2. */
      lineHeight?: number;
      opacity?: number;
    },
  ): { lines: number; fits: boolean; missing: number };
  /**
   * Draw `drawing` on page `page` (0-based). `mode`: "append" (default, on
   * top of the content), "behind" (under it; content with an opaque
   * background hides it) or "replace" (instead of it; the page keeps its
   * resources). Returns `missing`: characters drawn that their font has no
   * glyph for. Nothing changes if the drawing is refused.
   */
  draw(page: number, drawing: Drawing, opts?: { mode?: "append" | "behind" | "replace" }): { missing: number };
  /**
   * Redact page `page` (0-based) under `rects`, each `[x0, y0, x1, y1]` in
   * displayed-page coordinates: PDF points, origin at the top-left of the
   * visible page (CropBox) as shown after rotation, y down — a pdf.js
   * viewport at scale 1. Text, image pixels and line art under the rects
   * are removed from the page and from the form XObjects it draws (as
   * copies); annotations, links and widgets touching them are removed
   * with their fields; then a box is drawn over each rect (`fill`, default
   * black; `null` for none). Line art goes whole: a filled path when its
   * bounds touch a rect, a path that is only stroked when one of its
   * segments does. Images that can't be decoded are removed
   * whole. That includes JBIG2 and JPEG 2000 images unless the codecs were
   * registered (`registerCodecs`) before this document was opened.
   */
  redact(page: number, rects: [number, number, number, number][], opts?: { fill?: [number, number, number] | null }): RedactionReport;
  /**
   * Add a markup annotation with a generated appearance to page `page`
   * (0-based). Coordinates are PDF points in the page's default user
   * space (origin bottom-left of the media box, before rotation). With
   * `mode: "content"` the same appearance is drawn into the page content
   * and no annotation is left (D61).
   *
   * Also stamps (a standard name, or an image), carets, file attachments,
   * line endings, free text callouts and cloudy borders (D186). A pop-up
   * (`parent`) or a reply (`replyTo`) belongs to an annotation on the same
   * page, so add that one first. Returns the new annotation's object
   * number, which `annotations`, `updateAnnotation` and `deleteAnnotation`
   * use; 0 in "content" mode, where nothing is left on the page (pop-ups,
   * replies and attachments can't be drawn into the content).
   *
   * Squiggly underlines and dashed borders (`dash`) too (D301). An unknown
   * key in `spec` throws `invalid-argument`; the keys `annotations` adds
   * to an entry (`id`, `subtype`, `flags`, `modified`, `created`, `popup`)
   * are ignored, so a listed entry can be passed back as a copy.
   */
  addAnnotation(page: number, spec: AnnotationSpec): number;
  /** A page's annotations (#135); drawn types also carry their `addAnnotation` spec fields. */
  annotations(page: number): AnnotationInfo[];
  /**
   * Change an annotation. Contents, author and date work on any type; geometry,
   * colours, opacity, width and free text work on the types Quire draws and
   * regenerate the appearance.
   */
  updateAnnotation(page: number, id: number, changes: AnnotationChanges): void;
  /** Delete an annotation with its popup and replies. Form widgets can't be deleted. */
  deleteAnnotation(page: number, id: number): void;
  /**
   * Rotate the selected pages clockwise by `degrees` (a multiple of 90;
   * negative turns counter-clockwise), added to each page's current
   * rotation. A page listed twice turns once.
   */
  rotate(pages: PageSelection, degrees: number): void;
  /**
   * Delete the selected pages; at least one must remain. Links, outline
   * entries and named destinations that pointed at a deleted page go
   * nowhere afterwards; content only deleted pages used drops out of the
   * next save.
   */
  deletePages(pages: PageSelection): void;
  /**
   * Put the pages in a new order: `order` names every page exactly once
   * (1-based, new first page first), e.g. `"3-1"` or `[3, 1, 2]`. Page
   * objects keep their identity, so outline entries, links, named
   * destinations and form widgets still point at the same pages. Throws
   * `invalid-argument` if a page is missing, repeated or out of range.
   */
  reorder(order: PageSelection): void;
  /**
   * Insert a blank page so it becomes page `at` (1-based; `pageCount + 1`
   * appends). Width and height in points (3–14,400); without them the page
   * takes the displayed size of the page it goes before (the last when
   * appending).
   */
  insertBlankPage(at: number, opts?: { width: number; height: number }): void;
  /**
   * Set one box of the selected pages to `[x0, y0, x1, y1]` in default
   * user space (as `pageInfo` reports), or remove it with `null` (not the
   * media box; a removed crop box shows the media box).
   */
  setPageBox(pages: PageSelection, box: "media" | "crop" | "bleed" | "trim" | "art", rect: [number, number, number, number] | null): void;
  /**
   * Resize the selected pages with their content: to `width` × `height`
   * points as shown (content scaled uniformly to fit and centred), or by
   * `scale`. Annotations and the bleed, trim and art boxes move with the
   * content; the crop box is dropped and `/UserUnit` folded into the scale.
   * Destinations keep their old coordinates on the page.
   */
  resizePages(pages: PageSelection, size: { width: number; height: number } | { scale: number }): void;
  /**
   * Copy pages of `source` (1-based selection; all pages by default), in
   * the order given (repeats allowed), so the first becomes page `at` of
   * this document (1-based; `pageCount + 1` appends). Content, fonts and
   * images are copied once per call and shared by the copies; each copy
   * gets its own annotations. Only pages come over: the source's outline,
   * named destinations, attachments and tagging stay behind. Links to pages
   * not copied and form widgets are left out, with a warning.
   * `source` may be this Pdf, to duplicate pages: copies then share the
   * originals' content and resources.
   */
  insertPages(at: number, source: Pdf, pages?: PageSelection): void;
  /**
   * Sign (PAdES B-B, or B-T with `timestamp`) as an incremental update, so
   * earlier signatures stay valid. Resolves to the signed file; this Pdf is
   * unchanged. Throws `unsupported` for encrypted or repaired files, which
   * cannot be updated incrementally.
   */
  sign(opts: SignOptions): Promise<Uint8Array>;
  /**
   * Render page `page` (0-based) as shown: CropBox, after rotation, scaled
   * by /UserUnit. Size from `scale` (default 1 = 72 dpi), `dpi`, or
   * `width`/`height` to fit. `format` "rgba" (default; straight alpha, ready
   * for `new ImageData(new Uint8ClampedArray(data.buffer, data.byteOffset,
   * data.length), width, height)`), "rgb", "gray" or "graya".
   *
   * Experimental (D62): paths, text, images, shadings, transparency and
   * annotation appearances are drawn. Text in fonts that aren't embedded
   * is drawn with fonts from `registerFonts` (#116), or not at all. Output
   * will change.
   */
  renderPage(page: number, opts?: RenderOptions): RenderedPage;
  /**
   * `renderPage` without copying the pixels out of engine memory (D159):
   * `data` is a view, valid until the next `renderPage`, `renderPageView`,
   * `renderPageImage` or `renderCbz` of this Pdf, or `free()`; reading it after that
   * throws a `QuireError` with code "stale". Read `data` where you use it
   * instead of keeping the array across other Quire calls (they can grow
   * engine memory, which empties arrays taken earlier). Copy to keep:
   * `data.slice()`, or `imageData.data.set(data)` into a buffer you reuse.
   */
  renderPageView(page: number, opts?: RenderOptions): RenderedPage;
  /**
   * Render page `page` (0-based) as a PNG (default), JPEG, PNM or PAM file
   * (#123). PNG and PAM keep `format`; JPEG and PNM (binary PGM or PPM) are
   * gray or RGB, with alpha over white, and can't be `transparent`.
   */
  renderPageImage(page: number, opts?: RenderImageOptions): RenderedImage;
  /**
   * Pages as a comic book archive (CBZ): a ZIP of one PNG or JPEG a page,
   * named by position (`0001.png`), stored without compression, each image
   * recording the resolution that gives its page its size back. At most
   * 65,535 pages and 4 GiB.
   */
  renderCbz(opts?: RenderCbzOptions): Uint8Array;
  /**
   * Page `page` (0-based) as an SVG document (#144, D152), as shown and
   * sized in points: paths as vectors, text as glyph shapes, images as
   * embedded PNGs, shadings and soft masks as images at `rasterDpi`.
   */
  renderPageSvg(page: number, opts?: VectorOptions & {
    /** Also write the page's text as invisible `<text>` over the drawing, so it can be selected, copied, searched and read by screen readers; default false. The drawing doesn't change. Text in hidden layers is left out; the text of the annotations drawn is included. */
    selectableText?: boolean;
    /** The most memory, in bytes, for each image's pixels and for the SVG; default 268435456 (256 MiB). A larger image is scaled down to fit; a larger SVG is refused. At most 4294967295. */
    maxBytes?: number;
  }): string;
  /**
   * After a render (`renderPage`, `renderPageImage`, `renderCbz`,
   * `renderPageSvg`, `pagesToPdf`) that lacked substitute fonts, load only the slots the
   * undrawn text needs and register them (as `registerFonts`, so for every
   * Pdf). Resolves to true when rendering again may draw more:
   *
   * ```js
   * let image;
   * do image = pdf.renderPageImage(0);
   * while (await pdf.loadMissingFonts([loadFonts, loadCjkFonts]));
   * ```
   *
   * `"cdn"` needs no font package: it fetches the files of the published ones,
   * at a fixed version and checked by hash, from the public CDN jsDelivr. That
   * tells jsDelivr the visitor's IP address and which fonts were needed,
   * nothing of the PDF; a Content-Security-Policy must allow
   * `https://cdn.jsdelivr.net` in `connect-src`.
   *
   * Each slot is asked for on its own, `loader({ slots: [slot] })`, and the
   * slots at once. With an array (which may hold `"cdn"`), the loaders are
   * asked in order, the next only for a slot the earlier ones lack, so
   * `[mine, loadFonts, "cdn"]` puts your own fonts first. One that throws or
   * rejects doesn't have the slot. A slot no loader has is not asked for
   * again by this Pdf.
   *
   * A failure doesn't cost the other fonts: every font that can be is
   * registered, then the promise rejects with the first error, and calling
   * again retries only what failed. It is the loader's error if none gave a
   * slot some failed for, a `TypeError` for a buffer that can't be copied (a
   * detached one), or `invalid-argument` for something that isn't a loader or
   * a font. Resolves to false if the Pdf was freed meanwhile.
   */
  loadMissingFonts(loader: FontLoader | "cdn" | (FontLoader | "cdn")[]): Promise<boolean>;
  /**
   * The text of page `page` (0-based, #126) in reading order: each line
   * followed by a newline, and a blank line after each block; with
   * `format: "html"`, an HTML fragment placing each block, line and styled
   * span as on the page (#127). Throws
   * `invalid-argument` for an index out of range.
   */
  pageText(
    page: number,
    opts?: TextOptions & { format?: "text" | "html"; /** Join words broken across lines with a hyphen (plain text only, D106). Default false. */ dehyphenate?: boolean },
  ): string;
  /**
   * Find `query` (#127): case-insensitive unless `caseSensitive`;
   * whitespace and line breaks match a space; a hyphen ending a line is
   * optional. Every page, or only `page` (0-based). One quad per line a
   * match touches (more where a line mixes directions and other text stands
   * between its parts), in displayed-page coordinates (as `textPage`).
   * `ignoreAccents` lets "cafe" find "Café". A RegExp searches the page as
   * `pageText` with `dehyphenate` gives it, whitespace runs as one space
   * and none after another line-end hyphen (with the `m` flag, line breaks stay); its `i` flag sets its case, so
   * don't pass `caseSensitive` with it.
   */
  search(query: string | RegExp, opts?: { page?: number; caseSensitive?: boolean; ignoreAccents?: boolean }): SearchMatch[];
  /**
   * The structured text of page `page` (0-based, #126): blocks, lines and
   * spans with boxes in displayed-page coordinates; with `chars: true`,
   * every character with its quad.
   */
  textPage(page: number, opts?: TextOptions & { chars?: boolean }): TextPage;
  /**
   * The tables of page `page` (0-based), top to bottom then left to right:
   * ruled grids, tables with horizontal rules only, and with `borderless`
   * also columns set apart by space alone. Found from the page's drawn lines
   * and text, so a table inside a scanned picture isn't seen.
   */
  pageTables(page: number, opts?: TableOptions): Table[];
  /**
   * Page `page` (0-based) as GitHub Flavored Markdown: headings, paragraphs,
   * lists, tables, code blocks, bold, italic and web and mail links. Images
   * aren't written. "" for a page with no text, else ending in one newline.
   */
  pageMarkdown(page: number, opts?: MarkdownOptions): string;
  /**
   * Geometry of page `page` (0-based): boxes, rotation and displayed size,
   * without rendering. Throws `invalid-argument` for an index out of range.
   */
  pageInfo(page: number): PageInfo;
  readonly pageCount: number;
  readonly warnings: Warning[];
  save(opts?: SaveOptions): Uint8Array;
  /**
   * Serialise into `sink` without building the file in memory: `begin`
   * once with the exact size, then `write` for each piece in order. Chunks
   * are views into engine memory, valid only during the call. Synchronous
   * (e.g. `fs.writeSync`, an OPFS `FileSystemSyncAccessHandle`). Returns the size.
   */
  saveTo(sink: { begin?(total: number): void; write(chunk: Uint8Array): void }, opts?: SaveOptions): number;
  /**
   * What the most recent successful `save`, `saveTo` or `saveAsync` of this
   * Pdf wrote (D212). `null` before any save; a save that throws leaves it
   * as it was. `saveToTarget` gives the chosen try's as `report`.
   */
  readonly lastSaveReport: SaveReport | null;
  /**
   * Like `save`, but the lossy image work (`images`) runs on a pool of Web
   * Workers (worker_threads in Node). Resolves to the same bytes as
   * `save(opts)`. `workers` defaults to the core count (at most 8); with 1,
   * without `images`, or where workers cannot start, the work runs on this
   * thread. Edits to this Pdf throw until the promise settles.
   */
  saveAsync(opts?: SaveOptions & { workers?: number }): Promise<Uint8Array>;
  /**
   * Save with the gentlest compress settings whose output fits `target`
   * bytes (#109, D141): lossless compress, then the steps of
   * `targetLadder()` from gentle to strong, bisected; at most four saves.
   * The gentlest output that fits, or the smallest when none does.
   */
  saveToTarget(target: number, opts?: TargetOptions): TargetResult;
  /** `saveToTarget` with the image work on a worker pool; see `saveAsync`. */
  saveToTargetAsync(target: number, opts?: TargetOptions & { workers?: number }): Promise<TargetResult>;
  /** Object `ref` (a number means generation 0), one level deep: nested references stay `PdfRef`. Missing objects are `null`. */
  object(ref: PdfRef | number): PdfValue | PdfStream;
  /** Follow references from `value` until a direct object. */
  resolve(value: PdfValue): PdfValue | PdfStream;
  /** The trailer dictionary. */
  readonly trailer: PdfDict;
  /** The catalog's reference, or null when `/Root` is direct. */
  readonly catalogRef: PdfRef | null;
  /** Page `page`'s dictionary reference (0-based). */
  pageRef(page: number): PdfRef;
  /** Every object in the file and the edits, ascending. */
  objectRefs(): PdfRef[];
  /** Replace object `ref`, which must exist with that generation. Nothing is checked beyond syntax. */
  setObject(ref: PdfRef | number, value: PdfValue): void;
  /** Add an object; returns its reference. Refer to it from something the document uses: a full save drops objects nothing refers to, and renumbers the rest (an incremental save keeps numbers). */
  addObject(value: PdfValue): PdfRef;
  /** A stream's data as stored, or with Flate, LZW, ASCII85, ASCIIHex and RunLength undone (`decoded`; image filters are `unsupported`). */
  streamData(ref: PdfRef | number, opts?: { decoded?: boolean }): Uint8Array;
  /** Replace stream `ref`. `data` undefined keeps its data. With `encode`, `data` is decoded bytes, deflated on save, and `dict` may not name a filter. `/Length` is always set by Quire. */
  setStream(ref: PdfRef | number, dict: PdfDict, data?: Uint8Array | ArrayBuffer, opts?: { encode?: boolean }): void;
  /** Add a stream; returns its reference. */
  addStream(dict: PdfDict, data: Uint8Array | ArrayBuffer, opts?: { encode?: boolean }): PdfRef;
  /** Set `/Root` or `/Info` (references) or `/ID` (two strings) in the trailer; null removes `/Info` or `/ID`. The writer owns the other keys. */
  setTrailerEntry(key: "Root" | "Info" | "ID", value: PdfValue): void;
  /**
   * The image XObjects that the pages' resources lead to (through forms,
   * patterns, Type 3 fonts, soft masks, annotation appearances and the
   * form's default resources), each once, in first-seen order; or only page
   * `page`'s (0-based). A listed image need not be drawn. Inline images
   * (`BI … EI` in content) aren't objects and aren't listed. Soft and stencil
   * masks are in `mask`, not listed on their own unless also drawn. Throws
   * `limit:objects` when pages times objects is in the millions: list those
   * page by page.
   */
  images(page?: number): PdfImage[];
  /**
   * An image as a file. With `type: "auto"` (default), a JPEG or JPEG 2000
   * image that the stored file alone shows (no mask, default `/Decode`, gray,
   * RGB or ICC-based colour) is returned as stored; an ICC profile kept in
   * the PDF isn't added to it. Everything else, and always with `type:
   * "png"`, is a PNG at the image's size (a finer mask's size when there is
   * one), 8 bits per channel, with colours converted and masks as alpha, as
   * the renderer draws it (but without the document's output intent); a
   * stencil is black where it paints, on white.
   * Throws `unsupported` when the image can't be decoded (JBIG2 and JPEG 2000
   * need `registerCodecs`) or has over 268 million pixels.
   *
   * `maxBytes` is the most memory the pixels of a PNG may take while it is
   * made, 4 bytes each, and the most its page's SVG may; default 268435456
   * (256 MiB, 67 million pixels), at most 4294967295. An image that needs
   * more is refused with `invalid-argument`, as `renderPage` refuses.
   */
  extractImage(image: PdfImage | PdfRef | number, opts?: { type?: "auto" | "png"; maxBytes?: number }): ExtractedImage;
  /**
   * The fonts that the pages' resources lead to, found as `images` finds
   * images, each once; or only page `page`'s (0-based).
   */
  fonts(page?: number): PdfFont[];
  /**
   * A font's embedded program. TrueType, OpenType and CFF programs are as
   * stored; a Type 1 program is returned as a PFB file. A subset holds only
   * the glyphs the document uses and may lack `cmap` and `name` tables, so
   * it may not install as a font. Throws `unsupported` when the font isn't
   * embedded or none of its program can be read; damage that was partly
   * recovered is in `Pdf.warnings`.
   */
  extractFont(font: PdfFont | PdfRef | number): ExtractedFont;
  free(): void;
  [Symbol.dispose](): void;
}

/** Options of `RenderPool.open`. */
export interface RenderPoolOptions extends OpenOptions {
  /** Workers to start: 0–64; default one less than the cores, 1–4. 0 renders on this thread. */
  workers?: number;
  /** Substitute fonts each worker registers, as `registerFonts` takes them. */
  fonts?: Record<string, Uint8Array | ArrayBuffer | (Uint8Array | ArrayBuffer)[]>;
  /** CID → Unicode maps each worker registers, as `registerCidMaps` takes them. */
  cidMaps?: (Uint8Array | ArrayBuffer)[];
  /**
   * The URL or package name of @sahil_fruitwala/quire-pdf-codecs: each worker
   * imports it and registers what its `loadCodecs()` resolves to.
   */
  codecs?: string | URL;
  /**
   * The URL or package name of @sahil_fruitwala/quire-pdf-codecs/instructions: each worker
   * imports it and registers what its `loadFontInstructions()` resolves to.
   */
  fontInstructions?: string | URL;
  /**
   * Load substitute fonts as pages need them, as `Pdf.loadMissingFonts`
   * takes them: such a page is rendered again with them before it resolves,
   * and holds no worker while it waits, so other pages go on. Each slot is
   * loaded once and sent to every worker; slots in `fonts` are not asked for.
   * If a load fails, the page resolves with the fonts that did load, with
   * `fontError`, and a later page that needs the others tries again.
   *
   * With 0 workers, the loaded fonts are registered on the caller's thread,
   * for every Pdf there. What a page draws depends on the fonts loaded so
   * far: a character that several fonts have (a Han character, say) is drawn
   * from whichever of them an earlier page brought in.
   */
  loadFonts?: FontLoader | "cdn" | (FontLoader | "cdn")[];
}

/** Options of `RenderPool.renderPage` and `RenderPool.render`. */
export interface PoolRenderOptions extends RenderOptions {
  /** "pixels" (default) resolves as `renderPage`; "png", "jpeg", "pnm" and "pam" as `renderPageImage`. */
  type?: "pixels" | "png" | "jpeg" | "pnm" | "pam";
  /** JPEG quality, 1–100; default 85. */
  quality?: number;
  /** Drops pages still waiting for a worker or for fonts; a page being rendered finishes. */
  signal?: AbortSignal;
}

/** What a `RenderPool` page may carry besides its picture. */
export interface PoolFontError {
  /** With `loadFonts`: why some of the fonts this page needed couldn't be loaded. */
  fontError?: unknown;
}

/** One page from `RenderPool.render`: its result, or the error it failed with. */
export type PoolResult =
  | ({ page: number } & RenderedPage & PoolFontError)
  | ({ page: number } & RenderedImage & PoolFontError)
  | { page: number; error: QuireError };

/**
 * Pages of one document rendered on Web Workers (worker_threads in Node)
 * that stay up (D173). Each worker opens its own copy of the document, so
 * pages render side by side. Where no worker starts, pages render on this
 * thread, with the same output.
 */
export class RenderPool implements AsyncDisposable {
  private constructor();
  /**
   * Start the workers and open `data` in each. Rejects as `Pdf.open` throws
   * when the document does not open. Where no worker starts, `fonts`,
   * `cidMaps`, `codecs` and `fontInstructions` are registered on this thread.
   */
  static open(data: Uint8Array | ArrayBuffer, opts?: RenderPoolOptions): Promise<RenderPool>;
  readonly pageCount: number;
  /** Workers running; 0 when pages render on this thread. */
  readonly workers: number;
  /** One page (0-based). The pixels are the caller's: no copy is kept. */
  renderPage(page: number, opts?: PoolRenderOptions & { type?: "pixels" }): Promise<RenderedPage & PoolFontError>;
  renderPage(page: number, opts: PoolRenderOptions & { type: "png" | "jpeg" | "pnm" | "pam" }): Promise<RenderedImage & PoolFontError>;
  /**
   * Pages (0-based), yielded in the order they finish. A failed page yields
   * `{ page, error }` and the others go on. Aborting `signal`, or leaving
   * the loop early, drops the pages not yet started; aborting throws its
   * reason.
   */
  render(pages: Iterable<number>, opts?: PoolRenderOptions): AsyncGenerator<PoolResult, void, undefined>;
  /** End the workers. Pages still waiting reject with "freed"; so do later calls. */
  close(): Promise<void>;
  [Symbol.asyncDispose](): Promise<void>;
}

/** One-shot merge (open each input, `Pdf.merge`, save, free); see `Pdf.merge`. */
export function merge(
  inputs: (Uint8Array | ArrayBuffer | { data: Uint8Array | ArrayBuffer; pages?: PageSelection; password?: string; title?: string })[],
  opts?: OpenOptions & SaveOptions & MergeOptions,
): { bytes: Uint8Array; warnings: Warning[] };

/** Merge options (D58, D190). */
export interface MergeOptions {
  /**
   * One top-level outline item per input that has a page in the output,
   * titled with the input's `title` (else its metadata title, else
   * "Document N"), pointing at its first page (`/Fit`). The input's own
   * outline is nested under it, closed. Default false.
   */
  bookmarks?: boolean;
  /**
   * Drop the logical structure tree (tagging): no `/StructTreeRoot`, and no
   * structure keys on pages, annotations or XObjects, as for an untagged
   * input. Marked content in the pages is left as is. Faster and smaller on
   * tagged files, but the output is no longer tagged (accessibility, reflow,
   * text extraction by structure). No warning is issued. Default false: the
   * tree is kept, pruned to the pages in the output (D190).
   */
  dropStructureTree?: boolean;
}

/**
 * What a save wrote (D212): the counts a "what did compress do" summary
 * needs. They describe the output only; no save writes anything different
 * because of them.
 */
export interface SaveReport {
  /** Images the lossy pass looked at: those drawn on a page, when `images` is set. 0 without `images`. */
  imagesConsidered: number;
  /** Images written as JPEG by the lossy pass (re-encoded, or resampled and re-encoded). */
  imagesJpeg: number;
  /** Images written over a palette (`/Indexed`) they did not have: flat graphics stored with few colours. */
  imagesPalette: number;
  /** Images the lossy pass wrote as Flate without a new palette: resampled or converted to gray, with no loss beyond that. */
  imagesLossless: number;
  /** Images written as 1-bit CCITT G4 (`images.bilevel`): scans converted to black and white. */
  imagesBilevel: number;
  /** Embedded font programs written to the output. With `compress`, duplicates that are merged count once. */
  fontsEmbedded: number;
  /** Of `fontsEmbedded`, the programs rewritten with only the glyphs the document draws (`subsetFonts`). */
  fontsSubset: number;
  /** Page content streams written with their numbers trimmed (`trimVectors`, D133). Not streams `clean` or `grayscaleContent` rewrote. */
  streamsTrimmed: number;
}

/** One-shot compress (open, `save({ compress: true, images, trimVectors })`, free). Lossless unless `images` or `trimVectors` is set. `report` is what the save wrote. */
export function compress(
  data: Uint8Array | ArrayBuffer,
  opts?: OpenOptions & { xref?: "stream" | "classic"; images?: boolean | ImageOptions; subsetFonts?: boolean; trimVectors?: boolean; clean?: boolean; grayscaleContent?: boolean; grayscale?: boolean; stripHidden?: boolean; level?: number; recompressFlate?: boolean },
): { bytes: Uint8Array; report: SaveReport; warnings: Warning[] };

/** `compress` with the image work on a worker pool; see `Pdf.saveAsync`. */
export function compressAsync(
  data: Uint8Array | ArrayBuffer,
  opts?: OpenOptions & { xref?: "stream" | "classic"; images?: boolean | ImageOptions; subsetFonts?: boolean; trimVectors?: boolean; clean?: boolean; grayscaleContent?: boolean; grayscale?: boolean; stripHidden?: boolean; level?: number; recompressFlate?: boolean; workers?: number },
): Promise<{ bytes: Uint8Array; report: SaveReport; warnings: Warning[] }>;

/** Options for a save to a target size (D141), used by every try. */
export interface TargetOptions {
  /** Convert colour images (D134) and content colours (D146) to gray in every try; lossless compress is then skipped. Default false. */
  grayscale?: boolean;
  xref?: "stream" | "classic";
  subsetFonts?: boolean;
  /** Trim vector precision in every try; steps from balanced on trim anyway. */
  trimVectors?: boolean;
  /** Clean in every try (D142). */
  clean?: boolean;
  /** Leave hidden data out of every try (D219). */
  stripHidden?: boolean;
  level?: number;
  recompressFlate?: boolean;
  encrypt?: SaveOptions["encrypt"];
}

export interface TargetResult {
  bytes: Uint8Array;
  /** Whether `bytes` fits the target. */
  fit: boolean;
  /** 0: lossless compress; n: `targetLadder()[n - 1]`. */
  step: number;
  /** Saves made. */
  tries: number;
  /** What the save that made `bytes` wrote (the chosen try's, not the last try's). */
  report: SaveReport;
}

/** One lossy step of a save to a target size. */
export interface TargetStep {
  images: Required<Pick<ImageOptions, "quality" | "maxDpi" | "minQuality" | "minSsim" | "minPalettePsnr" | "bilevel">>;
  trimVectors: boolean;
}

/** The lossy steps `saveToTarget` tries after lossless compress, gentlest first (filemite's light, balanced, strong, then two stronger). */
export function targetLadder(): TargetStep[];

/** One-shot `Pdf.saveToTarget`: open, save to fit `target` bytes, free. */
export function compressToTarget(
  data: Uint8Array | ArrayBuffer,
  target: number,
  opts?: OpenOptions & TargetOptions,
): TargetResult & { warnings: Warning[] };

/** `compressToTarget` with the image work on a worker pool. */
export function compressToTargetAsync(
  data: Uint8Array | ArrayBuffer,
  target: number,
  opts?: OpenOptions & TargetOptions & { workers?: number },
): Promise<TargetResult & { warnings: Warning[] }>;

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
  /** "annotation" (default) adds an annotation; "content" draws it into the page (D61). */
  mode?: "annotation" | "content";
}

/** A line ending style (`/LE`, ISO 32000 §12.5.6.7). */
export type LineEnding =
  | "None" | "Square" | "Circle" | "Diamond" | "OpenArrow" | "ClosedArrow"
  | "Butt" | "ROpenArrow" | "RClosedArrow" | "Slash";

/** The standard stamp names (`/Name`, §12.5.6.12). */
export type StampName =
  | "Approved" | "Experimental" | "NotApproved" | "AsIs" | "Expired"
  | "NotForPublicRelease" | "Confidential" | "Final" | "Sold" | "Departmental"
  | "ForComment" | "TopSecret" | "Draft" | "ForPublicRelease";

/** Options for the shapes that can be drawn with a cloudy border (D186). */
export interface AnnotationCloud {
  /** Cloudy border (`/BE /S /C`): the intensity, 1 or 2. Default none. Squares, circles and polygons. */
  cloud?: 1 | 2;
}

/** Options for the shapes, lines and ink whose border can be dashed (D301). */
export interface AnnotationDash {
  /**
   * Border dash lengths in points, on and off in turn (`/BS /D`): `[6, 3]`.
   * None negative and not all zero; `[0, 4]` draws dots. Default solid.
   * Line endings stay solid. On free text it needs a `callout`.
   */
  dash?: number[];
}

/** A layer (optional content group, D283). */
export interface LayerInfo {
  /** Its object number: the key in `LayerChoices`. */
  id: number;
  /** `/Name`, or "" when it has none. */
  name: string;
  /** Whether the document's default configuration shows it. */
  visible: boolean;
  /** Listed in `/Locked`: viewers don't let the reader switch it. Choices made here are not refused. */
  locked: boolean;
}

/** Layer id to shown (`true`) or hidden. */
export type LayerChoices = Record<number, boolean>;

export interface RenderOptions {
  scale?: number;
  dpi?: number;
  width?: number;
  height?: number;
  format?: "rgba" | "rgb" | "gray" | "graya";
  /** [r, g, b], 0–1; default white. */
  background?: [number, number, number];
  /** Start from transparent (formats with alpha). */
  transparent?: boolean;
  /**
   * Draw annotations' and form fields' appearances (#122); default true.
   * Hidden and no-view annotations and pop-ups are never drawn.
   */
  annotations?: boolean;
  /**
   * Paint the text; default true. `false` draws the page without it, as a
   * background to set other text over. Text in a clipping mode still clips.
   */
  text?: boolean;
  /**
   * Draw only this rectangle of the page, `[x, y, width, height]` in
   * pixels of the whole page at the chosen size, from its top left (plan
   * 3.2). The result is `width × height`, with exactly the pixels a render
   * of the whole page has there, so tiles fit together without seams.
   */
  region?: [number, number, number, number];
  /**
   * The most memory, in bytes, a render may use for its pixels and the
   * offscreen layers of groups and masks; default 268435456 (256 MiB). A
   * render that needs more is refused with an `invalid-argument` error. A
   * page of 4000 × 4000 points at 150 dpi (a `/UserUnit` of 10 on a
   * 400-point page) is 8334 pixels square, 278 MB as RGBA, so it needs
   * more than the default. At most 4294967295.
   */
  maxBytes?: number;
  /**
   * Layers to show (`true`) or hide for this render only (D283); layers
   * not named keep the document's default, and the document isn't changed.
   * A layer chosen on turns off the other members of its radio button
   * groups that aren't named here. An id that isn't one of `pdf.layers`
   * is `invalid-argument`. `setDefaultLayers` changes the default instead.
   */
  layers?: LayerChoices;
}

export interface RenderImageOptions extends RenderOptions {
  /** Default "png". "pnm" is a binary PGM (gray formats) or PPM. */
  type?: "png" | "jpeg" | "pnm" | "pam";
  /** JPEG quality, 1–100; default 85. */
  quality?: number;
}

/** Options of `Pdf.renderCbz`: a render's, except `region`. */
export interface RenderCbzOptions extends Omit<RenderOptions, "region"> {
  /** 1-based, in the order wanted (a page may repeat); default every page. */
  pages?: PageSelection;
  /** The images' file type; default "png". */
  type?: "png" | "jpeg";
  /** JPEG quality, 1–100; default 85. */
  quality?: number;
}

export interface RenderedImage {
  width: number;
  height: number;
  /**
   * MIME type: "image/png", "image/jpeg", "image/x-portable-graymap" or
   * "image/x-portable-pixmap" (PNM), or "image/x-portable-arbitrarymap" (PAM).
   */
  type:
    | "image/png"
    | "image/jpeg"
    | "image/x-portable-graymap"
    | "image/x-portable-pixmap"
    | "image/x-portable-arbitrarymap";
  /** The image file. */
  data: Uint8Array;
}

export interface RenderedPage {
  width: number;
  height: number;
  /** Bytes per row. */
  stride: number;
  format: "rgba" | "rgb" | "gray" | "graya";
  data: Uint8Array;
}

/** Counts from `Pdf.flatten`. */
/** A font embedded with `Pdf.addFont`; pass it as `drawText`'s `font`. */
export interface FontHandle {
  readonly font: number;
}

export interface FlattenReport {
  /** Drawn into the page content. */
  drawn: number;
  /** Removed without drawing (hidden, or no appearance). */
  removed: number;
}

/** What `Pdf.redact` removed. */
export interface RedactionReport {
  text: { glyphs: number; markedContent: number };
  images: { painted: number; removed: number };
  lineArt: { paths: number; shadings: number };
  forms: { copied: number; removed: number };
  annotations: number;
  fields: number;
  /**
   * Objects that couldn't be read (undecodable content, a broken reference,
   * nesting too deep) while deciding which resources of the removed content
   * may leave the file.
   */
  unreadable: number;
  /**
   * Resource entries kept only because content that couldn't be read might
   * use them. Each may hold a removed original (a font of redacted text, the
   * unredacted image): when this is not 0, the saved file may still contain
   * some of what was redacted.
   */
  keptUnreadable: number;
}

export type AnnotationSpec = AnnotationCommon & (
  | { type: "note"; at: Pt }
  /** `quads`: 8 numbers each (upper-left, upper-right, lower-left, lower-right), or axis-aligned `rects`. */
  | { type: "highlight" | "underline" | "strikeout" | "squiggly"; quads?: number[][]; rects?: Rect[] }
  | ({ type: "ink"; paths: Pt[][] } & AnnotationDash)
  | ({ type: "square" | "circle"; rect: Rect } & AnnotationCloud & AnnotationDash)
  /** `lineEnds`: `/LE` styles for the start and end; closed ones are filled with `fill`. */
  | ({ type: "line"; from: Pt; to: Pt; lineEnds?: [LineEnding?, LineEnding?] } & AnnotationDash)
  | ({ type: "polyline"; points: Pt[]; lineEnds?: [LineEnding?, LineEnding?] } & AnnotationDash)
  | ({ type: "polygon"; points: Pt[] } & AnnotationCloud & AnnotationDash)
  /**
   * Helvetica, wrapped to the box; `fontSize` default 12. With `callout`
   * (2 points, or 3 with a knee: from, to the box) it is a callout
   * (`/IT /FreeTextCallout`, `/CL`): the box is bordered and a line runs
   * from the first point to the box, with `lineEnds[0]` at the first
   * point. `rect` stays the text box; the annotation's rectangle grows to
   * hold the line.
   */
  | ({ type: "freetext"; rect: Rect; text: string; fontSize?: number; callout?: Pt[]; lineEnds?: [LineEnding?, LineEnding?] } & AnnotationDash)
  /**
   * A standard stamp: a bordered box with its words in Helvetica-Bold, as
   * large as fit (colour default red, green or blue by name), or an
   * `image` (JPEG, PNG, BMP, GIF, TIFF, or WebP with the codecs module)
   * fitted into `rect` (`fit` "contain", the default, or "fill"). `rect` is
   * in default user space.
   */
  | { type: "stamp"; rect: Rect; name: StampName; image?: undefined; fit?: undefined }
  | { type: "stamp"; rect: Rect; image: Uint8Array | ArrayBuffer; fit?: "contain" | "fill"; name?: undefined }
  /** An insertion mark in `rect`; `paragraph` adds the paragraph symbol (`/Sy /P`). */
  | { type: "caret"; rect: Rect; paragraph?: boolean }
  /** The pop-up window of annotation `parent` (id) on the same page, at `rect`; the parent gets `/Popup`. One per annotation. */
  | { type: "popup"; parent: number; rect: Rect; open?: boolean }
  /** A reply to annotation `replyTo` (id) on the same page: a text annotation with `/IRT` and `/RT` (`/Group` when `group`, else `/R`); the words are `contents`. */
  | { type: "reply"; replyTo: number; group?: boolean }
  /** A file attachment: `file` embedded as `fileName`, with an icon at `at` (its lower-left corner, 20 × 20 points). `icon` default "PushPin". */
  | { type: "attachment"; at: Pt; file: Uint8Array | ArrayBuffer; fileName: string; icon?: "PushPin" | "GraphPushPin" | "Paperclip" | "Tag"; mime?: string }
);

/** A field for `Pdf.addField`. Rects are `[x0, y0, x1, y1]` in displayed-page coordinates. */
export interface NewField {
  type: "text" | "checkbox" | "radio" | "combo" | "list" | "button" | "signature";
  /** Not empty, no ".", and not an existing field's name. */
  name: string;
  /** The widget rect (not used for "radio"). */
  rect?: [number, number, number, number];
  /** Text, combo value, or the selected radio option. */
  value?: string;
  /** Check box state. */
  checked?: boolean;
  /** Choices for "combo" and "list"; for "radio", one `{ value, rect }` per button. */
  options?: string[] | { value: string; rect: [number, number, number, number] }[];
  /** Selected options of a "list". */
  selected?: string[];
  /** Push button caption. */
  caption?: string;
  multiline?: boolean;
  password?: boolean;
  maxLength?: number;
  /** Spread `maxLength` characters over equal cells. */
  comb?: boolean;
  /** Combo box accepts typed values. */
  editable?: boolean;
  multiSelect?: boolean;
  /** Points; 0 (default) fits the text. */
  fontSize?: number;
  /** RGB 0–1; default black. */
  color?: [number, number, number];
  /** Default grey; null for no border. */
  borderColor?: [number, number, number] | null;
  /** Default none. */
  backgroundColor?: [number, number, number] | null;
  borderWidth?: number;
  align?: "left" | "center" | "right";
  readOnly?: boolean;
  required?: boolean;
  tooltip?: string;
}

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

/** Options for `renderPageSvg` and `Pdf.pagesToPdf` (D152). */
export interface VectorOptions {
  /** Draw annotations' appearances; default true. */
  annotations?: boolean;
  /** Resolution of shadings, tiled patterns and soft masks; default 150. */
  rasterDpi?: number;
  /** Layers shown or hidden for this output only, as in `RenderOptions`. */
  layers?: LayerChoices;
}

/** One-shot images → PDF (`Pdf.fromImages`, save, free). */
export function imagesToPdf(
  images: (Uint8Array | ArrayBuffer)[],
  opts?: ImagesToPdfOptions & SaveOptions,
): { bytes: Uint8Array; warnings: Warning[] };

export interface SignInfo {
  /** Hash for the signature: pass it to WebCrypto ECDSA as `hash`. */
  digestAlgorithm: "SHA-256" | "SHA-384" | "SHA-512";
  /** From the certificate. RSA signatures must be PKCS#1 v1.5. */
  keyType: "RSA" | "ECDSA";
}

export interface SignOptions {
  /** Signer's X.509 certificate: DER bytes or a PEM string. */
  certificate: Uint8Array | ArrayBuffer | string;
  /** Intermediate certificates to embed (not the root). */
  chain?: (Uint8Array | ArrayBuffer | string)[];
  /**
   * Signs `data` (DER signed attributes; hash it yourself unless the API
   * hashes, as WebCrypto does) and returns the raw signature: PKCS#1 v1.5
   * for RSA; raw `r || s` (WebCrypto) or DER for ECDSA. See
   * `webCryptoSigner`.
   */
  signer: (data: Uint8Array, info: SignInfo) => Promise<Uint8Array | ArrayBuffer> | Uint8Array | ArrayBuffer;
  /**
   * Adds an RFC 3161 timestamp (PAdES B-T). Send `request` to a TSA and
   * return its response; Quire does no networking. For example:
   * `async (req) => new Uint8Array(await (await fetch(tsaUrl, { method: "POST",
   * headers: { "Content-Type": "application/timestamp-query" }, body: req })).arrayBuffer())`.
   */
  timestamp?: (request: Uint8Array) => Promise<Uint8Array | ArrayBuffer>;
  /** Sign this existing empty signature field instead of adding one. */
  field?: string;
  /** Name for a new field. Default: the first free `SignatureN`. */
  fieldName?: string;
  /** Page (0-based) for a new field. Default 0. */
  page?: number;
  /** Visible signature box `[x1, y1, x2, y2]` in points. Omit for invisible. */
  rect?: Rect;
  /** Default "SHA-256". */
  digest?: "SHA-256" | "SHA-384" | "SHA-512";
  /** Signing time (`/M`). Default now. */
  date?: Date | string;
  /** Signer name. Default: the certificate's common name. */
  name?: string;
  reason?: string;
  location?: string;
  contactInfo?: string;
  /** Bytes reserved for the signature. Default: estimated from the certificates and timestamp. */
  contentsSize?: number;
}

/** A `signer` from a WebCrypto private key (RSASSA-PKCS1-v1_5 or ECDSA). */
export function webCryptoSigner(key: CryptoKey, subtle?: SubtleCrypto): SignOptions["signer"];

export function version(): string;

/** What `imageInfo` reads from an image. */
export interface ImageInfo {
  /** Width in pixels as drawn: the EXIF orientation is applied. */
  width: number;
  /** Height in pixels as drawn. */
  height: number;
  format: "jpeg" | "png" | "bmp" | "gif" | "tiff" | "webp";
  /** EXIF orientation, 1–8; 1 when the file states none. */
  orientation: number;
}
/**
 * The size of an image before placing it, read by the code `placeImage`
 * reads it with. JPEG and PNG headers are read without decoding pixels;
 * BMP, GIF, TIFF (first page) and WebP (with the codecs module) are decoded. Throws `QuireError` for anything else
 * (`Unsupported`) and for a truncated or broken header.
 */
export function imageInfo(bytes: Uint8Array | ArrayBuffer): ImageInfo;
export function looksLikePdf(bytes: Uint8Array | ArrayBuffer): boolean;
/** The format `Pdf.open` reads `bytes` as with `format: "auto"`. */
export function detectFormat(bytes: Uint8Array | ArrayBuffer): "pdf" | "cbz" | "cbt" | "image";

/** Where a substitute font is used (#116, D66). */
export type FontSlot =
  | "sans" | "sans-bold" | "sans-italic" | "sans-bolditalic"
  | "serif" | "serif-bold" | "serif-italic" | "serif-bolditalic"
  | "mono" | "mono-bold" | "mono-italic" | "mono-bolditalic"
  | "symbol" | "dingbats"
  | "cjk-japanese" | "cjk-korean" | "cjk-simplified" | "cjk-traditional";

/**
 * Fetches substitute fonts for the slots asked for, returning those it has:
 * `loadFonts` of @sahil_fruitwala/quire-pdf-fonts and -cjk, or your own.
 * Quire asks for one slot a call.
 */
export type FontLoader = (opts: { slots: FontSlot[] }) => Promise<Partial<Record<FontSlot, Uint8Array | ArrayBuffer | (Uint8Array | ArrayBuffer)[]>>>;

/**
 * Add a substitute font for text whose font isn't embedded: OpenType
 * (`.ttf`/`.otf`) or Type 1 (`.pfb`/`.pfa`) bytes, any font you are licensed
 * to use (`@sahil_fruitwala/quire-pdf-fonts` is one ready-made set). A slot can
 * hold several fonts, tried in order. Applies to every later render in this
 * WASM instance; each worker registers its own. Throws `invalid-argument`
 * for an unknown slot or unreadable font.
 */
export function registerFont(slot: FontSlot, data: Uint8Array | ArrayBuffer): void;
/** `registerFont` for each entry, e.g. what `loadFonts()` from @sahil_fruitwala/quire-pdf-fonts gives. */
export function registerFonts(fonts: Partial<Record<FontSlot, Uint8Array | ArrayBuffer | (Uint8Array | ArrayBuffer)[]>>): void;
/** Remove every registered substitute font. */
export function clearFonts(): void;
/** The slots holding at least one registered font. */
export function fontSlots(): FontSlot[];
/**
 * Add one of Adobe's CMaps (`@sahil_fruitwala/quire-pdf-cmaps` ships them): a
 * CID → Unicode map for a character collection, such as `Adobe-Japan1-UCS2`, or
 * a predefined code → CID encoding, such as `90ms-RKSJ-H`. Text in a composite
 * font of that collection with an Identity encoding, or an added one, then
 * maps where the PDF's `/ToUnicode` doesn't. Applies to documents opened
 * later in this WASM instance; each worker registers its own. Returns the
 * collection (`"Adobe-Japan1"`) or the encoding's name (`"90ms-RKSJ-H"`).
 * Throws `invalid-argument` for anything else.
 */
export function registerCidMap(data: Uint8Array | ArrayBuffer): string;
/** `registerCidMap` for each, e.g. what `loadCidMaps()` from @sahil_fruitwala/quire-pdf-cmaps gives. */
export function registerCidMaps(maps: (Uint8Array | ArrayBuffer)[]): string[];
/** Remove every registered CMap. */
export function clearCidMaps(): void;

/** The decoders of @sahil_fruitwala/quire-pdf-codecs, as its `loadCodecs()` resolves them. */
export interface Codecs {
  /** JBIG2 data and globals (empty if none) to `[width, height]` (u32 LE) and the page's rows, or undefined. */
  jbig2(data: Uint8Array, globals: Uint8Array): Uint8Array | undefined;
  /**
   * JPEG 2000 data to width and height (u32 LE), channels, alpha (0/1), colour space
   * (0 gray, 1 RGB, 2 CMYK, 3 ICC, 4 unknown), the ICC profile's length (u32 LE) and
   * bytes, then 8-bit samples; or undefined. `palette`: apply the image's own palette.
   * `scale` (1, 2, 4 or 8; default 1): decode at about 1/scale size where the data allows.
   */
  jpx?(data: Uint8Array, palette: boolean, scale?: number): Uint8Array | undefined;
  /**
   * A WebP file to the image in `jpx`'s form (3 channels, alpha when the file has it,
   * colour space 1), or undefined; `max` caps the pixels' bytes (D145).
   */
  webp?(data: Uint8Array, max: number): Uint8Array | undefined;
}
/**
 * Use the optional codecs module's decoders (D68, D112, D113, D145): pages then
 * draw JBIG2 and JPEG 2000 images, which are otherwise left blank, and `Pdf.open`,
 * `fromImages`, `imagesToPdf`, `imageInfo`, `placeImage`, image stamps and
 * `Drawing.image` take WebP files, which are otherwise refused with `unsupported`.
 * `Pdf.redact` paints the pixels under its rects in JBIG2 and JPEG 2000 images;
 * without the codecs it removes such an image whole, so register them before the
 * document is opened or created. The same goes for `images` on a save: without
 * the codecs, JPEG 2000 images are left as they are (D147, D270).
 * Applies in this WASM instance to every later render, and to documents opened or
 * created afterwards: a document keeps the codecs registered when it was made.
 * Each worker registers its own.
 */
export function registerCodecs(codecs: Codecs): void;
/** Stop using registered codecs. */
export function clearCodecs(): void;

/** The shaper of @sahil_fruitwala/quire-pdf-codecs/shaping, as its `loadShaper()` resolves it. */
export interface Shaper {
  /**
   * The font file, the member's index in it, a paragraph without line breaks, the widest a
   * line may be in font units (`Infinity` for one line) and the size in points to the shaped
   * lines, or undefined. Their bytes are a private format between the two packages.
   */
  shape(font: Uint8Array, index: number, text: string, max: number, size: number): Uint8Array | undefined;
}
/**
 * Use the optional shaper (D273): text written with an embedded font in Arabic, Hebrew, Indic
 * scripts, Thai and the like (`drawText`, `Drawing.text`) is then shaped (joined letters,
 * conjuncts, placed marks) and ordered right to left. Quire extracts it as written, except that
 * lines mixing directions may come in another word order, Nastaliq fonts may get spaces or line
 * breaks inside words, and bidi controls and U+200B are not kept. Without a shaper such
 * text is written one glyph per character, left to right, and a console warning says so once.
 * Applies to every later draw in this WASM instance, in documents already open too.
 */
export function registerShaper(shaper: Shaper): void;
/** Stop using the registered shaper. */
export function clearShaper(): void;

/**
 * The TrueType instructions of @sahil_fruitwala/quire-pdf-codecs/instructions, as its
 * `loadFontInstructions()` resolves them.
 */
export interface FontInstructions {
  /** A TrueType font file to its glyphs, or undefined for a font that draws right without its instructions. */
  open(font: Uint8Array): {
    /**
     * A glyph as a simple `glyf` entry without instructions, empty for no outline, or
     * undefined to draw the outline the font stores.
     */
    glyph(gid: number): Uint8Array | undefined;
    /** Release the font. */
    free(): void;
  } | undefined;
}
/**
 * Use the optional TrueType instructions (D303): some fonts (DFKaiShu, MingLiU and such) are
 * only drawn right by running their instructions, which put the parts of glyphs in place.
 * Without them such text has strokes missing or misplaced. Applies to every later render in
 * this WASM instance, in documents already open too. Each worker registers its own.
 */
export function registerFontInstructions(instructions: FontInstructions): void;
/** Stop using the registered TrueType instructions. */
export function clearFontInstructions(): void;

/** Initialise the WASM module (no-op in Node). Call once before anything else. */
export default function init(module?: RequestInfo | URL | BufferSource | WebAssembly.Module): Promise<void>;

/** Document metadata (D54). Dates are ISO 8601 strings. */
export interface Metadata {
  title?: string;
  author?: string;
  subject?: string;
  keywords?: string;
  creator?: string;
  producer?: string;
  creationDate?: string;
  modDate?: string;
}

/** Metadata to set; `Date` objects are accepted for the dates. */
export type MetadataInput = {
  [K in keyof Metadata]?: K extends "creationDate" | "modDate" ? string | Date | null : string | null;
};

/**
 * How a destination page is shown (ISO 32000-1 Table 151). Coordinates are
 * PDF points in the page's default user space; `null` keeps the viewer's
 * current value. `zoom` 1 is 100%.
 */
export type OutlineView =
  | { type: "XYZ"; left: number | null; top: number | null; zoom: number | null }
  | { type: "Fit" }
  | { type: "FitH"; top: number | null }
  | { type: "FitV"; left: number | null }
  | { type: "FitR"; left: number; bottom: number; right: number; top: number }
  | { type: "FitB" }
  | { type: "FitBH"; top: number | null }
  | { type: "FitBV"; left: number | null };

/** An outline item (D60). At most one of `page`, `uri` and `other` is set. */
export interface OutlineItem {
  /** The source item (an object number); keep it when writing back. */
  id?: number;
  title: string;
  /** Destination page, 0-based. */
  page?: number;
  view?: OutlineView;
  /** A URI action. */
  uri?: string;
  /** A target Quire keeps but does not model (named or remote action, JavaScript, a destination outside the page tree). Needs `id` on write. */
  other?: true;
  /** Children shown when the outline opens. */
  open: boolean;
  bold: boolean;
  italic: boolean;
  /** RGB in 0–1; absent is black. */
  color?: [number, number, number];
  children: OutlineItem[];
}

/** An outline item to set: `view` defaults to `Fit`, style to false, children to none; view values may be left out (null). */
export interface OutlineItemInput {
  id?: number | null;
  title: string;
  page?: number | null;
  view?: { type: OutlineView["type"]; left?: number | null; top?: number | null; zoom?: number | null; bottom?: number; right?: number } | null;
  uri?: string | null;
  other?: boolean | null;
  open?: boolean | null;
  bold?: boolean | null;
  italic?: boolean | null;
  color?: [number, number, number] | null;
  children?: OutlineItemInput[] | null;
}

/** A link annotation (#130). At most one of `page`, `uri` and `other` is set; none means no target. */
export interface Link {
  /** The annotation's object number, for `deleteLink`; absent for a link written inline in `/Annots`. */
  id?: number;
  /** `[x0, y0, x1, y1]` in PDF points, default user space, x0 ≤ x1 and y0 ≤ y1. */
  rect: [number, number, number, number];
  /** Destination page, 0-based. */
  page?: number;
  view?: OutlineView;
  uri?: string;
  /** An action Quire does not model (remote file, launch, named, JavaScript), or a destination outside this document. */
  other?: true;
}

/** A link to add: exactly one of `page` and `uri`. `view` defaults to `Fit`. */
export interface LinkInput {
  rect: [number, number, number, number];
  page?: number;
  view?: OutlineItemInput["view"];
  uri?: string;
}

/** A page label range (#131): pages from `page` (0-based) to the next range. */
export interface PageLabelRange {
  page: number;
  /** "D" 1, 2 · "R" I, II · "r" i, ii · "A" A … Z, AA · "a" a … z, aa; absent: the prefix alone. */
  style?: "D" | "R" | "r" | "A" | "a";
  prefix?: string;
  /** The number of the range's first page, at least 1. */
  start: number;
}

/** A page label range to set; `start` defaults to 1. */
export interface PageLabelRangeInput {
  page: number;
  style?: PageLabelRange["style"];
  prefix?: string;
  start?: number;
}

/** An attached file (#132). */
export interface AttachmentInfo {
  /** "embedded": the document's embedded files; "annotation": a file attachment annotation; "associated": only in the catalog's /AF. */
  kind: "embedded" | "annotation" | "associated";
  /** The embedded-file name, or the file name for other kinds. */
  name: string;
  fileName: string;
  /** For "annotation": its page (0-based). */
  page?: number;
  /** For "annotation" and "associated": an object number. */
  id?: number;
  description?: string;
  mime?: string;
  /** The size the file states (bytes). */
  size?: number;
  /** ISO 8601. */
  created?: string;
  modified?: string;
  /** /AFRelationship: "Source", "Data", "Alternative", "Supplement", "Unspecified", … */
  relationship?: string;
  /** False for a reference to an outside file, which has no bytes here. */
  embedded: boolean;
}

/** Options for `addAttachment`. */
export interface AttachmentOptions {
  description?: string;
  /** MIME type, e.g. "text/csv". */
  mime?: string;
  modified?: Date | string;
  /** Also lists the file in the catalog's /AF (PDF/A-3). */
  relationship?: string;
}

/** An annotation as read (#135). */
export interface AnnotationInfo {
  /** Object number, for `updateAnnotation` and `deleteAnnotation`. */
  id: number;
  /** The PDF subtype: "Highlight", "Link", "Widget", "Stamp", … */
  subtype: string;
  /** [x0, y0, x1, y1], PDF user space. */
  rect: [number, number, number, number];
  /** /F: 1 invisible, 2 hidden, 4 print, … */
  flags: number;
  contents?: string;
  author?: string;
  /** ISO 8601. */
  modified?: string;
  created?: string;
  /** Object number of its popup. */
  popup?: number;
  /** Object number of the annotation it replies to. */
  replyTo?: number;
  /** For drawn types: the `addAnnotation` type and its fields. */
  type?: "note" | "highlight" | "underline" | "strikeout" | "squiggly" | "ink" | "square" | "circle" | "line" | "polygon" | "polyline" | "freetext" | "stamp" | "caret";
  at?: [number, number];
  quads?: number[][];
  paths?: [number, number][][];
  from?: [number, number];
  to?: [number, number];
  points?: [number, number][];
  text?: string;
  fontSize?: number;
  /** Stamps (standard names only) and carets (D186). */
  name?: StampName;
  paragraph?: boolean;
  /** Line, polyline and callout free text (D186). */
  lineEnds?: [LineEnding, LineEnding];
  callout?: [number, number][];
  cloud?: 1 | 2;
  /** Border dash lengths (`/BS /D`), absent when solid (D301). */
  dash?: number[];
  color?: [number, number, number];
  fill?: [number, number, number];
  opacity?: number;
  width?: number;
}

/** Fields to change with `updateAnnotation`. */
export interface AnnotationChanges {
  contents?: string;
  author?: string;
  date?: Date | string;
  at?: [number, number];
  quads?: number[][];
  rects?: [number, number, number, number][];
  paths?: [number, number][][];
  rect?: [number, number, number, number];
  from?: [number, number];
  to?: [number, number];
  points?: [number, number][];
  text?: string;
  fontSize?: number;
  name?: StampName;
  paragraph?: boolean;
  lineEnds?: [LineEnding?, LineEnding?];
  callout?: [number, number][];
  cloud?: 0 | 1 | 2;
  /** Border dash lengths; `[]` makes the border solid (D301). */
  dash?: number[];
  color?: [number, number, number];
  fill?: [number, number, number];
  opacity?: number;
  width?: number;
}

/** Options for `pageText` and `textPage` (#126). */
export interface TextOptions {
  /** Keep text drawn again over itself (fake bold) once. Default true. */
  dedupe?: boolean;
  /** Keep ligature characters (U+FB00–U+FB06) instead of spelling them out. Default false. */
  ligatures?: boolean;
  /** Order blocks by layout (columns left to right, then top to bottom); false keeps content order. Default true. */
  readingOrder?: boolean;
}

/** Options for `pageTables`. */
export interface TableOptions {
  /** As in `TextOptions`. */
  dedupe?: boolean;
  /** As in `TextOptions`. */
  ligatures?: boolean;
  /** Also find tables with no lines, from aligned columns of short text. Default false. */
  borderless?: boolean;
}

/** Options for `pageMarkdown`. */
export interface MarkdownOptions extends TextOptions {
  /** As in `TableOptions`. Default false. */
  borderless?: boolean;
  /** Write tables as tables; false leaves their text as paragraphs. Default true. */
  tables?: boolean;
}

/** A table `pageTables` found. */
export interface Table {
  bbox: TextBox;
  /** What marks it: "grid" crossing lines, "rows" horizontal rules only, "none" space alone. */
  borders: "grid" | "rows" | "none";
  columnCount: number;
  /**
   * The text of every position, `rows.length` × `columnCount`. A merged
   * cell's text is at its top left position, and "" at the others.
   */
  rows: string[][];
  /** The cells, row by row. */
  cells: TableCell[];
}

export interface TableCell {
  /** 0-based. */
  row: number;
  column: number;
  rowSpan: number;
  columnSpan: number;
  bbox: TextBox;
  /** Lines joined by "\n". */
  text: string;
}

/** `[x0, y0, x1, y1]` in displayed-page coordinates: points, origin top-left, y down, after rotation. */
export type TextBox = [number, number, number, number];

/** A page's structured text (#126). */
export interface TextPage {
  /** Displayed size in points. */
  width: number;
  height: number;
  /** Blocks (paragraphs, cells) in reading order. */
  blocks: { bbox: TextBox; lines: TextLine[] }[];
}

export interface TextLine {
  bbox: TextBox;
  /** Unit vector of the writing direction: [1, 0] for upright text, [0, 1] for vertical writing. */
  dir: [number, number];
  /** Vertical writing mode. */
  vertical: boolean;
  text: string;
  spans: TextSpan[];
}

/** A run of characters with one font, size and color. */
export interface TextSpan {
  /** The font's name without its subset tag. */
  font: string;
  bold: boolean;
  italic: boolean;
  mono: boolean;
  serif: boolean;
  /** Font size in points, as displayed. */
  size: number;
  /** "#rrggbb". */
  color: string;
  text: string;
  /** With `chars: true`. */
  chars?: TextChar[];
}

export interface TextChar {
  c: string;
  /**
   * Corners `[x0, y0, x1, y1, x2, y2, x3, y3]`: origin side on the descent
   * line, far side on the descent line, far side on the ascent line, origin
   * side on the ascent line (bottom-left, bottom-right, top-right, top-left
   * for upright text).
   */
  quad: [number, number, number, number, number, number, number, number];
  /** The glyph origin on the baseline. */
  origin: [number, number];
  /** A space inserted for a gap between characters. */
  synthetic: boolean;
}

/** A search hit (#127): its page (0-based) and one quad per line it touches, or more where a line mixes directions and other text stands between its parts. */
export interface SearchMatch {
  page: number;
  quads: TextChar["quad"][];
}

/** A page box `[x0, y0, x1, y1]` in PDF points, default user space (origin bottom-left, before rotation). */
export type Box = [number, number, number, number];

/** Page geometry (#110). */
export interface PageInfo {
  /** `/MediaBox`; US Letter when missing. */
  mediaBox: Box;
  /** `/CropBox` clipped to the media box; the visible area. */
  cropBox: Box;
  /** `/BleedBox`, `/TrimBox`, `/ArtBox` clipped to the media box; each defaults to the crop box. */
  bleedBox: Box;
  trimBox: Box;
  artBox: Box;
  /** Clockwise rotation, inherited if needed: 0, 90, 180 or 270. */
  rotate: 0 | 90 | 180 | 270;
  /** `/UserUnit`, points per user-space unit (usually 1). */
  userUnit: number;
  /** Displayed width and height in points: the crop box after rotation, times `userUnit`. */
  width: number;
  height: number;
}
