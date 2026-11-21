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
//     pages that add images (#117) are gated at --max-image-diff %, in
//     files with no JPX, JBIG2 or CCITT data (#118); pages that add
//     shadings or patterns (#120) at --max-shading-diff %.
// Annotations are off in pdf.js, since Quire doesn't draw them yet (#122).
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
import { Pdf, registerFonts } from "../../crates/wasm/pkg/node.js";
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
  },
});
registerFonts(await loadFonts());
const SCALE = 2;
const maxDiff = Number(args["max-diff"]);
const maxCorpusDiff = Number(args["max-corpus-diff"]);
const maxTextDiff = Number(args["max-text-diff"]);
const maxSubstituteDiff = Number(args["max-substitute-diff"]);
const maxImageDiff = Number(args["max-image-diff"]);
const maxShadingDiff = Number(args["max-shading-diff"]);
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
 * or counted.
 */
const KNOWN = new Map([
  ["PatternTextInsideText.pdf", "text filled with a pattern and stroked (Tr 2): pdf.js leaves the stroke out and fills the X/O overlap differently"],
  ["cmyk-image.pdf", "CMYK photo: naive CMYK → sRGB until colour management (#119)"],
  ["UnknownFilter-ICC.pdf", "an ICC space whose profile has an unknown filter: pdf.js uses /Alternate (#119)"],
  ["UnknownFilter-ImageXObject.pdf", "an image with an unknown filter: pdf.js draws its raw bytes, Quire nothing"],
  ["pdf20-utf8-test.pdf", "forms hidden by optional content (/OC), which Quire doesn't apply yet"],
  ["utf16LE-test.pdf", "forms hidden by optional content (/OC), which Quire doesn't apply yet"],
]);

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
      isEvalSupported: false,
      fontExtraProperties: true, // for `composite` in classify()
    }).promise;
  } finally {
    [console.warn, console.log] = orig;
  }
}

async function pdfjsPixels(page, w, h) {
  const vp = page.getViewport({ scale: SCALE });
  const canvas = createCanvas(w, h);
  const ctx = canvas.getContext("2d");
  ctx.fillStyle = "white";
  ctx.fillRect(0, 0, w, h);
  await page.render({ canvas, canvasContext: ctx, viewport: vp, annotationMode: AnnotationMode.DISABLE }).promise;
  return ctx.getImageData(0, 0, w, h).data;
}

const textOps = new Set([OPS.showText, OPS.showSpacedText, OPS.nextLineShowText, OPS.nextLineSetSpacingShowText]);
const imageOps = new Set([
  OPS.paintImageXObject, OPS.paintInlineImageXObject, OPS.paintImageMaskXObject,
  OPS.paintInlineImageXObjectGroup, OPS.paintImageXObjectRepeat, OPS.paintImageMaskXObjectRepeat,
  OPS.paintImageMaskXObjectGroup, OPS.paintSolidColorImageMask, OPS.paintJpegXObject,
].filter((v) => v !== undefined));
const notDrawn = new Set([OPS.beginGroup, OPS.beginAnnotation].filter((v) => v !== undefined));
/** Image codecs Quire doesn't decode yet (#118). Image dictionaries are
 * stream dictionaries, never inside object streams, so a byte scan finds
 * them; inline images use the abbreviation. */
const undecoded = /\/(JPXDecode|JBIG2Decode|CCITTFaxDecode|CCF)\b/;

/**
 * How pdf.js draws the page: "paths" (paths alone), "text" (paths and
 * text, every font embedded), "substitute" (some text in fonts that aren't
 * embedded, all of them simple), "image" (any of those plus images, when
 * `images` allows them), "shading" (any of those plus shadings or
 * patterns), or null (anything else; not compared).
 */
async function classify(page, images) {
  const list = await page.getOperatorList({ annotationMode: AnnotationMode.DISABLE });
  let text = false, missing = false, image = false, shading = false;
  for (let i = 0; i < list.fnArray.length; i++) {
    const fn = list.fnArray[i], a = list.argsArray[i];
    if (notDrawn.has(fn)) return null;
    if (imageOps.has(fn)) {
      if (!images) return null;
      image = true;
    }
    if (textOps.has(fn)) text = true;
    if (fn === OPS.shadingFill) shading = true;
    if (fn === OPS.setFont) {
      let f;
      try { f = page.commonObjs.get(a[0]); } catch { return null; }
      if (!f) return null;
      if (f.missingFile) {
        // CJK substitutes come from a separate package, and pdf.js has
        // none in Node, so composite fonts aren't compared.
        if (f.composite) return null;
        missing = true;
      }
    }
    if ((fn === OPS.setFillColorN || fn === OPS.setStrokeColorN) && a && typeof a[0] === "string") shading = true; // pattern
    if (fn === OPS.setGState && a?.[0]?.some?.(([k, v]) => (k === "SMask" && v) || (k === "BM" && v !== "source-over"))) return null;
  }
  return shading ? "shading" : image ? "image" : missing ? "substitute" : text ? "text" : "paths";
}

/** Percentage of differing pixels between Quire and pdf.js for page i (0-based). */
async function compare(bytes, doc, i) {
  using pdf = Pdf.open(bytes);
  const q = pdf.renderPage(i, { scale: SCALE });
  const page = await doc.getPage(i + 1);
  const ref = await pdfjsPixels(page, q.width, q.height);
  const n = pixelmatch(q.data, ref, null, q.width, q.height, { threshold: 0.1 });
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
};

let failed = 0;
console.log("fixtures (max diff %):");
for (const [name, bytes] of Object.entries(fixtures)) {
  if (args.only && !name.includes(args.only)) continue;
  const doc = await load(bytes.slice());
  const pct = await compare(bytes, doc, 0);
  const ok = pct <= maxDiff;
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
  const images = !undecoded.test(bytes.toString("latin1"));
  for (let i = 0; i < n; i++) {
    let kind;
    try { kind = await classify(await plain.getPage(i + 1), images); } catch { continue; }
    if (!kind) continue;
    let pct;
    try { pct = await compare(bytes, doc, i); } catch { continue; }
    const k = kinds[kind];
    if (KNOWN.has(basename(f))) {
      console.log(`  known ${kind} ${f.replace(corpus + "/", "")} p${i + 1}: ${pct.toFixed(3)}% (${KNOWN.get(basename(f))})`);
      continue;
    }
    k.diffs.push(pct);
    const max = kind === "substitute" && DESIGN_ONLY.has(basename(f)) ? 15 : k.max;
    if (pct > max) {
      k.over++;
      failed++;
      console.log(`  FAIL ${kind} ${f.replace(corpus + "/", "")} p${i + 1}: ${pct.toFixed(3)}%`);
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
