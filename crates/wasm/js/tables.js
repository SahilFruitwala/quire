// Table finding for `pageTables`: ruled lines come from the page's SVG, text
// from `textPage`. Pure functions on plain data. All coordinates are
// displayed-page points (origin top left, y down).

/** Lines this close are one line. */
const SNAP = 2.5;
/** Pieces of one line this close are joined (dashes, per-cell borders). */
const JOIN = 3;
/** Lines this close cross. */
const TOUCH = 3;
/** A filled shape this thin is a line. */
const THIN = 3.2;
/** Shorter joined lines are dropped. */
const MIN_LINE = 6;
// Bounds: the input is hostile.
const MAX_SEGMENTS = 100000;
const MAX_LINES = 3000;
const MAX_CELLS = 20000;
const MAX_PAGE_CELLS = 50000;
const MAX_GRIDS = 300;
const MAX_COLUMNS = 40;

const BULLET = /^([•◦▪▫‣●○■□➢➤❖·∙–—*+\-\uf0b7\uf0a7\uf0d8]|\(?\d{1,3}[.)]|\(?[a-z][.)])$/;

// ---- Lines from the SVG ----

/** `#rrggbb` that shows on white paper. */
const inked = (c) => c !== undefined && c !== "none" && !/^#f[a-f]f[a-f]f[a-f]$/.test(c);

/** The value of attribute `name` in the tag text `tag`. */
function attr(tag, name) {
  const at = tag.indexOf(` ${name}="`);
  if (at < 0) return undefined;
  const from = at + name.length + 3;
  return tag.slice(from, tag.indexOf('"', from));
}

/** Calls `emit` with each subpath of path data `d` (M, L, C and Z only). */
function subpaths(d, emit) {
  const tokens = d.match(/[MLCZ]|[^MLCZ ]+/g) ?? [];
  let i = 0;
  const num = () => Number(tokens[i++]);
  const begin = (x, y) => ({ x: [x], y: [y], straight: [false], closed: false, curved: false });
  let path, start = [0, 0];
  const add = (x, y, straight) => {
    path ??= begin(...start);
    path.x.push(x);
    path.y.push(y);
    path.straight.push(straight);
    if (!straight) path.curved = true;
  };
  while (i < tokens.length) {
    const command = tokens[i++];
    if (command === "M") {
      if (path) emit(path);
      start = [num(), num()];
      path = begin(...start);
    } else if (command === "L") {
      add(num(), num(), true);
    } else if (command === "C") {
      i += 4;
      add(num(), num(), false);
    } else if (command === "Z" && path) {
      path.closed = true;
      emit(path);
      path = undefined;
    }
  }
  if (path) emit(path);
}

const intersect = (a, b) => [Math.max(a[0], b[0]), Math.max(a[1], b[1]), Math.min(a[2], b[2]), Math.min(a[3], b[3])];

/**
 * The ruled lines of a page drawn as SVG by `renderPageSvg`: `{ h, v }`,
 * each a list of `{ at, from, to }` sorted by `at`. Scans the string once.
 */
