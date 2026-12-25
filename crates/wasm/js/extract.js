// Listing and extracting images and fonts, on top of the object API (D143):
// no engine code of its own. Everything read from the file is hostile: any
// value may be missing, of the wrong type, or part of a cycle.
import { Pdf, QuireError, imageInfo } from "./api.js";
import { PdfName, PdfRef, PdfStream, toRef } from "./objects.js";

const invalid = (msg) => new QuireError("invalid-argument", msg);
const unsupported = (msg) => new QuireError("unsupported", msg);

const isDict = (v) => v !== null && typeof v === "object" && Object.getPrototypeOf(v) === null;
const nameOf = (v) => (v instanceof PdfName ? v.name : null);
/** `v` as a size or count, or null. */
const count = (v) => (typeof v === "number" && Number.isFinite(v) && v >= 0 ? Math.trunc(v) : null);

/** Reads of `pdf`, each object once. */
function reader(pdf) {
  const cache = new Map();
  const read = (ref) => {
    const key = `${ref.num} ${ref.gen}`;
    let v = cache.get(key);
    if (v === undefined) {
      try { v = pdf.object(ref); } catch (e) {
        if (!(e instanceof QuireError && e.code === "reference-cycle")) throw e;
        v = null;
      }
      cache.set(key, v);
    }
    return v;
  };
  /** `[value, ref of the object holding it]`, references followed as far
   * as `resolve` would; a loop reads as null. */
  const follow = (v) => {
    let ref = null;
    for (let n = 0; v instanceof PdfRef; n++) {
      if (n === 100) return [null, null];
      ref = v;
      v = read(v);
    }
    return [v ?? null, ref];
  };
  return { read, follow, get: (v) => follow(v)[0] };
}

// ---- listing --------------------------------------------------------------

const FONT_TYPES = ["Type0", "Type1", "MMType1", "TrueType", "Type3", "CIDFontType0", "CIDFontType2"];
// Far past any real page tree; also ends a /Parent loop.
const MAX_PARENTS = 256;
// Pages that share resources through different dictionaries make a list of
// pages × objects from a small file. Real files stay under a million steps.
const MAX_STEPS = 10_000_000;

/** An image or font met on the walk. */
class Found {
  constructor(kind, ref, value) {
    this.kind = kind;
    this.ref = ref;
    this.value = value;
    this.pages = [];
    this.listed = false;
  }
}

function isFont(get, d) {
  return isDict(d) && (FONT_TYPES.includes(nameOf(get(d.Subtype))) || nameOf(get(d.Type)) === "Font");
}

/**
 * The images and fonts the resources of page `page` (every page and the
 * AcroForm when undefined) lead to, in first-seen order.
 */
