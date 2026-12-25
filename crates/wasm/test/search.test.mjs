// Search with a regular expression or ignoring accents (crates/wasm/js/search.js),
// run against the built package (scripts/build-wasm.sh).
import { test } from "node:test";
import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";
import { Pdf, QuireError } from "../pkg/node.js";

const throwsCode = (fn, code) =>
  assert.throws(fn, (e) => e instanceof QuireError && e.code === code, `expected QuireError ${code}`);

/**
 * A PDF with one page per array of lines, in 12pt Helvetica (WinAnsi), 14pt
 * apart. A "" leaves a gap that starts a new block; `{ u }` is a line whose
 * text is `u`, given as /ActualText.
 */
function build(...pages) {
  const hex = (s) => `FEFF${[...Array(s.length).keys()].map((i) => s.charCodeAt(i).toString(16).padStart(4, "0")).join("")}`;
  const line = (l, i) => {
    const at = `1 0 0 1 50 ${750 - 14 * i} Tm`;
    if (typeof l === "string") return l ? `${at} (${l.replace(/[\\()]/g, "\\$&")}) Tj` : "";
    return `${at} /Span <</ActualText <${hex(l.u)}>>> BDC (${"x".repeat([...l.u].length)}) Tj EMC`;
  };
  const objects = [
    "<</Type /Catalog /Pages 2 0 R>>",
    `<</Type /Pages /Kids [${pages.map((_, i) => `${4 + 2 * i} 0 R`).join(" ")}] /Count ${pages.length}>>`,
    "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding>>",
  ];
  pages.forEach((lines, i) => {
    const content = `BT /F 12 Tf ${lines.map(line).join("\n")} ET`;
    objects.push(`<</Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources <</Font <</F 3 0 R>>>> /Contents ${5 + 2 * i} 0 R>>`);
    objects.push(`<</Length ${content.length}>>\nstream\n${content}\nendstream`);
  });
  let out = "%PDF-1.7\n";
  const offsets = objects.map((body, i) => {
    const at = out.length;
    out += `${i + 1} 0 obj\n${body}\nendobj\n`;
    return at;
  });
  const xref = out.length;
  out += `xref\n0 ${objects.length + 1}\n0000000000 65535 f \n${offsets.map((o) => `${String(o).padStart(10, "0")} 00000 n \n`).join("")}`;
  out += `trailer\n<</Size ${objects.length + 1} /Root 1 0 R>>\nstartxref\n${xref}\n%%EOF\n`;
  return Pdf.open(Buffer.from(out, "latin1"));
}

const near = (a, b) => a.length === b.length && a.every((v, i) => Math.abs(v - b[i]) <= 0.001);
const sameHit = (a, b) => a.page === b.page && a.quads.length === b.quads.length && a.quads.every((q, i) => near(q, b.quads[i]));
const sameHits = (got, want, what) =>
  assert.ok(got.length === want.length && got.every((h, i) => sameHit(h, want[i])),
    `${what}: ${JSON.stringify(got)} != ${JSON.stringify(want)}`);
const count = (pdf, query, opts) => pdf.search(query, opts).length;

test("a regular expression sees line breaks as spaces, or as lines with the m flag", () => {
  using pdf = build(["Total due", "amount 42", "", "Next block"]);
  const [hit, ...rest] = pdf.search(/due amount \d+/);
  assert.equal(rest.length, 0);
  assert.equal(hit.quads.length, 2);
  sameHits([{ page: 0, quads: [hit.quads[0]] }], pdf.search("due"), "first line");
  sameHits([{ page: 0, quads: [hit.quads[1]] }], pdf.search("amount 42"), "second line");
  assert.equal(count(pdf, /42 Next/), 1); // across blocks
  assert.equal(count(pdf, /^amount/), 0);
  assert.equal(count(pdf, /^amount/m), 1);
  assert.equal(count(pdf, /due$/), 0);
  assert.equal(count(pdf, /due$/m), 1);
  assert.equal(count(pdf, /^Total[^]*block$/), 1); // the page's ends
  assert.equal(count(pdf, /due amount/m), 0);
  assert.equal(count(pdf, /due\namount/m), 1);
});

test("words hyphenated across lines are joined; other line-end hyphens stay", () => {
  using pdf = build(["an exam-", "ple, call 555-", "1234 now"]);
  const [word] = pdf.search(/example/);
  assert.equal(word.quads.length, 2);
  const plain = pdf.search("example");
  sameHits([word], plain, "regex");
  sameHits(pdf.search("example", { ignoreAccents: true }), plain, "string");
  sameHits(pdf.search("exam-ple", { ignoreAccents: true }), pdf.search("exam-ple"), "hyphen kept");
  // A digit's hyphen is no broken word: it stays, without the line break.
  assert.deepEqual(pdf.search(/555-\d{4}/), pdf.search(/555-\n1234/m));
  assert.equal(pdf.search(/555-1234/)[0].quads.length, 2);
  // One that stands alone is a dash: the break is a space.
  using dash = build(["cats -", "dogs"]);
  assert.equal(count(dash, /cats - dogs/), 1);
});

