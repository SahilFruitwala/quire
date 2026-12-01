// pdf.js reference data for the gates (D105). pdf.js is most of a gate's
// time (tier C links: about 120 s, nearly all of it in `getAnnotations`), so:
//  - `references(kind, paths)` extracts every file in a pool of worker
//    threads, one per core (QUIRE_REF_WORKERS overrides);
//  - results are cached as JSON under tests/corpus/.pdfjs-cache/, keyed by
//    the pdf.js version, this file's own hash (so changing an extractor
//    invalidates the cache) and each input's SHA-256. QUIRE_REF_CACHE=0
//    turns the cache off.
// `extract(kind, bytes)` runs one extraction in the calling thread, for the
// files a gate edits and saves.
//
// Kinds and their data (null when pdf.js can't open the file):
//   outline      { numPages, items: [{ title, page, url, action, bold, italic, color, open }] }
//   links        { numPages, pages: [[{ rect, page, url }]] }
//   labels       { numPages, labels: string[] | null }
//   attachments  { numPages, embedded: [[name, { filename, description, sha, size }]],
//                  annots: [{ page, filename, sha, size }] }   (bytes as SHA-256)
//   text         { numPages, pages: [string | null] }   (getTextContent; null: page unreadable)
//   annotations  { numPages, pages: [[[objnum, { subtype, rect, contents, author, color, popup, replyTo }]]] }
import { createHash } from "node:crypto";
import { mkdirSync, readFileSync, writeFileSync, renameSync } from "node:fs";
import { availableParallelism } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { Worker, isMainThread, parentPort } from "node:worker_threads";
import { AnnotationType, getDocument, VerbosityLevel, version as pdfjsVersion } from "pdfjs-dist/legacy/build/pdf.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const self = fileURLToPath(import.meta.url);
const pdfjsDir = join(here, "node_modules/pdfjs-dist/");
const sha = (b) => createHash("sha256").update(b).digest("hex");
const cacheRoot = join(here, "../corpus/.pdfjs-cache", `${pdfjsVersion}-${sha(readFileSync(self)).slice(0, 12)}`);

export async function load(data, password) {
  const orig = [console.warn, console.log];
  console.warn = console.log = () => {};
  try {
    return await getDocument({
      data,
      password,
      verbosity: VerbosityLevel.ERRORS,
      cMapUrl: join(pdfjsDir, "cmaps/"),
      cMapPacked: true,
      standardFontDataUrl: join(pdfjsDir, "standard_fonts/"),
      isEvalSupported: false,
    }).promise;
  } finally {
    [console.warn, console.log] = orig;
  }
}

/** A page/annotation reference ("12R") as its object number. */
const num = (ref) => (typeof ref === "string" && /^\d+R/.test(ref) ? parseInt(ref, 10) : null);

/** The page index a destination leads to, or null. */
async function destPage(doc, dest) {
  try {
    if (typeof dest === "string") dest = await doc.getDestination(dest);
    if (!Array.isArray(dest)) return null;
    const p = dest[0];
    if (Number.isInteger(p)) return p < doc.numPages ? p : null;
    if (p && typeof p === "object") return await doc.getPageIndex(p);
  } catch { /* unresolvable */ }
  return null;
}

/**
 * Every page's annotations of the given types (null: all), as pdf.js parses
 * them. `getAnnotationsByType`, not `getAnnotations`: the latter also
 * extracts the page's text to find what links and markup overlay, which was
 * most of a gate's time and isn't compared (D105). It lists hidden
 * annotations too, as Quire does.
 */
async function annotsByPage(doc, types) {
  const pages = Array.from({ length: doc.numPages }, () => []);
  let all = null;
  try { all = await doc.getAnnotationsByType(types ? new Set(types) : null, null); } catch { all = null; }
  if (all) {
    for (const a of all) pages[a.pageIndex]?.push(a);
    return pages;
  }
  for (let i = 0; i < doc.numPages; i++) {
    try { pages[i] = await (await doc.getPage(i + 1)).getAnnotations(); } catch { pages[i] = []; }
    if (types) pages[i] = pages[i].filter((a) => types.includes(a.annotationType));
  }
  return pages;
}

