// The engine's thread: a Web Worker (module type) in browsers, a
// worker_threads Worker in Node. It takes { op: "init", wasm, models }, then
// { op: "page", image, straighten, dpi } one at a time, and replies { ok } or
// { error }.
import { createOCREngine } from "./tesseract.js";
import { markSpaces, mergeReadings, parseHocr } from "./hocr.js";
import { IDENTITY, apply, compose, findSkew, rotate, rotateQuarter, toRgba } from "./image.js";

/** One engine a language. */
let engines;

/** How much more a Korean page has to say read as one column to be read so. */
const KOREAN_GAIN = 1.02;

const mostlyHangul = (lines) => {
  const text = lines.flatMap((l) => l.words.map((w) => w.text)).join("");
  return (text.match(/\p{Script=Hangul}/gu)?.length ?? 0) * 2 > text.length;
};

/** The lines `engine` reads on `rgba`; as one column when `column`. */
function recognize(engine, rgba, column = false) {
  engine.loadImage(rgba);
  // Loading an image goes back to finding the columns.
  if (column) engine.setVariable("tessedit_pageseg_mode", "4");
  const lines = markSpaces(parseHocr(engine.getHOCR()), engine.getText());
  engine.clearImage();
  return lines;
}

/** How much `lines` says, and how surely. */
function score(lines) {
  let sum = 0;
  for (const { words } of lines) for (const { text, confidence } of words) sum += [...text].length * (confidence - 0.5);
  return sum;
}

/** The lines on `image`, from all the languages. */
function read(image) {
  const rgba = toRgba(image);
  return mergeReadings(engines.map((engine) => {
    const lines = recognize(engine, rgba);
    // Looking for columns, the engine can take Korean letters for specks and
    // lose whole lines.
    if (!mostlyHangul(lines)) return lines;
    const column = recognize(engine, rgba, true);
    return score(column) > KOREAN_GAIN * score(lines) ? column : lines;
  }));
}

/** Quarter turns clockwise a line runs in the image it was read from. */
const quarters = (line) => Math.round(-line.textangle / 90) & 3;

/**
 * The engine's lines, from the image it read to the page's pixels: `back`
 * maps a point of the one to the other, and `turned` is the degrees clockwise
 * the page's text is turned.
 */
function place(lines, back, turned) {
  const linear = [...back.slice(0, 4), 0, 0];
  return lines.map((line) => {
    // Not 0 for vertical margin text.
    const k = quarters(line);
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
      words: line.words.map(({ text, confidence, space, bbox }) => ({ text, confidence, space, quad: corners(bbox).flatMap((p) => apply(back, ...p)) })),
      baseline: apply(back, ...start),
      // Within half a turn of the page's angle.
      angle: Math.round((angle - 360 * Math.round((angle - turned) / 360)) * 100) / 100,
      size: line.size || (k % 2 ? x1 - x0 : y1 - y0),
    };
  });
}

/**
 * How a reading looks: `upright` when the engine is sure of it and most of it
 * is in level lines; `score` to compare those that aren't; `vertical`, the
 * turn of most of its characters' lines when those are vertical, else 0.
 */
function judge(lines) {
  let words = 0, sum = 0;
  const characters = [0, 0, 0, 0];
  for (const line of lines) {
    for (const { text, confidence } of line.words) {
      const length = [...text].length;
      words++;
      sum += confidence;
      characters[quarters(line)] += length;
    }
  }
  const [level, down, over, up] = characters, total = level + down + over + up;
  return {
    upright: words > 0 && sum / words >= 0.75 && level * 2 > total,
    score: score(lines),
    vertical: (down + up) * 2 > total ? (up >= down ? 3 : 1) : 0,
  };
}

/** `image` read as if its text is turned `q` quarter turns clockwise, and any tilt. */
function attempt(image, q) {
  let img = image, back = IDENTITY;
  if (q) {
    img = rotateQuarter(image, 4 - q);
    back = img.back;
  }
  const skew = findSkew(img);
  if (skew) {
    img = rotate(img, -skew);
    back = compose(back, img.back);
  }
  const lines = read(img);
  return { lines, back, turned: Math.round((q * 90 + skew) * 10) / 10, ...judge(lines) };
}

/**
 * The reading of the page the right way up, which the engine's confidence
 * tells; its orientation detector is wrong on upright pages of many scripts.
 */
function straightened(image) {
  let best = attempt(image, 0);
  if (best.upright) return best;
  // With vertical lines, first the turn that levels them.
  for (const q of new Set([best.vertical || 2, 2, 1, 3])) {
    const next = attempt(image, q);
    if (next.upright) return next;
    if (next.score > Math.max(0, best.score)) best = next;
  }
  return best;
}

function readPage({ image, straighten, dpi }) {
  // The engine takes 70 to 2400, and warns outside that.
  for (const engine of engines) engine.setVariable("user_defined_dpi", String(Math.round(Math.min(2400, Math.max(70, dpi)))));
  const { lines, back, turned } = straighten ? straightened(image) : { lines: read(image), back: IDENTITY, turned: 0 };
  return { lines: place(lines, back, turned), angle: turned };
}

async function reply(m) {
  try {
    if (m.op === "page") return { ok: readPage(m) };
    engines = [];
    for (const { name, data } of m.models) {
      const engine = await createOCREngine({ wasmBinary: m.wasm });
      try {
        engine.loadModel(data);
      } catch (e) {
        throw new Error(`the '${name}' model did not load: ${e?.message ?? e}`);
      }
      engines.push(engine);
    }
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
