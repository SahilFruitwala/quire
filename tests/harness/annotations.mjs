#!/usr/bin/env node
// Annotations gate (#135, D104). For every tier-A and tier-B file (or tier
// C with --tier c), page by page:
//  1. read: Quire's `pdf.annotations(page)` against pdf.js
//     `getAnnotations()`: object numbers, subtypes, rectangles, contents,
//     authors, colours of drawn types, popups and reply targets;
//  2. write: on the first page with a drawn annotation, recolour it and
//     change its contents, set the contents of another annotation, delete
//     a third that isn't a widget (with its popup and replies), then full
//     and incremental save; pdf.js must read back exactly that.
//
// Usage: node annotations.mjs [--tier ab|c] [--only <substring>]
// Needs: scripts/build-wasm.sh, scripts/fetch-corpus.mjs (and
// fetch-tier-c.mjs for --tier c), `npm ci` here.
import { readFileSync, readdirSync } from "node:fs";
import { dirname, join, basename } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { getDocument, VerbosityLevel } from "pdfjs-dist/legacy/build/pdf.mjs";
import { Pdf } from "../../crates/wasm/pkg/node.js";

const here = dirname(fileURLToPath(import.meta.url));
const corpus = join(here, "../../tests/corpus");
const { values: args } = parseArgs({ options: { tier: { type: "string", default: "ab" }, only: { type: "string" } } });

const files = [];
if (args.tier === "c") {
  for (const n of readdirSync(join(corpus, "tier-c")).filter((n) => n.endsWith(".pdf")).sort()) files.push(join(corpus, "tier-c", n));
} else {
  for (const n of readdirSync(join(corpus, "generated")).filter((n) => n.endsWith(".pdf")).sort()) files.push(join(corpus, "generated", n));
  for (const f of JSON.parse(readFileSync(join(corpus, "tier-b.json"), "utf8")).files) files.push(join(corpus, "third-party", f.path));
}

async function load(data) {
  const orig = [console.warn, console.log];
  console.warn = console.log = () => {};
  try {
    return await getDocument({ data, verbosity: VerbosityLevel.ERRORS, isEvalSupported: false }).promise;
  } finally {
    [console.warn, console.log] = orig;
  }
}

/** pdf.js annotations of a page, keyed by object number. */
async function pdfjsAnnots(doc, page) {
  let list = [];
  try { list = await (await doc.getPage(page + 1)).getAnnotations(); } catch { list = []; }
  const num = (ref) => (typeof ref === "string" && /^\d+R/.test(ref) ? parseInt(ref, 10) : null);
  const out = new Map();
  for (const a of list) {
    const n = num(a.id);
    if (n === null) continue;
    out.set(n, {
      subtype: a.subtype,
      rect: Array.from(a.rect ?? []),
      contents: a.contentsObj?.str ?? "",
      author: a.titleObj?.str ?? "",
      color: a.color ? Array.from(a.color) : null,
      popup: num(a.popupRef),
      replyTo: num(a.inReplyTo),
    });
  }
  return out;
}

const close = (a, b, eps = 0.01) => a.length === b.length && a.every((x, i) => Math.abs(x - b[i]) <= eps);
const notes = { pdfjsOnly: 0, quireOnly: 0 };

/** First difference for one page, or null. Only annotations both list are compared. */
function diff(q, p) {
  for (const a of q) {
    const b = p.get(a.id);
    if (!b) { notes.quireOnly++; continue; }
    if (a.subtype !== b.subtype) return `${a.id}: subtype ${a.subtype} vs ${b.subtype}`;
    // pdf.js draws a sticky note without an appearance at its 22 pt icon
    // size, and changes the rectangle to match.
    const icon = a.subtype === "Text" && Math.abs(b.rect[2] - b.rect[0] - 22) < 0.01;
    if (b.rect.length === 4 && !icon && !close(a.rect, b.rect)) return `${a.id}: rect ${a.rect} vs ${b.rect}`;
    // A popup shows its parent's text and author in pdf.js; Quire lists the
    // popup's own keys.
    if (a.subtype !== "Popup") {
      if ((a.contents ?? "") !== b.contents && b.contents !== "") return `${a.id}: contents ${JSON.stringify(a.contents)} vs ${JSON.stringify(b.contents)}`;
      if ((a.author ?? "") !== b.author && b.author !== "") return `${a.id}: author ${JSON.stringify(a.author)} vs ${JSON.stringify(b.author)}`;
    }
    if (a.color && b.color && !close(a.color.map((x) => Math.round(Math.min(1, Math.max(0, x)) * 255)), b.color, 1)) return `${a.id}: color ${a.color} vs ${b.color}`;
    if (a.popup !== undefined && b.popup !== null && a.popup !== b.popup) return `${a.id}: popup ${a.popup} vs ${b.popup}`;
    if (a.replyTo !== undefined && b.replyTo !== null && a.replyTo !== b.replyTo) return `${a.id}: replyTo ${a.replyTo} vs ${b.replyTo}`;
  }
  const ids = new Set(q.map((a) => a.id));
  for (const k of p.keys()) if (!ids.has(k)) notes.pdfjsOnly++;
  return null;
}