function walk(pdf, page) {
  const { follow, get } = reader(pdf);
  const found = new Map();
  const order = [];
  // By node: a resources dictionary or an /Annots array.
  const parts = new Map();
  const closures = new Map();
  let steps = 0;
  const step = () => {
    if (++steps > MAX_STEPS) throw new QuireError("limit:objects", "the pages lead to too many images and fonts to list at once; list one page at a time");
  };
  const values = (v) => { const d = get(v); return isDict(d) ? Object.values(d) : []; };

  /** What a node holds, in order: things found and further nodes. */
  function expand(node) {
    let out = parts.get(node);
    if (out) return out;
    parts.set(node, (out = []));
    const child = (v) => { const r = get(v); if (isDict(r)) out.push(r); };
    const item = (kind, ref, value) => {
      const key = ref ? `${kind} ${ref.num}` : value;
      let f = found.get(key);
      if (!f) found.set(key, (f = new Found(kind, ref, value)));
      out.push(f);
    };
    const font = (v) => {
      const [d, ref] = follow(v);
      if (!isFont(get, d)) return;
      item("font", ref, d);
      if (nameOf(get(d.Subtype)) === "Type3") child(d.Resources);
    };
    const appearance = (v) => { const s = get(v); if (s instanceof PdfStream) child(s.dict.Resources); };
    if (Array.isArray(node)) {
      for (const a of node) {
        const annot = get(a);
        const ap = isDict(annot) ? get(annot.AP) : null;
        if (!isDict(ap)) continue;
        for (const k of ["N", "R", "D"]) {
          const v = get(ap[k]);
          if (isDict(v)) for (const state of Object.values(v)) appearance(state);
          else appearance(v);
        }
      }
      return out;
    }
    for (const v of values(node.XObject)) {
      const [x, ref] = follow(v);
      if (!(x instanceof PdfStream) || !ref) continue;
      const subtype = nameOf(get(x.dict.Subtype));
      if (subtype === "Image") item("image", ref, x.dict);
      else if (subtype === "Form") child(x.dict.Resources);
    }
    for (const v of values(node.Pattern)) appearance(v);
    for (const v of values(node.Font)) font(v);
    for (const v of values(node.ExtGState)) {
      const gs = get(v);
      if (!isDict(gs)) continue;
      const f = get(gs.Font);
      if (Array.isArray(f)) font(f[0]);
      const mask = get(gs.SMask);
      if (isDict(mask)) appearance(mask.G);
    }
    return out;
  }

  /** Everything `root` leads to. A stack, not recursion: forms can nest
   * thousands deep, and in circles. */
  function closure(root) {
    let out = closures.get(root);
    if (out) return out;
    closures.set(root, (out = []));
    const seen = new Set();
    const stack = [root];
    while (stack.length) {
      step();
      const x = stack.pop();
      if (seen.has(x)) continue;
      seen.add(x);
      if (x instanceof Found) out.push(x);
      else {
        const next = expand(x);
        for (let i = next.length - 1; i >= 0; i--) stack.push(next[i]);
      }
    }
    return out;
  }

  function add(root, index) {
    for (const f of closure(root)) {
      step();
      if (!f.listed) { f.listed = true; order.push(f); }
      if (index !== undefined && f.pages[f.pages.length - 1] !== index) f.pages.push(index);
    }
  }

  function addPage(index) {
    const dict = get(pdf.pageRef(index));
    if (!isDict(dict)) return;
    // /Resources is inherited through /Parent.
    let node = dict;
    for (let n = 0; isDict(node) && n < MAX_PARENTS; n++) {
      const res = get(node.Resources);
      if (res !== null) {
        if (isDict(res)) add(res, index);
        break;
      }
      node = get(node.Parent);
    }
    const annots = get(dict.Annots);
    if (Array.isArray(annots)) add(annots, index);
  }

  if (page !== undefined) addPage(page);
  else {
    const pages = pdf.pageCount;
    for (let i = 0; i < pages; i++) addPage(i);
    const catalog = get(pdf.trailer.Root);
    const form = isDict(catalog) ? get(catalog.AcroForm) : null;
    const dr = isDict(form) ? get(form.DR) : null;
    if (isDict(dr)) add(dr);
  }
  return { follow, get, order };
}

/** The names in `/Filter`. */
function filterList(get, dict) {
  const f = get(dict.Filter);
  return f === null ? [] : Array.isArray(f) ? f.map(get) : [f];
}

/** The `/SMask`, or else the stream `/Mask`, as `[stream, ref]`. */
function maskStream(follow, dict) {
  for (const key of ["SMask", "Mask"]) {
    const [s, ref] = follow(dict[key]);
    if (s instanceof PdfStream && ref) return [s, ref];
  }
  return [null, null];
}

export function listImages(pdf, page) {
  if (page !== undefined) pdf.pageRef(page); // checks it
  const { follow, get, order } = walk(pdf, page);
  const out = [];
  for (const f of order) {
    if (f.kind !== "image") continue;
    const d = f.value;
    const width = count(get(d.Width)), height = count(get(d.Height));
    if (width === null || height === null) continue;
    let space = get(d.ColorSpace);
    if (Array.isArray(space)) space = get(space[0]);
    const [mask, maskRef] = maskStream(follow, d);
    out.push({
      ref: f.ref,
      width,
      height,
      bitsPerComponent: count(get(d.BitsPerComponent)),
      colorSpace: nameOf(space),
      filter: nameOf(filterList(get, d).at(-1)),
      stencil: get(d.ImageMask) === true,
      mask: mask && nameOf(get(mask.dict.Subtype)) === "Image" ? maskRef : null,
      pages: f.pages,
    });
  }
  return out;
}

