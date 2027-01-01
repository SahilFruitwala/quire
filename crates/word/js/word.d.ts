/** What `toDocx` needs of the main package's `Pdf`, of the same version. */
export interface WordPdf {
  readonly pageCount: number;
  pageInfo(page: number): { width: number; height: number };
  renderPageSvg(page: number, opts?: { layers?: Record<number, boolean> }): string;
  renderPage(page: number, opts?: { dpi?: number }): { width: number; height: number; data: Uint8Array | Uint8ClampedArray };
}

export interface DocxOptions {
  /**
   * The pages to convert, 1-based, in the order wanted: a range string such
   * as "1-3, 7" or an array; default every page.
   */
  pages?: string | number[];
  /**
   * `"flow"`: paragraphs, lists, tables and columns, to edit. `"fixed"`: a
   * picture of all but the text, and the text in boxes at its places.
   * `"auto"` (default): fixed for a page laid out freely, as a slide or an
   * advertisement is, else flow.
   */
  mode?: "auto" | "flow" | "fixed";
  /**
   * Start each page of the PDF on a new page; default true. False lets the
   * text run on, and joins paragraphs that go over a page's end.
   */
  pageBreaks?: boolean;
  /**
   * Make headers and footers of what repeats at the top and bottom of the
   * pages; default true. False leaves it in the text.
   */
  headers?: boolean;
  /** Also find tables with no lines, as `pageTables` does; default false. */
  borderless?: boolean;
  /**
   * The resolution of charts, drawings and other parts of a page that become
   * pictures, 36-600; default 200.
   */
  pictureDpi?: number;
  /**
   * Name every font as the PDF does. By default a font that isn't common on
   * computers is replaced with Arial, Times New Roman or Courier New.
   */
  keepFonts?: boolean;
  /** Layers to show or hide, as `renderPage`'s option says. */
  layers?: Record<number, boolean>;
  /** Called after each page. */
  onProgress?: (progress: { done: number; total: number }) => void;
}

/** Something a conversion couldn't keep. */
export interface DocxWarning {
  /**
   * `"page-as-picture"` (a page with no text, such as a scan: run OCR
   * first), `"unreadable-text"`, `"hidden-text"` or `"page-failed"`.
   */
  code: string;
  msg: string;
  /** The page of the PDF, 0-based, as `pdf.renderPage` takes it. */
  page: number;
}

export interface Docx {
  /** The `.docx` file. */
  data: Uint8Array;
  warnings: DocxWarning[];
}

export interface Word {
  /**
   * `pdf` as a Word document: its text as paragraphs, lists, tables,
   * columns, headers and footers, with its pictures and the text of its form
   * fields and annotations. It runs in one go: for a long document, call it
   * in a worker. The fonts, CMaps and codecs registered with the main
   * package are used. `pdf` is not changed.
   */
  toDocx(pdf: WordPdf, opts?: DocxOptions): Docx;
}

/**
 * Load the word module once (D315). `toDocx` throws an `Error` named
 * `QuireError` with a `code`, as the main package does; it is not always an
 * `instanceof` the main package's `QuireError`. In browsers `input` is where
 * to fetch `quire_word_bg.wasm` from (default: next to this module).
 */
export function loadWord(input?: string | URL | Request | Response | BufferSource | WebAssembly.Module): Promise<Word>;
