// Shared by the browser and Node entries of the word module: checks the
// options, reads the pages with the main package, draws the pictures and
// feeds the converter. It does what `Document::to_docx` of the engine does
// (docx/convert.rs), and must be changed with it.

/** The same shape as the main package's `QuireError`. */
class QuireError extends Error {
  constructor(code, message, objId, offset) {
    super(message);
    this.name = "QuireError";
    this.code = code;
    if (objId !== undefined) this.objId = objId;
    if (offset !== undefined) this.offset = offset;
  }
}

const invalid = (msg) => new QuireError("invalid-argument", msg);

// The numbers the WASM takes: 0 to 2.
const MODES = ["auto", "flow", "fixed"];
const OPTION_KEYS = ["pages", "mode", "pageBreaks", "headers", "borderless", "pictureDpi", "keepFonts", "layers", "onProgress"];
/** How `Pdf` gives the text a drawing of a page shows (D315). */
const DRAWN_TEXT = Symbol.for("quire.drawnText");
// Past this many regions a page is drawn once and they are cut from it.
const FEW = 2;
// What a page can't be skipped for: the caller's mistakes, a document whose
// work limit is used up, and an engine that can't go on.
const FATAL = ["invalid-argument", "limit:work", "internal", "freed", "stale", "not-initialized"];

/** An error of this module's WASM, which crosses as a JSON string. */
function rethrow(e) {
  if (typeof e === "string" && e.startsWith("{")) {
    let d;
    try { d = JSON.parse(e); } catch { throw new QuireError("internal", e); }
    throw new QuireError(d.code, d.msg);
  }
  if (e?.name === "QuireError") throw e;
  throw new QuireError("internal", String(e?.message ?? e));
}

function call(fn) {
  try { return fn(); } catch (e) { rethrow(e); }
}

const fatal = (e) => e?.name !== "QuireError" || FATAL.includes(e.code);

/** `pages`, 1-based as in the main package's `PageSelection`, as 0-based pages. */
function selected(pages, count, parsePages) {
  if (pages === undefined) return Array.from({ length: count }, (_, i) => i);
  let list;
  if (typeof pages === "string") {
    list = Array.from(call(() => parsePages(pages, count)));
  } else if (Array.isArray(pages)) {
    for (const n of pages) {
      if (!Number.isInteger(n) || n < 1 || n > count) throw invalid(`page numbers must be integers 1-${count}`);
    }
    list = pages.map((n) => n - 1);
  } else {
    throw invalid("pages must be a range string or an array of page numbers");
  }
  if (list.length === 0) throw invalid("no pages to convert");
  return list;
}

/** Checked options, with the defaults. */
function settings(pdf, options = {}, parsePages) {
  if (options === null || typeof options !== "object" || Array.isArray(options)) throw invalid("toDocx options must be an object");
  for (const k of Object.keys(options)) {
    if (!OPTION_KEYS.includes(k)) throw invalid(`unknown toDocx option key '${k}'`);
  }
  const bool = (k, fallback) => {
    const v = options[k] === undefined ? fallback : options[k];
    if (typeof v !== "boolean") throw invalid(`${k} must be true or false`);
    return v;
  };
  const mode = MODES.indexOf(options.mode === undefined ? "auto" : options.mode);
  if (mode < 0) throw invalid('mode must be "auto", "flow" or "fixed"');
  const pictureDpi = options.pictureDpi === undefined ? 200 : options.pictureDpi;
  if (!(typeof pictureDpi === "number" && pictureDpi >= 36 && pictureDpi <= 600)) throw invalid("pictureDpi must be between 36 and 600");
  const { layers, onProgress } = options;
  if (onProgress !== undefined && typeof onProgress !== "function") throw invalid("onProgress must be a function");
  return {
    pages: selected(options.pages, pdf.pageCount, parsePages),
    layers, onProgress, pictureDpi, mode,
    pageBreaks: bool("pageBreaks", true),
    headers: bool("headers", true),
    borderless: bool("borderless", false),
    keepFonts: bool("keepFonts", false),
  };
}