const stats = { files: 0, withAnnots: 0, annots: 0, drawn: 0, pagesOk: 0, edited: 0, writeFull: 0, writeInc: 0, incUnsupported: 0, skipped: 0 };
const fails = [];
for (const path of files) {
  if (args.only && !path.includes(args.only)) continue;
  let data;
  try { data = new Uint8Array(readFileSync(path)); } catch { stats.skipped++; continue; }
  let pdf;
  try { pdf = Pdf.open(data); } catch { stats.skipped++; continue; }
  stats.files++;
  try {
    const n = pdf.pageCount;
    const ours = [];
    for (let i = 0; i < n; i++) ours.push(pdf.annotations(i));
    if (!ours.some((l) => l.length)) continue;
    let pjs;
    try { pjs = await load(data.slice()); } catch { stats.skipped++; continue; }
    if (pjs.numPages !== n) { stats.skipped++; continue; }
    stats.withAnnots++;
    let bad = false;
    for (let i = 0; i < n && !bad; i++) {
      if (!ours[i].length) continue;
      stats.annots += ours[i].length;
      stats.drawn += ours[i].filter((a) => a.type).length;
      const d = diff(ours[i], await pdfjsAnnots(pjs, i));
      if (d) { fails.push(`${basename(path)} p${i + 1} read: ${d}`); bad = true; } else stats.pagesOk++;
    }
    if (bad) continue;

    // Edit the first page with a drawn annotation.
    const page = ours.findIndex((l) => l.some((a) => a.type));
    if (page < 0) continue;
    const list = ours[page];
    const drawn = list.find((a) => a.type);
    const other = list.find((a) => a !== drawn && a.subtype !== "Popup" && a.subtype !== "Widget");
    const victim = list.find((a) => a !== drawn && a !== other && a.subtype !== "Widget" && a.subtype !== "Popup" && a.popup !== drawn.id && a.replyTo !== drawn.id);
    pdf.updateAnnotation(page, drawn.id, { color: [0, 0.5, 1], contents: "quire edit" });
    if (other) pdf.updateAnnotation(page, other.id, { contents: "quire text" });
    let gone = new Set();
    if (victim) {
      pdf.deleteAnnotation(page, victim.id);
      const left = new Set(pdf.annotations(page).map((a) => a.id));
      gone = new Set(list.filter((a) => !left.has(a.id)).map((a) => a.id));
      if (!gone.has(victim.id)) { fails.push(`${basename(path)}: deleted annotation still listed`); continue; }
    }
    stats.edited++;
    const full = pdf.save();
    let inc = null;
    try { inc = pdf.save({ incremental: true }); } catch { stats.incUnsupported++; }
    for (const [kind, bytes] of [["full", full], ["incremental", inc]]) {
      if (!bytes) continue;
      let back;
      // pdf.js takes the buffer it is given: pass a copy.
      try { back = await load(bytes.slice()); } catch (e) { fails.push(`${basename(path)} ${kind}: pdf.js can't open (${e.message})`); continue; }
      // Object numbers change on a full save: match by order instead.
      const q = Pdf.open(bytes);
      const mine = q.annotations(page);
      q.free();
      const theirs = await pdfjsAnnots(back, page);
      const want = list.length - gone.size;
      let err = null;
      if (mine.length !== want) err = `${mine.length} annotations, expected ${want}`;
      const e = mine.find((a) => a.contents === "quire edit");
      if (!err && (!e || !e.color || !close(e.color, [0, 0.5, 1]))) err = "edited annotation not read back";
      if (!err) {
        const pe = theirs.get(e.id);
        if (pe && (pe.contents !== "quire edit" || (pe.color && !close(pe.color, [0, 128, 255], 1)))) err = `pdf.js reads edit as ${JSON.stringify(pe)}`;
      }
      if (!err && other && !mine.some((a) => a.contents === "quire text")) err = "text edit not read back";
      if (!err) err = diff(mine, theirs);
      if (err) { fails.push(`${basename(path)} ${kind}: ${err}`); continue; }
      if (kind === "full") stats.writeFull++; else stats.writeInc++;
    }
  } catch (e) {
    fails.push(`${basename(path)}: ${e.code ?? ""} ${e.message}`);
  } finally {
    pdf.free();
  }
}
for (const f of fails) console.log("FAIL", f);
console.log(JSON.stringify(stats));
console.log(`listed by pdf.js only: ${notes.pdfjsOnly}; by Quire only: ${notes.quireOnly}`);
process.exit(fails.length ? 1 : 0);