/** What a font dictionary says about its font. */
function describeFont({ follow, get }, dict) {
  let type = nameOf(get(dict.Subtype)) ?? "";
  let cid = dict;
  if (type === "Type0") {
    const list = get(dict.DescendantFonts);
    const first = Array.isArray(list) ? get(list[0]) : null;
    if (isDict(first)) { cid = first; type = nameOf(get(first.Subtype)) ?? type; }
  }
  const base = [cid.BaseFont, dict.BaseFont, dict.Name].map(get).find((n) => n instanceof PdfName);
  const full = base ? new TextDecoder().decode(base.bytes) : "";
  const subset = /^[A-Z]{6}\+/.test(full);
  let format = null, file = null;
  const descriptor = get(cid.FontDescriptor);
  if (isDict(descriptor)) {
    for (const key of ["FontFile", "FontFile2", "FontFile3"]) {
      const [s, ref] = follow(descriptor[key]);
      if (!(s instanceof PdfStream) || !ref) continue;
      file = ref;
      format = key === "FontFile" ? "pfb" : key === "FontFile2" ? "ttf"
        : nameOf(get(s.dict.Subtype)) === "OpenType" ? "otf" : "cff";
      break;
    }
  }
  return { name: subset ? full.slice(7) : full, subset, type, encoding: nameOf(get(dict.Encoding)), format, file };
}

export function listFonts(pdf, page) {
  if (page !== undefined) pdf.pageRef(page); // checks it
  const walked = walk(pdf, page);
  return walked.order
    .filter((f) => f.kind === "font")
    .map((f) => ({ ref: f.ref, ...describeFont(walked, f.value), pages: f.pages }));
}

// ---- images ---------------------------------------------------------------

// What the renderer reads of an image dictionary. The rest (/Metadata, /OC,
// /StructParent, …) would drag in other parts of the file or hide the image.
const IMAGE_KEYS = new Set([
  "Subtype", "Width", "Height", "BitsPerComponent", "ColorSpace", "Decode", "ImageMask",
  "Filter", "DecodeParms", "SMask", "Mask", "SMaskInData", "Matte", "Intent",
]);
const MAX_COPY_DEPTH = 32;
// The renderer doesn't draw larger images (`MAX_PIXELS` in the engine).
const MAX_PIXELS = 2 ** 28;

/** Copies values from `pdf` into `doc`, each object once. */
function copier(pdf, doc, read) {
  const done = new Map(); // null while being copied, which breaks cycles
  function dict(d, depth, image) {
    const out = Object.create(null);
    for (const k of Object.keys(d)) {
      if (image && !IMAGE_KEYS.has(k)) continue;
      // Masks are images too, so the same keys apply to them.
      out[k] = copy(d[k], depth + 1, image && (k === "SMask" || k === "Mask"));
    }
    return out;
  }
  function copy(v, depth = 0, image = false) {
    if (depth > MAX_COPY_DEPTH) return null;
    if (v instanceof PdfRef) {
      const key = `${v.num} ${v.gen}`;
      let to = done.get(key);
      if (to !== undefined) return to;
      done.set(key, null);
      const o = read(v);
      to = o instanceof PdfStream
        ? doc.addStream(dict(o.dict, depth, image), pdf.streamData(v))
        : doc.addObject(copy(o, depth + 1, image));
      done.set(key, to);
      return to;
    }
    if (Array.isArray(v)) return v.map((x) => copy(x, depth + 1));
    return isDict(v) ? dict(v, depth, image) : v;
  }
  return copy;
}

let blank;

/** Run `fn` on an empty one-page document under `open`'s limits. */
function scratch(open, fn) {
  if (!blank) {
    const doc = Pdf.create();
    try {
      doc.insertBlankPage(1, { width: 100, height: 100 });
      blank = doc.save();
    } finally {
      doc.free();
    }
  }
  const doc = Pdf.open(blank, open);
  try {
    return fn(doc);
  } finally {
    doc.free();
  }
}

/** An error from the scratch document, without the object numbers and
 * offsets that would point into it. */
const own = (e) => (e instanceof QuireError ? new QuireError(e.code, e.message) : e);

/** `data` with the filters ahead of its image codec undone, or null when
 * that can't be done cleanly. */