test("the i flag sets the case; g and y are ignored and the RegExp isn't touched", () => {
  using pdf = build(["Page one, page two"]);
  assert.equal(count(pdf, /page/), 1);
  assert.equal(count(pdf, /page/i), 2);
  for (const re of [/page/g, /page/y, /page/gy, runInNewContext("/page/g")]) {
    re.lastIndex = 3;
    assert.equal(count(pdf, re), 1, re.flags);
    assert.equal(re.lastIndex, 3, re.flags);
  }
});

test("matches of nothing, or of spaces only, are skipped", () => {
  using pdf = build(["ab xx cd", "ef"]);
  assert.equal(count(pdf, /x*/), 1);
  assert.equal(count(pdf, /(?:)/), 0);
  assert.equal(count(pdf, /(?:)/u), 0);
  assert.equal(count(pdf, /^|$/m), 0);
  assert.equal(count(pdf, /\s+/), 0);
  assert.equal(count(pdf, "  ", { ignoreAccents: true }), 0);
  assert.equal(count(pdf, "", { ignoreAccents: true }), 0);
});

test("bad queries and options are rejected", () => {
  using pdf = build(["text"]);
  throwsCode(() => pdf.search(/a/, { caseSensitive: true }), "invalid-argument");
  throwsCode(() => pdf.search(/a/, { caseSensitive: false }), "invalid-argument");
  for (const query of [1, null, undefined, {}, ["a"]]) throwsCode(() => pdf.search(query), "invalid-argument");
  for (const ignoreAccents of [1, "yes", null]) throwsCode(() => pdf.search("a", { ignoreAccents }), "invalid-argument");
  throwsCode(() => pdf.search("a", null), "invalid-argument");
  for (const page of [1, -1, 0.5]) {
    throwsCode(() => pdf.search(/a/, { page }), "invalid-argument");
    throwsCode(() => pdf.search("", { page, ignoreAccents: true }), "invalid-argument");
  }
  throwsCode(() => pdf.search("a".repeat(100_000), { ignoreAccents: true }), "invalid-argument"); // too long for a RegExp
});

test("ignoreAccents folds accents on both sides", () => {
  using pdf = build(["Caf\xe9 cafe CAF\xc9", { u: "cafe\u0301 and \u00c5ngstr\u00f6m" }, "an exam-", "ple"]);
  const all = { ignoreAccents: true };
  for (const query of ["cafe", "caf\u00e9", "cafe\u0301", "CAF\u00c9", /cafe/i, /café/i, new RegExp("cafe\u0301", "i")]) assert.equal(count(pdf, query, all), 4, String(query));
  assert.equal(count(pdf, /caf\u00e9/i, all), 0); // an escape is left as written
  assert.equal(count(pdf, "cafe", { ...all, caseSensitive: true }), 2); // "cafe" and the decomposed one
  assert.equal(count(pdf, "Cafe", { ...all, caseSensitive: true }), 1);
  assert.equal(count(pdf, /cafe/, all), 2);
  assert.equal(count(pdf, "angstrom", all), 1);
  assert.equal(count(pdf, "example", all), 1);
  assert.equal(count(pdf, "exam-ple", all), 1);
  assert.equal(count(pdf, /example/, all), 1);
  // Where both find the same thing, the quads are those of plain search.
  sameHits(pdf.search("caf\xe9", all).slice(0, 1), pdf.search("caf\xe9").slice(0, 1), "Café");
  sameHits(pdf.search("example", all), pdf.search("example"), "example");
});

test("letters that aren't accented letters stay distinct", () => {
  using pdf = build(["S\xf8ren", { u: "\uac00\ub098 \u304b\u304c \u0915\u093f\u0924\u093e\u092c \u0142\u0111" }]);
  const all = { ignoreAccents: true };
  assert.equal(count(pdf, "soren", all), 0);
  assert.equal(count(pdf, "s\xf8ren", all), 1);
  assert.equal(count(pdf, "ld", all), 0);
  assert.equal(count(pdf, "\uac00", all), 1);
  assert.equal(count(pdf, "\u1100", all), 0); // Hangul isn't taken apart
  assert.equal(count(pdf, "\u304b", all), 1);
  assert.equal(count(pdf, "\u304c", all), 1);
  assert.equal(count(pdf, "\u0915\u093f\u0924\u093e\u092c", all), 1);
  assert.equal(count(pdf, "\u0915\u0924\u092c", all), 0); // vowel signs stay
});

