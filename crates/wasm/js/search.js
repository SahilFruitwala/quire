// Search with a regular expression or ignoring accents. It runs here, over the
// page's text, because the core WASM has no room for it. Plain search stays
// `TextPage::search` in Rust, whose rules this follows.

// Rust's `char::is_whitespace` (`\s` differs: U+0085, U+FEFF).
const INLINE = "\\t\\x0b-\\r \\x85\\xa0\\u1680\\u2000-\\u200a\\u2028\\u2029\\u202f\\u205f\\u3000";
const SPACE = `\\n${INLINE}`;
// Accents of Latin, Greek and Cyrillic, Hebrew points and Arabic vowel marks.
// Not all of \p{M}: Indic and Thai vowel signs are marks too. Nor U+0338,
// which turns `=` into `≠`.
const MARKS = "\\u0300-\\u0337\\u0339-\\u036f\\u0483-\\u0487\\u0591-\\u05bd\\u05bf\\u05c1\\u05c2\\u05c4\\u05c5\\u05c7\\u0610-\\u061a\\u064b-\\u065f\\u0670\\u06d6-\\u06dc\\u06df-\\u06e4\\u06e7\\u06e8\\u06ea-\\u06ed\\u1ab0-\\u1aff\\u1dc0-\\u1dff\\u20d0-\\u20f0\\ufe20-\\ufe2f";

const ALL_MARKS = new RegExp(`[${MARKS}]`, "g");
const NOT_ASCII = /[^\x00-\x7f]/gu;
const SPACES = new RegExp(`[${SPACE}]+`, "g");
// Whitespace to collapse; a lone mark inside it folds to nothing anyway.
const SPACES_OR_NOT_ASCII = new RegExp(`[${SPACE}][${SPACE}${MARKS}]*|[^\\x00-\\x7f]`, "gu");
const STARTS_SPACE = new RegExp(`^[${SPACE}]`);
const NOT_SPACE = new RegExp(`[^${SPACE}]`);

// A hyphen ending a line inside a block, with its line break. A string's page
// text has each as one `SOFT`, a lone surrogate: no page text holds one.
const HYPHENS = "-\xad\u2010";
const SOFT = "\ud800";
const AFTER_CHARACTER = new RegExp(`[^${SPACE}][${HYPHENS}]$`);
const ONE_BREAK = /^[^\n]*\n[^\n]*$/;
const SOFT_OR_NOT_ASCII = new RegExp(`[-\\xad\\u2010][${INLINE}]*\\n(?!\\n)|[^\\x00-\\x7f]`, "gu");

const unaccented = new Map();

/** `c` without its accents; unchanged when it has none. */
function unaccent(c) {
  let u = unaccented.get(c);
  if (u === undefined) {
    const d = c.normalize("NFD"), bare = d.replace(ALL_MARKS, "");
    unaccented.set(c, u = bare === d ? c : bare.normalize("NFC"));
  }
  return u;
}

// A pattern's source: a range (or what looks like one), an escape, a class's
// bracket, or a character that isn't ASCII.
const ESCAPE = "\\\\(?:u\\{[^}]*\\}|u[\\da-fA-F]{4}|x[\\da-fA-F]{2}|[^])";
const SOURCE = new RegExp(`(${ESCAPE}|[^\\\\[\\]])-(${ESCAPE}|[^\\\\\\]])|${ESCAPE}|[[\\]]|[^\\x00-\\x7f]`, "gu");
// Above this, only a few compatibility characters have an accent.
const LAST_ACCENTED = 0x1fff;

/** What the accented characters from `a` to `b` are without their accents. */
function unaccentedRange(a, b) {
  const out = new Set();
  for (let u = Math.max(a.codePointAt(0), 0x80); u <= Math.min(b.codePointAt(0), LAST_ACCENTED); u++) {
    const c = String.fromCharCode(u);
    if (unaccent(c) !== c) out.add(unaccent(c));
  }
  return [...out].join("");
}

/**
 * A pattern's source without accents. Escapes stay as written, and so does a
 * range in a class, after what its characters are without their accents. A
 * lone mark becomes an empty group, so a quantifier after it still has its own
 * operand; in a class it stays, and matches nothing.
 */