function undoFilters(pdf, { read, get }, open, filters, parms, data) {
  return scratch(open, (doc) => {
    const copy = copier(pdf, doc, read);
    const dict = { Filter: filters };
    // Each entry resolved, as the renderer reads it.
    const list = filters.map((_, i) => { const p = get(parms[i]); return isDict(p) ? copy(p) : null; });
    if (list.some((p) => p !== null)) dict.DecodeParms = list;
    try {
      const out = doc.streamData(doc.addStream(dict, data), { decoded: true });
      // Damaged data: the PNG path reports it.
      return doc.warnings.length ? null : out;
    } catch (e) {
      if (e instanceof QuireError && e.code === "unsupported") return null;
      throw own(e);
    }
  });
}

/** `{ width, height, components }` from a JPEG's frame header, or null. */
function jpegFrame(b) {
  if (b[0] !== 0xff || b[1] !== 0xd8) return null;
  let i = 2;
  while (i + 9 < b.length) {
    if (b[i] !== 0xff) return null;
    const marker = b[i + 1];
    if (marker === 0xff) { i++; continue; }
    if (marker === 0x01 || (marker >= 0xd0 && marker <= 0xd9)) { i += 2; continue; }
    if (marker === 0xda) return null;
    if (marker >= 0xc0 && marker <= 0xcf && marker !== 0xc4 && marker !== 0xc8 && marker !== 0xcc) {
      return { width: b[i + 7] << 8 | b[i + 8], height: b[i + 5] << 8 | b[i + 6], components: b[i + 9] };
    }
    i += 2 + (b[i + 2] << 8 | b[i + 3]);
  }
  return null;
}

/** `{ width, height, components, boxed }` from the size marker of JPEG 2000
 * data, a JP2 file (`boxed`) or a bare codestream, or null. */
function jpxFrame(b) {
  const v = new DataView(b.buffer, b.byteOffset, b.byteLength);
  let i = 0;
  const boxed = startsWith(b, [0, 0, 0, 0x0c, 0x6a, 0x50, 0x20, 0x20]);
  if (boxed) {
    // Boxes up to the codestream's, "jp2c".
    for (;;) {
      if (i + 16 > b.length) return null;
      const size = v.getUint32(i);
      const head = size === 1 ? 16 : 8;
      if (v.getUint32(i + 4) === 0x6a703263) { i += head; break; }
      const length = size === 1 ? v.getUint32(i + 8) * 2 ** 32 + v.getUint32(i + 12) : size;
      if (length < head) return null; // 0 is "to the end of the file"
      i += length;
    }
  }
  if (i + 42 > b.length || v.getUint32(i) !== 0xff4fff51) return null;
  return {
    width: v.getUint32(i + 8) - v.getUint32(i + 16),
    height: v.getUint32(i + 12) - v.getUint32(i + 20),
    components: v.getUint16(i + 40),
    boxed,
  };
}

const startsWith = (b, sig) => sig.every((x, i) => b[i] === x);

/** Components of an image's colour space when a stored file can stand for
 * it: undefined for no /ColorSpace, null when it can't. */
function fileSpace({ get }, value) {
  const space = get(value);
  if (space === null) return undefined;
  const family = nameOf(Array.isArray(space) ? get(space[0]) : space);
  if (family === "DeviceGray") return 1;
  if (family === "DeviceRGB") return 3;
  if (family !== "ICCBased" || !Array.isArray(space)) return null;
  const profile = get(space[1]);
  return profile instanceof PdfStream ? count(get(profile.dict.N)) : null;
}

/** An image's data as its codec takes it, with what its header says, or
 * null when it isn't a readable JPEG or JPEG 2000 image. */
function codecFile(pdf, reads, open, ref, dict) {
  const { get } = reads;
  const filters = filterList(get, dict);
  const codec = nameOf(filters.at(-1));
  if (codec !== "DCTDecode" && codec !== "JPXDecode") return null;
  const parms = get(dict.DecodeParms);
  const list = Array.isArray(parms) ? parms : [parms];
  let data = pdf.streamData(ref);
  if (filters.length > 1) data = undoFilters(pdf, reads, open, filters.slice(0, -1), list, data);
  const frame = data && (codec === "DCTDecode" ? jpegFrame(data) : jpxFrame(data));
  return frame ? { ...frame, codec, data, parms: list } : null;
}

