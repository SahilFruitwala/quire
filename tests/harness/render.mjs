#!/usr/bin/env node
// Render gate, first stage (D62, #113, #114). Quire's `renderPage` against
// pdf.js (black box, D7) at scale 2, with pixelmatch (threshold 0.1):
//  1. fixtures: pages built here (fills, strokes, caps, joins, dashes,
//     curves, clips, forms, alpha, colour spaces, images); each must differ
//     on at most --max-diff % of pixels;
//  2. corpus: the first pages of every tier-A/B file (or tier C). Every
//     page must render without throwing. Pages whose pdf.js operator list
//     has only paths (no text, images, shadings, patterns, groups or soft
//     masks) are compared, gated at --max-corpus-diff %; pages that add
//     text, all of it in embedded fonts (#115), are gated at
//     --max-text-diff %; pages with text in fonts that aren't embedded,
//     drawn by Quire with the quire-fonts substitutes (#116) and by pdf.js
//     with its standard fonts, are gated at --max-substitute-diff %;
//     pages that add images (#117) are gated at --max-image-diff % (every
//     codec is decoded: CCITT, D110, and JBIG2 and JPX with the codecs
//     module registered, D112, D113); pages that add
//     shadings or patterns (#120) at --max-shading-diff %; pages with
//     transparency groups, soft masks or blend modes (#121) at
//     --max-transparency-diff %.
// pdf.js colour-manages ICCBased spaces with qcms, as in browsers; the
// icc-* fixtures (#119) are compared by exact colour, within 4 levels.
// Optional content (/OC) is applied (D95). Annotations (#122) are off in
// both for those kinds. Pages where pdf.js
// draws annotations are compared again with them on in both, gated at
// --max-annotation-diff % (or the limit of what the page draws with or
// without them, when larger) when that is one of the kinds above.
//
// Usage: node render.mjs [--tier ab|c] [--pages 3] [--only <substring>] [--verbose]
// Needs: scripts/build-wasm.sh, scripts/build-fonts.py --latin-only,
// scripts/fetch-corpus.mjs, `npm ci` here.
import { readFileSync, readdirSync } from "node:fs";
import { dirname, join, basename } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { getDocument, VerbosityLevel, AnnotationMode, OPS } from "pdfjs-dist/legacy/build/pdf.mjs";
import { createCanvas } from "@napi-rs/canvas";
import pixelmatch from "pixelmatch";
import { Pdf, registerFonts, registerCodecs } from "../../crates/wasm/pkg/node.js";
import { loadCodecs } from "../../crates/codecs/pkg/node.js";
import { loadFonts } from "../../target/fonts/quire-fonts/node.js";

const here = dirname(fileURLToPath(import.meta.url));
const root = join(here, "../..");
const corpus = join(root, "tests/corpus");
const pdfjsDir = join(here, "node_modules/pdfjs-dist/");
const { values: args } = parseArgs({
  options: {
    tier: { type: "string", default: "ab" },
    pages: { type: "string", default: "3" },
    only: { type: "string" },
    verbose: { type: "boolean", default: false },
    "max-diff": { type: "string", default: "1" },
    "max-corpus-diff": { type: "string", default: "2" },
    "max-text-diff": { type: "string", default: "2" },
    "max-substitute-diff": { type: "string", default: "4" },
    "max-image-diff": { type: "string", default: "2" },
    "max-shading-diff": { type: "string", default: "2" },
    "max-transparency-diff": { type: "string", default: "2" },
    "max-annotation-diff": { type: "string", default: "2" },
  },
});
registerFonts(await loadFonts());
registerCodecs(await loadCodecs());
const SCALE = 2;
const maxDiff = Number(args["max-diff"]);
const maxCorpusDiff = Number(args["max-corpus-diff"]);
const maxTextDiff = Number(args["max-text-diff"]);
const maxSubstituteDiff = Number(args["max-substitute-diff"]);
const maxImageDiff = Number(args["max-image-diff"]);
const maxShadingDiff = Number(args["max-shading-diff"]);
const maxTransparencyDiff = Number(args["max-transparency-diff"]);
const maxAnnotationDiff = Number(args["max-annotation-diff"]);
/**
 * Substitute pages where glyph design dominates: a few glyphs drawn very
 * large, where pdf.js's Foxit faces and Quire's Liberation/Noto faces differ
 * in shape, not placement. Gated at 15% instead.
 */
const DESIGN_ONLY = new Map([
  ["OverlappingGlyphClipping.pdf", "Times-Bold at 500 pt (Foxit Serif vs Liberation Serif)"],
  ["CutHereExample.pdf", "one ZapfDingbats glyph at 88 pt (Foxit vs Noto Sans Symbols 2)"],
]);

/**
 * Pages whose differences come from something other than what their kind
 * tests (or where pdf.js is the one that's off); reported, but not gated
 * or counted. Keyed by file name (every page) or "file pN" (one page).
 */
