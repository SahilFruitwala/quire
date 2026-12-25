// Markdown writing for `pageMarkdown` (GitHub Flavored Markdown). Pure
// functions on plain data: the characters `findTables` returns, the tables
// and the page's links.

const BOLD = 1, ITALIC = 2, MONO = 4;
/** A heading is this much larger than the body text. */
const LARGER = 1.15;
/** A line of a table of contents: a dot leader and a page number at its end. */
const LEADER = /(\.{4}|(\. ){2}\.|……) {0,9}(\d{1,4}|[ivxl]{1,7})$/;

const BULLET = /^([•◦▪▫‣●○■□➢➤❖∙\uf0b7\uf0a7\uf0d8]|[–—*+·-])$/;
const ORDERED = /^(\d{1,3}[.)]|[a-z][.)]|[A-Z]\)|\((\d{1,3}|[a-z])\))$/;

// ---- Links ----

/**
 * The web and mail links of `links(page)` as `{ box, href }` in
 * displayed-page coordinates, from `pageInfo`.
 */
export function linkBoxes(links, info) {
  const [cx0, cy0, cx1, cy1] = info.cropBox;
  const u = info.userUnit;
  const point = (x, y) => {
    if (info.rotate === 90) return [(y - cy0) * u, (x - cx0) * u];
    if (info.rotate === 180) return [(cx1 - x) * u, (y - cy0) * u];
    if (info.rotate === 270) return [(cy1 - y) * u, (cx1 - x) * u];
    return [(x - cx0) * u, (cy1 - y) * u];
  };
  const out = [];
  for (const link of links) {
    if (out.length >= 1000) break;
    if (typeof link.uri !== "string" || link.uri.length > 4000 || !/^(https?:|mailto:)/i.test(link.uri)) continue;
    const [ax, ay] = point(link.rect[0], link.rect[1]);
    const [bx, by] = point(link.rect[2], link.rect[3]);
    out.push({ box: [Math.min(ax, bx), Math.min(ay, by), Math.max(ax, bx), Math.max(ay, by)], href: link.uri });
  }
  return out;
}

/**
 * A function from a character to the link over its centre. Links are looked
 * up by bands of the page's height; one over more than 64 bands is kept in a
 * short list of its own, so a huge page costs no more than a small one.
 */
function linkFinder(boxes, height) {
  const BAND = 16;
  const bands = new Map(), tall = [];
  for (const link of boxes) {
    const first = Math.floor(Math.max(link.box[1], 0) / BAND);
    const last = Math.floor(Math.min(link.box[3], height) / BAND);
    if (last < first) continue;
    if (!(last - first < 64)) {
      if (tall.length < 100) tall.push(link);
      continue;
    }
    // Counted, so that a number too large to step by one still ends.
    for (let b = first, n = last - first; n >= 0; b++, n--) {
      if (!bands.has(b)) bands.set(b, []);
      if (bands.get(b).length < 100) bands.get(b).push(link);
    }
  }
  return (c) => {
    const over = (l) => c.x >= l.box[0] && c.x <= l.box[2] && c.y >= l.box[1] && c.y <= l.box[3];
    return (bands.get(Math.floor(c.y / BAND))?.find(over) ?? tall.find(over))?.href;
  };
}