/** A page's text (as `textPage` with `chars`) as the columns `addPage` takes. */
function columns(text) {
  const fontNames = [], fontFlags = [], fontAt = new Map();
  const blockBoxes = [], blockLines = [], lineBoxes = [], lineChars = [];
  const chars = [], charBoxes = [], charStyles = [];
  for (const block of text.blocks) {
    blockBoxes.push(...block.bbox);
    blockLines.push(block.lines.length);
    for (const line of block.lines) {
      lineBoxes.push(...line.bbox, ...line.dir, line.vertical ? 1 : 0);
      const before = chars.length;
      for (const span of line.spans) {
        const flags = (span.bold ? 1 : 0) | (span.italic ? 2 : 0) | (span.mono ? 4 : 0) | (span.serif ? 8 : 0);
        const key = `${flags} ${span.font}`;
        let font = fontAt.get(key);
        if (font === undefined) {
          font = fontNames.length;
          fontAt.set(key, font);
          fontNames.push(span.font);
          fontFlags.push(flags);
        }
        const colour = parseInt(span.color.slice(1), 16);
        for (const c of span.chars) {
          chars.push(c.c);
          charBoxes.push(...c.quad, ...c.origin, span.size);
          charStyles.push(font, colour, c.synthetic ? 1 : 0);
        }
      }
      lineChars.push(chars.length - before);
    }
  }
  return [
    Float64Array.of(text.width, text.height), fontNames, Uint8Array.from(fontFlags),
    Float64Array.from(blockBoxes), Uint32Array.from(blockLines),
    Float64Array.from(lineBoxes), Uint32Array.from(lineChars),
    chars.join(""), Float64Array.from(charBoxes), Uint32Array.from(charStyles),
  ];
}

/** The links of `page` to the web or to converted pages, as `addPage` takes them. */
function linkColumns(pdf, page, info, place) {
  const rects = [], pages = [], uris = [];
  for (const link of pdf.links(page)) {
    const to = link.page === undefined ? -1 : place.get(link.page);
    if (to === undefined || (to < 0 && typeof link.uri !== "string")) continue;
    rects.push(...link.rect);
    pages.push(to);
    uris.push(to < 0 ? link.uri : "");
  }
  return [
    Float64Array.of(...info.cropBox, info.rotate, info.userUnit),
    Float64Array.from(rects), Int32Array.from(pages), uris,
  ];
}

/** The outline in preorder, with the depth and converted page of each item. */
function outlineColumns(items, place) {
  const titles = [], levels = [], pages = [];
  const left = items.map((item) => [item, 0]).reverse();
  while (left.length) {
    const [item, level] = left.pop();
    titles.push(item.title);
    levels.push(level);
    pages.push(place.get(item.page) ?? -1);
    for (let i = (item.children?.length ?? 0) - 1; i >= 0; i--) left.push([item.children[i], level + 1]);
  }
  return [titles, Uint32Array.from(levels), Int32Array.from(pages)];
}

/** What `read` gives, or `fallback` for a part of the document that can't be read. */
function orElse(read, fallback) {
  try {
    return read();
  } catch (e) {
    if (e?.name !== "QuireError") throw e;
    return fallback;
  }
}