export function svgLines(svg) {
  const h = [], v = [];
  // The edges of shaded boxes, kept apart from drawn lines.
  const edgesH = [], edgesV = [];
  const box = /viewBox="0 0 ([\d.]+) ([\d.]+)"/.exec(svg.slice(0, 600));
  if (!box) return { h, v };
  const width = Number(box[1]), height = Number(box[2]);
  const page = [0, 0, width, height];
  const clips = new Map();
  const groups = [{ clip: page, hidden: false }];
  let count = 0;

  const push = (list, at, from, to, lo, hi, start, end) => {
    if (!(at >= lo - 0.5 && at <= hi + 0.5)) return;
    from = Math.max(from, start);
    to = Math.min(to, end);
    if (to - from >= 0.5 && count < MAX_SEGMENTS) {
      list.push({ at, from, to });
      count++;
    }
  };
  /** A straight segment, kept when it is close to an axis. */
  const segment = (x0, y0, x1, y1, c, across = h, down = v) => {
    const dx = Math.abs(x1 - x0), dy = Math.abs(y1 - y0);
    if (dy <= Math.max(0.6, dx * 0.01) && dx > dy) {
      push(across, (y0 + y1) / 2, Math.min(x0, x1), Math.max(x0, x1), c[1], c[3], c[0], c[2]);
    } else if (dx <= Math.max(0.6, dy * 0.01) && dy > dx) {
      push(down, (x0 + x1) / 2, Math.min(y0, y1), Math.max(y0, y1), c[0], c[2], c[1], c[3]);
    }
  };
  /** A frame or background about as large as the page. */
  const fullPage = (w, ht) => w >= 0.96 * width && ht >= 0.96 * height;
  const extent = (p) => {
    let x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity;
    for (let i = 0; i < p.x.length; i++) {
      x0 = Math.min(x0, p.x[i]); x1 = Math.max(x1, p.x[i]);
      y0 = Math.min(y0, p.y[i]); y1 = Math.max(y1, p.y[i]);
    }
    return [x0, y0, x1, y1];
  };

  const fillPath = (p, clip) => {
    const [x0, y0, x1, y1] = extent(p);
    const w = x1 - x0, ht = y1 - y0;
    if (!Number.isFinite(w + ht)) return;
    if (Math.min(w, ht) <= THIN) {
      if (Math.max(w, ht) < 0.5) return;
      // A dot counts both ways, so dotted lines join in either direction.
      if (w > ht / 2) push(h, (y0 + y1) / 2, x0, x1, clip[1], clip[3], clip[0], clip[2]);
      if (ht > w / 2) push(v, (x0 + x1) / 2, y0, y1, clip[0], clip[2], clip[1], clip[3]);
      return;
    }
    // Smaller boxes are check boxes and marks, not cells.
    if (p.curved || w < 6 || ht < 6 || fullPage(w, ht)) return;
    const n = p.x.length;
    for (let i = 0; i < n; i++) {
      const j = (i + 1) % n;
      if (Math.abs(p.x[j] - p.x[i]) > 0.6 && Math.abs(p.y[j] - p.y[i]) > 0.6) return;
    }
    for (let i = 0; i < n; i++) segment(p.x[i], p.y[i], p.x[(i + 1) % n], p.y[(i + 1) % n], clip, edgesH, edgesV);
  };

  const pathElement = (tag) => {
    const group = groups[groups.length - 1];
    if (group.hidden || count >= MAX_SEGMENTS) return;
    const d = attr(tag, "d");
    if (d === undefined) return;
    const stroke = attr(tag, "stroke");
    if (stroke === undefined) {
      const fill = attr(tag, "fill");
      if (!inked(fill) || Number(attr(tag, "fill-opacity") ?? 1) < 0.02) return;
      subpaths(d, (p) => fillPath(p, group.clip));
      return;
    }
    if (!inked(stroke) || Number(attr(tag, "stroke-opacity") ?? 1) < 0.02) return;
    const m = attr(tag, "transform")?.slice(7, -1).split(" ").map(Number) ?? [1, 0, 0, 1, 0, 0];
    const wide = Number(attr(tag, "stroke-width") ?? 1) * Math.sqrt(Math.abs(m[0] * m[3] - m[1] * m[2]));
    // A very thick stroke is a shape, not a rule.
    if (wide > 8) return;
    subpaths(d, (p) => {
      for (let i = 0; i < p.x.length; i++) {
        const x = p.x[i], y = p.y[i];
        p.x[i] = m[0] * x + m[2] * y + m[4];
        p.y[i] = m[1] * x + m[3] * y + m[5];
      }
      const [x0, y0, x1, y1] = extent(p);
      if (p.closed && fullPage(x1 - x0, y1 - y0)) return;
      const n = p.x.length;
      for (let i = 1; i < n; i++) {
        if (p.straight[i]) segment(p.x[i - 1], p.y[i - 1], p.x[i], p.y[i], group.clip);
      }
      if (p.closed && n > 2) segment(p.x[n - 1], p.y[n - 1], p.x[0], p.y[0], group.clip);
    });
  };

  /** The bounds of a `<clipPath>`, within those of the clip it names. */
  const clipPath = (at) => {
    const head = svg.slice(at, svg.indexOf(">", at) + 1);
    const from = svg.indexOf('d="', at + head.length) + 3;
    const d = svg.slice(from, svg.indexOf('"', from));
    let b = [Infinity, Infinity, -Infinity, -Infinity];
    subpaths(d, (p) => {
      const e = extent(p);
      b = [Math.min(b[0], e[0]), Math.min(b[1], e[1]), Math.max(b[2], e[2]), Math.max(b[3], e[3])];
    });
    const parent = /url\(#(c\d+)\)/.exec(head)?.[1];
    clips.set(attr(head, "id"), intersect(b, clips.get(parent) ?? page));
  };

  for (let at = svg.indexOf("<"); at >= 0; at = svg.indexOf("<", at)) {
    if (svg.startsWith("<defs>", at)) {
      const end = svg.indexOf("</defs>", at);
      if (end < 0) break;
      // Only clips matter here: glyphs, masks and images are not lines.
      for (let c = svg.indexOf("<clipPath ", at); c >= 0 && c < end; c = svg.indexOf("<clipPath ", c + 1)) clipPath(c);
      at = end + 7;
      continue;
    }
    const end = svg.indexOf(">", at);
    if (end < 0) break;
    if (svg.startsWith("<path ", at)) {
      pathElement(svg.slice(at, end));
    } else if (svg.startsWith("<g", at)) {
      const tag = svg.slice(at, end);
      const top = groups[groups.length - 1];
      const clip = /url\(#(c\d+)\)/.exec(attr(tag, "clip-path") ?? "")?.[1];
      groups.push({
        clip: clips.has(clip) ? intersect(top.clip, clips.get(clip)) : top.clip,
        hidden: top.hidden || Number(attr(tag, "opacity") ?? 1) < 0.02,
      });
    } else if (svg.startsWith("</g>", at) && groups.length > 1) {
      groups.pop();
    }
    at = end + 1;
  }
  return { h: withEdges(join(h), edgesH), v: withEdges(join(v), edgesV) };
}

/**
 * Drawn lines with the shading edges that stand apart from them: an edge a
 * few points inside a border is a cell's padding, not another line.
 */
function withEdges(rules, edges) {
  const apart = edges.filter((e) => {
    const first = lowerBound(rules, e.at - 7, (l) => l.at);
    for (let i = first; i < first + 64 && i < rules.length && rules[i].at <= e.at + 7; i++) {
      if (Math.min(e.to, rules[i].to) - Math.max(e.from, rules[i].from) >= 0.5 * (e.to - e.from)) return false;
    }
    return true;
  });
  return join(rules.concat(apart));
}

/** Snap close parallel segments to one position and join the pieces. */
function join(segments) {
  segments.sort((a, b) => a.at - b.at || a.from - b.from);
  let lines = [];
  for (let i = 0, j; i < segments.length; i = j) {
    let sum = 0, weight = 0;
    for (j = i; j < segments.length && segments[j].at - segments[i].at <= SNAP; j++) {
      const w = segments[j].to - segments[j].from;
      sum += segments[j].at * w;
      weight += w;
    }
    const at = sum / weight;
    const group = segments.slice(i, j).sort((a, b) => a.from - b.from);
    let line;
    const end = () => { if (line && line.to - line.from >= MIN_LINE) lines.push(line); };
    for (const s of group) {
      if (line && s.from - line.to <= JOIN) {
        line.to = Math.max(line.to, s.to);
      } else {
        end();
        line = { at, from: s.from, to: s.to };
      }
    }
    end();
  }
  if (lines.length > MAX_LINES) {
    // A drawing, not a table: keep the longest.
    lines = lines.sort((a, b) => b.to - b.from - (a.to - a.from)).slice(0, MAX_LINES).sort((a, b) => a.at - b.at || a.from - b.from);
  }
  return lines;
}

// ---- Text ----

/** Han, kana, Hangul and fullwidth forms. */
const CJK = /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Hangul}\uff01-\uff60]/u;