const KNOWN = new Map([
  // Transparency pages (#121) where pdf.js is the outlier: against a second
  // renderer run as a black box outside this repo (D18), Quire is within
  // 0.8–3.7% of it and pdf.js 2.9–6.4% off.
  ["0000744.pdf", "pdf.js leaves out most of the Japanese text and some translucent overlays"],
  ["0000825.pdf", "a Multiply-blended red over a photo: pdf.js draws it flat; Quire, like a second renderer, lets the photo through"],
  ["0000558.pdf", "soft-masked artwork that pdf.js draws differently from Quire and a second renderer"],
  ["0000552.pdf", "soft-masked artwork that pdf.js draws differently from Quire and a second renderer"],
  ["transparency-cmyk-group.pdf", "pdf.js ignores a group's /CS and mixes in sRGB; Quire mixes in the CMYK group space, as a second renderer does (D188, D196)"],
  // Scanned pages: every renderer resamples the scan its own way; pdf.js and
  // a second renderer differ from each other as much as from Quire.
  ["0000356.pdf", "a scanned book page resampled differently by every renderer"],
  ["0000247.pdf", "a scanned page resampled differently by every renderer"],
  ["0000683.pdf p2", "a flyer drawn as one enlarged, rotated JPEG, resampled differently by every renderer"],
  // Substitute fonts: pdf.js draws `timesb` (Times Bold, not embedded) in
  // its sans face; Quire and a second renderer draw it as Times.
  ["0000090.pdf", "pdf.js draws the Times font `timesb` as sans"],
  // Image pages whose difference isn't Quire's (checked against a second
  // renderer, D82).
  ["0000110.pdf p1", "pdf.js draws the embedded Arial Narrow heavier and wider; Quire matches a second renderer"],
  ["0000467.pdf", "pdf.js draws the embedded Arial Narrow heavier and wider; Quire matches a second renderer"],
  ["0000716.pdf p1", "pdf.js draws the embedded Arial Narrow heavier and wider; Quire matches a second renderer"],
  ["0000716.pdf p3", "pdf.js draws the embedded Arial Narrow heavier and wider; Quire matches a second renderer"],
  ["0000542.pdf p1", "pdf.js stretches the page-sized image about 0.9 px wider; Quire matches a second renderer across"],
  ["0000597.pdf p3", "pdf.js stretches the page-sized image about 0.9 px wider; Quire matches a second renderer across"],
  ["0000816.pdf p1", "substitute serif faces: with pdf.js's Foxit faces registered, Quire is 0.68% from pdf.js"],
  ["0000945.pdf p3", "substitute Times New Roman Italic: with pdf.js's Foxit faces registered, Quire is 0.28% from pdf.js"],
  ["0000875.pdf", "pdf.js's canvas smooths this 1.5× image though its own rule (both scales at most 4/3) says not"],
  ["0000916.pdf", "a full-page scan reduced 2.08×: blurred by 1.5 px, Quire and pdf.js are identical; resampling only"],
  // JPEGs drawn at about half size, decoded at 1/2 through the DCT since
  // D90. All three renderers differ, and Quire is closer to MuPDF than
  // pdf.js is on each (pixels > 40 levels apart at 2×, D97).
  ["0000930.pdf p3", "a 3507×2480 scan drawn at 1684 px: Quire 1.8% from MuPDF, pdf.js 3.1%; resampling only"],
  ["0000964.pdf p1", "36 strip JPEGs reduced 2.08×: Quire 4.4% from MuPDF, pdf.js 5.3%; resampling only"],
  ["0000964.pdf p2", "strip JPEGs reduced 2.08×: Quire 3.7% from MuPDF, pdf.js 4.6%; resampling only"],
  ["0000970.pdf p1", "a 2481×3506 scan drawn at 1190 px: Quire 0.0% from MuPDF, pdf.js 1.1%; resampling only"],
  ["0000992.pdf p2", "a 2550×3507 gray scan drawn at 1224 px: Quire 4.1% from MuPDF, pdf.js 6.5%; resampling only"],
  ["PatternTextInsideText.pdf", "text filled with a pattern and stroked (Tr 2): pdf.js leaves the stroke out and fills the X/O overlap differently"],
  ["UnknownFilter-ImageXObject.pdf", "an image with an unknown filter: pdf.js draws its raw bytes, Quire nothing"],
  // D113: Quire's drawing equals OpenJPEG's full decode (via poppler,
  // black box) within 1 level; 56% of pdf.js's 2×2 pixel blocks are uniform.
  ["balloon_a1b_jp2k.pdf", "a 10-megapixel JPEG 2000 photo that pdf.js decodes at reduced resolution and enlarges; Quire draws the full decode"],
]);

/**
 * pdf.js colour-manages ICCBased spaces with its qcms WASM module (#119),
 * which it loads with a synchronous XMLHttpRequest, and fetches its other
 * data with `fetch` once `useWorkerFetch` is on. Node has neither for
 * local files, so serve pdf.js's own package files to it here.
 */
const readLocal = (url) => {
  const s = String(url);
  const b = readFileSync(s.startsWith("file:") ? fileURLToPath(s) : s);
  return b.buffer.slice(b.byteOffset, b.byteOffset + b.byteLength);
};
globalThis.XMLHttpRequest = class {
  open(_method, url) { this.url = url; }
  send() { this.response = readLocal(this.url); this.status = 200; }
};
const nodeFetch = globalThis.fetch;
globalThis.fetch = async (url, opts) =>
  String(url).startsWith(pdfjsDir) || String(url).startsWith("file:")
    ? new Response(readLocal(url))
    : nodeFetch(url, opts);

/**
 * Open in pdf.js. `standardFonts: false` leaves out pdf.js's own copies of
 * the standard 14, so fonts that aren't embedded show as `missingFile`.
 */
async function load(data, standardFonts = true) {
  const orig = [console.warn, console.log];
  console.warn = console.log = () => {};
  try {
    return await getDocument({
      data,
      verbosity: VerbosityLevel.ERRORS,
      ...(standardFonts ? { standardFontDataUrl: join(pdfjsDir, "standard_fonts/") } : {}),
      // ICC profiles through qcms; DeviceCMYK stays on pdf.js's polynomial
      // (no `iccUrl`), as Quire does (D71).
      useWorkerFetch: true,
      wasmUrl: join(pdfjsDir, "wasm/"),
      // Predefined CMaps (UniGB-UCS2-H, …): without them pdf.js fails to
      // load such a font and draws none of its text.
      cMapUrl: join(pdfjsDir, "cmaps/"),
      isEvalSupported: false,
      fontExtraProperties: true, // for `composite` in classify()
    }).promise;
  } finally {
    [console.warn, console.log] = orig;
  }
}

async function pdfjsPixels(page, w, h, annotations = false) {
  const vp = page.getViewport({ scale: SCALE });
  const canvas = createCanvas(w, h);
  const ctx = canvas.getContext("2d");
  ctx.fillStyle = "white";
  ctx.fillRect(0, 0, w, h);
  const annotationMode = annotations ? AnnotationMode.ENABLE : AnnotationMode.DISABLE;
  await page.render({ canvas, canvasContext: ctx, viewport: vp, annotationMode }).promise;
  return ctx.getImageData(0, 0, w, h).data;
}

const textOps = new Set([OPS.showText, OPS.showSpacedText, OPS.nextLineShowText, OPS.nextLineSetSpacingShowText]);
const imageOps = new Set([
  OPS.paintImageXObject, OPS.paintInlineImageXObject, OPS.paintImageMaskXObject,
  OPS.paintInlineImageXObjectGroup, OPS.paintImageXObjectRepeat, OPS.paintImageMaskXObjectRepeat,
  OPS.paintImageMaskXObjectGroup, OPS.paintSolidColorImageMask, OPS.paintJpegXObject,
].filter((v) => v !== undefined));
const notDrawn = new Set([OPS.beginGroup, OPS.beginAnnotation].filter((v) => v !== undefined));

/**
 * How pdf.js draws the page: "paths" (paths alone), "text" (paths and
 * text, every font embedded), "substitute" (some text in fonts that aren't
 * embedded, all of them simple), "image" (any of those plus images, when
 * `images` allows them), "shading" (any of those plus shadings or
 * patterns), "transparency" (any of those plus transparency groups, soft
 * masks or blend modes), or null (anything else; not compared).
 * With `annotations`, the page and its annotations together, and null when
 * pdf.js draws no annotation (#122).
 */
