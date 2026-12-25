// Node tests for `pageTables` and `pageMarkdown`, run against the built package.
import { test } from "node:test";
import assert from "node:assert/strict";
import { Pdf, Drawing, QuireError } from "../pkg/node.js";

/** A one-page Pdf with what `draw` draws on it. */
function page(draw, { width = 400, height = 500 } = {}) {
  const pdf = Pdf.create();
  pdf.insertBlankPage(1, { width, height });
  const d = new Drawing();
  draw(d);
  pdf.draw(0, d);
  return pdf;
}

const say = (d, x, y, s, size = 10, font = "Helvetica") => d.text(x, y, s, { size, font });
const line = (d, x0, y0, x1, y1) => d.moveTo(x0, y0).lineTo(x1, y1).stroke();
const XS = [40, 140, 240, 340];
const YS = [100, 120, 140, 160];
const NAMES = [["Name", "Qty", "Price"], ["Apple", "2", "0.50"], ["Pear", "3", "0.75"]];

/** `rows` of words, one per grid square. */
function words(d, rows = NAMES, xs = XS, ys = YS) {
  rows.forEach((row, r) => row.forEach((s, c) => { if (s) say(d, xs[c] + 5, ys[r] + 14, s); }));
}
/** The whole grid of lines. */
function grid(d, xs = XS, ys = YS) {
  for (const y of ys) line(d, xs[0], y, xs[xs.length - 1], y);
  for (const x of xs) line(d, x, ys[0], x, ys[ys.length - 1]);
}
const rowsOf = (pdf, opts) => pdf.pageTables(0, opts).map((t) => t.rows);

test("a ruled 3×3 table: shape, boxes, cells and rows", () => {
  using pdf = page((d) => { grid(d); words(d); });
  const [t, ...more] = pdf.pageTables(0);
  assert.equal(more.length, 0);
  assert.deepEqual(t.rows, NAMES);
  assert.equal(t.borders, "grid");
  assert.equal(t.columnCount, 3);
  assert.deepEqual(t.bbox, [40, 100, 340, 160]);
  assert.equal(t.cells.length, 9);
  assert.deepEqual(t.cells[4], { row: 1, column: 1, rowSpan: 1, columnSpan: 1, bbox: [140, 120, 240, 140], text: "2" });
});

test("a box drawn around each cell, with a little space between", () => {
  using pdf = page((d) => {
    for (let r = 0; r < 3; r++) for (let c = 0; c < 3; c++) d.rect(XS[c] + 1, YS[r] + 1, 98, 18).stroke();
    words(d);
  });
  assert.deepEqual(rowsOf(pdf), [NAMES]);
});

test("borders drawn as thin filled rectangles, and dashed lines", () => {
  using filled = page((d) => {
    for (const y of YS) d.rect(40, y, 300.8, 0.8).fill();
    for (const x of XS) d.rect(x, 100, 0.8, 60.8).fill();
    words(d);
  });
  assert.deepEqual(rowsOf(filled), [NAMES]);
  using dashed = page((d) => { d.dash([2, 2]); grid(d); words(d); });
  assert.deepEqual(rowsOf(dashed), [NAMES]);
});

test("shaded cells without lines; white and invisible lines don't count", () => {
  using shaded = page((d) => {
    d.fillColor(0.8);
    for (let c = 0; c < 3; c++) d.rect(XS[c], 100, 99, 19).fill();
    d.fillColor(0.93);
    for (let r = 1; r < 3; r++) for (let c = 0; c < 3; c++) d.rect(XS[c], YS[r], 99, 19).fill();
    d.fillColor(0);
    words(d);
  });
  assert.deepEqual(rowsOf(shaded), [NAMES]);
  using white = page((d) => { d.strokeColor(1); grid(d); words(d); });
  assert.deepEqual(rowsOf(white), []);
  using hidden = page((d) => { d.opacity(1, 0); grid(d); words(d); });
  assert.deepEqual(rowsOf(hidden), []);
  using clipped = page((d) => { d.save().rect(0, 300, 400, 200).clip(); grid(d); d.restore(); words(d); });
  assert.deepEqual(rowsOf(clipped), []);
});

test("shading inset inside a bordered cell adds no lines", () => {
  using pdf = page((d) => {
    d.fillColor(0.85);
    for (let c = 0; c < 3; c++) d.rect(XS[c] + 5, 103, 90, 14).fill();
    d.fillColor(0);
    grid(d);
    words(d);
  });
  assert.deepEqual(rowsOf(pdf), [NAMES]);
});