/** Every character of a `textPage` result (taken with `chars: true`), in reading order. */
export function pageChars(text) {
  // CJK fonts are often flagged as monospaced, but don't mean code.
  const cjk = new Set();
  for (const block of text.blocks) {
    for (const l of block.lines) {
      for (const span of l.spans) if (span.mono && CJK.test(span.text)) cjk.add(span.font);
    }
  }
  const out = [];
  let line = 0;
  for (const block of text.blocks) {
    for (const l of block.lines) {
      for (const span of l.spans) {
        for (const ch of span.chars) {
          const q = ch.quad;
          out.push({
            c: ch.c,
            x: (q[0] + q[2] + q[4] + q[6]) / 4,
            y: (q[1] + q[3] + q[5] + q[7]) / 4,
            x0: Math.min(q[0], q[2], q[4], q[6]),
            x1: Math.max(q[0], q[2], q[4], q[6]),
            base: ch.origin[1],
            size: span.size,
            space: /\s/.test(ch.c),
            flat: l.dir[0] > 0.99,
            bold: span.bold,
            italic: span.italic,
            mono: span.mono && !cjk.has(span.font),
            line,
            i: out.length,
          });
        }
      }
      line++;
    }
  }
  return out;
}

/** The first index of sorted `list` whose `key` is at least `v`. */
function lowerBound(list, v, key) {
  let lo = 0, hi = list.length;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (key(list[mid]) < v) lo = mid + 1;
    else hi = mid;
  }
  return lo;
}

/** The characters of `sorted` (by y) whose centres are inside the box. */
function inside(sorted, x0, y0, x1, y1) {
  const out = [];
  for (let i = lowerBound(sorted, y0, (c) => c.y); i < sorted.length && sorted[i].y <= y1; i++) {
    const c = sorted[i];
    if (!c.used && c.x >= x0 && c.x <= x1) out.push(c);
  }
  return out;
}

function median(values) {
  const s = values.slice().sort((a, b) => a - b);
  return s.length ? s[s.length >> 1] : 0;
}

/**
 * The text lines of one cell: pieces on one baseline left to right, top to
 * bottom; each is a list of characters.
 */
function cellLines(chars) {
  chars.sort((a, b) => a.i - b.i);
  const pieces = [];
  for (const c of chars) {
    const last = pieces[pieces.length - 1];
    if (last && last.line === c.line) last.chars.push(c);
    else pieces.push({ line: c.line, base: c.base, size: c.size, flat: c.flat, chars: [c] });
  }
  if (!pieces.every((p) => p.flat)) return pieces.map((p) => p.chars);
  pieces.sort((a, b) => a.base - b.base);
  const rows = [];
  for (const p of pieces) {
    const row = rows[rows.length - 1];
    if (row && p.base - row[0].base < 0.3 * p.size) row.push(p);
    else rows.push([p]);
  }
  return rows.map((row) => row.sort((a, b) => a.chars[0].x - b.chars[0].x)
    .flatMap((p, i) => (i ? [{ ...p.chars[0], c: " ", space: true }, ...p.chars] : p.chars)));
}

const plain = (chars) => chars.map((c) => c.c).join("").replace(/\s+/g, " ").trim();

const round = (v) => Math.round(v * 100) / 100;

/**
 * The characters of each cell: those whose centres are in it. Sets each
 * character's `cell`.
 */
function held(cells, xs, ys, chars) {
  const columns = xs.length - 1, count = ys.length - 1;
  const owner = new Int32Array(columns * count).fill(-1);
  cells.forEach((c, n) => {
    for (let r = c.row; r < c.row + c.rowSpan; r++) {
      for (let k = c.column; k < c.column + c.columnSpan; k++) owner[r * columns + k] = n;
    }
  });
  const out = cells.map(() => []);
  const at = (edges, v) => Math.min(Math.max(lowerBound(edges, v, (e) => e) - 1, 0), edges.length - 2);
  for (const c of chars) {
    c.cell = owner[at(ys, c.y) * columns + at(xs, c.x)];
    if (c.cell >= 0) out[c.cell].push(c);
  }
  return out;
}

/**
 * A table from its column positions `xs`, row positions `ys` and cells
 * `{ row, column, rowSpan, columnSpan }`: `{ table, lines, chars }`, with the
 * characters of each cell's lines and all the characters it holds.
 */
function build(borders, xs, ys, cells, chars) {
  const columns = xs.length - 1, count = ys.length - 1;
  const rows = Array.from({ length: count }, () => new Array(columns).fill(""));
  const lines = held(cells, xs, ys, chars).map(cellLines);
  const out = cells.map((c, n) => {
    const text = lines[n].map(plain).filter(Boolean).join("\n");
    rows[c.row][c.column] = text;
    return {
      row: c.row, column: c.column, rowSpan: c.rowSpan, columnSpan: c.columnSpan,
      bbox: [xs[c.column], ys[c.row], xs[c.column + c.columnSpan], ys[c.row + c.rowSpan]].map(round),
      text,
    };
  });
  return {
    table: {
      bbox: [xs[0], ys[0], xs[columns], ys[count]].map(round),
      borders, columnCount: columns, rows, cells: out,
    },
    lines,
    chars,
  };
}

// ---- Ruled grids ----