async function classify(page, images, annotations = false) {
  const list = await page.getOperatorList({ annotationMode: annotations ? AnnotationMode.ENABLE : AnnotationMode.DISABLE });
  let text = false, missing = false, image = false, shading = false, transparency = false, annots = false;
  for (let i = 0; i < list.fnArray.length; i++) {
    const fn = list.fnArray[i], a = list.argsArray[i];
    if (annotations && fn === OPS.beginAnnotation) { annots = true; continue; }
    if (notDrawn.has(fn)) {
      // Transparency groups and soft masks are drawn (#121).
      if (fn !== OPS.beginGroup) return null;
      transparency = true;
    }
    if (imageOps.has(fn)) {
      if (!images) return null;
      image = true;
    }
    if (textOps.has(fn)) text = true;
    if (fn === OPS.shadingFill) shading = true;
    if (fn === OPS.setFont) {
      let f;
      try { f = page.commonObjs.get(a[0]); } catch { return null; }
      // A font pdf.js couldn't load comes back as its error message.
      if (!f || typeof f !== "object") return null;
      if (f.missingFile) {
        // CJK substitutes come from a separate package, and pdf.js has
        // none in Node, so composite fonts aren't compared.
        if (f.composite) return null;
        missing = true;
      }
    }
    if ((fn === OPS.setFillColorN || fn === OPS.setStrokeColorN) && a && typeof a[0] === "string") shading = true; // pattern
    if (fn === OPS.setGState && a?.[0]?.some?.(([k, v]) => (k === "SMask" && v) || (k === "BM" && v !== "source-over"))) transparency = true;
  }
  if (annotations && !annots) return null;
  return transparency ? "transparency" : shading ? "shading" : image ? "image" : missing ? "substitute" : text ? "text" : "paths";
}

/** Percentage of differing pixels between Quire and pdf.js for page i (0-based). */
async function compare(bytes, doc, i, tolerance, annotations = false) {
  using pdf = Pdf.open(bytes);
  const q = pdf.renderPage(i, { scale: SCALE, annotations });
  const page = await doc.getPage(i + 1);
  const ref = await pdfjsPixels(page, q.width, q.height, annotations);
  let n = 0;
  if (tolerance === undefined) {
    n = pixelmatch(q.data, ref, null, q.width, q.height, { threshold: 0.1 });
  } else {
    // Exact colour: pixels where a channel differs by more than
    // `tolerance` levels (pixelmatch's threshold lets small shifts pass).
    for (let p = 0; p < q.data.length; p += 4) {
      if ([0, 1, 2].some((c) => Math.abs(q.data[p + c] - ref[p + c]) > tolerance)) n++;
    }
  }
  return (100 * n) / (q.width * q.height);
}

// ---- fixtures --------------------------------------------------------------

function build(content, { resources = "", extra = [], box = "0 0 200 120" } = {}) {
  const objs = [
    "<</Type /Catalog /Pages 2 0 R>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1>>",
    `<</Type /Page /Parent 2 0 R /MediaBox [${box}] /Contents 4 0 R ${resources}>>`,
    `<</Length ${content.length}>>\nstream\n${content}\nendstream`,
    ...extra,
  ];
  let out = "%PDF-1.7\n";
  const offs = [];
  objs.forEach((o, i) => { offs.push(out.length); out += `${i + 1} 0 obj\n${o}\nendobj\n`; });
  const x = out.length;
  out += `xref\n0 ${objs.length + 1}\n0000000000 65535 f \n` + offs.map((o) => `${String(o).padStart(10, "0")} 00000 n \n`).join("");
  out += `trailer\n<</Size ${objs.length + 1} /Root 1 0 R>>\nstartxref\n${x}\n%%EOF\n`;
  return new Uint8Array(Buffer.from(out, "latin1"));
}

/** A stream object with its data as given. */
function stream(dict, data) {
  return `<<${dict} /Length ${data.length}>>\nstream\n${data}\nendstream`;
}

/** A stream object with binary data, written as latin1. */
function binStream(dict, bytes) {
  return stream(dict, String.fromCharCode(...bytes));
}

/** An image XObject with ASCIIHex data. */
function imageObj(dict, hex) {
  const data = hex.replace(/ /g, "") + ">";
  return `<</Type /XObject /Subtype /Image ${dict} /Filter /ASCIIHexDecode /Length ${data.length}>>\nstream\n${data}\nendstream`;
}

/**
 * An ICC v2 profile (class `mntr`, PCS XYZ, D50) with `tags`, each
 * [signature, bytes], built here for the ICC fixtures (#119).
 */
function iccProfile(space, tags) {
  const be32 = (v) => [(v >>> 24) & 255, (v >>> 16) & 255, (v >>> 8) & 255, v & 255];
  const sig = (t) => [...Buffer.from(t, "latin1")];
  const table = [...be32(tags.length)];
  const body = [];
  const start = 128 + 4 + 12 * tags.length;
  for (const [t, data] of tags) {
    table.push(...sig(t), ...be32(start + body.length), ...be32(data.length));
    body.push(...data);
    while (body.length % 4) body.push(0);
  }
  const head = new Array(128).fill(0);
  const size = 128 + table.length + body.length;
  head.splice(0, 4, ...be32(size));
  head.splice(8, 4, 2, 0x10, 0, 0);
  head.splice(12, 12, ...sig("mntr"), ...sig(space), ...sig("XYZ "));
  head.splice(36, 4, ...sig("acsp"));
  head.splice(68, 12, ...be32(63190), ...be32(65536), ...be32(54061)); // D50
  return [...head, ...table, ...body];
}
const s15 = (v) => { const n = Math.round(v * 65536); return [(n >>> 24) & 255, (n >>> 16) & 255, (n >>> 8) & 255, n & 255]; };
const iccXyz = (x, y, z) => [...Buffer.from("XYZ "), 0, 0, 0, 0, ...s15(x), ...s15(y), ...s15(z)];
const iccGamma = (g) => [...Buffer.from("curv"), 0, 0, 0, 0, 0, 0, 0, 1, Math.floor(g), Math.round((g % 1) * 256)];
/** Adobe-RGB-like primaries (D50-adapted) and gamma 2.2: a wide gamut. */
const wideRgb = iccProfile("RGB ", [
  ["wtpt", iccXyz(0.9642, 1, 0.8249)],
  ["rXYZ", iccXyz(0.6097, 0.3111, 0.0195)],
  ["gXYZ", iccXyz(0.2053, 0.6257, 0.0609)],
  ["bXYZ", iccXyz(0.1492, 0.0632, 0.7446)],
  ["rTRC", iccGamma(2.2)], ["gTRC", iccGamma(2.2)], ["bTRC", iccGamma(2.2)],
]);
const linearGray = iccProfile("GRAY", [["wtpt", iccXyz(0.9642, 1, 0.8249)], ["kTRC", iccGamma(1)]]);
/** pdf.js's CMYK profile (CC0, see its iccs/LICENSE): mft2 tables. */
const cgatsCmyk = [...readFileSync(join(pdfjsDir, "iccs/CGATS001Compat-v2-micro.icc"))];

const BLEND_MODES = ["Normal", "Multiply", "Screen", "Overlay", "Darken", "Lighten", "ColorDodge", "ColorBurn",
  "HardLight", "SoftLight", "Difference", "Exclusion", "Hue", "Saturation", "Color", "Luminosity"];