/** A link destination that can't end or break out of `(…)`. */
const destination = (uri) => uri
  .replace(/[\x00-\x20\x7f-\x9f()<>[\]{}"'`\\|^\u2028\u2029]|\s/g, (c) => (c.charCodeAt(0) < 0x80 ? `%${c.charCodeAt(0).toString(16).padStart(2, "0").toUpperCase()}` : encodeURIComponent(c)))
  .replace(/&(?=#?\w+;)/g, "\\&");

// ---- Inline text ----

/** Characters as `{ c, f, href }` atoms: one style bit set and link each. */
function atomsOf(chars, find) {
  return chars.map((ch) => {
    const space = ch.space || /[\x00-\x1f\x7f-\x9f]/.test(ch.c);
    return {
      c: space ? " " : ch.c,
      f: (ch.bold ? BOLD : 0) | (ch.italic ? ITALIC : 0) | (ch.mono ? MONO : 0),
      href: find(ch),
    };
  });
}

const UNSPACED = /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}\u3000-\u303f\uff00-\uff60]/u;

/** Lowercase as D106 counts it. */
const lowercase = (c) => (c < "\x80" ? c >= "a" && c <= "z" : c.codePointAt(0) < 0x2000 && c.toLowerCase() === c);

/**
 * Append the next line's atoms to `out`, joining a word broken across the
 * two by a hyphen (D106).
 */
function joinLine(out, next) {
  let from = 0;
  while (from < next.length && next[from].c === " ") from++;
  if (from === next.length) return;
  let end = out.length;
  while (end && out[end - 1].c === " ") end--;
  out.length = end;
  if (!end) {
    for (let i = from; i < next.length; i++) out.push(next[i]);
    return;
  }
  const last = out[end - 1].c, first = next[from].c;
  let join = last === "\u00ad";
  if ((last === "-" || last === "\u2010") && end > 1 && /^([A-Za-z]|[^\x00-\x7f])$/u.test(out[end - 2].c) && lowercase(first)) {
    join = true;
    for (let i = end - 2; i >= 0 && i > end - 200 && out[i].c !== " "; i--) {
      if (out[i].c === "/" || out[i].c === "@" || out[i].c === ":") join = false;
    }
  }
  if (join) out.pop();
  // Chinese and Japanese are written without spaces between words.
  else if (!(UNSPACED.test(last) && UNSPACED.test(first))) out.push({ c: " ", f: out[end - 1].f & next[from].f, href: out[end - 1].href === next[from].href ? next[from].href : undefined });
  for (let i = from; i < next.length; i++) out.push(next[i]);
}

const WORD = /[\p{L}\p{N}]/u;
const PUNCT = /[\p{P}\p{S}]/u;
/** Punctuation next to a marker: not "~", which some parsers count a letter. */
const beside = (c) => c !== "~" && PUNCT.test(c);

/**
 * Ready atoms for markers: trimmed, one space between words, a space
 * styled only as both its neighbours are, a run of monospaced atoms as one
 * `code` atom, and no bold or italic edge between a letter and punctuation,
 * where Markdown would not read the marker.
 */
function tidy(atoms, drop, cell) {
  let out = [];
  for (const a of atoms) {
    if (a.c === " " && (!out.length || out[out.length - 1].c === " ")) continue;
    out.push({ c: a.c, f: a.f & ~drop, href: a.href });
  }
  if (out.length && out[out.length - 1].c === " ") out.pop();
  const spaces = () => {
    for (let i = 1; i < out.length - 1; i++) {
      if (out[i].c !== " ") continue;
      out[i].f = out[i - 1].f & out[i + 1].f;
      out[i].href = out[i - 1].href === out[i + 1].href ? out[i - 1].href : undefined;
    }
  };
  spaces();
  out = codeSpans(out, cell);
  // Punctuation as a marker sees it: also a code span or a link's bracket.
  const punct = (a, b, test) => a.code || test(a.c) || (a.href !== undefined && a.href !== b.href);
  for (const bit of [BOLD, ITALIC]) {
    const unstyle = (i, j) => {
      const a = out[i], b = out[j];
      if (a.f & bit && b && !(b.f & bit) && b.c !== " " && punct(a, b, (c) => PUNCT.test(c)) && !punct(b, a, beside)) a.f &= ~bit;
    };
    for (let i = 0; i < out.length; i++) unstyle(i, i - 1);
    for (let i = out.length - 1; i >= 0; i--) unstyle(i, i + 1);
  }
  spaces();
  return out;
}

/**
 * Each run of monospaced atoms under one link as one atom, for a code span,
 * with the styles they all share: two code spans can't touch.
 */
function codeSpans(atoms, cell) {
  const out = [];
  for (let i = 0, j; i < atoms.length; i = j) {
    const a = atoms[i];
    j = i + 1;
    if (!(a.f & MONO) || a.c === " ") {
      out.push(a);
      continue;
    }
    while (j < atoms.length && atoms[j].f & MONO && atoms[j].href === a.href) j++;
    while (atoms[j - 1].c === " ") j--;
    const run = atoms.slice(i, j);
    const code = run.map((x) => x.c).join("");
    // Code with a "|" in a table (which splits its cells before it reads
    // code spans), or with a "]" in a link (which at the start of a line can
    // read as a reference definition), is written as text.
    if ((cell && code.includes("|")) || (a.href !== undefined && code.includes("]"))) {
      for (const x of run) out.push({ c: x.c, f: x.f & ~MONO, href: x.href });
    } else {
      out.push({ c: code, f: run.reduce((f, x) => f & x.f, a.f), href: a.href, code: true });
    }
  }
  return out;
}

const ENTITY = /&(#\d{1,8}|#[xX][\da-fA-F]{1,6}|[A-Za-z][A-Za-z0-9]{1,31});/y;
const TAG = /<([A-Za-z/!?]|[^\s<>@]{1,100}@)/y;

/** A test of the sticky `re` at `at`. */
const matchAt = (re, s, at) => {
  re.lastIndex = at;
  return re.test(s);
};

/** Whether two or more `~` could strike text through. */
const tildesIn = (text) => text.indexOf("~") !== text.lastIndexOf("~");

/** For each atom, the last atom of the run from it for which `same` holds. */
function reach(list, same) {
  const out = new Int32Array(list.length);
  for (let i = list.length - 1; i >= 0; i--) out[i] = i + 1 < list.length && same(list[i], list[i + 1]) ? out[i + 1] : i;
  return out;
}

/**
 * Markdown for atoms: links, code spans, bold and italic, with characters
 * escaped where Markdown would act on them. `lineStart`: the result begins
 * a line or list item. `tildes`: whether a `~` here needs escaping, when
 * the atoms are only part of a cell.
 */
function inline(atoms, { drop = 0, lineStart = false, cell = false, tildes } = {}) {
  const list = tidy(atoms, drop, cell);
  // The atoms' text in one string, to look around in.
  const text = list.map((a) => a.c).join("");
  const offsets = [];
  for (let i = 0, at = 0; i < list.length; i++) {
    offsets.push(at);
    at += list[i].c.length;
  }
  tildes ??= tildesIn(text);
  // The "." or ")" that would make the line a numbered item.
  const numbered = lineStart ? /^\d{1,9}(?=[.)]( |$))/.exec(text)?.[0].length : undefined;

  /** Atom `i` as text; `marked`: a marker stands right before it. */
  const escape = (i, marked) => {
    const { c, f, href } = list[i];
    const at = offsets[i];
    const before = text[at - 1], after = text[at + c.length];
    const first = lineStart && i === 0;
    // Whether atom `j` is on the same side of every marker as this one.
    const same = (j) => list[j] !== undefined && !list[j].code && list[j].f === f && list[j].href === href;
    const spaced = (j) => (list[j] ? same(j) && list[j].c === " " : !f && href === undefined);
    const word = (j) => same(j) && WORD.test(list[j].c);
    let yes = false;
    if (c === "\\" || c === "`") yes = true;
    else if (c === "*") yes = first || marked || !(spaced(i - 1) && spaced(i + 1));
    else if (c === "_") yes = first || marked || !(word(i - 1) && word(i + 1));
    else if (c === "[") yes = first || href !== undefined;
    else if (c === "]") yes = href !== undefined || after === "(" || after === "[" || after === ":";
    else if (c === "<") yes = matchAt(TAG, text, at);
    else if (c === "&") yes = matchAt(ENTITY, text, at);
    else if (c === "~") yes = tildes || first;
    else if (c === "|") yes = cell;
    else if (c === ">" || c === "#") yes = first;
    else if (c === "+" || c === "-") yes = first && (after === undefined || after === " " || (c === "-" && after === "-"));
    else if (c === "!") yes = list[i + 1]?.href !== undefined && href === undefined;
    else if (c === "." || c === ")") yes = at === numbered;
    return yes ? `\\${c}` : c;
  };

  const code = ({ c }) => {
    let longest = 0;
    for (const run of c.match(/`+/g) ?? []) longest = Math.max(longest, run.length);
    const fence = "`".repeat(longest + 1);
    const pad = c.startsWith("`") || c.endsWith("`") ? " " : "";
    return `${fence}${pad}${c}${pad}${fence}`;
  };

  // How far each link and style goes, so the longest is opened first.
  const links = reach(list, (a, b) => a.href === b.href);
  const marks = [[BOLD, "**"], [ITALIC, "*"]].map(([bit, mark]) => ({ bit, mark, ends: reach(list, (a, b) => (a.f & b.f & bit) !== 0) }));

  // Parts, not one string: trimming a space before a marker stays cheap.
  const out = [];
  // Open markers: "**", "*", "_" or a link destination.
  const open = [];
  const closer = (m) => (m.href === undefined ? m.mark : `](${destination(m.href)})`);
  const wanted = (m, a) => (m.href === undefined ? (a.f & m.bit) !== 0 : a.href === m.href);
  /** Closes the markers from `n`; returns the `*`s the next marker would touch. */
  const closeFrom = (n) => {
    // A marker must not follow a space.
    const space = out[out.length - 1] === " ";
    if (space) out.pop();
    let stars = 0;
    while (open.length > n) {
      const m = open.pop();
      out.push(closer(m));
      stars = m.mark?.startsWith("*") ? stars + m.mark.length : 0;
    }
    if (!space) return stars;
    out.push(" ");
    return 0;
  };
  for (let i = 0; i < list.length; i++) {
    const a = list[i];
    const stale = open.findIndex((m) => !wanted(m, a));
    let stars = stale >= 0 ? closeFrom(stale) : 0;
    let marked = stars > 0;
    if (a.c !== " ") {
      const next = [];
      if (a.href !== undefined && !open.some((m) => m.href === a.href)) next.push({ href: a.href, end: links[i] });
      for (const { bit, mark, ends } of marks) {
        if (a.f & bit && !open.some((m) => m.bit === bit)) next.push({ bit, mark, end: ends[i] });
      }
      // What stands before the markers, as they see it.
      const b = list[i - 1];
      let prev = !b || b.c === " " ? "space" : b.code || beside(b.c) ? "punct" : "word";
      let opened = [];
      // The stable sort keeps a link outside styles that end where it does.
      for (const m of next.sort((x, y) => y.end - x.end)) {
        if (m.href !== undefined) {
          out.push("[");
          open.push(m);
          [prev, stars, opened, marked] = ["punct", 0, [], false];
          continue;
        }
        // A style is left out here where no marker would be read: one it is
        // inside ends first with no space there; or it stands between a letter and
        // punctuation; or, where it could also close, its length and that of
        // an open one's run don't add to a multiple of 3 ("*a**b**c*" reads).
        const punct = a.code || PUNCT.test(a.c) || next.some((n) => n.href !== undefined && n.end < m.end);
        if (open.some((o) => o.bit && o.end < m.end && list[o.end + 1].c !== " ")) continue;
        if (prev === "word" && punct) continue;
        const either = prev === "word" || (prev === "punct" && punct);
        if (either && open.some((o) => o.run && !opened.includes(o) && (o.run + m.mark.length) % 3)) continue;
        // Italic inside bold that opens with it is "**_a_ b**" where "_"
        // can be read: not every parser takes "***a* b**".
        const word = (x) => x !== undefined && !x.code && WORD.test(x.c);
        if (m.bit === ITALIC && opened.length && m.end < opened[0].end && !word(b) && !word(list[m.end + 1])) m.mark = "_";
        out.push(m.mark);
        open.push(m);
        marked = true;
        if (m.mark === "_") continue;
        opened.push(m);
        stars += m.mark.length;
        for (const o of opened) o.run = stars;
      }
    }
    out.push(a.code ? code(a) : escape(i, marked));
  }
  closeFrom(0);
  return out.join("");
}

// ---- Lines ----

/** What a line of characters outside tables is: its place, size and style. */
function describe(chars, block) {
  const ink = chars.filter((c) => !c.space);
  const sizes = new Map();
  let x0 = Infinity, x1 = -Infinity;
  for (const c of ink) {
    const size = Math.round(c.size * 2) / 2;
    sizes.set(size, (sizes.get(size) ?? 0) + 1);
    x0 = Math.min(x0, c.x0);
    x1 = Math.max(x1, c.x1);
  }
  const size = [...sizes].sort((a, b) => b[1] - a[1])[0][0];
  return {
    chars, block, size, x0, x1,
    base: ink[0].base,
    mono: ink.every((c) => c.mono),
    bold: ink.every((c) => c.bold),
    flat: ink.every((c) => c.flat),
    text: chars.map((c) => c.c).join("").trim(),
  };
}

/** The lines and tables of the page, a table where its first character was. */
function itemsOf(text, chars) {
  const blockOf = [];
  text.blocks.forEach((b, i) => {
    for (let n = b.lines.length; n > 0; n--) blockOf.push(i);
  });
  const items = [];
  const placed = new Set();
  let run = [];
  const flush = () => {
    if (run.some((c) => !c.space)) items.push(describe(run, blockOf[run[0].line]));
    run = [];
  };
  for (const c of chars) {
    if (run.length && run[0].line !== c.line) flush();
    if (!c.used) {
      run.push(c);
    } else if (!placed.has(c.used)) {
      flush();
      placed.add(c.used);
      items.push({ table: c.used });
    }
  }
  flush();
  return items;
}

/** The size with the most characters. */
function bodySize(chars) {
  const sizes = new Map();
  for (const c of chars) {
    const size = Math.round(c.size * 2) / 2;
    if (!c.space) sizes.set(size, (sizes.get(size) ?? 0) + 1);
  }
  return [...sizes].sort((a, b) => b[1] - a[1])[0]?.[0] ?? 0;
}

/**
 * The list marker a line starts with, as `{ marker, ordered, at }` with the
 * number of characters it takes.
 */
function markerOf(line) {
  const { chars } = line;
  let from = 0;
  while (from < chars.length && chars[from].space) from++;
  let end = from;
  while (end < chars.length && !chars[end].space && end - from < 6) end++;
  if (end >= chars.length || !chars[end].space) return undefined;
  const marker = chars.slice(from, end).map((c) => c.c).join("");
  const bullet = BULLET.test(marker);
  if (!bullet && !ORDERED.test(marker)) return undefined;
  let at = end;
  while (at < chars.length && chars[at].space) at++;
  if (at === chars.length) return undefined;
  // A dash or number can also start a wrapped line of prose.
  return { marker, ordered: !bullet, sure: bullet && !/^[–—*+·-]$/.test(marker), at };
}

/**
 * Whether a dash or number that follows unfinished text still starts an
 * item: it lines up with an item above or a marker below, or it begins a
 * list indented under one.
 */
function listed(line, mark, next, list) {
  const level = (x) => Math.abs(x - line.x0) <= 0.5 * line.size;
  if (list.some((l) => level(l.x))) return true;
  if (next?.chars && level(next.x0) && markerOf(next)?.ordered === mark.ordered) return true;
  return list.length > 0 && line.x0 > list[list.length - 1].x + 0.5 * line.size && /^\(?[1aA][.)]$/.test(mark.marker);
}

/**
 * Whether `line` was put on a new line on purpose: its first word had room
 * after the line above, and it doesn't go on in lowercase.
 */
function broken(prev, line, right) {
  if (/[-\u00ad\u2010]$/.test(prev.text) || !/^[\p{Lu}\p{Lt}\p{N}"“(]/u.test(line.text)) return false;
  let from = 0;
  while (line.chars[from].space) from++;
  let end = from;
  while (end + 1 < line.chars.length && !line.chars[end + 1].space) end++;
  return prev.x1 + 0.5 * line.size + (line.chars[end].x1 - line.chars[from].x0) < right;
}

/** A fenced code block, with indentation and gaps from the characters' places. */
function codeBlock(lines) {
  const widths = [];
  let left = Infinity;
  for (const l of lines) {
    left = Math.min(left, l.x0);
    for (const c of l.chars) if (!c.space && widths.length < 1000) widths.push(c.x1 - c.x0);
  }
  widths.sort((a, b) => a - b);
  const width = widths[widths.length >> 1] || 1;
  const out = [];
  let above;
  for (const line of lines) {
    if (above) {
      const blank = Math.floor((line.base - above.base) / (1.25 * line.size) - 0.5);
      for (let i = 0; i < Math.min(blank, 2); i++) out.push("");
    }
    above = line;
    let s = "";
    for (const c of line.chars) {
      if (c.space) continue;
      const column = Math.min(Math.round((c.x0 - left) / width), 400);
      if (column > s.length) s += " ".repeat(column - s.length);
      s += c.c;
    }
    out.push(s);
  }
  let longest = 2;
  for (const line of out) for (const run of line.match(/`+/g) ?? []) longest = Math.max(longest, run.length);
  const fence = "`".repeat(longest + 1);
  return `${fence}\n${out.join("\n")}\n${fence}`;
}

/** A GFM pipe table; the first row is its header. */
function pipeTable({ table, lines }, find) {
  const grid = table.rows.map((r) => r.map(() => ""));
  table.cells.forEach((cell, i) => {
    // GFM reads a cell's lines as one, so their "~" are counted together.
    const tildes = tildesIn(lines[i].flat().map((c) => c.c).join(""));
    grid[cell.row][cell.column] = lines[i]
      .map((line) => inline(atomsOf(line, find), { cell: true, tildes, drop: cell.row === 0 ? BOLD : 0 }))
      .filter(Boolean)
      .join("<br>");
  });
  const row = (r) => `| ${r.join(" | ")} |`;
  return [row(grid[0]), row(grid[0].map(() => "---")), ...grid.slice(1).map(row)].join("\n");
}

/**
 * Markdown for a page: `text` its `textPage` result, `found` what
 * `findTables` returned for it, `links` what `linkBoxes` returned.
 */
export function writeMarkdown(text, found, links) {
  const find = linkFinder(links, text.height);
  const items = itemsOf(text, found.chars);
  const body = bodySize(found.chars.filter((c) => !c.used));

  // Headings by size: short runs of larger lines in one block.
  for (let i = 0, j; i < items.length; i = j) {
    const first = items[i];
    j = i + 1;
    if (first.table || first.size < LARGER * body) continue;
    let length = first.text.length;
    while (j < items.length && !items[j].table && items[j].block === first.block && items[j].size === first.size) length += items[j++].text.length;
    if (j - i <= 3 && length <= 200 && WORD.test(items.slice(i, j).map((l) => l.text).join(""))) {
      for (let k = i; k < j; k++) items[k].heading = first.size;
      first.head = true;
    }
  }
  const sizes = [...new Set(items.filter((l) => l.heading).map((l) => l.heading))].sort((a, b) => b - a);
  const level = (size) => Math.min(sizes.indexOf(size) + 1, 6);
  // A bold line by itself is a heading one level below.
  const boldLevel = Math.min(Math.max(sizes.length + 1, 2), 6);

  // Where the lines of each block end on the right.
  const rights = new Map();
  for (const l of items) if (!l.table) rights.set(l.block, Math.max(rights.get(l.block) ?? 0, l.x1));

  const out = [];
  // "#"s at the end of a heading would be read as closing it.
  const heading = (depth, atoms) => `${"#".repeat(depth)} ${inline(atoms, { drop: BOLD }).replace(/(^| )(#+)$/, "$1\\$2")}`;
  /** The paragraph, list item, heading or code being gathered. */
  let open;
  /** The open list: the left edge of each level and where its text starts. */
  let list = [];
  const close = () => {
    if (!open) return;
    if (open.type === "code") {
      out.push({ md: codeBlock(open.lines) });
    } else if (open.type === "heading") {
      out.push({ md: heading(open.level, open.atoms) });
    } else if (open.type === "item") {
      out.push({ md: open.prefix + inline(open.atoms, { lineStart: true }), item: true, apart: open.apart });
    } else {
      out.push({ md: inline(open.atoms, { lineStart: true }) });
    }
    open = undefined;
  };

  for (let i = 0; i < items.length; i++) {
    const line = items[i];
    if (line.table) {
      close();
      list = [];
      out.push({ md: pipeTable(line.table, find) });
      continue;
    }
    const prev = open?.last;
    const sameBlock = prev?.block === line.block;
    // The next line down, not a jump to another column.
    const follows = prev && line.base > prev.base && line.base - prev.base <= 2 * line.size;
    const atoms = atomsOf(line.chars, find);

    if (line.heading) {
      list = [];
      if (open?.type === "heading" && !line.head) {
        joinLine(open.atoms, atoms);
      } else {
        close();
        open = { type: "heading", level: level(line.heading), atoms };
      }
      open.last = line;
      continue;
    }
    if (line.mono) {
      list = [];
      if (open?.type !== "code" || line.base <= prev.base) {
        close();
        open = { type: "code", lines: [] };
      }
      open.lines.push(line);
      open.last = line;
      continue;
    }

    const mark = line.flat ? markerOf(line) : undefined;
    if (mark && (mark.sure || !sameBlock || !prev || /[.:;!?]$/.test(prev.text) || listed(line, mark, items[i + 1], list))) {
      close();
      // Eight levels at most: the indents of hostile text must not add up.
      let sibling;
      while (list.length && (list.length >= 8 || list[list.length - 1].x > line.x0 - 0.5 * line.size)) sibling = list.pop();
      const indent = list.reduce((n, l) => n + l.width, 0);
      // Markdown has no lettered lists: they stay as text in a bullet.
      const number = /^\d+[.)]$/.test(mark.marker) ? mark.marker : undefined;
      const prefix = number ? `${number} ` : mark.ordered ? `- ${mark.marker} ` : "- ";
      const kind = number?.slice(-1);
      // Only a list starting at 1 may begin right under its parent's text.
      const apart = indent > 0 && number !== undefined && number.slice(0, -1) !== "1" && sibling?.kind !== kind;
      list.push({ x: line.x0, width: number ? number.length + 1 : 2, kind });
      open = { type: "item", prefix: " ".repeat(indent) + prefix, atoms: atoms.slice(mark.at), last: line, apart };
      continue;
    }
    const indentedUnder = open?.type === "item" && line.x0 > list[list.length - 1].x + 0.5 * line.size;
    const ended = prev !== undefined && LEADER.test(prev.text);
    if (open?.type === "item" && !ended && (indentedUnder ? sameBlock || follows : sameBlock && !broken(prev, line, rights.get(line.block)))) {
      joinLine(open.atoms, atoms);
      open.last = line;
      continue;
    }

    const next = items[i + 1];
    if (line.bold && line.size >= body && line.text.length <= 80 && !/[.,;]$/.test(line.text) && WORD.test(line.text)
        && items[i - 1]?.block !== line.block && next?.block !== line.block) {
      close();
      list = [];
      out.push({ md: heading(boldLevel, atoms) });
      continue;
    }

    // A first line indented under a finished sentence starts a paragraph.
    const indented = sameBlock && line.x0 - prev.x0 > 0.8 * line.size && /[.!?:"”]$/.test(prev.text);
    if (open?.type === "paragraph" && sameBlock && !ended && !indented && !broken(prev, line, rights.get(line.block))) {
      joinLine(open.atoms, atoms);
    } else {
      close();
      list = [];
      open = { type: "paragraph", atoms };
    }
    open.last = line;
  }
  close();

  let md = "";
  out.forEach((part, i) => {
    if (i) md += part.item && out[i - 1].item && !part.apart ? "\n" : "\n\n";
    md += part.md;
  });
  return md ? `${md}\n` : "";
}