/** Groups of crossing lines. */
function components(h, v) {
  const parent = Array.from({ length: h.length + v.length }, (_, i) => i);
  const find = (i) => {
    while (parent[i] !== i) i = parent[i] = parent[parent[i]];
    return i;
  };
  v.forEach((line, j) => {
    for (let i = lowerBound(h, line.from - TOUCH, (l) => l.at); i < h.length && h[i].at <= line.to + TOUCH; i++) {
      if (line.at >= h[i].from - TOUCH && line.at <= h[i].to + TOUCH) parent[find(i)] = find(h.length + j);
    }
  });
  const groups = new Map();
  parent.forEach((_, i) => {
    const root = find(i);
    if (!groups.has(root)) groups.set(root, { h: [], v: [] });
    if (i < h.length) groups.get(root).h.push(h[i]);
    else groups.get(root).v.push(v[i - h.length]);
  });
  return [...groups.values()];
}

/** Line positions across a grid, with a border added on an open side. */
function positions(across, along) {
  const out = [...new Set(across.map((l) => l.at))].sort((a, b) => a - b);
  for (const [end, sign] of [["from", 1], ["to", -1]]) {
    // The outermost end that at least two of the crossing lines share.
    const ends = along.map((l) => l[end] * sign).sort((a, b) => a - b);
    const i = ends.findIndex((e, k) => k + 1 < ends.length && ends[k + 1] - e <= JOIN);
    if (i < 0) continue;
    const edge = ends[i] * sign;
    if (!out.length || (out[sign > 0 ? 0 : out.length - 1] - edge) * sign > 8) {
      if (sign > 0) out.unshift(edge);
      else out.push(edge);
    }
  }
  return out;
}

/** Whether the line cluster at `at` covers position `p`. */
function covers(byAt, at, p) {
  const list = byAt.get(at);
  if (!list) return false;
  const i = lowerBound(list, p, (l) => l.to);
  return i < list.length && list[i].from <= p;
}

function byPosition(lines) {
  const map = new Map();
  for (const l of lines) {
    if (!map.has(l.at)) map.set(l.at, []);
    map.get(l.at).push(l);
  }
  for (const list of map.values()) list.sort((a, b) => a.from - b.from);
  return map;
}

/** The cells of a grid: lattice squares joined where no line separates them, as rectangles. */
function lattice(xs, ys, vs, hs) {
  const columns = xs.length - 1, rows = ys.length - 1;
  const parent = Array.from({ length: columns * rows }, (_, i) => i);
  const find = (i) => {
    while (parent[i] !== i) i = parent[i] = parent[parent[i]];
    return i;
  };
  const vAt = byPosition(vs), hAt = byPosition(hs);
  for (let r = 0; r < rows; r++) {
    for (let k = 0; k < columns; k++) {
      const n = r * columns + k;
      if (k + 1 < columns && !covers(vAt, xs[k + 1], (ys[r] + ys[r + 1]) / 2)) parent[find(n)] = find(n + 1);
      if (r + 1 < rows && !covers(hAt, ys[r + 1], (xs[k] + xs[k + 1]) / 2)) parent[find(n)] = find(n + columns);
    }
  }
  const root = parent.map((_, i) => find(i));
  // A group that is no rectangle is cut into rectangles.
  const done = new Uint8Array(root.length);
  const cells = [];
  for (let r = 0; r < rows; r++) {
    for (let k = 0; k < columns; k++) {
      const n = r * columns + k;
      if (done[n]) continue;
      const free = (m) => !done[m] && root[m] === root[n];
      let w = 1, ht = 1;
      while (k + w < columns && free(n + w)) w++;
      grow: for (; r + ht < rows; ht++) {
        for (let q = 0; q < w; q++) if (!free(n + ht * columns + q)) break grow;
      }
      for (let y = 0; y < ht; y++) done.fill(1, n + y * columns, n + y * columns + w);
      cells.push({ row: r, column: k, rowSpan: ht, columnSpan: w });
    }
  }
  return cells;
}

/** A bullet or check box: it belongs to the words after it, however far. */
const MARK = /^[•◦▪▫‣●○■□☐☑☒➢➤❖∙\u20de\uf0a7\uf0b7\uf0d8]$/;

/**
 * The runs of a line as `[x0, x1]`, ended by a gap of 0.7 x the size.
 * Letter-spaced text ("T O T A L", "科 目") is one run.
 */
function textRuns(line) {
  const ink = line.filter((c) => !c.space).sort((a, b) => a.x0 - b.x0);
  if (!ink.length) return [];
  const boxes = ink.map((c, i) => {
    const next = ink[i + 1];
    const marks = MARK.test(c.c) && next && /[\p{L}\p{N}]/u.test(next.c) && next.x0 - c.x1 < 4 * c.size;
    return [c.x0, marks ? Math.max(c.x1, next.x0) : c.x1];
  });
  return merge(boxes, /^(\p{L} )+\p{L}$/u.test(plain(line)) ? Infinity : 0.7 * median(ink.map((c) => c.size)));
}

/**
 * Cells merged only because a separator is missing from their row, as in
 * striped tables, split at each column line that text stands on both sides
 * of and none runs across.
 */
function splitMerged(cells, xs, ys, chars) {
  const inCell = held(cells, xs, ys, chars);
  return cells.flatMap((cell, n) => {
    const { row, column, rowSpan, columnSpan } = cell;
    if (columnSpan < 2 || !inCell[n].every((c) => c.flat)) return [cell];
    let first = Infinity, last = -Infinity;
    const across = [];
    for (const line of cellLines(inCell[n])) {
      for (const [a, b] of textRuns(line)) {
        first = Math.min(first, (a + b) / 2);
        last = Math.max(last, (a + b) / 2);
        // A point of overhang is not a run across the line.
        if (b - a > 2) across.push([a + 1, b - 1]);
      }
    }
    const spans = merge(across.sort((a, b) => a[0] - b[0]), 0);
    const cuts = [column];
    for (let k = column + 1, s = 0; k < column + columnSpan; k++) {
      while (s < spans.length && spans[s][1] <= xs[k]) s++;
      if (first < xs[k] && last >= xs[k] && !(s < spans.length && spans[s][0] < xs[k])) cuts.push(k);
    }
    return cuts.map((k, i) => ({ row, column: k, rowSpan, columnSpan: (cuts[i + 1] ?? column + columnSpan) - k }));
  });
}