const fixtures = {
  "fill-rects": build("1 0 0 rg 10 10 80 40 re f 0 0 1 rg 50 30 100 60 re f 0 0.5 0 rg 120 5 70 110 re f"),
  "fill-rules": build("0 g 20 10 m 100 110 l 180 10 l 10 70 l 190 70 l h f 1 0 0 rg 0 0 0 0 re 20 10 m 100 110 l 180 10 l 10 70 l 190 70 l h f*"),
  "curves": build("0 0 1 rg 100 60 m 100 93 73 110 40 110 c 7 110 -20 93 -20 60 c -20 27 7 10 40 10 c 73 10 100 27 100 60 c f 1 0 0 RG 3 w 110 10 m 150 120 170 -20 195 110 c S 0 g 1 w 120 60 m 140 100 l 160 20 180 60 v 190 90 195 60 y S"),
  "stroke-caps": build("0 g 12 w 0 J 30 20 m 170 20 l S 1 J 30 60 m 170 60 l S 2 J 30 100 m 170 100 l S"),
  "stroke-joins": build("0 g 10 w 0 j 20 20 m 50 100 l 80 20 l S 1 j 80 100 m 110 20 l 140 100 l S 2 j 140 20 m 170 100 l 190 30 l S"),
  "miter-limit": build("0 g 6 w 0 j 2 M 20 20 m 60 100 l 70 20 l S 10 M 100 20 m 140 100 l 150 20 l S"),
  "dashes": build("0 g 4 w [12 6] 0 d 10 20 m 190 20 l S [10 5 2 5] 3 d 10 50 m 190 50 l S 1 J [0 10] 0 d 10 80 m 190 80 l S [8] 0 d 20 95 160 20 re S"),
  "hairlines": build("0 g 0 w 10 10 m 190 110 l S 0.2 w 10 110 m 190 10 l S 0.5 w 10 60.25 m 190 60.25 l S"),
  "transforms": build("q 1 0 0 1 100 60 cm 0.7071 0.7071 -0.7071 0.7071 0 0 cm 1 0 0 rg -30 -30 60 60 re f Q q 3 0 0 0.5 10 10 cm 0 g 4 w 0 0 m 50 100 l S Q"),
  "clip-nested": build("q 20 10 160 100 re W n 1 0 0 rg 0 0 200 120 re f 100 60 m 100 93 73 110 40 110 c 7 110 -20 93 -20 60 c -20 27 7 10 40 10 c 73 10 100 27 100 60 c W n 0 0 1 rg 0 0 200 120 re f Q 0 0.6 0 rg 150 80 40 30 re f"),
  "clip-evenodd": build("0 0 200 120 re 60 30 80 60 re W* n 0 g 0 0 200 120 re f"),
  "alpha": build("1 0 0 rg 20 20 100 60 re f /A gs 0 0 1 rg 60 40 120 70 re f /B gs 0 g 8 w 10 100 m 190 10 l S", { resources: "/Resources <</ExtGState <</A <</ca 0.5>> /B <</CA 0.3>>>>>>" }),
  "colour-spaces": build("/I cs 0 sc 0 0 40 120 re f 1 sc 40 0 40 120 re f /Lab cs 50 60 -40 sc 80 0 40 120 re f /Icc cs 0.2 0.6 0.9 sc 120 0 40 120 re f 0.5 g 160 0 40 120 re f", {
    resources: "/Resources <</ColorSpace <</I [/Indexed /DeviceRGB 1 <ff8800 2244aa>] /Lab [/Lab <</WhitePoint [0.9505 1 1.089]>>] /Icc [/ICCBased 5 0 R]>>>>",
    extra: ["<</N 3 /Alternate /DeviceRGB /Length 0>>\nstream\n\nendstream"],
  }),
  "forms": build("/F Do q 1 0 0 1 100 0 cm /F Do Q", {
    resources: "/Resources <</XObject <</F 5 0 R>>>>",
    extra: ["<</Type /XObject /Subtype /Form /BBox [0 0 80 80] /Matrix [1 0 0 1 10 20] /Length 52>>\nstream\n0 0 1 rg 0 0 100 100 re f 1 0 0 rg 20 20 40 40 re f\nendstream"],
  }),
  "rotated-page": build("1 0 0 rg 10 10 80 40 re f 0 g 4 w 0 0 m 200 120 l S", { resources: "/Rotate 90" }),
  "cropped": build("0 0 1 rg 0 0 200 120 re f 1 0 0 rg 60 30 80 60 re f", { resources: "/CropBox [50 20 150 100]" }),
  // Images (#117), each as ASCIIHex: a 4 × 2 RGB image enlarged (nearest
  // samples), a 1-bit stencil in the fill colour, a soft mask, a rotated
  // image, an inline Indexed image, and a 64 × 64 gradient reduced.
  "image-rgb": build("q 160 0 0 80 20 20 cm /Im Do Q", {
    resources: "/Resources <</XObject <</Im 5 0 R>>>>",
    extra: [imageObj("/Width 4 /Height 2 /ColorSpace /DeviceRGB /BitsPerComponent 8", "ff0000 00ff00 0000ff ffff00 00ffff ff00ff 000000 ffffff")],
  }),
  "image-stencil": build("0 0.5 0 rg q 160 0 0 80 20 20 cm /Im Do Q", {
    resources: "/Resources <</XObject <</Im 5 0 R>>>>",
    extra: [imageObj("/Width 8 /Height 4 /ImageMask true", "a5 5a 0f f0")],
  }),
  "image-smask": build("0 0 1 rg 0 0 100 120 re f q 160 0 0 80 20 20 cm /Im Do Q", {
    resources: "/Resources <</XObject <</Im 5 0 R>>>>",
    extra: [
      imageObj("/Width 2 /Height 2 /ColorSpace /DeviceRGB /BitsPerComponent 8 /SMask 6 0 R", "ff0000 ff0000 ff0000 ff0000"),
      imageObj("/Width 2 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 8", "ff 80 00 ff"),
    ],
  }),
  "image-rotated": build("q 60 60 -60 60 100 0 cm /Im Do Q", {
    resources: "/Resources <</XObject <</Im 5 0 R>>>>",
    extra: [imageObj("/Width 2 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 8", "00 ff ff 00")],
  }),
  "image-inline": build("q 160 0 0 80 20 20 cm BI /W 4 /H 1 /CS [/I /RGB 3 <ff0000 00ff00 0000ff 808080>] /BPC 2 /F /AHx ID 1b> EI Q"),
  "image-reduced": build("q 100 0 0 100 10 10 cm /Im Do Q q 12 0 0 12 150 50 cm /Im Do Q", {
    resources: "/Resources <</XObject <</Im 5 0 R>>>>",
    extra: [imageObj("/Width 64 /Height 64 /ColorSpace /DeviceGray /BitsPerComponent 8",
      Array.from({ length: 64 * 64 }, (_, i) => ((i % 64) * 4).toString(16).padStart(2, "0")).join(""))],
  }),
  // Shadings and patterns (#120).
  "sh-axial": build("q 20 10 160 100 re W n /S sh Q", {
    resources: "/Resources <</Shading <</S <</ShadingType 2 /ColorSpace /DeviceRGB /Coords [50 0 150 0] /Extend [true true] /Function <</FunctionType 2 /Domain [0 1] /C0 [1 0 0] /C1 [0 0 1] /N 1>>>>>>>>",
  }),
  "sh-radial": build("/S sh", {
    resources: "/Resources <</Shading <</S <</ShadingType 3 /ColorSpace /DeviceRGB /Coords [80 50 5 110 60 55] /Extend [false true] " +
      "/Function <</FunctionType 3 /Domain [0 1] /Bounds [0.5] /Encode [0 1 0 1] /Functions [<</FunctionType 2 /Domain [0 1] /C0 [1 1 0] /C1 [0 0.6 0] /N 1>> <</FunctionType 2 /Domain [0 1] /C0 [0 0.6 0] /C1 [0.2 0 0.5] /N 2>>]>>>>>>>>",
  }),
  "sh-function": build("/S sh", {
    resources: "/Resources <</Shading <</S <</ShadingType 1 /ColorSpace /DeviceRGB /Domain [0 1 0 1] /Matrix [200 0 0 120 0 0] /Function 5 0 R>>>>>>",
    extra: [stream("/FunctionType 4 /Domain [0 1 0 1] /Range [0 1 0 1 0 1]", "{ 2 copy add 2 div }")],
  }),
  "sh-mesh": build("/S sh", {
    resources: "/Resources <</Shading <</S 5 0 R>>>>",
    extra: [binStream("/ShadingType 4 /ColorSpace /DeviceRGB /BitsPerCoordinate 8 /BitsPerComponent 8 /BitsPerFlag 8 /Decode [0 200 0 120 0 1 0 1 0 1]",
      [0, 10, 10, 255, 0, 0, 0, 190, 20, 0, 255, 0, 0, 100, 115, 0, 0, 255, 1, 180, 110, 255, 255, 0])],
  }),
  "sh-lattice": build("/S sh", {
    resources: "/Resources <</Shading <</S 5 0 R>>>>",
    extra: [binStream("/ShadingType 5 /ColorSpace /DeviceGray /VerticesPerRow 3 /BitsPerCoordinate 8 /BitsPerComponent 8 /Decode [0 200 0 120 0 1]",
      [10, 10, 0, 100, 20, 128, 190, 10, 255, 20, 60, 255, 100, 70, 0, 180, 60, 128, 10, 110, 0, 100, 100, 255, 190, 110, 0])],
  }),
  "sh-coons": build("/S sh", {
    resources: "/Resources <</Shading <</S 5 0 R>>>>",
    extra: [binStream("/ShadingType 6 /ColorSpace /DeviceRGB /BitsPerCoordinate 8 /BitsPerComponent 8 /BitsPerFlag 8 /Decode [0 200 0 120 0 1 0 1 0 1]",
      [0, 20, 10, 10, 50, 30, 80, 20, 110, 80, 115, 130, 120, 180, 110, 190, 70, 170, 40, 180, 10, 120, 15, 70, 5,
        255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 0])],
  }),
  "pattern-tiling": build("/Pattern cs /P scn 100 60 m 100 93 73 110 40 110 c 7 110 -20 93 -20 60 c -20 27 7 10 40 10 c 73 10 100 27 100 60 c f 0 0 1 RG 6 w /Pattern CS /P SCN 120 10 m 190 110 l S", {
    resources: "/Resources <</Pattern <</P 5 0 R>>>>",
    extra: [stream("/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 10 10] /XStep 10 /YStep 10 /Resources <<>>", "1 0 0 rg 0 0 5 5 re f 0 0 1 rg 5 5 5 5 re f")],
  }),
  "pattern-uncoloured": build("/Pat cs 0 0.6 0 /P scn 10 10 80 100 re f 0.8 0 0.8 /Q scn 110 10 80 100 re f", {
    resources: "/Resources <</ColorSpace <</Pat [/Pattern /DeviceRGB]>> /Pattern <</P 5 0 R /Q 6 0 R>>>>",
    extra: [
      stream("/PatternType 1 /PaintType 2 /TilingType 1 /BBox [0 0 12 12] /XStep 12 /YStep 12 /Resources <<>>", "2 2 m 10 6 l 2 10 l f"),
      stream("/PatternType 1 /PaintType 2 /TilingType 1 /BBox [0 0 60 60] /XStep 60 /YStep 60 /Matrix [1 0 0 1 110 10] /Resources <<>>", "4 w 0 0 m 60 60 l S"),
    ],
  }),
  "pattern-shading": build("/Pattern cs /P scn 10 10 100 100 re f 12 w /Pattern CS /P SCN 130 20 m 190 100 l S BT /F 40 Tf 2 Tr 1 w 0 g 0 G 20 50 Td (Hi) Tj ET", {
    resources: "/Resources <</Pattern <</P <</PatternType 2 /Matrix [1 0 0 1 0 0] /Shading <</ShadingType 2 /ColorSpace /DeviceRGB /Coords [0 0 200 120] /Function <</FunctionType 2 /Domain [0 1] /C0 [1 0.5 0] /C1 [0 0.3 1] /N 1>>>>>>>> /Font <</F 6 0 R>>>>",
    extra: ["<</Type /Font /Subtype /Type1 /BaseFont /Helvetica>>"],
  }),
  "separation-tint": build("/Sp cs 1 scn 10 10 60 100 re f 0.4 scn 70 10 60 100 re f /Dn cs 1 0.5 scn 130 10 60 100 re f", {
    resources: "/Resources <</ColorSpace <</Sp [/Separation /Orange /DeviceRGB <</FunctionType 2 /Domain [0 1] /C0 [1 1 1] /C1 [1 0.5 0] /N 1>>] " +
      "/Dn [/DeviceN [/A /B] /DeviceRGB 5 0 R]>>>>",
    extra: [stream("/FunctionType 4 /Domain [0 1 0 1] /Range [0 1 0 1 0 1]", "{ exch 0.3 }")],
  }),
  // ICC profiles (#119), compared with pdf.js's qcms: CMYK through
  // lookup tables (fills, and a 4 × 2 image), RGB and gray matrix/TRC.
  "icc-cmyk": build("/C cs 1 0 0 0 sc 0 60 40 60 re f 0 1 0 0 sc 40 60 40 60 re f 0 0 1 0 sc 80 60 40 60 re f 0 0 0 1 sc 120 60 40 60 re f 0.3 0.2 0.1 0.05 sc 160 60 40 60 re f q 200 0 0 60 0 0 cm /Im Do Q", {
    resources: "/Resources <</ColorSpace <</C [/ICCBased 5 0 R]>> /XObject <</Im 6 0 R>>>>",
    extra: [
      binStream("/N 4 /Alternate /DeviceCMYK", cgatsCmyk),
      imageObj("/Width 4 /Height 2 /ColorSpace [/ICCBased 5 0 R] /BitsPerComponent 8", "ff000000 00ff0000 0000ff00 000000ff 80808000 40000040 00804000 ffffffff"),
    ],
  }),
  "icc-rgb": build("/R cs 0.6 0.3 0.2 sc 0 0 50 120 re f 0.2 0.5 0.3 sc 50 0 50 120 re f 0.3 0.4 0.7 sc 100 0 50 120 re f 0.5 0.5 0.5 sc 150 0 50 120 re f", {
    resources: "/Resources <</ColorSpace <</R [/ICCBased 5 0 R]>>>>",
    extra: [binStream("/N 3 /Alternate /DeviceRGB", wideRgb)],
  }),
  "icc-gray": build("/Gy cs 0.25 sc 0 0 100 120 re f 0.5 sc 100 0 100 120 re f", {
    resources: "/Resources <</ColorSpace <</Gy [/ICCBased 5 0 R]>>>>",
    extra: [binStream("/N 1 /Alternate /DeviceGray", linearGray)],
  }),
  // Transparency (#121): the 16 blend modes, each an orange strip over a
  // backdrop of four colours; a group at half opacity; isolated and
  // non-isolated groups with a Multiply object inside; luminosity and
  // alpha soft masks (a radial ramp, and alpha through a transfer
  // function).
  "blend-modes": build(
    "0.9 0.1 0.1 rg 0 0 200 30 re f 0.1 0.6 0.2 rg 0 30 200 30 re f 0.2 0.3 0.9 rg 0 60 200 30 re f 0.5 g 0 90 200 30 re f 1 0.6 0.2 rg " +
      BLEND_MODES.map((m, i) => `/B${i} gs ${i * 12.5} 0 12.5 120 re f`).join(" "),
    { resources: `/Resources <</ExtGState <<${BLEND_MODES.map((m, i) => `/B${i} <</BM /${m}>>`).join(" ")}>>>>` },
  ),
  "group-opacity": build("0 g 0 0 200 20 re f /H gs /F Do", {
    resources: "/Resources <</ExtGState <</H <</ca 0.5>>>> /XObject <</F 5 0 R>>>>",
    extra: [stream("/Type /XObject /Subtype /Form /BBox [0 0 200 120] /Group <</S /Transparency>>", "1 0 0 rg 10 10 120 100 re f 0 0 1 rg 70 30 120 80 re f")],
  }),
  "group-isolation": build("0.9 0.8 0.1 rg 0 0 200 120 re f /N Do /I Do", {
    resources: "/Resources <</XObject <</N 5 0 R /I 6 0 R>>>>",
    extra: [
      stream("/Type /XObject /Subtype /Form /BBox [0 0 100 120] /Group <</S /Transparency>> /Resources <</ExtGState <</M <</BM /Multiply>>>>>>", "/M gs 0.2 0.4 1 rg 10 10 80 100 re f"),
      stream("/Type /XObject /Subtype /Form /BBox [100 0 200 120] /Group <</S /Transparency /I true>> /Resources <</ExtGState <</M <</BM /Multiply>>>>>>", "/M gs 0.2 0.4 1 rg 110 10 80 100 re f"),
    ],
  }),
  "soft-mask-luminosity": build("/S gs 0.8 0.1 0.3 rg 0 0 200 120 re f", {
    resources: "/Resources <</ExtGState <</S <</SMask <</S /Luminosity /G 5 0 R>>>>>>>>",
    extra: [
      stream("/Type /XObject /Subtype /Form /BBox [0 0 200 120] /Group <</S /Transparency /CS /DeviceGray>> /Resources <</Shading <</Sh 6 0 R>>>>", "/Sh sh"),
      "<</ShadingType 3 /ColorSpace /DeviceGray /Coords [100 60 0 100 60 70] /Function <</FunctionType 2 /Domain [0 1] /C0 [1] /C1 [0] /N 1>> /Extend [false true]>>",
    ],
  }),
  "soft-mask-alpha": build("/S gs 0.1 0.4 0.8 rg 0 0 200 120 re f", {
    resources: "/Resources <</ExtGState <</S <</SMask <</S /Alpha /G 5 0 R /TR <</FunctionType 2 /Domain [0 1] /C0 [0.2] /C1 [1] /N 1>>>>>>>>>>",
    extra: [stream("/Type /XObject /Subtype /Form /BBox [0 0 200 120] /Group <</S /Transparency>> /Resources <</ExtGState <</H <</ca 0.5>>>>>>", "0 g 20 20 70 80 re f /H gs 110 20 70 80 re f")],
  }),
};