function unaccentedSource({ source, flags }) {
  let depth = 0; // Classes nest only with the v flag.
  const one = (m) => {
    if (m === "[") depth = flags.includes("v") ? depth + 1 : 1;
    else if (m === "]") depth = Math.max(depth - 1, 0);
    else if (!m.startsWith("\\")) return unaccent(m) || (depth ? m : "(?:)");
    return m;
  };
  return source.replace(SOURCE, (m, a, b) => {
    if (a === undefined) return one(m);
    if (!depth) return `${one(a)}-${one(b)}`;
    return a.startsWith("\\") || b.startsWith("\\") ? m : unaccentedRange(a, b) + m;
  });
}

/**
 * `text.replace(re, to)`. `from`, when given, gets for each unit of the
 * result the index in `text` it came from.
 */
function replace(text, re, to, from) {
  let done = 0;
  const keep = (end) => { while (done < end) from.push(done++); };
  const out = text.replace(re, (m, at) => {
    const r = to(m, at);
    if (from) {
      keep(at);
      for (let i = 0; i < r.length; i++) from.push(at);
      done = at + m.length;
    }
    return r;
  });
  if (from) keep(text.length);
  return out;
}

/**
 * The pattern's text: the page's, its whitespace runs one space (or `\n`).
 * Without `lines`, the break after a hyphen that ends a line inside a block
 * and follows a character goes, so `555-` / `1234` reads `555-1234`.
 */
function patternText(ignoreAccents, lines) {
  const re = ignoreAccents ? SPACES_OR_NOT_ASCII : SPACES;
  return (text, from) => {
    const to = (m, at) => {
      if (!STARTS_SPACE.test(m)) return unaccent(m);
      if (lines) return m.includes("\n") ? "\n" : " ";
      return AFTER_CHARACTER.test(text.slice(Math.max(at - 2, 0), at)) && ONE_BREAK.test(m) ? "" : " ";
    };
    const out = replace(text, re, to, from);
    const start = STARTS_SPACE.test(out) ? 1 : 0;
    const end = out.length > start && STARTS_SPACE.test(out[out.length - 1]) ? out.length - 1 : out.length;
    if (from) { from.length = end; from.splice(0, start); }
    return out.slice(start, end);
  };
}

/** A string's folding: lowercase unless case matters, then unaccented. */
function stringText(caseSensitive, re) {
  const fold = (c) => unaccent(caseSensitive ? c : c.toLowerCase());
  const to = (m) => (m.endsWith("\n") ? SOFT : fold(m));
  return (text, from) => {
    const out = replace(text, re, to, from);
    return caseSensitive ? out : out.toLowerCase();
  };
}

/** The folded string `query` as a pattern over the folded page, or null. */
function stringPattern(query) {
  let source = "";
  for (const word of query.split(SPACES).filter(Boolean)) {
    if (source) source += `${SOFT}*[${SPACE}]+`;
    for (const c of word) {
      // A query hyphen takes the next line-end one, or else passes them all
      // for a hyphen of its own. Any other character passes them.
      if (HYPHENS.includes(c)) source += `(?:(${SOFT})|${SOFT}*${c})`;
      else source += (source ? `${SOFT}*` : "") + c.replace(/[\\^$.*+?()[\]{}|/]/, "\\$&");
    }
  }
  return source ? new RegExp(source, "dgu") : null;
}

/** Where a string match passed over a line-end hyphen: not part of its quads. */
function skipped(m) {
  const taken = new Set(m.indices.slice(1).map((g) => g?.[0]));
  const out = new Set();
  for (let i = m[0].indexOf(SOFT); i >= 0; i = m[0].indexOf(SOFT, i + 1)) {
    // Not the first half of a character of its own (U+10000 to U+103FF).
    if (m[0].codePointAt(i) === 0xd800 && !taken.has(m.index + i)) out.add(m.index + i);
  }
  return out;
}

/** For each index of `text` (the page's `pageText`), the character there: its line, and its place in it. */
function place(page, text) {
  const at = [];
  let p = 0;
  const newline = () => { if (text[p] === "\n") p++; };
  for (const block of page.blocks) {
    let hyphen = false;
    for (const line of block.lines) {
      const chars = line.spans.flatMap((s) => s.chars);
      const own = { chars, dir: line.dir };
      // As in plain search, a run of spaces counts once, and spaces at a line's
      // ends stay outside its quad, unless they follow the last line's hyphen.
      const inked = chars.map(({ c }) => NOT_SPACE.test(c));
      const first = hyphen ? 0 : inked.indexOf(true), last = inked.lastIndexOf(true);
      hyphen = last >= 0 && HYPHENS.includes(chars[last].c);
      chars.forEach(({ c }, i) => {
        if (!text.startsWith(c, p)) return; // dropped with a line-end hyphen
        if (i >= first && i <= last && (inked[i] || i === 0 || inked[i - 1])) at[p] = { line: own, i };
        p += c.length;
      });
      newline();
    }
    newline();
  }
  return at;
}