const EXTRACT = {
  async outline(doc) {
    const items = [];
    const stack = [...((await doc.getOutline()) ?? [])].reverse();
    while (stack.length) {
      const it = stack.pop();
      const c = it.color ? Array.from(it.color) : [0, 0, 0];
      items.push({
        title: it.title,
        page: await destPage(doc, it.dest),
        url: it.url ?? it.unsafeUrl ?? null,
        action: it.action ?? null,
        bold: !!it.bold,
        italic: !!it.italic,
        color: c.some((x) => x !== 0) ? c : null,
        open: (it.count ?? 0) > 0 && it.items.length > 0,
      });
      for (let i = it.items.length - 1; i >= 0; i--) stack.push(it.items[i]);
    }
    return { items };
  },

  async links(doc) {
    const pages = [];
    for (const list of await annotsByPage(doc, [AnnotationType.LINK])) {
      const out = [];
      for (const a of list) {
        if (a.subtype !== "Link") continue;
        out.push({ rect: Array.from(a.rect), page: await destPage(doc, a.dest), url: a.url ?? a.unsafeUrl ?? null });
      }
      pages.push(out);
    }
    return { pages };
  },

  async labels(doc) {
    return { labels: await doc.getPageLabels() };
  },

  async attachments(doc) {
    // pdf.js 6 lists files without their bytes; `getAttachmentContent` takes
    // the name (embedded files) or the annotation's `fileId`.
    const content = async (id) => {
      try {
        const c = await doc.getAttachmentContent(id);
        return c ? { sha: sha(c), size: c.length } : { sha: null, size: null };
      } catch { return { sha: null, size: null }; }
    };
    const embedded = [];
    for (const [name, f] of (await doc.getAttachments()) ?? new Map()) {
      embedded.push([name, { filename: f.filename, description: f.description, ...(await content(name)) }]);
    }
    const annots = [];
    const byPage = await annotsByPage(doc, [AnnotationType.FILEATTACHMENT]);
    for (let i = 0; i < byPage.length; i++) {
      for (const a of byPage[i]) {
        if (a.subtype === "FileAttachment" && a.file) annots.push({ page: i, filename: a.file.filename, ...(await content(a.fileId)) });
      }
    }
    return { embedded, annots };
  },

  async text(doc) {
    const pages = [];
    for (let i = 0; i < doc.numPages; i++) {
      try {
        const tc = await (await doc.getPage(i + 1)).getTextContent();
        pages.push(tc.items.map((it) => (it.str ?? "") + (it.hasEOL ? "\n" : "")).join(""));
      } catch { pages.push(null); }
    }
    return { pages };
  },

  async annotations(doc) {
    const pages = [];
    for (const list of await annotsByPage(doc, null)) {
      const out = [];
      for (const a of list) {
        const n = num(a.id);
        if (n === null) continue;
        out.push([n, {
          subtype: a.subtype,
          rect: Array.from(a.rect ?? []),
          contents: a.contentsObj?.str ?? "",
          author: a.titleObj?.str ?? "",
          color: a.color ? Array.from(a.color) : null,
          popup: num(a.popupRef),
          replyTo: num(a.inReplyTo),
        }]);
      }
      pages.push(out);
    }
    return { pages };
  },
};

/** One extraction in this thread; null if pdf.js can't open the file. */
export async function extract(kind, bytes, password) {
  let doc;
  try { doc = await load(new Uint8Array(bytes), password); } catch { return null; }
  try {
    return { numPages: doc.numPages, ...(await EXTRACT[kind](doc)) };
  } finally {
    await doc.destroy?.();
  }
}

function cachePath(kind, digest) {
  return join(cacheRoot, kind, `${digest}.json`);
}