// Annotations (#122): a square whose appearance has no /Subtype, a
// check box in state /On with a rotated /Matrix, a widget at half
// opacity, and a hidden annotation (not drawn). Quire's /DR fallback for an
// appearance without /Resources isn't compared: pdf.js doesn't have one.
fixtures["annotations"] = (() => {
  const objs = [
    "<</Type /Catalog /Pages 2 0 R>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1>>",
    "<</Type /Page /Parent 2 0 R /MediaBox [0 0 200 120] /Contents 4 0 R /Annots [5 0 R 7 0 R 10 0 R 12 0 R]>>",
    stream("", "0.9 g 0 0 200 120 re f"),
    "<</Type /Annot /Subtype /Square /Rect [10 10 60 110] /AP <</N 6 0 R>>>>",
    stream("/BBox [0 0 50 100]", "1 0 0 RG 4 w 2 2 46 96 re S 0 0 1 rg 10 10 30 30 re f"),
    "<</Type /Annot /Subtype /Widget /FT /Btn /Rect [80 20 140 100] /AS /On /AP <</N <</On 8 0 R /Off 9 0 R>>>>>>",
    stream("/Subtype /Form /BBox [0 0 80 60] /Matrix [0 1 -1 0 0 0]", "0 0.6 0 rg 0 0 80 60 re f 1 g 10 10 20 20 re f"),
    stream("/Subtype /Form /BBox [0 0 80 60]", "0 0 1 rg 0 0 80 60 re f"),
    "<</Type /Annot /Subtype /Widget /Rect [150 10 190 110] /AP <</N 11 0 R>>>>",
    stream("/Subtype /Form /BBox [0 0 40 100] /Resources <</ExtGState <</H <</ca 0.5>>>>>>", "/H gs 0 g 0 0 40 100 re f"),
    "<</Type /Annot /Subtype /Square /F 2 /Rect [0 0 200 120] /AP <</N 6 0 R>>>>",
  ];
  let out = "%PDF-1.7\n";
  const offs = [];
  objs.forEach((o, i) => { offs.push(out.length); out += `${i + 1} 0 obj\n${o}\nendobj\n`; });
  const x = out.length;
  out += `xref\n0 ${objs.length + 1}\n0000000000 65535 f \n` + offs.map((o) => `${String(o).padStart(10, "0")} 00000 n \n`).join("");
  out += `trailer\n<</Size ${objs.length + 1} /Root 1 0 R>>\nstartxref\n${x}\n%%EOF\n`;
  return new Uint8Array(Buffer.from(out, "latin1"));
})();

