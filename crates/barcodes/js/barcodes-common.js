// Shared by the browser and Node entries of the barcodes module: checks the
// arguments, draws modules on a Drawing and reads pages.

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

// The numbers the WASM takes: 0 to 3.
const CORRECTIONS = ["low", "medium", "quartile", "high"];
// As `Document::page_barcodes` has it.
const MAX_PAGE_SIDE = 5000;

function rethrow(e) {
  if (typeof e === "string" && e.startsWith("{")) {
    let d;
    try { d = JSON.parse(e); } catch { throw new QuireError("internal", e); }
    throw new QuireError(d.code, d.msg, d.objId, d.offset);
  }
  throw new QuireError("internal", String(e?.message ?? e));
}

function checkKeys(options, keys, what) {
  if (options === undefined) return;
  if (options === null || typeof options !== "object") throw invalid(`${what} option must be an object`);
  for (const k of Object.keys(options)) {
    if (!keys.includes(k)) throw invalid(`unknown ${what} option key '${k}'`);
  }
}

/** `kinds` and `max` of the read options, as the WASM takes them. */
function readArgs(options) {
  const kinds = options?.kinds === undefined ? [] : options.kinds;
  if (!Array.isArray(kinds) || !Array.from(kinds).every((k) => typeof k === "string")) {
    throw invalid("kinds must be an array of barcode kinds");
  }
  const max = options?.max;
  if (max !== undefined && !(Number.isInteger(max) && max >= 0)) throw invalid("max must be a non-negative integer");
  return [kinds, max === undefined ? undefined : Math.min(max, 0xffffffff)];
}

/** `Barcode::draw` of the engine (create.rs), over the public Drawing. */
function draw(drawing, rect, width, height, linear, blocks) {
  if (!["save", "fillColor", "rect", "fill", "restore"].every((m) => typeof drawing?.[m] === "function")) {
    throw invalid("drawing must be a Drawing of the main package");
  }
  if (!Array.isArray(rect) || rect.length !== 4 || !rect.every((v) => Number.isFinite(v))) {
    throw invalid("rect must be [x0, y0, x1, y1]");
  }
  const [rx0, ry0, rx1, ry1] = rect;
  const w = rx1 - rx0, h = ry1 - ry0;
  if (!(Number.isFinite(w) && Number.isFinite(h) && w > 0 && h > 0)) {
    throw invalid("barcode rect must have a positive width and height");
  }
  let mx = w / width, my = h / height;
  let left = rx0, top = ry0;
  if (!linear) {
    const module = Math.min(mx, my);
    left += (w - module * width) / 2;
    top += (h - module * height) / 2;
    mx = my = module;
  }
  drawing.save();
  drawing.fillColor(0);
  for (let i = 0; i < blocks.length; i += 4) {
    const x = left + mx * blocks[i], y = top + my * blocks[i + 1];
    drawing.rect(x, y, left + mx * blocks[i + 2] - x, top + my * blocks[i + 3] - y);
  }
  if (blocks.length > 0) drawing.fill();
  drawing.restore();
  return drawing;
}

/** The public functions over the WASM exports. */
export function wrap(raw) {
  function createBarcode(kind, text, options) {
    if (typeof kind !== "string") throw invalid("kind must be a string");
    if (typeof text !== "string") throw invalid("text must be a string");
    checkKeys(options, ["correction", "quietZone"], "barcode");
    let correction;
    if (options?.correction !== undefined) {
      correction = CORRECTIONS.indexOf(options.correction);
      if (correction < 0) throw invalid('correction must be "low", "medium", "quartile" or "high"');
    }
    const quietZone = options?.quietZone;
    if (quietZone !== undefined && !(Number.isInteger(quietZone) && quietZone >= 0 && quietZone <= 100)) {
      throw invalid("quietZone must be an integer 0-100");
    }
    let made, encoded, width, height, linear, modules, blocks;
    try {
      made = raw.createBarcode(kind, text, correction, quietZone);
      ({ text: encoded, width, height, linear } = made);
      modules = made.modules();
      blocks = made.blocks();
    } catch (e) {
      rethrow(e);
    } finally {
      made?.free();
    }
    return {
      kind, text: encoded, width, height, modules,
      drawOn: (drawing, rect) => draw(drawing, rect, width, height, linear, blocks),
    };
  }

  /** The barcodes of a gray image; rects in pixels divided by `scale`. */
  function read(data, width, height, [kinds, max], scale) {
    let found;
    try {
      found = raw.readBarcodes(data, width, height, kinds, max);
      // Each read of a field copies it out of the module.
      const { kinds: names, texts, rects } = found;
      return names.map((kind, i) => ({
        kind, text: texts[i], rect: Array.from(rects.subarray(i * 4, i * 4 + 4), (v) => v / scale),
      }));
    } catch (e) {
      rethrow(e);
    } finally {
      found?.free();
    }
  }

  function readBarcodes(image, options) {
    if (image === null || typeof image !== "object") throw invalid("image must be { data, width, height }");
    const { data, width, height } = image;
    if (!(data instanceof Uint8Array || data instanceof Uint8ClampedArray)) {
      throw invalid("image.data must be a Uint8Array or Uint8ClampedArray");
    }
    for (const v of [width, height]) {
      if (!(Number.isInteger(v) && v >= 0 && v <= 0xffffffff)) {
        throw invalid("image width and height must be non-negative integers");
      }
    }
    checkKeys(options, ["kinds", "max"], "read");
    return read(data, width, height, readArgs(options), 1);
  }

  function readPageBarcodes(pdf, page, options) {
    if (typeof pdf?.pageInfo !== "function" || typeof pdf.renderPage !== "function") {
      throw invalid("pdf must be a Pdf of the main package");
    }
    checkKeys(options, ["kinds", "max", "dpi", "layers"], "read");
    const args = readArgs(options);
    const dpi = options?.dpi === undefined ? 200 : options.dpi;
    if (!(typeof dpi === "number" && dpi >= 36 && dpi <= 600)) throw invalid("dpi must be between 36 and 600");
    // These two check `page` and throw the main package's errors.
    const size = pdf.pageInfo(page);
    const scale = Math.min(dpi / 72, MAX_PAGE_SIDE / Math.max(size.width, size.height));
    const image = pdf.renderPage(page, { scale, format: "gray", layers: options?.layers });
    return read(image.data, image.width, image.height, args, scale);
  }

  return { createBarcode, readBarcodes, readPageBarcodes };
}
