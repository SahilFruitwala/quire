// Reading Tesseract's hOCR, and fitting its words to a standard font. Pure.

const LINES = new Set(["ocr_line", "ocr_header", "ocr_caption", "ocr_textfloat"]);
const ENTITIES = { amp: "&", lt: "<", gt: ">", quot: '"', apos: "'" };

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
          e.word.text = decode(e.word.text).trim();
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

// What Windows-1252, and so a standard font's WinAnsiEncoding, has.
const WIN_ANSI = /^[\x20-\x7e\xa0-\xff€‚ƒ„…†‡ˆ‰Š‹ŒŽ‘’“”•–—˜™š›œžŸ]*$/u;
const LOOKALIKES = { "‐": "-", "‑": "-", "‒": "–", "―": "—", "−": "-", "′": "'", "″": '"', "‛": "‘", "‟": "“", "⁄": "/", "∕": "/" };

/**
 * `text` in the characters Helvetica covers: ligatures and other forms
 * spelled out, accents it lacks dropped, "?" for the rest.
 */
export function winAnsi(text) {
  return Array.from(text.normalize("NFC"), (c) => {
    if (WIN_ANSI.test(c)) return c;
    const plain = LOOKALIKES[c] ?? c.normalize("NFKD").replace(/\p{M}/gu, "").replaceAll("⁄", "/");
    return plain && WIN_ANSI.test(plain) ? plain : "?";
  }).join("");
}