// Generated field appearances (D94): /NeedAppearances with a text field,
// a combo box and a right-aligned text field. Quire lays text out as
// `fill()` does, about 1 pt from where pdf.js puts it, with a heavier
// border: 1.9% apart, against 14.4% with no fields drawn. Gated at
// FIXTURE_LIMITS' 3%.
fixtures["generated-fields"] = (() => {
  const objs = [
    "<</Type /Catalog /Pages 2 0 R /AcroForm <</Fields [5 0 R 6 0 R 7 0 R] /NeedAppearances true /DA (/Helv 0 Tf 0 g) /DR <</Font <</Helv 8 0 R>>>>>>>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1>>",
    "<</Type /Page /Parent 2 0 R /MediaBox [0 0 200 120] /Contents 4 0 R /Annots [5 0 R 6 0 R 7 0 R]>>",
    stream("", ""),
    "<</Type /Annot /Subtype /Widget /FT /Tx /T (name) /V (Ada Lovelace) /DA (/Helv 12 Tf 0 0 0.6 rg) /Rect [10 80 190 100] /MK <</BG [0.9 0.9 1] /BC [0 0 0]>>>>",
    "<</Type /Annot /Subtype /Widget /FT /Ch /Ff 131072 /T (plan) /Opt [[(p) (Pro)] [(f) (Free)]] /V (p) /DA (/Helv 10 Tf 0 g) /Rect [10 50 100 70]>>",
    "<</Type /Annot /Subtype /Widget /FT /Tx /T (n) /Q 2 /V (42) /DA (/Helv 12 Tf 0 g) /Rect [110 50 190 70]>>",
    "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding>>",
  ];
  let out = "%PDF-1.7\n";
  const offs = [];
  objs.forEach((o, i) => { offs.push(out.length); out += `${i + 1} 0 obj\n${o}\nendobj\n`; });
  const x = out.length;
  out += `xref\n0 ${objs.length + 1}\n0000000000 65535 f \n` + offs.map((o) => `${String(o).padStart(10, "0")} 00000 n \n`).join("");
  out += `trailer\n<</Size ${objs.length + 1} /Root 1 0 R>>\nstartxref\n${x}\n%%EOF\n`;
  return new Uint8Array(Buffer.from(out, "latin1"));
})();
// Optional content (D95): groups on and off in the default configuration,
// marked content (nested too), a form XObject with /OC, membership
// dictionaries with /P and /VE, and a clip set inside hidden content.
fixtures["optional-content"] = (() => {
  const content = "/OC /On BDC 1 0 0 rg 0 0 20 120 re f EMC /OC /Off BDC 1 0 0 rg 20 0 20 120 re f EMC " +
    "/OC /Off BDC /Span BMC 1 0 0 rg 40 0 20 120 re f EMC EMC /Fm Do " +
    "/OC /All BDC 1 0 0 rg 80 0 20 120 re f EMC /OC /Any BDC 1 0 0 rg 100 0 20 120 re f EMC " +
    "/OC /NotOff BDC 1 0 0 rg 120 0 20 120 re f EMC /OC /AndBoth BDC 1 0 0 rg 140 0 20 120 re f EMC " +
    "q /OC /Off BDC 160 0 40 60 re W n EMC 0 0.6 0 rg 160 0 40 120 re f Q";
  const objs = [
    "<</Type /Catalog /Pages 2 0 R /OCProperties <</OCGs [5 0 R 6 0 R] /D <</OFF [6 0 R]>>>>>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1>>",
    "<</Type /Page /Parent 2 0 R /MediaBox [0 0 200 120] /Contents 4 0 R /Resources <</Properties <</On 5 0 R /Off 6 0 R /All 8 0 R /Any 9 0 R /NotOff 10 0 R /AndBoth 11 0 R>> /XObject <</Fm 7 0 R>>>>>>",
    stream("", content),
    "<</Type /OCG /Name (on)>>",
    "<</Type /OCG /Name (off)>>",
    stream("/Type /XObject /Subtype /Form /BBox [0 0 200 120] /OC 6 0 R", "1 0 0 rg 60 0 20 120 re f"),
    "<</Type /OCMD /OCGs [5 0 R 6 0 R] /P /AllOn>>",
    "<</Type /OCMD /OCGs [5 0 R 6 0 R]>>",
    "<</Type /OCMD /VE [/Not 6 0 R]>>",
    "<</Type /OCMD /VE [/And 5 0 R 6 0 R]>>",
  ];
  let out = "%PDF-1.7\n";
  const offs = [];
  objs.forEach((o, i) => { offs.push(out.length); out += `${i + 1} 0 obj\n${o}\nendobj\n`; });
  const x = out.length;
  out += `xref\n0 ${objs.length + 1}\n0000000000 65535 f \n` + offs.map((o) => `${String(o).padStart(10, "0")} 00000 n \n`).join("");
  out += `trailer\n<</Size ${objs.length + 1} /Root 1 0 R>>\nstartxref\n${x}\n%%EOF\n`;
  return new Uint8Array(Buffer.from(out, "latin1"));
})();