/**
 * Rows ruled only between their columns, as in statements, split into one
 * row per line: `{ cells, ys }`. A row is split when it has 4 lines or more
 * and text in 3 columns or more, 4 lines in 5 have text in the first column
 * and in 2 of 3 of those columns, and 4 in 5 of the pieces after the first
 * column are figures. So wrapped text side by side stays one row.
 */
function splitRows(cells, xs, ys, chars) {
  const inCell = held(cells, xs, ys, chars);
  const inRow = Array.from({ length: ys.length - 1 }, () => []);
  const tall = new Uint8Array(ys.length - 1);
  cells.forEach((c, n) => {
    inRow[c.row].push(n);
    if (c.rowSpan > 1) tall.fill(1, c.row, c.row + c.rowSpan);
  });
  // The edges of each row's lines, where it is to be split.
  const cuts = inRow.map((row, r) => {
    const filled = row.filter((n) => inCell[n].some((c) => !c.space));
    if (tall[r] || filled.length < 3 || cells[filled[0]].column > 0) return undefined;
    const all = filled.flatMap((n) => inCell[n]);
    const lines = baselines(all);
    if (lines.length < 4 || !all.every((c) => c.flat)) return undefined;
    let full = 0, pieces = 0, figures = 0;
    for (const line of lines) {
      const parts = new Map();
      for (const c of line.chars) parts.set(c.cell, (parts.get(c.cell) ?? "") + c.c);
      if (parts.has(filled[0]) && parts.size >= (2 / 3) * filled.length) full++;
      for (const [n, text] of parts) {
        if (n === filled[0]) continue;
        pieces++;
        if (/\d|^[-–—]+$/.test(text)) figures++;
      }
    }
    if (full < 0.8 * lines.length || figures < 0.8 * pieces) return undefined;
    return rowEdges(lines.map((l) => [l]), ys[r], ys[r + 1]);
  });
  const count = cuts.reduce((n, c) => n + (c ? c.length - 1 : 1), 0);
  if (count * (xs.length - 1) > MAX_CELLS) return { cells, ys };
  const edges = [ys[0]], start = [0];
  for (let r = 0; r + 1 < ys.length; r++) {
    for (const y of cuts[r]?.slice(1) ?? [ys[r + 1]]) edges.push(y);
    start.push(edges.length - 1);
  }
  const out = [];
  inRow.forEach((row, r) => {
    for (let at = start[r]; at < (cuts[r] ? start[r + 1] : start[r] + 1); at++) {
      for (const n of row) {
        const c = cells[n];
        out.push({ ...c, row: at, rowSpan: cuts[r] ? 1 : start[r + c.rowSpan] - start[r] });
      }
    }
  });
  return { cells: out, ys: edges };
}

/**
 * Positions without the slivers: an empty strip under 8 points wide (double
 * lines, cell spacing), and a line no cell ends at.
 */
function trim(edges, chars, coordinate, separates) {
  const used = new Uint8Array(edges.length);
  for (const c of chars) {
    const i = lowerBound(edges, c[coordinate], (e) => e) - 1;
    if (!c.space && i >= 0) used[i] = 1;
  }
  const out = [edges[0]];
  for (let i = 1; i < edges.length; i++) {
    const last = i === edges.length - 1;
    if (!last && !separates[i]) continue;
    if (!used[i - 1] && edges[i] - edges[i - 1] < 8) {
      if (last && out.length > 1) out[out.length - 1] = edges[i];
      continue;
    }
    out.push(edges[i]);
  }
  return out;
}

/** The table a group of crossing lines makes, or undefined. */
function gridTable(group, sorted, pageArea, budget) {
  let xs = positions(group.v, group.h), ys = positions(group.h, group.v);
  const size = (xs.length - 1) * (ys.length - 1);
  if (xs.length < 3 || ys.length < 3 || size > MAX_CELLS || size > budget.cells) return undefined;
  budget.cells -= size;
  const chars = inside(sorted, xs[0], ys[0], xs[xs.length - 1], ys[ys.length - 1]);
  if (!chars.length) return undefined;
  // Drop the lines that separate nothing, then the slivers.
  const vs = byPosition(group.v), hs = byPosition(group.h);
  const separates = (edges, across, byAt) => edges.map((at) => across.some((p, i) => i + 1 < across.length && covers(byAt, at, (p + across[i + 1]) / 2)));
  const sx = separates(xs, ys, vs), sy = separates(ys, xs, hs);
  const tx = trim(xs, chars, "x", sx);
  const ty = trim(ys, chars, "y", sy);
  xs = tx;
  ys = ty;
  if (xs.length < 3 || ys.length < 3) return undefined;
  const cells = lattice(xs, ys, group.v, group.h);
  // Judged as drawn: splitting must not make a drawing over text pass.
  if (!plausible(build("grid", xs, ys, cells, chars), xs, ys, pageArea)) return undefined;
  const split = splitRows(splitMerged(cells, xs, ys, chars), xs, ys, chars);
  return build("grid", xs, split.ys, split.cells, chars);
}