test("a drawing with a few labels is not a table", () => {
  using pdf = page((d) => {
    const xs = [40, 90, 140, 190, 240, 290, 340];
    const ys = [100, 130, 160, 190, 220, 250];
    grid(d, xs, ys);
    say(d, 45, 115, "A");
    say(d, 195, 205, "B");
  });
  assert.deepEqual(pdf.pageTables(0), []);
});

test("merged cells across rows and columns", () => {
  using pdf = page((d) => {
    // "Fruit" spans two columns, "All" spans two rows.
    for (const y of [100, 160]) line(d, 40, y, 340, y);
    line(d, 40, 120, 340, 120);
    line(d, 140, 140, 340, 140);
    for (const x of [40, 340]) line(d, x, 100, x, 160);
    line(d, 140, 100, 140, 160);
    line(d, 240, 120, 240, 160);
    say(d, 45, 114, "Kind");
    say(d, 145, 114, "Fruit");
    say(d, 45, 134, "All");
    say(d, 145, 134, "Apple");
    say(d, 245, 134, "2");
    say(d, 145, 154, "Pear");
    say(d, 245, 154, "3");
  });
  const [t] = pdf.pageTables(0);
  assert.deepEqual(t.rows, [["Kind", "Fruit", ""], ["All", "Apple", "2"], ["", "Pear", "3"]]);
  const at = (row, column) => t.cells.find((c) => c.row === row && c.column === column);
  assert.equal(at(0, 1).columnSpan, 2);
  assert.equal(at(1, 0).rowSpan, 2);
  assert.equal(at(2, 0), undefined);
  assert.deepEqual(at(1, 0).bbox, [40, 120, 140, 160]);
});

test("cells that make no rectangle are cut into rectangles, keeping all text", () => {
  using pdf = page((d) => {
    d.rect(40, 100, 300, 60).stroke();
    // One inner corner leaves an L-shaped region.
    line(d, 140, 100, 140, 140);
    line(d, 140, 140, 340, 140);
    say(d, 45, 114, "one");
    say(d, 145, 114, "two");
    say(d, 145, 154, "three");
  });
  const [t] = pdf.pageTables(0);
  assert.deepEqual(t.rows.flat().filter(Boolean).sort(), ["one", "three", "two"]);
  assert.equal(t.cells.reduce((n, c) => n + c.rowSpan * c.columnSpan, 0), t.rows.length * t.columnCount);
});

test("open sides keep the outer columns", () => {
  using pdf = page((d) => {
    for (const y of YS) line(d, 40, y, 340, y);
    for (const x of [140, 240]) line(d, x, 100, x, 160);
    words(d);
  });
  assert.deepEqual(rowsOf(pdf), [NAMES]);
});

test("double borders make no empty rows or columns", () => {
  using pdf = page((d) => {
    grid(d);
    d.rect(36, 96, 308, 68).stroke();
    words(d);
  });
  assert.deepEqual(rowsOf(pdf), [NAMES]);
});

test("multi-line cells join with newlines", () => {
  const ys = [100, 134, 168];
  using pdf = page((d) => {
    grid(d, XS, ys);
    words(d, [["a", "b", "c"], ["d", "e", "f"]], XS, ys);
    say(d, 145, 127, "second   line");
  });
  assert.equal(pdf.pageTables(0)[0].rows[0][1], "b\nsecond line");
  assert.match(pdf.pageMarkdown(0), /\| b<br>second line \|/);
});

test("booktabs: rules only, a spanning header, a wrapped row", () => {
  using pdf = page((d) => {
    for (const y of [100, 134, 200]) line(d, 40, y, 340, y);
    say(d, 180, 114, "Cost in two different years");
    say(d, 45, 129, "Item");
    say(d, 180, 129, "2024");
    say(d, 280, 129, "2025");
    for (const [i, row] of [["Apple", "2", "3"], ["Pear", "4", "5"]].entries()) {
      say(d, 45, 150 + 14 * i, row[0]);
      say(d, 180, 150 + 14 * i, row[1]);
      say(d, 280, 150 + 14 * i, row[2]);
    }
    say(d, 45, 178, "Quince");
    say(d, 180, 178, "6");
    say(d, 280, 178, "7");
    say(d, 180, 189, "(estimated)");
  });
  const [t] = pdf.pageTables(0);
  assert.equal(t.borders, "rows");
  assert.deepEqual(t.rows, [
    ["", "Cost in two different years", ""],
    ["Item", "2024", "2025"],
    ["Apple", "2", "3"],
    ["Pear", "4", "5"],
    ["Quince", "6\n(estimated)", "7"],
  ]);
  assert.equal(t.cells.find((c) => c.row === 0 && c.column === 1).columnSpan, 2);
  assert.deepEqual(t.bbox, [40, 100, 340, 200]);
});