// Generated buttons (D96): a checked box with a /DA colour, an unchecked
// one, a /MK /CA cross, and a radio button whose on-state appearance is
// missing (round border, dot). pdf.js draws the marks with Foxit's
// dingbats and Quire with Noto Sans Symbols 2: 0.37% apart, against 9.0%
// with no buttons drawn.
fixtures["generated-buttons"] = (() => {
  const objs = [
    "<</Type /Catalog /Pages 2 0 R /AcroForm <</Fields [5 0 R 6 0 R 7 0 R 8 0 R]>>>>",
    "<</Type /Pages /Kids [3 0 R] /Count 1>>",
    "<</Type /Page /Parent 2 0 R /MediaBox [0 0 200 120] /Contents 4 0 R /Annots [5 0 R 6 0 R 7 0 R 8 0 R]>>",
    stream("", ""),
    "<</Type /Annot /Subtype /Widget /FT /Btn /T (a) /V /Yes /AS /Yes /DA (/ZaDb 0 Tf 0 0 0.6 rg) /Rect [10 60 50 100] /MK <</BG [0.9 0.9 1] /BC [0 0 0]>>>>",
    "<</Type /Annot /Subtype /Widget /FT /Btn /T (b) /V /Off /Rect [60 60 100 100] /MK <</BG [0.9 1 0.9] /BC [0 0 0]>>>>",
    "<</Type /Annot /Subtype /Widget /FT /Btn /T (c) /V /Yes /AS /Yes /DA (/ZaDb 0 Tf 0 g) /Rect [110 60 150 100] /MK <</CA (8) /BC [0 0 0]>>>>",
    "<</Type /Annot /Subtype /Widget /FT /Btn /Ff 32768 /T (d) /V /On /AS /On /DA (/ZaDb 0 Tf 0 g) /Rect [160 60 190 90] /MK <</BG [1 0.9 0.9] /BC [0 0 0]>> /AP <</N <</On 9 0 R>>>>>>",
    "null",
  ];
  let out = "%PDF-1.7\n";
  const offs = [];
  objs.forEach((o, i) => { offs.push(out.length); out += `${i + 1} 0 obj\n${o}\nendobj\n`; });
  const x = out.length;
  out += `xref\n0 ${objs.length + 1}\n0000000000 65535 f \n` + offs.map((o) => `${String(o).padStart(10, "0")} 00000 n \n`).join("");
  out += `trailer\n<</Size ${objs.length + 1} /Root 1 0 R>>\nstartxref\n${x}\n%%EOF\n`;
  return new Uint8Array(Buffer.from(out, "latin1"));
})();