/** Whether a grid reads as a table, not a chart, a drawing or the page's layout. */
function plausible({ table, lines, chars }, xs, ys, pageArea) {
  const filled = table.cells.filter((c) => c.text);
  if (filled.length < 2) return false;
  // Mostly empty: a chart's grid lines, graph paper.
  if (table.cells.length >= 12 && filled.length < 0.2 * table.cells.length) return false;
  // Whole rows and columns without text: a drawing, a floor plan, a chart
  // with labels here and there. Blank forms keep a header in every column.
  const emptyRows = table.rows.filter((r) => !r.some(Boolean)).length;
  let emptyColumns = 0;
  for (let k = 0; k < table.columnCount; k++) {
    if (table.rows.every((r) => !r[k])) emptyColumns++;
  }
  if (emptyRows > 0.4 * table.rows.length && emptyColumns > 0.4 * table.columnCount) return false;
  // Words cut by the lines: a drawing over running text.
  let cut = 0;
  for (let i = 1; i < chars.length; i++) {
    const a = chars[i - 1], b = chars[i];
    if (a.line === b.line && b.i === a.i + 1 && !a.space && !b.space && a.cell !== b.cell) cut++;
  }
  if (cut > Math.max(2, 0.25 * filled.length)) return false;
  // The page's layout (a frame with a header or a sidebar): a large grid
  // with few cells, one of which holds most of the text in many lines.
  const area = (xs[xs.length - 1] - xs[0]) * (ys[ys.length - 1] - ys[0]);
  if (area > 0.45 * pageArea && (table.columnCount <= 2 || table.rows.length <= 2) && table.cells.length <= 9) {
    const total = filled.reduce((n, c) => n + c.text.length, 0);
    if (table.cells.some((c, i) => lines[i].length > 20 && c.text.length > 0.6 * total)) return false;
  }
  return true;
}

// ---- Columns from whitespace ----

/** Characters grouped into visual rows by baseline, top to bottom. */
function baselines(chars) {
  const list = chars.filter((c) => !c.space && c.flat).sort((a, b) => a.base - b.base);
  const rows = [];
  let row;
  for (const c of list) {
    if (row && c.base - row.base <= 0.5 * Math.max(c.size, row.size)) {
      row.chars.push(c);
      if (c.size > row.size) {
        row.size = c.size;
        row.base = c.base;
      }
    } else {
      rows.push((row = { base: c.base, size: c.size, chars: [c] }));
    }
  }
  for (const r of rows) r.chars.sort((a, b) => a.x0 - b.x0);
  return rows;
}

/** Merged `[x0, x1]` intervals of characters or intervals sorted by start, bridging gaps under `gap`. */
function merge(sorted, gap) {
  const out = [];
  for (const c of sorted) {
    const x0 = c.x0 ?? c[0], x1 = c.x1 ?? c[1];
    const last = out[out.length - 1];
    if (last && x0 - last[1] < gap) last[1] = Math.max(last[1], x1);
    else out.push([x0, x1]);
  }
  return out;
}

/** Column positions: the outer edges and the middle of each gutter between `spans`. */
const columnEdges = (spans, x0, x1) => [x0, ...spans.slice(1).map((s, i) => (spans[i][1] + s[0]) / 2), x1];

/**
 * The cells of rows of text in columns `xs`: a run of text across a column
 * boundary makes a merged cell.
 */
function gutterCells(groups, xs, gap) {
  const columns = xs.length - 1;
  const at = (v) => Math.min(Math.max(lowerBound(xs, v, (e) => e) - 1, 0), columns - 1);
  const cells = [];
  groups.forEach((group, row) => {
    const spans = [];
    for (const r of group) {
      for (const [a, b] of merge(r.chars, gap)) {
        const from = at(a + 0.5), to = at(b - 0.5);
        if (to > from) spans.push([from, to]);
      }
    }
    spans.sort((a, b) => a[0] - b[0]);
    let s = 0;
    for (let k = 0; k < columns; ) {
      let end = k;
      for (; s < spans.length && spans[s][0] <= end; s++) end = Math.max(end, spans[s][1]);
      cells.push({ row, column: k, rowSpan: 1, columnSpan: end - k + 1 });
      k = end + 1;
    }
  });
  return cells;
}

/** Row positions from the baselines of each group of rows. */
function rowEdges(groups, top, bottom, rules) {
  const ys = [top];
  for (let i = 1; i < groups.length; i++) {
    const above = groups[i - 1][groups[i - 1].length - 1], below = groups[i][0];
    const rule = rules?.find((r) => r.at > above.base - 0.2 * above.size && r.at < below.base - 0.2 * below.size);
    ys.push(rule ? rule.at : (above.base + below.base) / 2 - 0.25 * below.size);
  }
  ys.push(bottom);
  return ys;
}

/** Words in a line; Chinese and Japanese have no spaces, so two characters are one. */
const wordCount = (text) => text.split(" ").length + (text.match(/[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}]/gu)?.length ?? 0) / 2;

/**
 * Whether the columns read as running text, lines that fill their column:
 * two such columns, or one of 10 lines or more beside one other.
 */
function prose(table, lines, xs) {
  let columns = 0, total = 0, count = 0;
  for (let k = 0; k < table.columnCount; k++) {
    let cells = 0, full = 0;
    table.cells.forEach((c, i) => {
      if (c.column !== k || c.columnSpan > 1 || !c.text) return;
      for (const line of lines[i]) {
        const ink = line.filter((ch) => !ch.space);
        if (!ink.length) continue;
        const text = plain(line);
        cells++;
        total += text.length;
        count++;
        if (ink[ink.length - 1].x1 - ink[0].x0 >= 0.8 * (xs[k + 1] - xs[k]) && wordCount(text) >= 4) full++;
      }
    });
    if (cells < 3 || full < 0.5 * cells) continue;
    columns++;
    if (cells >= 10 && table.columnCount === 2) return true;
  }
  return columns >= 2 || total > 60 * count;
}

/** Whether enough rows have two or more cells with text. */
const tabular = (table, share) => table.rows.filter((r) => r.filter(Boolean).length >= 2).length >= share * table.rows.length;

const bulleted = (table) => table.rows.every((r) => !r[0] || BULLET.test(r[0]));