test("a rule under every row makes one row per rule", () => {
  using pdf = page((d) => {
    const ys = [100, 120, 154, 174];
    for (const y of ys) line(d, 40, y, 340, y);
    words(d, NAMES.slice(0, 2), XS, ys);
    say(d, 45, 165, "Pear"); say(d, 145, 165, "3"); say(d, 245, 165, "0.75");
    say(d, 45, 148, "(ripe)");
  });
  assert.deepEqual(rowsOf(pdf), [[NAMES[0], ["Apple\n(ripe)", "2", "0.50"], NAMES[2]]]);
});

test("two tables on a page come top to bottom", () => {
  using pdf = page((d) => {
    const low = [300, 320, 340, 360];
    grid(d, XS, low);
    words(d, NAMES, XS, low);
    grid(d);
    words(d, [["x", "y", "z"], ["1", "2", "3"], ["4", "5", "6"]]);
    say(d, 40, 230, "Between the two.");
  });
  const tables = pdf.pageTables(0);
  assert.deepEqual(tables.map((t) => t.rows[0][0]), ["x", "Name"]);
  assert.match(pdf.pageMarkdown(0), /^\| x [\s\S]*\n\nBetween the two\.\n\n\| Name /);
});

test("a rotated page with an offset CropBox", () => {
  for (const degrees of [90, 180, 270]) {
    using pdf = Pdf.create();
    pdf.insertBlankPage(1, { width: 500, height: 600 });
    pdf.setPageBox([1], "crop", [30, 40, 480, 560]);
    pdf.rotate([1], degrees);
    const d = new Drawing();
    grid(d);
    words(d);
    say(d, 40, 200, "See the site");
    pdf.draw(0, d);
    assert.deepEqual(rowsOf(pdf), [NAMES], `rotate ${degrees}`);
    assert.deepEqual(pdf.pageTables(0)[0].bbox, [40, 100, 340, 160]);
    // The link's rectangle is in user space; find it from the displayed one.
    const [x0, y0, x1, y1] = [30, 40, 480, 560];
    const user = (X, Y) => (degrees === 90 ? [x0 + Y, y0 + X] : degrees === 180 ? [x1 - X, y0 + Y] : [x1 - Y, y1 - X]);
    const [ax, ay] = user(38, 188), [bx, by] = user(110, 204);
    pdf.addLink(0, { rect: [Math.min(ax, bx), Math.min(ay, by), Math.max(ax, bx), Math.max(ay, by)], uri: "https://example.com/" });
    assert.match(pdf.pageMarkdown(0), /\n\n\[See the site\]\(https:\/\/example\.com\/\)\n$/, `rotate ${degrees}`);
  }
});

test("borderless tables only when asked", () => {
  using pdf = page((d) => words(d));
  assert.deepEqual(pdf.pageTables(0), []);
  assert.deepEqual(pdf.pageTables(0, { borderless: false }), []);
  const [t] = pdf.pageTables(0, { borderless: true });
  assert.equal(t.borders, "none");
  assert.deepEqual(t.rows, NAMES);
  assert.match(pdf.pageMarkdown(0, { borderless: true }), /^\| Name \| Qty \| Price \|\n\| --- \|/);
  assert.doesNotMatch(pdf.pageMarkdown(0), /\|/);
});

const PROSE = [
  "The quick brown fox jumps over", "the lazy dog and runs into the", "forest where nobody will find it",
  "until the morning comes again to", "wake every animal from its sleep", "and the whole story starts anew.",
];