/** The image as the file stored in the PDF, when that alone shows it. */
function storedFile(reads, dict, { codec, data, parms, width, height, components, boxed }) {
  const { get } = reads;
  if (get(dict.SMask) !== null || get(dict.Mask) !== null || get(dict.ImageMask) === true) return null;
  const space = fileSpace(reads, dict.ColorSpace);
  if (space === null) return null;
  // A PDF ignores alpha in JPEG 2000 data unless /SMaskInData says otherwise.
  const alpha = codec === "JPXDecode" && (get(dict.SMaskInData) ?? 0) !== 0 ? 1 : 0;
  const colours = components - alpha;
  if ((colours !== 1 && colours !== 3) || (space !== undefined && space !== colours)) return null;
  const file = (type, ext) => ({ type, ext, width, height, data, warnings: [] });
  if (codec === "JPXDecode") return boxed ? file("image/jp2", "jp2") : file("image/j2c", "j2k");
  if (parms.map(get).some((p) => isDict(p) && p.ColorTransform !== undefined)) return null;
  const decode = get(dict.Decode);
  if (decode !== null && !(Array.isArray(decode) && decode.length === 2 * colours && decode.every((v, i) => get(v) === i % 2))) return null;
  let info;
  try { info = imageInfo(data); } catch (e) {
    if (e instanceof QuireError) return null;
    throw e;
  }
  // A PDF ignores EXIF orientation; other viewers would turn the picture.
  return info.format === "jpeg" && info.orientation === 1 ? file("image/jpeg", "jpg") : null;
}

/** Bytes of samples the image's dictionary calls for; 0 when unknown. */
function sampleBytes({ get }, dict) {
  const space = get(dict.ColorSpace);
  const list = Array.isArray(space) ? space : [space];
  const family = nameOf(get(list[0]));
  let n = { DeviceGray: 1, CalGray: 1, Indexed: 1, Separation: 1, DeviceRGB: 3, CalRGB: 3, Lab: 3, DeviceCMYK: 4 }[family] ?? 0;
  if (family === "ICCBased") n = fileSpace({ get }, space) ?? 0;
  if (family === "DeviceN") { const names = get(list[1]); n = Array.isArray(names) ? names.length : 0; }
  let bits = count(get(dict.BitsPerComponent)) ?? 0;
  if (get(dict.ImageMask) === true) n = bits = 1;
  return Math.ceil(count(get(dict.Width)) * n * bits / 8) * count(get(dict.Height));
}