/** Where `quad` starts and ends along its line's direction. */
function extent(quad, [x, y]) {
  const along = [0, 2, 4, 6].map((i) => quad[i] * x + quad[i + 1] * y);
  return [Math.min(...along), Math.max(...along)];
}

/**
 * The quads of a line's characters `first` to `last` (reading order), each
 * spanning from the one furthest back along the line to the one furthest
 * forward: right-to-left text runs backwards. One quad, or more (in reading
 * order) where the line mixes directions and other text stands between them.
 */
function lineQuads({ chars, dir }, first, last) {
  const mid = ([lo, hi]) => (lo + hi) / 2;
  const matched = chars.slice(first, last + 1).map(({ quad }) => ({ quad, span: extent(quad, dir) }));
  // Text between two parts includes the character before or after the match.
  // One that sits on a matched letter (a point, an accent) is not between them.
  const cuts = [chars[first - 1], chars[last + 1]].filter(Boolean)
    .map(({ quad }) => mid(extent(quad, dir)))
    .filter((m) => !matched.some(({ span: [lo, hi] }) => lo <= m && m <= hi));
  const parts = new Map(); // by the number of cuts below
  for (const { quad, span } of matched) {
    const [lo, hi] = span, below = cuts.filter((m) => m < mid(span)).length;
    const part = parts.get(below);
    if (!part) parts.set(below, { lo, hi, s: quad, e: quad });
    else {
      if (lo < part.lo) [part.lo, part.s] = [lo, quad];
      if (hi > part.hi) [part.hi, part.e] = [hi, quad];
    }
  }
  return [...parts.values()].map(({ s, e }) => [s[0], s[1], e[2], e[3], e[4], e[5], s[6], s[7]]);
}

/** The quads of each line's characters at `first` to `last`, `not` those. */
function quadsOf(at, first, last, not) {
  const runs = [];
  for (let p = first; p <= last; p++) {
    const c = at[p];
    if (!c || not.has(p)) continue;
    const run = runs[runs.length - 1];
    if (run && run[0].line === c.line) run[1] = c;
    else runs.push([c, c]);
  }
  return runs.flatMap(([f, e]) => lineQuads(f.line, f.i, e.i));
}

/**
 * A search for a RegExp (`regex`), or for a string ignoring accents. Returns
 * `{ dehyphenate, find }`: `find(text, textPage)` takes a page's `pageText`
 * (dehyphenated as `dehyphenate` says) and a function reading its characters,
 * called only when there is a match, and returns each match's quads. Throws
 * if the pattern can't be compiled.
 */
export function textSearch(query, regex, { caseSensitive, ignoreAccents }) {
  let re, prepare;
  if (regex) {
    // A copy: the caller's `lastIndex` stays as it is.
    const source = ignoreAccents ? unaccentedSource(query) : query.source;
    re = new RegExp(source, `${query.flags.replace(/[gy]/g, "")}g`);
    prepare = patternText(ignoreAccents, query.flags.includes("m"));
  } else {
    prepare = stringText(caseSensitive, SOFT_OR_NOT_ASCII);
    re = stringPattern(stringText(caseSensitive, NOT_ASCII)(query));
  }
  if (re) {
    // V8 compiles at first use, once for each width of text: fail here, not
    // in `find`, on a pattern too long for it.
    re.test("");
    re.test("\u0100");
    re.lastIndex = 0;
  }
  return {
    dehyphenate: regex,
    find(text, textPage) {
      if (!re) return [];
      const hits = [];
      for (const m of prepare(text).matchAll(re)) {
        if (NOT_SPACE.test(m[0])) hits.push([m.index, m.index + m[0].length - 1, regex ? new Set() : skipped(m)]);
      }
      if (!hits.length) return [];
      const from = [];
      prepare(text, from);
      const at = place(textPage(), text);
      return hits.map(([a, b, not]) => quadsOf(at, from[a], from[b], new Set([...not].map((i) => from[i])))).filter((q) => q.length);
    },
  };
}