test("not tables: prose in columns, a frame, underlines, one box, a chart, lists", () => {
  const none = (draw, opts) => {
    using pdf = page(draw);
    assert.deepEqual(pdf.pageTables(0, opts), []);
  };
  // Two columns of prose, plain and between rules.
  const columns = (d) => PROSE.forEach((s, i) => { say(d, 30, 120 + 12 * i, s); say(d, 210, 120 + 12 * i, s); });
  none(columns, { borderless: true });
  none((d) => { columns(d); for (const y of [100, 200, 220]) line(d, 30, y, 370, y); });
  // A page frame with a header rule and a sidebar.
  none((d) => {
    d.rect(10, 10, 380, 480).stroke();
    line(d, 10, 60, 390, 60);
    line(d, 100, 60, 100, 490);
    say(d, 20, 40, "Report");
    say(d, 20, 80, "Contents");
    for (let i = 0; i < 30; i++) say(d, 110, 80 + 13 * i, "A line of the body of this page, much like any other.");
  });
  // An underlined paragraph.
  none((d) => PROSE.forEach((s, i) => { say(d, 40, 120 + 14 * i, s); line(d, 40, 121.5 + 14 * i, 190, 121.5 + 14 * i); }), { borderless: true });
  // Text in one box.
  none((d) => { d.rect(40, 100, 300, 100).stroke(); PROSE.forEach((s, i) => say(d, 50, 120 + 12 * i, s)); }, { borderless: true });
  // A chart: grid lines with labels outside them.
  none((d) => {
    for (let i = 0; i <= 5; i++) { line(d, 60, 100 + 30 * i, 360, 100 + 30 * i); say(d, 30, 103 + 30 * i, `${50 - 10 * i}`); }
    for (let i = 0; i <= 6; i++) { line(d, 60 + 50 * i, 100, 60 + 50 * i, 250); say(d, 55 + 50 * i, 265, `${i}`); }
  });
  // A bulleted list and a table of contents.
  none((d) => ["one", "two", "three", "four"].forEach((s, i) => { say(d, 40, 100 + 14 * i, "•"); say(d, 70, 100 + 14 * i, s); }), { borderless: true });
  none((d) => ["Start", "Middle", "More", "End"].forEach((s, i) => { say(d, 40, 100 + 14 * i, s); say(d, 300, 100 + 14 * i, `${3 + 4 * i}`); }), { borderless: true });
});

test("a page with no text, and lines with no text", () => {
  using blank = page(() => {});
  assert.deepEqual(blank.pageTables(0), []);
  assert.equal(blank.pageMarkdown(0), "");
  using lines = page((d) => grid(d));
  assert.deepEqual(lines.pageTables(0, { borderless: true }), []);
  assert.equal(lines.pageMarkdown(0), "");
});

test("invalid arguments", () => {
  using pdf = page((d) => words(d));
  const bad = (fn) => assert.throws(fn, (e) => e instanceof QuireError && e.code === "invalid-argument");
  for (const name of ["pageTables", "pageMarkdown"]) {
    bad(() => pdf[name](-1));
    bad(() => pdf[name](0.5));
    bad(() => pdf[name](1));
    bad(() => pdf[name](0, null));
    bad(() => pdf[name](0, { nope: 1 }));
    bad(() => pdf[name](0, { dedupe: 1 }));
    bad(() => pdf[name](0, { borderless: "yes" }));
  }
  bad(() => pdf.pageTables(0, { readingOrder: false }));
  bad(() => pdf.pageMarkdown(0, { tables: 0 }));
  bad(() => pdf.pageMarkdown(0, { chars: true }));
  pdf.free();
  for (const name of ["pageTables", "pageMarkdown"]) {
    assert.throws(() => pdf[name](0), (e) => e.code === "freed");
  }
});

const md = (draw, opts, size) => {
  using pdf = page(draw, size);
  return pdf.pageMarkdown(0, opts);
};

test("headings by size and bold lines, paragraphs and hyphens", () => {
  const out = md((d) => {
    say(d, 40, 50, "The title", 20);
    say(d, 40, 90, "A section", 14);
    say(d, 40, 130, "A bold heading", 10, "Helvetica-Bold");
    say(d, 40, 170, "This paragraph has a hy-");
    say(d, 40, 182, "phenated word and a self-");
    say(d, 40, 194, "Made up name, at www.example.com/one-");
    say(d, 40, 206, "way.");
    say(d, 40, 250, "Another paragraph.");
  });
  assert.equal(out, "# The title\n\n## A section\n\n### A bold heading\n\n"
    + "This paragraph has a hyphenated word and a self- Made up name, at www.example.com/one- way.\n\n"
    + "Another paragraph.\n");
});