function fromBase64(s) {
  if (Uint8Array.fromBase64) return Uint8Array.fromBase64(s);
  const bin = atob(s);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

const SPACE_NAMES = ["DeviceGray", "DeviceRGB", "DeviceCMYK", "G", "RGB", "CMYK", "CalGray", "CalRGB", "CalCMYK"];
const DATA_FILTERS = ["FlateDecode", "LZWDecode", "ASCII85Decode", "ASCIIHexDecode", "RunLengthDecode"];

/** The image drawn on a page of its own size, taken out of that page's SVG:
 * the renderer's samples, unresampled. `file` is its `codecFile`. */
function pngImage(pdf, reads, open, ref, dict, file, maxBytes) {
  const { read, follow, get } = reads;
  const filter = nameOf(filterList(get, dict).at(-1));
  if (!count(get(dict.Width)) || !count(get(dict.Height))) {
    throw unsupported("can't decode this image: its /Width or /Height is missing or zero");
  }
  const space = nameOf(get(dict.ColorSpace));
  if (space !== null && !SPACE_NAMES.includes(space)) {
    throw unsupported(`can't decode this image: its colour space /${space} is only a name in some page's resources`);
  }
  // JPEG and JPEG 2000 data has its own size, whatever the dictionary says.
  const width = file?.width || count(get(dict.Width)), height = file?.height || count(get(dict.Height));
  const stencil = get(dict.ImageMask) === true;
  const [mask] = stencil ? [null] : maskStream(follow, dict);
  const w = Math.max(width, count(get(dict.Width)), (mask && count(get(mask.dict.Width))) ?? 0);
  const h = Math.max(height, count(get(dict.Height)), (mask && count(get(mask.dict.Height))) ?? 0);
  if (w * h > MAX_PIXELS) throw unsupported(`can't decode this ${w}×${h} image: it has over 268 million pixels`);
  // The renderer would halve it until it fits.
  if (w * h * 4 > maxBytes) throw invalid(`this ${w}×${h} image needs a maxBytes of at least ${w * h * 4}`);
  return scratch(open, (doc) => {
    const image = copier(pdf, doc, read)(ref, 0, true);
    if (stencil) {
      // As a gray image it comes out black where it paints.
      const d = doc.object(image).dict;
      for (const k of ["ImageMask", "SMask", "Mask", "SMaskInData", "Matte"]) delete d[k];
      d.ColorSpace = PdfName.of("DeviceGray");
      d.BitsPerComponent = 1;
      doc.setStream(image, d);
    }
    const pageRef = doc.pageRef(0);
    const page = doc.object(pageRef);
    page.MediaBox = [0, 0, width, height];
    delete page.CropBox;
    page.Resources = { XObject: { I: image } };
    page.Contents = doc.addStream({}, new TextEncoder().encode(`${width} 0 0 ${height} 0 0 cm /I Do`));
    doc.setObject(pageRef, page);
    const draw = () => {
      let svg;
      // A noisy image can outgrow maxBytes as an SVG: that error says so.
      try { svg = doc.renderPageSvg(0, { maxBytes }); } catch (e) { throw own(e); }
      const from = svg.indexOf("base64,");
      return from < 0 ? null : fromBase64(svg.slice(from + 7, svg.indexOf('"', from)));
    };
    // The renderer doesn't say why it left something out: decoding it
    // directly tells a limit, or strict mode's refusal of damaged data, apart.
    const decoded = (stream) => {
      try { return doc.streamData(stream, { decoded: true }); } catch (e) {
        if (e.code !== "unsupported") throw own(e);
        return null;
      }
    };
    const data = draw();
    if (data === null) {
      decoded(image);
      const hint = filter === "JBIG2Decode" || filter === "JPXDecode"
        ? "; load the codecs module and call registerCodecs" : "";
      throw unsupported(`can't decode this ${filter ?? "unfiltered"} image${hint}`);
    }
    const head = new DataView(data.buffer, data.byteOffset);
    const pw = head.getUint32(16), ph = head.getUint32(20); // IHDR
    if (pw < width || ph < height) {
      throw unsupported(`can't extract this image at its ${width}×${height} size: it decodes to ${pw}×${ph}`);
    }
    const warnings = doc.warnings.map(({ code, msg }) => ({ code, msg }));
    if (filter === null || DATA_FILTERS.includes(filter)) {
      const need = sampleBytes(reads, dict), have = decoded(image)?.length ?? need;
      if (have < need) warnings.push({ code: "short-image-data", msg: `the image has ${have} of its ${need} bytes; the rest reads as zeros` });
    }
    // The renderer draws the image opaque when it can't use the mask. An
    // opaque PNG (colour type 0 or 2) can also come from a mask that is
    // opaque throughout; then the same mask inverted leaves alpha.
    if (mask && data[25] < 4) {
      const [m, maskRef] = maskStream(reader(doc).follow, doc.object(image).dict);
      const [from = 0, to = 1] = [get(mask.dict.Decode)].flat().map((v) => get(v)).filter((v) => typeof v === "number");
      if (m) doc.setStream(maskRef, { ...m.dict, Decode: [to, from] });
      const inverted = draw();
      if (inverted && inverted[25] < 4) {
        if (m) decoded(maskRef);
        warnings.push({ code: "undecoded-mask", msg: "the image's mask couldn't be decoded and was left out" });
      }
    }
    return { type: "image/png", ext: "png", width: pw, height: ph, data, warnings };
  });
}

export function extractImage(pdf, image, { type, maxBytes }, open) {
  const given = image instanceof PdfRef || typeof image === "number" ? toRef(image) : image?.ref;
  if (!(given instanceof PdfRef)) throw invalid("expected an entry of images(), a PdfRef or an object number");
  const reads = reader(pdf);
  const [stream, ref] = reads.follow(given);
  if (!(stream instanceof PdfStream) || nameOf(reads.get(stream.dict.Subtype)) !== "Image") {
    throw invalid(`${given} is not an image XObject`);
  }
  const file = codecFile(pdf, reads, open, ref, stream.dict);
  return (type === "auto" && file && storedFile(reads, stream.dict, file))
    || pngImage(pdf, reads, open, ref, stream.dict, file, maxBytes);
}

// ---- fonts ----------------------------------------------------------------

/** A Type 1 program as a PFB file: its clear text, its eexec data in
 * binary, and the zeros that end it, each in a marked segment. */
function pfb(data) {
  // One char per byte, so indexes agree.
  let text = "";
  for (let i = 0; i < data.length; i += 0x8000) text += String.fromCharCode(...data.subarray(i, i + 0x8000));
  const space = (c) => c === 32 || c === 10 || c === 13 || c === 9;
  const segments = [];
  const eexec = text.indexOf("eexec");
  if (eexec < 0) segments.push([1, data]);
  else {
    let start = eexec + 5;
    while (start < data.length && space(data[start])) start++;
    const end = trailerStart(data, text, start);
    let body = data.subarray(start, end);
    let kind = 2;
    // Binary eexec has a non-hex byte among its first four.
    if (/^[0-9a-fA-F]{4}/.test(text.slice(start, start + 4))) {
      const hex = text.slice(start, end).replace(/[\0\t\n\f\r ]+/g, "");
      if (/^[0-9a-fA-F]*$/.test(hex)) {
        body = new Uint8Array(Math.ceil(hex.length / 2));
        for (let i = 0; i < body.length; i++) body[i] = parseInt(hex.substr(2 * i, 2).padEnd(2, "0"), 16);
      } else kind = 1;
    }
    segments.push([1, data.subarray(0, start)], [kind, body]);
    if (end < data.length) {
      // Files pad the end with stray zeros, which some font readers refuse.
      const mark = text.lastIndexOf("cleartomark") + 11;
      segments.push([1, data.subarray(end, mark + text.slice(mark).replace(/[\0\s0]+$/, "").length)]);
    }
  }
  const out = new Uint8Array(segments.reduce((n, [, b]) => n + 6 + b.length, 2));
  const view = new DataView(out.buffer);
  let at = 0;
  for (const [kind, bytes] of segments) {
    out[at] = 0x80;
    out[at + 1] = kind;
    view.setUint32(at + 2, bytes.length, true);
    out.set(bytes, at + 6);
    at += 6 + bytes.length;
  }
  out[at] = 0x80;
  out[at + 1] = 3;
  return out;
}

/** Where the 512 zeros and `cleartomark` after the eexec data begin, or the
 * data's length. /Length1 and /Length2 are often wrong, so they aren't used. */
function trailerStart(data, text, from) {
  let at = text.lastIndexOf("cleartomark");
  if (at < from) return data.length;
  let zeros = 0;
  // Stop at 512: earlier '0' bytes belong to the encrypted data.
  while (at > from && zeros < 512) {
    const c = data[at - 1];
    if (c === 0x30) zeros++;
    else if (c !== 32 && c !== 10 && c !== 13 && c !== 9) break;
    at--;
  }
  return zeros ? at : data.length;
}

export function extractFont(pdf, font) {
  const reads = reader(pdf);
  let entry;
  if (font instanceof PdfRef || typeof font === "number") {
    const dict = reads.get(toRef(font));
    if (!isFont(reads.get, dict)) throw invalid(`${toRef(font)} is not a font`);
    entry = describeFont(reads, dict);
  } else if (font !== null && typeof font === "object" && (font.file === null || font.file instanceof PdfRef)) {
    entry = font;
  } else throw invalid("expected an entry of fonts(), a PdfRef or an object number");
  const name = String(entry.name ?? "");
  if (entry.file === null) throw unsupported(`font "${name}" is not embedded in this PDF`);
  let data = pdf.streamData(entry.file, { decoded: true });
  if (data.length === 0) throw unsupported(`font "${name}" has no readable font program`);
  const is = (...sig) => startsWith(data, sig);
  let ext = entry.format ?? "cff";
  if (is(0, 1, 0, 0) || is(0x74, 0x72, 0x75, 0x65)) ext = "ttf";
  else if (is(0x4f, 0x54, 0x54, 0x4f)) ext = "otf";
  else if (is(0x74, 0x74, 0x63, 0x66)) ext = "ttc";
  else if (is(0x80, 0x01)) ext = "pfb";
  else if (is(0x25, 0x21) || ext === "pfb") { ext = "pfb"; data = pfb(data); }
  else if (is(1, 0, 4) && (ext === "cff" || ext === "otf")) ext = "cff";
  return { name, ext, data };
}