/** The public function over the WASM exports. */
export function wrap({ Writer, parsePages, pictureWindow }) {
  /** Draw the regions `addPage` asked for and hand them to the converter. */
  function draw(writer, pdf, page, info, regions, { pictureDpi, layers }) {
    const size = Float64Array.of(info.width, info.height);
    const window = (rect, dpi) => call(() => pictureWindow(size, rect, dpi));
    const render = (rect, text) => {
      const [x, y, width, height, dpi] = window(rect, pictureDpi);
      const p = pdf.renderPage(page, { dpi, region: [x, y, width, height], format: "rgb", text, layers });
      return { data: p.data, width: p.width, height: p.height, dpi };
    };
    /** The pixels of `rect` in the page drawn whole, if they are all there. */
    const cut = (whole, rect) => {
      const [x, y, width, height] = window(rect, whole.dpi);
      if (x + width > whole.width || y + height > whole.height) return undefined;
      const data = new Uint8Array(width * height * 3);
      for (let row = 0; row < height; row++) {
        const from = ((y + row) * whole.width + x) * 3;
        data.set(whole.data.subarray(from, from + width * 3), row * width * 3);
      }
      return { data, width, height };
    };
    // The whole page without its text, and with it, once drawn.
    const wholes = [undefined, undefined];
    const many = [0, 1].map((text) => regions.filter((r) => r.text === !!text).length > FEW);
    for (const { rect, text } of regions) {
      let picture, failed;
      try {
        const at = Number(text);
        if (many[at] && wholes[at] === undefined) {
          try {
            wholes[at] = render(Float64Array.of(0, 0, info.width, info.height), text);
          } catch (e) {
            if (fatal(e)) throw e;
            wholes[at] = null; // each region is then drawn by itself
          }
        }
        picture = (wholes[at] && cut(wholes[at], rect)) || render(rect, text);
      } catch (e) {
        if (fatal(e)) throw e;
        failed = e.message;
      }
      if (failed === undefined) call(() => writer.addPixels(picture.data, picture.width, picture.height));
      else call(() => writer.pictureFailed(failed));
    }
  }

  /** Read one page into the converter. */
  function convert(writer, pdf, page, place, settled) {
    let info, regions;
    try {
      info = pdf.pageInfo(page);
      const text = pdf[DRAWN_TEXT](page, settled.layers);
      const svg = pdf.renderPageSvg(page, { layers: settled.layers });
      const links = linkColumns(pdf, page, info, place);
      const flat = call(() => writer.addPage(...columns(text), svg, ...links));
      regions = Array.from({ length: flat.length / 5 }, (_, i) => ({
        rect: flat.subarray(i * 5, i * 5 + 4), text: flat[i * 5 + 4] === 1,
      }));
    } catch (e) {
      if (fatal(e)) throw e;
      call(() => writer.skipPage(info?.width ?? 612, info?.height ?? 792, e.message));
      return;
    }
    draw(writer, pdf, page, info, regions, settled);
  }

  function toDocx(pdf, options) {
    if (typeof pdf?.[DRAWN_TEXT] !== "function") throw invalid("pdf must be a Pdf of the main package, of this version");
    const settled = settings(pdf, options, parsePages);
    const { pages, onProgress } = settled;
    const place = new Map();
    pages.forEach((page, i) => { if (!place.has(page)) place.set(page, i); });
    let writer = call(() => new Writer(settled.mode, settled.pageBreaks, settled.headers, settled.borderless, settled.pictureDpi, settled.keepFonts));
    let done;
    try {
      pages.forEach((page, i) => {
        convert(writer, pdf, page, place, settled);
        onProgress?.({ done: i + 1, total: pages.length });
      });
      const m = orElse(() => pdf.metadata, {});
      const meta = [m.title, m.author, m.subject, m.keywords, m.creationDate, m.modDate].map((v) => v ?? "");
      const outline = outlineColumns(orElse(() => pdf.outline, []), place);
      const finishing = writer;
      writer = undefined; // `finish` uses it up
      done = call(() => finishing.finish(meta, ...outline));
      // Each read of a field copies it out of the module.
      const { data, codes, messages, pages: at } = done;
      return { data, warnings: codes.map((code, i) => ({ code, msg: messages[i], page: pages[at[i]] ?? at[i] })) };
    } finally {
      writer?.free();
      done?.free();
    }
  }

  return { toDocx };
}