test("a short line that had room for the next word ends its paragraph", () => {
  const out = md((d) => {
    say(d, 40, 100, "A line of text that runs to the right edge of its block,");
    say(d, 40, 112, "then goes on, and");
    say(d, 40, 124, "Ends Here");
    say(d, 40, 136, "Signed By Someone");
    say(d, 40, 170, "東京都千代田区");
  });
  assert.equal(out.split("\n\n").slice(0, 3).join("|"),
    "A line of text that runs to the right edge of its block, then goes on, and|Ends Here|Signed By Someone");
});

test("bold, italic, both and mono, merged across lines", () => {
  const out = md((d) => {
    let x = 40;
    for (const [s, font, width] of [
      ["Some ", "Helvetica", 27.8], ["bold", "Helvetica-Bold", 21.7], [" and ", "Helvetica", 22.3],
      ["italic", "Helvetica-Oblique", 24.5], [" and ", "Helvetica", 22.3], ["both", "Helvetica-BoldOblique", 21.7],
      [" and ", "Helvetica", 22.3], ["x = `1`", "Courier", 42], [" here ", "Helvetica", 25], ["then", "Helvetica-Bold", 22],
    ]) {
      say(d, x, 100, s, 10, font);
      x += width;
    }
    say(d, 40, 112, "more bold", 10, "Helvetica-Bold");
    say(d, 95, 112, "text.");
  });
  assert.equal(out, "Some **bold** and *italic* and ***both*** and `` x = `1` `` here **then more bold** text.\n");
});

test("bulleted, numbered and lettered lists, nested and wrapped", () => {
  const out = md((d) => {
    say(d, 40, 60, "Things to buy:");
    say(d, 40, 90, "• Fruit, which goes on and on and");
    say(d, 50, 102, "wraps to a second line");
    say(d, 55, 114, "- apples");
    say(d, 55, 126, "- pears");
    say(d, 40, 138, "• Bread");
    say(d, 40, 170, "1. first");
    say(d, 40, 182, "2) second");
    say(d, 55, 194, "a) lettered");
    say(d, 40, 230, "The year in which all of this happened was surely");
    say(d, 40, 242, "1. That is not an item.");
  });
  assert.equal(out, "Things to buy:\n\n"
    + "- Fruit, which goes on and on and wraps to a second line\n  - apples\n  - pears\n- Bread\n"
    + "1. first\n2) second\n   - a) lettered\n\n"
    + "The year in which all of this happened was surely 1. That is not an item.\n");
});

test("code keeps its lines and indentation; the fence outgrows backticks", () => {
  const out = md((d) => {
    say(d, 40, 60, "Run this:");
    say(d, 40, 100, "def f(x):", 10, "Courier");
    say(d, 64, 112, "return ```x```  # <b>", 10, "Courier");
    say(d, 40, 136, "f(1)", 10, "Courier");
  });
  assert.equal(out, "Run this:\n\n````\ndef f(x):\n    return ```x```  # <b>\n\nf(1)\n````\n");
});

test("web and mail links become Markdown links; other schemes stay text", () => {
  using pdf = page((d) => {
    say(d, 40, 100, "site");
    say(d, 40, 140, "mail");
    say(d, 40, 180, "script");
  });
  const rect = (y) => [38, 500 - y - 3, 80, 500 - y + 10];
  pdf.addLink(0, { rect: rect(100), uri: "https://example.com/a (b)?q=<x>&copy;" });
  pdf.addLink(0, { rect: rect(140), uri: "mailto:a@example.com" });
  pdf.addLink(0, { rect: rect(180), uri: "javascript:alert(1)" });
  assert.equal(pdf.pageMarkdown(0),
    "[site](https://example.com/a%20%28b%29?q=%3Cx%3E\\&copy;)\n\n[mail](mailto:a@example.com)\n\nscript\n");
});

test("text that Markdown would act on is escaped", () => {
  const out = (s) => md((d) => say(d, 20, 100, s)).trimEnd();
  assert.equal(out("<script>alert(1)</script> & &amp; a < b"), "\\<script>alert(1)\\</script> & \\&amp; a < b");
  assert.equal(out("[x](javascript:y) ![i](u) [1]"), "\\[x\\](javascript:y) ![i\\](u) [1]");
  assert.equal(out("a `b` *c* _d_ e_f 2 * 3 \\n | p"), "a \\`b\\` \\*c\\* \\_d\\_ e_f 2 * 3 \\\\n | p");
  assert.equal(out("# not a heading"), "\\# not a heading");
  assert.equal(out("> not a quote"), "\\> not a quote");
  assert.equal(out("--- no rule"), "\\--- no rule");
  assert.equal(out("+ 1"), "- 1");
  assert.equal(out("~~kept~~ <me@example.com>"), "\\~\\~kept\\~\\~ \\<me@example.com>");
  assert.equal(out("1984. A year"), "1984\\. A year");
});

