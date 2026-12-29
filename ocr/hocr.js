// Reading Tesseract's hOCR, putting several languages' readings of a page
// together, and ordering a word for the text layer. Pure.

const LINES = new Set(["ocr_line", "ocr_header", "ocr_caption", "ocr_textfloat"]);
const ENTITIES = { amp: "&", lt: "<", gt: ">", quot: '"', apos: "'" };

// The direction marks Tesseract puts round right-to-left text.
const BIDI = /[\u200e\u200f\u202a-\u202e\u2066-\u2069]/g;
// A letter of a right-to-left script.
const RTL = /(?=\p{L})[\u0590-\u08ff\ufb1d-\ufdff\ufe70-\ufefc]/u;

const decode = (s) => s.replace(/&(#x[0-9a-fA-F]+|#\d+|\w+);/g, (all, e) => {
  if (e[0] !== "#") return ENTITIES[e] ?? all;
  const code = Number(e[1] === "x" ? `0x${e.slice(2)}` : e.slice(1));
  return code <= 0x10ffff ? String.fromCodePoint(code) : all;
});

const attribute = (attributes, name) => {
  const m = new RegExp(`\\b${name}\\s*=\\s*(?:"([^"]*)"|'([^']*)')`).exec(attributes);
  return m ? decode(m[1] ?? m[2]) : "";
};

/** `bbox 1 2 3 4; x_size 40` as `{ bbox: [1, 2, 3, 4], x_size: [40] }`. */
function properties(title) {
  const out = {};
  for (const part of title.split(";")) {
    const [name, ...values] = part.trim().split(/\s+/);
    out[name] = values.map(Number);
  }
  return out;
}

/**
 * The lines of an hOCR page that have words, in reading order:
 * `{ bbox, baseline: [slope, offset] | null, size, descent, textangle, words }`
 * with words `{ text, confidence, bbox }`; boxes are `[x0, y0, x1, y1]` in
 * image pixels, confidence 0–1.
 */