// ---- Horizontal rules only (booktabs) ----

/** Whether `rule` sits just under a line of text of its own width. */
function underline(rule, sorted) {
  let x0 = Infinity, x1 = -Infinity;
  const first = lowerBound(sorted, rule.at - 30, (c) => c.y);
  for (let i = first; i < first + 5000 && i < sorted.length && sorted[i].y <= rule.at; i++) {
    const c = sorted[i];
    const below = rule.at - c.base;
    if (!c.space && c.x >= rule.from - 2 && c.x <= rule.to + 2 && below >= -0.5 && below <= 0.22 * c.size) {
      x0 = Math.min(x0, c.x0);
      x1 = Math.max(x1, c.x1);
    }
  }
  return Math.abs(x0 - rule.from) <= 2.5 && Math.abs(x1 - rule.to) <= 2.5;
}

/** Sets of rules with the same left and right ends, each top to bottom. */
function ruleSets(rules) {
  const near = (list, key) => {
    list.sort((a, b) => a[key] - b[key]);
    const out = [];
    let set;
    for (const r of list) {
      if (set && r[key] - set[0][key] <= 3) set.push(r);
      else out.push((set = [r]));
    }
    return out;
  };
  return near(rules.filter((r) => r.to - r.from >= 60), "from")
    .flatMap((set) => near(set, "to"))
    .filter((set) => set.length >= 3)
    .map((set) => set.sort((a, b) => a.at - b.at));
}

/** A set of rules cut where the text between two is prose, or a wide empty gap. */
function cutRules(set, sorted) {
  const from = Math.min(...set.map((r) => r.from)), to = Math.max(...set.map((r) => r.to));
  const out = [];
  let part = [set[0]];
  for (let i = 1; i < set.length; i++) {
    const chars = inside(sorted, from - 2, set[i - 1].at, to + 2, set[i].at);
    const rows = baselines(chars);
    const gap = rows.length
      ? rows.some((r) => merge(r.chars, 0.9 * r.size).some(([a, b]) => b - a > 0.85 * (to - from)))
      : set[i].at - set[i - 1].at > 30;
    if (gap) {
      out.push(part);
      part = [];
    }
    part.push(set[i]);
  }
  out.push(part);
  return out.filter((p) => p.length >= 3);
}

/** Whether a row of text has something in every column. */
function fills(row, xs) {
  let k = 1;
  for (const c of row.chars) {
    if (c.x >= xs[k - 1] && c.x < xs[k]) k++;
  }
  return k === xs.length;
}

function ruledTable(rules, sorted) {
  const from = Math.min(...rules.map((r) => r.from)), to = Math.max(...rules.map((r) => r.to));
  const top = rules[0].at, bottom = rules[rules.length - 1].at;
  const chars = inside(sorted, from - 2, top, to + 2, bottom);
  const rows = baselines(chars);
  if (rows.length < 2) return undefined;
  for (const r of rows) r.band = lowerBound(rules, r.base - 0.2 * r.size, (l) => l.at) - 1;
  const size = median(rows.map((r) => r.size));
  // The header may span columns, so the gutters come from the body.
  let body = rows.filter((r) => r.band >= 1);
  if (body.length < 2) body = rows;
  const spans = merge(body.flatMap((r) => r.chars).sort((a, b) => a.x0 - b.x0), 0.7 * size);
  if (spans.length < 2 || spans.length > MAX_COLUMNS) return undefined;
  let x0 = from, x1 = to;
  for (const c of chars) {
    x0 = Math.min(x0, c.x0);
    x1 = Math.max(x1, c.x1);
  }
  const xs = columnEdges(spans, x0, x1);
  // A line with an empty first column continues the row above. With rules
  // under most rows, so does any line that leaves some column empty.
  const separate = rules.length >= 4 && rules.length - 1 >= 0.6 * rows.length;
  const groups = [];
  for (const r of rows) {
    const group = groups[groups.length - 1];
    const last = group?.[group.length - 1];
    const continued = (separate && !fills(r, xs)) || (r.chars[0].x > xs[1] && r.base - last?.base <= 1.5 * r.size);
    if (last && last.band === r.band && continued) group.push(r);
    else groups.push([r]);
  }
  if (groups.length < 2 || groups.length * (xs.length - 1) > MAX_CELLS) return undefined;
  const found = build("rows", xs, rowEdges(groups, top, bottom, rules), gutterCells(groups, xs, 0.7 * size), chars);
  const { table, lines } = found;
  return tabular(table, 0.6) && !bulleted(table) && !prose(table, lines, xs) ? found : undefined;
}

// ---- No rules ----

/**
 * Whether the cells of each column line up, left, right or centred, and the
 * columns are set in one size: labels scattered over a drawing or a map,
 * and a large title beside a list, are not.
 */
function aligned(table, lines, size) {
  const sizes = [];
  for (let k = 0; k < table.columnCount; k++) {
    const inks = [];
    table.cells.forEach((c, i) => {
      if (c.column !== k || c.columnSpan > 1) return;
      for (const line of lines[i]) {
        const ink = line.filter((ch) => !ch.space);
        if (ink.length) inks.push(ink);
      }
    });
    if (!inks.length) continue;
    sizes.push(median(inks.map((ink) => ink[0].size)));
    const lined = (edge) => {
      const all = inks.map(edge);
      const mid = median(all);
      return all.filter((v) => Math.abs(v - mid) <= size).length >= 0.7 * all.length;
    };
    const left = (ink) => ink[0].x0, right = (ink) => ink[ink.length - 1].x1;
    if (!lined(left) && !lined(right) && !lined((ink) => (left(ink) + right(ink)) / 2)) return false;
  }
  return Math.max(...sizes) <= 1.3 * Math.min(...sizes);
}