test("table cells are escaped, and keep links and styles", () => {
  using pdf = page((d) => {
    grid(d);
    words(d, [["a|b", "<i>", "`"], ["site", "", "x](y"], ["", "", ""]]);
    say(d, 145, 134, "bold", 10, "Helvetica-Bold");
    say(d, 45, 154, "c|d", 10, "Courier");
  });
  pdf.addLink(0, { rect: [42, 365, 80, 378], uri: "https://example.com/" });
  assert.equal(pdf.pageMarkdown(0),
    "| a\\|b | \\<i> | \\` |\n| --- | --- | --- |\n| [site](https://example.com/) | **bold** | x\\](y |\n| c\\|d |  |  |\n");
});

test("tables: false leaves the text as paragraphs", () => {
  using pdf = page((d) => { grid(d); words(d); });
  const out = pdf.pageMarkdown(0, { tables: false });
  assert.doesNotMatch(out, /\|/);
  for (const word of NAMES.flat()) assert.ok(out.includes(word), word);
});

test("hostile drawings finish quickly", () => {
  const quick = (draw) => {
    using pdf = page(draw);
    const start = performance.now();
    pdf.pageTables(0, { borderless: true });
    pdf.pageMarkdown(0, { borderless: true });
    assert.ok(performance.now() - start < 4000, `${performance.now() - start} ms`);
  };
  // 100,000 separate lines.
  quick((d) => {
    say(d, 40, 100, "text");
    for (let i = 0; i < 100000; i++) d.moveTo((i % 100) * 4, Math.floor(i / 100) * 0.5).lineTo((i % 100) * 4 + 3, Math.floor(i / 100) * 0.5);
    d.stroke();
  });
  // Thousands of lines that all cross.
  quick((d) => {
    for (let i = 0; i < 40; i++) say(d, 10 + i * 9, 20 + i * 11, "t");
    for (let i = 0; i < 3000; i++) d.moveTo(0, i * 3).lineTo(9000, i * 3).moveTo(i * 3, 0).lineTo(i * 3, 9000);
    d.stroke();
  });
  // Many small grids, and a great many aligned words.
  quick((d) => {
    for (let r = 0; r < 40; r++) for (let c = 0; c < 10; c++) {
      d.rect(c * 40, r * 12, 30, 10).moveTo(c * 40 + 15, r * 12).lineTo(c * 40 + 15, r * 12 + 10).moveTo(c * 40, r * 12 + 5).lineTo(c * 40 + 30, r * 12 + 5).stroke();
      say(d, c * 40 + 2, r * 12 + 4, "a b c d", 4);
    }
  });
});

/**
 * A one-page hand-written PDF: `content` draws with /F1 (Helvetica) and /F2,
 * a font flagged as fixed pitch whose codes are Unicode code points.
 */
function handMade(content, height = 500) {
  const cmap = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapName /U def "
    + "1 begincodespacerange <0000> <ffff> endcodespacerange 1 beginbfrange <0000> <ffff> <0000> endbfrange "
    + "endcmap CMapName currentdict /CMap defineresource pop end end";
  const stream = (s) => `<</Length ${s.length}>>\nstream\n${s}\nendstream`;
  const objects = [
    "<</Type/Catalog/Pages 2 0 R>>",
    "<</Type/Pages/Kids[3 0 R]/Count 1>>",
    `<</Type/Page/Parent 2 0 R/MediaBox[0 0 400 ${height}]/Resources<</Font<</F1 5 0 R/F2 6 0 R>>>>/Contents 4 0 R>>`,
    stream(content),
    "<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>",
    "<</Type/Font/Subtype/Type0/BaseFont/Fixed/Encoding/Identity-H/DescendantFonts[7 0 R]/ToUnicode 9 0 R>>",
    "<</Type/Font/Subtype/CIDFontType2/BaseFont/Fixed/CIDSystemInfo<</Registry(Adobe)/Ordering(Identity)/Supplement 0>>/DW 1000/FontDescriptor 8 0 R>>",
    "<</Type/FontDescriptor/FontName/Fixed/Flags 5/FontBBox[0 -200 1000 800]/ItalicAngle 0/Ascent 800/Descent -200/StemV 80>>",
    stream(cmap),
  ];
  let file = "%PDF-1.7\n";
  const offsets = objects.map((o, i) => {
    const at = file.length;
    file += `${i + 1} 0 obj\n${o}\nendobj\n`;
    return at;
  });
  const xref = file.length;
  file += `xref\n0 ${objects.length + 1}\n0000000000 65535 f \n`
    + offsets.map((at) => `${String(at).padStart(10, "0")} 00000 n \n`).join("")
    + `trailer\n<</Size ${objects.length + 1}/Root 1 0 R>>\nstartxref\n${xref}\n%%EOF\n`;
  return Pdf.open(new TextEncoder().encode(file));
}