export function parseHocr(html) {
  const lines = [], open = [];
  let line = null, word = null;
  const tokens = /<[!?][^>]*>|<(\/?)([\w:-]+)((?:[^>"']|"[^"]*"|'[^']*')*)>|([^<]+)/g;
  for (const [, closing, tag, attributes, text] of html.matchAll(tokens)) {
    if (text !== undefined) {
      if (word) word.text += text;
    } else if (tag === undefined) {
      continue;
    } else if (closing) {
      // Up to the element it closes; a stray closer closes nothing.
      const at = open.findLastIndex((e) => e.tag === tag);
      for (const e of at < 0 ? [] : open.splice(at).reverse()) {
        if (e.word) {
          e.word.text = decode(e.word.text).replace(BIDI, "").trim();
          if (e.word.text && line) line.words.push(e.word);
          word = null;
        }
        if (e.line) {
          if (e.line.words.length) lines.push(e.line);
          line = null;
        }
      }
    } else if (!attributes.endsWith("/")) {
      const names = attribute(attributes, "class").split(/\s+/);
      const p = properties(attribute(attributes, "title"));
      const element = { tag };
      if (p.bbox?.length === 4) {
        if (names.some((n) => LINES.has(n))) {
          element.line = line = {
            bbox: p.bbox,
            baseline: p.baseline?.length === 2 ? p.baseline : null,
            size: p.x_size?.[0] ?? 0,
            descent: p.x_descenders?.[0] ?? 0,
            textangle: p.textangle?.[0] ?? 0,
            words: [],
          };
        } else if (names.includes("ocrx_word")) {
          element.word = word = { text: "", confidence: Math.min(1, Math.max(0, (p.x_wconf?.[0] ?? 0) / 100)), bbox: p.bbox };
        }
      }
      open.push(element);
    }
  }
  return lines;
}

/**
 * Set `space` on each word of `lines`: whether whitespace comes before it in
 * `text`, the engine's plain text of the page. hOCR doesn't say, and Chinese,
 * Japanese and Thai words have none between them. Returns `lines`.
 */
export function markSpaces(lines, text) {
  const plain = text.replace(BIDI, "");
  let at = 0;
  for (const { words } of lines) {
    for (const word of words) {
      let start = at;
      while (/\s/.test(plain[start] ?? "")) start++;
      const found = plain.startsWith(word.text, start);
      word.space = !found || start > at;
      if (found) at = start + word.text.length;
    }
  }
  return lines;
}

/** The share of two boxes' union that both cover. */
function shared([a0, a1, a2, a3], [b0, b1, b2, b3]) {
  const w = Math.min(a2, b2) - Math.max(a0, b0), h = Math.min(a3, b3) - Math.max(a1, b1);
  return w > 0 && h > 0 ? (w * h) / ((a2 - a0) * (a3 - a1) + (b2 - b0) * (b3 - b1) - w * h) : 0;
}

/** The mean confidence of `words`, by their characters; -1 without any. */
function mean(words) {
  let sum = 0, count = 0;
  for (const { text, confidence } of words) {
    const length = [...text].length;
    sum += confidence * length;
    count += length;
  }
  return count ? sum / count : -1;
}

/** Whether most of the letters of `text` are of right-to-left scripts. */
export function rightToLeft(text) {
  const letters = text.match(/\p{L}/gu) ?? [];
  return letters.filter((l) => RTL.test(l)).length * 2 > letters.length;
}

/** Turn round each run of neighbours in `list` that pass `test`. */
function reverseRuns(list, test) {
  for (let i = 0, j = 0; i < list.length; i = j + 1) {
    for (j = i; j < list.length && test(list[j]); j++);
    list.splice(i, j - i, ...list.slice(i, j).reverse());
  }
}

/** One line from the readings of it, by language order. */
function mergeLine(readings) {
  const base = readings.reduce((a, b) => (mean(b.words) > mean(a.words) ? b : a));
  // Quarter turns clockwise the line runs, and the box's side along it.
  const k = Math.round(-base.textangle / 90) & 3, axis = k & 1;
  const overlap = ({ bbox: a }, { bbox: b }) =>
    Math.min(a[axis + 2], b[axis + 2]) - Math.max(a[axis], b[axis]) > 0.3 * Math.min(a[axis + 2] - a[axis], b[axis + 2] - b[axis]);
  // Words in the same place, whichever language read them.
  let clusters = [];
  for (const word of readings.flatMap((line) => line.words)) {
    const joined = clusters.filter((c) => c.some((other) => overlap(other, word)));
    clusters = clusters.filter((c) => !joined.includes(c));
    clusters.push([...joined.flat(), word]);
  }
  const chosen = clusters.map((cluster) => {
    // Each language's words there, in its own order; the surest one's count.
    const each = readings.map((line) => line.words.filter((w) => cluster.includes(w)));
    const scores = each.map(mean);
    const language = scores.indexOf(Math.max(...scores));
    const words = each[language], text = words.map((w) => w.text).join("");
    const at = Math.min(...words.map(({ bbox: [x0, y0, x1, y1] }) => [x0, y0, -x1, -y1][k]));
    return { language, words, text, at };
  });
  if (chosen.every((c) => c.language === chosen[0].language)) return readings[chosen[0].language];
  // From the order shown to the order read.
  chosen.sort((a, b) => a.at - b.at);
  if (rightToLeft(chosen.map((c) => c.text).join(""))) {
    chosen.reverse();
    reverseRuns(chosen, (c) => !RTL.test(c.text) && /[\p{L}\p{N}]/u.test(c.text));
  } else {
    reverseRuns(chosen, (c) => RTL.test(c.text));
  }
  return { ...base, words: chosen.flatMap((c) => c.words) };
}

/**
 * One list of lines from each language's reading of the same image: of the
 * words in one place, those of the language surest of them.
 */
export function mergeReadings(readings) {
  if (readings.length === 1) return readings[0];
  const [first, ...others] = readings;
  // For each line of the page, the readings of it.
  const groups = first.map((line) => [line]);
  for (const lines of others) {
    const free = new Set(lines);
    for (const group of groups) {
      const [line] = group;
      let best = null, share = 0.5;
      for (const other of free) {
        const s = other.textangle === line.textangle ? shared(line.bbox, other.bbox) : 0;
        if (s > share) [best, share] = [other, s];
      }
      if (best) {
        group.push(best);
        free.delete(best);
      }
    }
    // Lines none before saw go after the nearest one above in their column.
    for (const line of free) {
      if (groups.some(([kept]) => shared(kept.bbox, line.bbox) > 0.1)) continue;
      const [x0, y0, x1] = line.bbox;
      let at = 0, top = -Infinity;
      groups.forEach(([{ bbox }], i) => {
        if (bbox[1] < y0 && bbox[1] > top && bbox[0] < x1 && bbox[2] > x0) [at, top] = [i + 1, bbox[1]];
      });
      groups.splice(at, 0, [line]);
    }
  }
  return groups.map(mergeLine);
}

/**
 * A word as it is shown left to right, which is the order the text layer is
 * written in; readers put it back. Words without right-to-left letters stay as
 * they are, but for the punctuation round a number in a right-to-left line
 * (`rtl`), which changes sides: "2024." is shown as ".2024".
 */
export function visualOrder(word, rtl = false) {
  const reverse = (s) => Array.from(s).reverse().join("");
  if (!RTL.test(word)) {
    if (!rtl || /\p{L}/u.test(word) || !/\p{N}/u.test(word)) return word;
    const [, before, number, after] = /^([.,:;!?()[\]]*)(.*?)([.,:;!?()[\]]*)$/su.exec(word);
    return reverse(after) + number + reverse(before);
  }
  // Numbers and Latin letters run left to right all the same.
  return reverse(word).replace(/[\p{N}A-Za-z]+(?:[.,:\/-][\p{N}A-Za-z]+)*/gu, reverse);
}