/** Whether a run of rows reads as a table without any lines. */
function borderlessTable(run, spans) {
  const chars = run.flatMap((r) => r.chars);
  const size = median(run.map((r) => r.size));
  const xs = columnEdges(spans, spans[0][0], spans[spans.length - 1][1]);
  const groups = [];
  for (const r of run) {
    if (groups.length && r.parts.length < 2) groups[groups.length - 1].push(r);
    else groups.push([r]);
  }
  if (groups.length < 3 || groups.length * (xs.length - 1) > MAX_CELLS) return undefined;
  if (chars.every((c) => c.mono)) return undefined;
  const bottom = run[run.length - 1];
  const ys = rowEdges(groups, run[0].base - run[0].size, bottom.base + 0.3 * bottom.size);
  // The rows carry no spaces, so add them back.
  const found = build("none", xs, ys, gutterCells(groups, xs, size), chars.concat(run.flatMap((r) => r.spaces)));
  const { table, lines } = found;
  const texts = table.cells.map((c) => c.text).filter(Boolean);
  if (median(texts.map((t) => t.length)) > 30) return undefined;
  if (table.columnCount === 2 && texts.filter((t) => t.length > 40).length > 0.1 * texts.length) return undefined;
  if (!tabular(table, 0.7) || bulleted(table) || prose(table, lines, xs) || !aligned(table, lines, size)) return undefined;
  // A table of contents: dot leaders, or titles and rising page numbers.
  if (table.rows.filter((r) => /\.{4}|(\. ){3}/.test(r.join(" "))).length >= 0.5 * table.rows.length) return undefined;
  const last = table.rows.map((r) => r[r.length - 1]).filter(Boolean);
  if (table.columnCount === 2 && last.every((t, i) => /^\d{1,4}$/.test(t) && (!i || Number(t) >= Number(last[i - 1])))) return undefined;
  return found;
}

function borderlessTables(sorted) {
  const free = sorted.filter((c) => !c.used);
  const rows = baselines(free);
  const spaces = free.filter((c) => c.space && c.flat).sort((a, b) => a.base - b.base);
  for (const r of rows) {
    r.parts = merge(r.chars, r.size);
    r.spaces = [];
    for (let i = lowerBound(spaces, r.base - 0.3 * r.size, (c) => c.base); i < spaces.length && spaces[i].base <= r.base + 0.3 * r.size; i++) r.spaces.push(spaces[i]);
  }
  const out = [];
  for (let i = 0, j; i < rows.length; i = j) {
    j = i + 1;
    let spans = rows[i].parts;
    if (spans.length < 2 || spans.length > MAX_COLUMNS) continue;
    const run = [rows[i]];
    for (; j < rows.length; j++) {
      const r = rows[j], above = run[run.length - 1];
      if (r.base - above.base > 2.5 * r.size || r.parts.length > MAX_COLUMNS) break;
      const merged = merge(spans.concat(r.parts).sort((a, b) => a[0] - b[0]), r.size);
      if (merged.length < 2 || merged.length > MAX_COLUMNS) break;
      // One piece of text goes on a row only under a later column, close by.
      if (r.parts.length < 2 && !(merged.length === spans.length && r.parts[0][0] > spans[0][1] && r.base - above.base <= 1.5 * r.size)) break;
      if (merged.length < spans.length && run.length >= 3) break;
      spans = merged;
      run.push(r);
    }
    const found = run.length >= 3 ? borderlessTable(run, spans) : undefined;
    if (found) out.push(found);
  }
  return out;
}

// ---- The page ----

const contains = (a, b) => b[0] >= a[0] - 2 && b[1] >= a[1] - 2 && b[2] <= a[2] + 2 && b[3] <= a[3] + 2;

/**
 * The tables of a page: `text` is its `textPage` result with `chars: true`,
 * `svg` its `renderPageSvg` without annotations (or ""). Returns
 * `{ tables, chars }`, each table as `{ table, lines, chars }` with the
 * characters of every cell's lines, and `chars` every character of the page,
 * those inside a table marked `used` with that entry of `tables`.
 */
export function findTables(text, svg, borderless) {
  const chars = pageChars(text);
  const sorted = chars.slice().sort((a, b) => a.y - b.y);
  const { h, v } = svgLines(svg);
  const tables = [];
  const take = (found) => {
    for (const c of found.chars) c.used = found;
    tables.push(found);
  };

  const budget = { cells: MAX_PAGE_CELLS };
  const groups = components(h, v).filter((g) => g.v.length && g.h.length + g.v.length >= 3);
  const grids = [];
  for (const group of groups.slice(0, MAX_GRIDS)) {
    const found = gridTable(group, sorted, text.width * text.height, budget);
    if (found) grids.push({ ...found, group });
  }
  // Text goes in one table: of two grids holding the same, the one with more
  // cells stays and the other is left out.
  grids.sort((a, b) => b.table.cells.length - a.table.cells.length);
  const taken = new Set();
  for (const g of grids) {
    if (g.chars.some((c) => !c.space && c.used)) continue;
    take(g);
    for (const l of g.group.h) taken.add(l);
  }

  const rules = h.filter((l) => !taken.has(l) && !underline(l, sorted));
  let parts = 0;
  for (const set of ruleSets(rules).slice(0, MAX_GRIDS)) {
    for (const part of cutRules(set, sorted)) {
      if (parts++ >= MAX_GRIDS) break;
      const found = ruledTable(part, sorted);
      if (found && !tables.some((t) => contains(t.table.bbox, found.table.bbox) || contains(found.table.bbox, t.table.bbox))) take(found);
    }
  }

  if (borderless) for (const found of borderlessTables(sorted)) take(found);

  tables.sort((a, b) => (Math.abs(a.table.bbox[1] - b.table.bbox[1]) > 5 ? a.table.bbox[1] - b.table.bbox[1] : a.table.bbox[0] - b.table.bbox[0]));
  return { tables, chars };
}