/** Content for `s` in the fixed-pitch font at `x`, `y` from the top. */
const wide = (x, y, s) => `BT /F2 10 Tf ${x} ${500 - y} Td <${[...s].map((c) => c.codePointAt(0).toString(16).padStart(4, "0")).join("")}> Tj ET\n`;

test("a CJK font flagged as fixed pitch isn't code", () => {
  using pdf = handMade(wide(40, 100, "電話禮貌測試") + wide(40, 140, "plain"));
  assert.equal(pdf.pageMarkdown(0), "電話禮貌測試\n\nplain\n");
  using latin = handMade(wide(40, 100, "x = 1"));
  assert.equal(latin.pageMarkdown(0), "```\nx = 1\n```\n");
});

test("not tables: prose between rules, beside labels or in Chinese", () => {
  const rules = (ys) => ys.map((y) => `30 ${500 - y} m 370 ${500 - y} l S\n`).join("");
  // Labels on the left, a long run of prose on the right.
  using labelled = page((d) => {
    for (const y of [100, 114, 260]) line(d, 30, y, 370, y);
    say(d, 35, 110, "Item");
    say(d, 110, 110, "Notes");
    for (let i = 0; i < 11; i++) {
      say(d, 110, 126 + 12 * i, "the lazy dog and runs into the deep green forest today");
      if (i % 4 === 0) say(d, 35, 126 + 12 * i, "Point");
    }
  });
  assert.deepEqual(labelled.pageTables(0), []);
  let content = rules([100, 200, 210]);
  for (let i = 0; i < 6; i++) content += wide(35, 120 + 12 * i, "這是一段很長的中文內容文字敘述") + wide(215, 120 + 12 * i, "這是另一段很長的中文內容文字敘述");
  using chinese = handMade(content);
  assert.deepEqual(chinese.pageTables(0), []);
});

test("overlapping grids don't both take the words", () => {
  using pdf = page((d) => {
    // An L of lines, and a second grid in the corner it leaves.
    for (const y of [100, 120]) line(d, 40, y, 340, y);
    for (const y of [160, 200]) line(d, 40, y, 140, y);
    for (const x of [40, 140]) line(d, x, 100, x, 200);
    line(d, 340, 100, 340, 120);
    say(d, 45, 114, "one");
    say(d, 145, 114, "two");
    say(d, 45, 144, "three");
    // It reaches into the first one's box and out of it below.
    const xs = [180, 250, 320], ys = [170, 190, 230];
    grid(d, xs, ys);
    words(d, [["in", "the"], ["other", "grid"]], xs, ys);
  });
  const words_ = pdf.pageTables(0).flatMap((t) => t.cells.flatMap((c) => c.text.split(/\s+/))).filter(Boolean);
  assert.equal(new Set(words_).size, words_.length, words_.join());
  const out = pdf.pageMarkdown(0);
  for (const w of ["one", "two", "three", "in", "the", "other", "grid"]) assert.equal(out.match(new RegExp(`\\b${w}\\b`, "g"))?.length, 1, w);
});

test("striped tables: cells merged only for a missing separator are split", () => {
  const ys = [100, 120, 140, 160, 180, 200];
  using pdf = page((d) => {
    for (const y of ys) line(d, 40, y, 340, y);
    for (const x of [40, 340]) line(d, x, 100, x, 200);
    // Separators in every other row only.
    for (const x of [140, 240]) for (const y of [100, 140]) line(d, x, y, x, y + 20);
    words(d, [...NAMES, ["", "", ""], ["Plum", "", ""]], XS, ys);
    // One run across both boundaries stays merged.
    say(d, 80, 174, "A note that runs across all of the columns here");
  });
  const [t] = pdf.pageTables(0);
  assert.deepEqual(t.rows.slice(0, 3), NAMES);
  assert.deepEqual(t.rows.slice(3), [["A note that runs across all of the columns here", "", ""], ["Plum", "", ""]]);
  // Text on one side only says nothing: the cell stays merged.
  assert.deepEqual(t.cells.filter((c) => c.row >= 3).map((c) => c.columnSpan), [3, 3]);
  assert.equal(t.cells.reduce((n, c) => n + c.rowSpan * c.columnSpan, 0), t.rows.length * t.columnCount);
});