test("quads stay right after astral characters, on the page asked for", () => {
  using pdf = build(["nothing here"], [{ u: "\ud835\udc9c\ud835\udc9c zz caf\u00e9" }]);
  const plain = pdf.search("zz");
  assert.equal(plain.length, 1);
  for (const [query, opts] of [["zz", { ignoreAccents: true }], [/zz/], [/zz/u]]) {
    sameHits(pdf.search(query, opts), plain, String(query));
    sameHits(pdf.search(query, { ...opts, page: 1 }), plain, "page 1");
    assert.deepEqual(pdf.search(query, { ...opts, page: 0 }), []);
  }
  sameHits(pdf.search(/\ud835\udc9c+/u), pdf.search("\ud835\udc9c\ud835\udc9c"), "astral match");
});

test("string search ignoring accents follows plain search's rules", () => {
  // Lines of hyphens, spaces and short words, so the line-end rules meet.
  let seed = 1;
  const pick = (from) => from[(seed = (seed * 48271) % 2147483647) % from.length];
  const pieces = ["a", "b", "ab", "A", "-", " ", "  ", "\xad"];
  const word = () => Array.from({ length: pick([1, 2, 3, 4]) }, () => pick(pieces)).join("");
  const pages = Array.from({ length: 40 }, () => Array.from({ length: 6 }, () => pick([word(), `${word()}-`, `${word()}\xad`, `a ${word()}`, ""])));
  using pdf = build(...pages);
  const queries = ["a", "ab", "a b", "a-b", "a -b", "a- b", "ab-", "-a", "-", "--", "b a", "aa", "a\xadb"];
  for (const query of [...queries, ...Array.from({ length: 60 }, word)]) {
    for (const caseSensitive of [false, true]) {
      sameHits(pdf.search(query, { ignoreAccents: true, caseSensitive }), pdf.search(query, { caseSensitive }), JSON.stringify(query));
    }
  }
});

test("many line-end hyphens don't make a search backtrack", () => {
  // Each query hyphen takes one way, not every pairing with the 50 lines'.
  using pdf = build(["a-", ...Array(50).fill("-"), "c", "", "a-", "-b c"]);
  const all = { ignoreAccents: true };
  assert.equal(count(pdf, "a---------c", all), 1);
  assert.equal(count(pdf, "a---------d", all), 0);
  // A hyphen at a line's end, then one that starts the next line.
  for (const query of ["a-b", "a--b", "a-b c", "a---------c"]) sameHits(pdf.search(query, all), pdf.search(query), query);
});

test("on the corpus, ignoring accents finds all that plain search finds", () => {
  const dir = new URL("../../../tests/corpus/generated/", import.meta.url);
  let files = 0, found = 0;
  for (const name of readdirSync(dir).filter((n) => n.endsWith(".pdf"))) {
    let pdf;
    try { pdf = Pdf.open(readFileSync(new URL(name, dir))); } catch (e) {
      assert.equal(e.code, "password", name);
      continue;
    }
    using _ = pdf;
    files++;
    for (let page = 0; page < pdf.pageCount; page++) {
      const text = pdf.pageText(page);
      const words = text.split(/\s+/).filter((w) => /^[ -~]+$/.test(w)).slice(0, 8);
      for (const query of ["e", "a", "the ", "Page 2", ...words, words.join(" ")]) {
        const plain = pdf.search(query, { page });
        const got = pdf.search(query, { page, ignoreAccents: true });
        found += plain.length;
        if (/^[\x00-\x7f]*$/.test(text)) sameHits(got, plain, `${name} ${query}`);
        else for (const h of plain) assert.ok(got.some((g) => sameHit(g, h)), `${name} ${query}`);
      }
    }
  }
  assert.ok(files > 15 && found > 100, `${files} files, ${found} matches`);
});

test("a pattern keeps its meaning when its accents go", () => {
  const n = (line, re) => { using pdf = build([{ u: line }]); return count(pdf, re, { ignoreAccents: true }); };
  assert.equal(n("Émith Bmith", /[À-Ö]mith/), 1);
  assert.equal(n("Zoë Jones", /[A-Za-zÀ-ÖØ-öø-ÿ]+ Jones/), 1);
  assert.equal(n("é-z o", /[à-ö-]-z/), 1);
  assert.equal(n("caf and cafe", new RegExp("cafe\u0301?")), 1);
  assert.equal(n("x-y - z", new RegExp("[\u0300-\u036f]")), 0);
  assert.equal(n("7", new RegExp("\\\u1e0b")), 0);
  assert.equal(n("a ≠ b", /a = b/), 0);
});

test("characters whose first half is the line-end marker keep their quads", () => {
  using pdf = build([{ u: "ab \u{10330}\u{10331} cd x\u{10000}y" }]);
  for (const q of ["\u{10330}\u{10331}", "\u{10330}\u{10331} cd", "x\u{10000}"]) {
    sameHits(pdf.search(q, { ignoreAccents: true }), pdf.search(q), q);
    assert.equal(pdf.search(q).length, 1);
  }
});