/**
 * Run `jobs` ({ path } or { bytes }) through a pool of worker threads, one
 * per core; `done(job, data)` gets each result.
 */
async function pool(kind, jobs, done) {
  const n = Math.max(1, Math.min(jobs.length, Number(process.env.QUIRE_REF_WORKERS) || availableParallelism()));
  let next = 0;
  const run = () => new Promise((resolve, reject) => {
    const w = new Worker(self);
    const feed = () => {
      if (next >= jobs.length) { w.terminate().then(resolve); return; }
      const job = jobs[next++];
      w.once("message", (data) => { done(job, data); feed(); });
      w.postMessage({ kind, path: job.path, bytes: job.bytes });
    };
    w.once("error", reject);
    feed();
  });
  await Promise.all(Array.from({ length: n }, run));
}

/** Reference data for every path, extracted in parallel and cached: Map path → data | null. */
export async function references(kind, paths) {
  if (!EXTRACT[kind]) throw new Error(`unknown reference kind ${kind}`);
  const useCache = process.env.QUIRE_REF_CACHE !== "0";
  const out = new Map();
  const todo = [];
  for (const path of paths) {
    let bytes;
    try { bytes = readFileSync(path); } catch { out.set(path, null); continue; }
    const digest = sha(bytes);
    if (useCache) {
      try { out.set(path, JSON.parse(readFileSync(cachePath(kind, digest), "utf8")).data); continue; } catch { /* miss */ }
    }
    todo.push({ path, digest });
  }
  await pool(kind, todo, (job, data) => {
    out.set(job.path, data);
    if (useCache) {
      const p = cachePath(kind, job.digest);
      mkdirSync(dirname(p), { recursive: true });
      // Write then rename, so a cut-short run never leaves half a file.
      writeFileSync(`${p}.tmp`, JSON.stringify({ data }));
      renameSync(`${p}.tmp`, p);
    }
  });
  return out;
}

/**
 * Checks of saved outputs, run by worker threads while the gate goes on:
 * `await add(bytes, check, password?)` queues one (waiting while the queue is full, so
 * outputs don't pile up in memory); `run()` waits for the rest and returns
 * every check's result (`check(data)`, data null if pdf.js can't open the
 * output) in the order they were added. Outputs are not cached.
 */
export function readBacks(kind) {
  const n = Math.max(1, Number(process.env.QUIRE_REF_WORKERS) || availableParallelism());
  const queue = [];
  const results = [];
  let closed = false;
  let wake = [];
  let roomWaiters = [];
  const workers = [];
  const signal = (list) => { for (const f of list.splice(0)) f(); };
  const start = () => {
    for (let i = 0; i < n; i++) {
      workers.push(new Promise((resolve, reject) => {
        const w = new Worker(self);
        w.once("error", reject);
        const pull = async () => {
          while (!queue.length && !closed) await new Promise((r) => wake.push(r));
          if (!queue.length) { await w.terminate(); resolve(); return; }
          const job = queue.shift();
          signal(roomWaiters);
          w.once("message", (data) => { results[job.i] = job.check(data); pull(); });
          w.postMessage({ kind, bytes: job.bytes, password: job.password }, [job.bytes.buffer]);
        };
        pull();
      }));
    }
  };
  let count = 0;
  return {
    async add(bytes, check, password) {
      if (!workers.length) start();
      while (queue.length >= 2 * n) await new Promise((r) => roomWaiters.push(r));
      // Our own copy: the buffer moves to the worker.
      queue.push({ i: count++, bytes: new Uint8Array(bytes), check, password });
      signal(wake);
    },
    async run() {
      closed = true;
      signal(wake);
      await Promise.all(workers);
      return results;
    },
  };
}

if (!isMainThread) {
  parentPort.on("message", async ({ kind, path, bytes, password }) => {
    let data = null;
    try { data = await extract(kind, bytes ?? readFileSync(path), password); } catch { data = null; }
    parentPort.postMessage(data);
  });
}