test("rows ruled only between columns, as in statements, are one per line", () => {
  const ys = [100, 120, 200];
  const statement = (body) => page((d) => {
    for (const y of ys) line(d, 40, y, 340, y);
    for (const x of XS) line(d, x, 100, x, 200);
    words(d, [NAMES[0]]);
    body.forEach((row, r) => row.forEach((s, c) => say(d, XS[c] + 5, 134 + 14 * r, s)));
  });
  const figures = [["Sales", "10", "12"], ["Costs", "-", "4"], ["Tax", "1", "2"], ["Net", "9", "6"]];
  using pdf = statement(figures);
  assert.deepEqual(rowsOf(pdf), [[NAMES[0], ...figures]]);
  // Wrapped text side by side is one row.
  using wrapped = statement([["The first", "and the", "as well as"], ["column of", "second one", "the third"], ["wraps over", "wraps over", "one, which"], ["four lines", "them too", "does too"]]);
  assert.equal(rowsOf(wrapped)[0].length, 2);
});

test("runs of styles that Markdown reads with care", () => {
  const out = (spans) => md((d) => {
    let x = 40;
    for (const [s, font, width] of spans) {
      say(d, x, 100, s, 10, font);
      x += width;
    }
  }).trimEnd();
  assert.equal(out([["Detected", "Helvetica-BoldOblique", 42.23], [". The test", "Helvetica-Oblique", 45]]), "***Detected**. The test*");
  assert.equal(out([["Name *", "Helvetica-Bold", 31], [" done", "Helvetica", 22]]), "**Name \\*** done");
});

test("a [ that starts a line can't make a reference definition", () => {
  using pdf = page((d) => {
    say(d, 40, 100, "[");
    say(d, 42.8, 100, "x]:", 10, "Courier");
    say(d, 40, 140, "a]:", 10, "Courier");
    say(d, 80, 140, "b");
  });
  pdf.addLink(0, { rect: [38, 357, 62, 370], uri: "https://example.com/" });
  assert.equal(pdf.pageMarkdown(0), "\\[`x]:`\n\n[a\\]:](https://example.com/) b\n");
});

test("lines of a table of contents don't join", () => {
  const out = md((d) => {
    say(d, 40, 100, "Introduction and the scope of it .......... 4");
    say(d, 40, 112, "Architecture of the whole thing . . . . . 15");
    say(d, 40, 124, "Appendix, numbered apart ................. iv");
  });
  assert.equal(out, "Introduction and the scope of it .......... 4\n\nArchitecture of the whole thing . . . . . 15\n\nAppendix, numbered apart ................. iv\n");
});

test("a numbered list not starting at 1 stays a list under a bullet", () => {
  const out = md((d) => {
    say(d, 40, 100, "• Steps");
    say(d, 55, 112, "3. third");
    say(d, 55, 124, "4. fourth");
  });
  assert.equal(out, "- Steps\n\n  3. third\n  4. fourth\n");
});

test("a bold heading keeps its trailing #; ~ are counted by cell", () => {
  assert.equal(md((d) => say(d, 40, 100, "Issue #", 10, "Helvetica-Bold")), "## Issue \\#\n");
  const ys = [100, 134, 168];
  const out = md((d) => {
    grid(d, XS, ys);
    words(d, [["a", "b", "c"], ["~one", "d", "e~f"]], XS, ys);
    say(d, 45, 162, "two~");
  });
  assert.match(out, /\| \\~one<br>two\\~ \| d \| e~f \|/);
});

test("a link over a very tall page costs no more than a small one", () => {
  // Pdf.create refuses such a page; a file can still have one.
  using pdf = handMade("BT /F1 10 Tf 20 199999900 Td (tall) Tj ET", 200000000);
  pdf.addLink(0, { rect: [0, 0, 400, 200000000], uri: "https://example.com/" });
  const start = performance.now();
  assert.equal(pdf.pageMarkdown(0), "[tall](https://example.com/)\n");
  assert.ok(performance.now() - start < 1000, `${performance.now() - start} ms`);
});
