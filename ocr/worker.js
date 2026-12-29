// The engine's thread: a Web Worker (module type) in browsers, a
// worker_threads Worker in Node. It takes { op: "init", wasm, model }, then
// { op: "page", image, straighten, dpi } one at a time, and replies { ok } or
// { error }.
import { createOCREngine } from "./tesseract.js";
import { parseHocr } from "./hocr.js";
import { IDENTITY, apply, compose, findSkew, rotate, rotateQuarter, toRgba } from "./image.js";

let engine;

const load = (image) => engine.loadImage(toRgba(image));

/**
 * The quarter turns clockwise that `image`'s text is turned by. The engine
 * answers 270° also when it can't tell (little text, capitals, digits), so
 * an answer counts only if the page turned back by it doesn't contradict it.
 */
function quarterTurns(image) {
  const seen = (img) => {
    load(img);
    return ((Math.round(engine.getOrientation().rotation / 90) % 4) + 4) % 4;
  };
  const after = (q) => seen(rotateQuarter(image, 4 - q));
  const q = seen(image);
  if (q === 0) return 0;
  const left = after(q);
  if (left === 0 || (left === 3 && q !== 3)) return q;
  if (left === 3) return 0;
  return [1, 2, 3].find((other) => other !== q && after(other) === 0) ?? 0;
}

/**
 * The engine's lines, from the image it read to the page's pixels: `back`
 * maps a point of the one to the other, and `turned` is the degrees clockwise
 * the page's text is turned.
 */
function place(lines, back, turned) {
  const linear = [...back.slice(0, 4), 0, 0];
  return lines.map((line) => {
    // Quarter turns clockwise of this line in the image (vertical margin text).
    const k = ((Math.round(-line.textangle / 90) % 4) + 4) % 4;
    // A box's corners, clockwise from the top left as the line reads.
    const corners = ([x0, y0, x1, y1]) => {
      const c = [[x0, y0], [x1, y0], [x1, y1], [x0, y1]];
      return [...c.slice(k), ...c.slice(0, k)];
    };
    let start, direction;
    if (k === 0) {
      const [slope, offset] = line.baseline ?? [0, -line.descent];
      start = [line.bbox[0], line.bbox[3] + offset];
      direction = [1, slope];
    } else {
      // hOCR gives no baseline here: the descenders' depth above the bottom.
      const [top, , , bottom] = corners(line.bbox);
      const high = Math.hypot(top[0] - bottom[0], top[1] - bottom[1]) || 1;
      start = bottom.map((v, i) => v + ((top[i] - v) * line.descent) / high);
      direction = [[0, 1], [-1, 0], [0, -1]][k - 1];
    }
    const [dx, dy] = apply(linear, ...direction);
    const angle = (Math.atan2(dy, dx) * 180) / Math.PI;
    const [x0, y0, x1, y1] = line.bbox;
    return {
      words: line.words.map(({ text, confidence, bbox }) => ({ text, confidence, quad: corners(bbox).flatMap((p) => apply(back, ...p)) })),
      baseline: apply(back, ...start),
      // Within half a turn of the page's angle.
      angle: Math.round((angle - 360 * Math.round((angle - turned) / 360)) * 100) / 100,
      size: line.size || (k % 2 ? x1 - x0 : y1 - y0),
    };
  });
}

function readPage({ image, straighten, dpi }) {
  // The engine takes 70 to 2400, and warns outside that.
  engine.setVariable("user_defined_dpi", String(Math.round(Math.min(2400, Math.max(70, dpi)))));
  let img = image, back = IDENTITY, turned = 0;
  if (straighten) {
    const q = quarterTurns(img);
    if (q) {
      img = rotateQuarter(img, 4 - q);
      back = img.back;
    }
    const skew = findSkew(img);
    if (skew) {
      img = rotate(img, -skew);
      back = compose(back, img.back);
    }
    turned = Math.round((q * 90 + skew) * 10) / 10;
  }
  load(img);
  const lines = parseHocr(engine.getHOCR());
  engine.clearImage();
  return { lines: place(lines, back, turned), angle: turned };
}

async function reply(m) {
  try {
    if (m.op === "page") return { ok: readPage(m) };
    engine = await createOCREngine({ wasmBinary: m.wasm });
    engine.loadModel(m.model);
    return { ok: true };
  } catch (e) {
    return { error: String(e?.message ?? e) };
  }
}

const node = typeof process !== "undefined" && !!process.versions?.node && typeof WorkerGlobalScope === "undefined";

// No top-level await: a bundler may emit this worker in a format without it.
if (node) {
  import(/* webpackIgnore: true */ "node:worker_threads").then(({ parentPort }) => {
    parentPort.on("message", async (m) => parentPort.postMessage(await reply(m)));
    parentPort.postMessage("ready");
  });
} else {
  self.onmessage = async (e) => self.postMessage(await reply(e.data));
  self.postMessage("ready");
}