/** Fixtures gated above --max-diff, with the reason next to the fixture. */
const FIXTURE_LIMITS = { "generated-fields": 3 };

/** Levels per channel an ICC fixture may differ from pdf.js's qcms. */
const ICC_TOLERANCE = 4;
let failed = 0;
console.log("fixtures (max diff %):");
for (const [name, bytes] of Object.entries(fixtures)) {
  if (args.only && !name.includes(args.only)) continue;
  const doc = await load(bytes.slice());
  // Colour-management fixtures are compared by exact colour (#119).
  const pct = await compare(bytes, doc, 0, name.startsWith("icc-") ? ICC_TOLERANCE : undefined, name === "annotations" || name.startsWith("generated-"));
  const ok = pct <= (FIXTURE_LIMITS[name] ?? maxDiff);
  if (!ok) failed++;
  console.log(`  ${ok ? "ok  " : "FAIL"} ${name.padEnd(16)} ${pct.toFixed(3)}%`);
  await doc.loadingTask.destroy();
}

// ---- corpus ----------------------------------------------------------------

const files = [];
if (args.tier === "c") {
  for (const n of readdirSync(join(corpus, "tier-c")).filter((n) => n.endsWith(".pdf")).sort()) files.push(join(corpus, "tier-c", n));
} else {
  for (const n of readdirSync(join(corpus, "generated")).filter((n) => n.endsWith(".pdf")).sort()) files.push(join(corpus, "generated", n));
  for (const f of JSON.parse(readFileSync(join(corpus, "tier-b.json"), "utf8")).files) files.push(join(corpus, "third-party", f.path));
}
const maxPages = Number(args.pages);
const tally = { files: 0, pages: 0, skipped: 0, threw: 0, ms: 0 };
const kinds = {
  paths: { diffs: [], over: 0, max: maxCorpusDiff },
  text: { diffs: [], over: 0, max: maxTextDiff },
  substitute: { diffs: [], over: 0, max: maxSubstituteDiff },
  image: { diffs: [], over: 0, max: maxImageDiff },
  shading: { diffs: [], over: 0, max: maxShadingDiff },
  transparency: { diffs: [], over: 0, max: maxTransparencyDiff },
  annotation: { diffs: [], over: 0, max: maxAnnotationDiff },
};
for (const f of files) {
  if (args.only && !f.includes(args.only)) continue;
  let bytes;
  try { bytes = readFileSync(f); } catch { continue; }
  let pdf;
  try { pdf = Pdf.open(bytes); } catch { tally.skipped++; continue; }
  tally.files++;
  const n = Math.min(pdf.pageCount, maxPages);
  for (let i = 0; i < n; i++) {
    tally.pages++;
    const t0 = performance.now();
    try { pdf.renderPage(i, { scale: SCALE }); } catch (e) {
      // Pages too large for the default limit are a refusal, not a crash.
      if (e.code !== "invalid-argument") { tally.threw++; failed++; console.log(`  THREW ${basename(f)} p${i + 1}: ${e.code} ${e.message}`); }
      continue;
    } finally { tally.ms += performance.now() - t0; }
  }
  let doc, plain;
  try {
    doc = await load(new Uint8Array(bytes));
    plain = await load(new Uint8Array(bytes), false);
  } catch { pdf.free(); continue; }
  // Every image codec is decoded now (#118, D113).
  const images = true;
  const pages = [];
  for (let i = 0; i < n; i++) pages.push([i, false], [i, true]);
  const plainKinds = [];
  for (const [i, annotations] of pages) {
    let kind;
    try { kind = await classify(await plain.getPage(i + 1), images, annotations); } catch { continue; }
    if (!kind) continue;
    if (!annotations) plainKinds[i] = kind;
    // An annotated page is gated at the largest of --max-annotation-diff
    // and the limits of what it draws with and without its annotations.
    const base = kind;
    if (annotations) kind = "annotation";
    let pct;
    try { pct = await compare(bytes, doc, i, undefined, annotations); } catch { continue; }
    const k = kinds[kind];
    const known = KNOWN.get(`${basename(f)} p${i + 1}`) ?? KNOWN.get(basename(f));
    if (known) {
      console.log(`  known ${kind} ${f.replace(corpus + "/", "")} p${i + 1}: ${pct.toFixed(3)}% (${known})`);
      continue;
    }
    k.diffs.push(pct);
    const limit = (b) => (b === "substitute" && DESIGN_ONLY.has(basename(f)) ? 15 : kinds[b]?.max ?? 0);
    const max = Math.max(k.max, limit(base), annotations ? limit(plainKinds[i]) : 0);
    if (pct > max) {
      k.over++;
      failed++;
      console.log(`  FAIL ${kind}${kind !== base ? ` (${base})` : ""} ${f.replace(corpus + "/", "")} p${i + 1}: ${pct.toFixed(3)}%`);
    } else if (args.verbose) console.log(`  ok   ${kind} ${f.replace(corpus + "/", "")} p${i + 1}: ${pct.toFixed(3)}%`);
  }
  await doc.loadingTask.destroy();
  await plain.loadingTask.destroy();
  pdf.free();
}
console.log(`corpus: ${tally.files} files, ${tally.pages} pages rendered in ${(tally.ms / 1000).toFixed(1)} s (${tally.skipped} unopenable, ${tally.threw} threw)`);
for (const [name, k] of Object.entries(kinds)) {
  const d = k.diffs.sort((a, b) => a - b);
  const q = (p) => (d.length ? d[Math.min(d.length - 1, Math.floor(p * d.length))].toFixed(3) : "-");
  console.log(`  ${d.length} ${name} pages compared: median ${q(0.5)}%, p90 ${q(0.9)}%, max ${q(1 - 1e-9)}%, ${k.over} over ${k.max}%`);
}
process.exit(failed ? 1 : 0);
