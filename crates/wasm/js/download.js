// PdfDownload (D292): read pages of a PDF while it is still downloading. The
// engine (a partial document) says which byte ranges a page needs; this file
// gets them, by range requests or from the body as it streams in.
import { Pdf, QuireError, partialPdf } from "./api.js";

/** Range requests are whole, aligned blocks of this size. */
const BLOCK = 64 * 1024;
/** The most blocks one request asks for (1 MiB). */
const MAX_RUN = 16;
const MAX_REQUESTS = 6;
/** Where `Pdf.open` looks for the PDF header. */
const HEAD = 1024 + 5;
/** The engine's default `maxFileSize`, for a body whose length isn't known. */
const MAX_FILE_SIZE = 1024 * 1024 * 1024;
const KEYS = ["strict", "limits", "password", "format", "headers", "credentials", "fetch", "signal", "onProgress"];
const COUNT = Symbol("page count");
const TOKEN = Symbol("PdfDownload");

function failed(message, cause) {
  const e = new QuireError("download", message);
  if (cause !== undefined) e.cause = cause;
  return e;
}

/** `promise`, or a rejection with `signal`'s reason as soon as it aborts. */
function until(promise, signal) {
  return new Promise((resolve, reject) => {
    const stop = () => reject(signal.reason);
    // Handled either way, so that an aborted wait leaves no unhandled rejection.
    promise.then(resolve, reject).finally(() => signal.removeEventListener("abort", stop));
    if (signal.aborted) stop();
    else signal.addEventListener("abort", stop, { once: true });
  });
}

/** `bytes start-(end - 1)/total` of a response, or null. */
function contentRange(res) {
  const m = /^bytes (\d+)-(\d+)\/(\d+)$/.exec(res.headers.get("content-range") ?? "");
  if (!m) return null;
  const [start, end, total] = [Number(m[1]), Number(m[2]) + 1, Number(m[3])];
  return Number.isSafeInteger(total) && start < end && end <= total ? { start, end, total } : null;
}

/** Whether the body is the file's own bytes, as far as the headers show. */
const identity = (res) => ["", "identity"].includes((res.headers.get("content-encoding") ?? "").trim().toLowerCase());

/** Let a response nobody will read go. */
const drop = (res) => { res.body?.cancel().catch(() => {}); };

export class PdfDownload {
  /** The options `Pdf.open` takes. */
  #open;
  /** `openArgs` of them. */
  #args;
  #maxFileSize;
  #onProgress;
  /** Aborted by `free`, the caller's signal, or a failure nothing can undo. */
  #stop = new AbortController();
  #freed = false;
  /** The document: partial until `#finished`. None while the size is unknown. */
  #pdf;
  #finished = false;
  /** `document()` has given `#pdf` to the caller, who frees it. */
  #handed = false;
  #document;
  #total;
  #loaded = 0;
  /** Every byte is here. */
  #done = false;
  #ranges = false;
  /** Not a PDF, so only the whole file will do; undefined until its start is here. */
  #whole;
  #head;
  // With ranges: `#load(start, end)`, the blocks here, and those being fetched.
  #load;
  #have = new Set();
  #pending = new Map();
  #active = 0;
  #queue = [];
  // Without: the body so far, how much of it the document has, and who waits.
  #chunks = [];
  #supplied = 0;
  #held;
  #waiters = [];

  constructor(token, opts) {
    if (token !== TOKEN) throw new TypeError("use PdfDownload.open");
    const { checkKeys, openArgs, invalid } = partialPdf;
    checkKeys(opts, KEYS, "download option");
    const { strict, limits, password, format, signal, onProgress, fetch } = opts ?? {};
    this.#open = { strict, limits, password, format };
    this.#args = openArgs(this.#open);
    this.#maxFileSize = limits?.maxFileSize ?? MAX_FILE_SIZE;
    if (fetch !== undefined && typeof fetch !== "function") throw invalid("fetch must be a function");
    if (onProgress !== undefined && typeof onProgress !== "function") throw invalid("onProgress must be a function");
    if (signal !== undefined && typeof signal?.addEventListener !== "function") throw invalid("signal must be an AbortSignal");
    this.#onProgress = onProgress;
    if (this.#args[3] !== "auto") this.#whole = this.#args[3] !== "pdf";
    this.#stop.signal.addEventListener("abort", () => {
      if (!this.#handed) this.#pdf?.free();
      this.#chunks = [];
      this.#held = undefined;
      this.#waiters = [];
    });
    signal?.throwIfAborted();
    signal?.addEventListener("abort", () => this.#fail(signal.reason), { signal: this.#stop.signal });
  }

  /**
   * Start downloading a URL, or a `PdfSource` of `{ size, read(start, end,
   * signal) }`. Takes `Pdf.open`'s options, plus `headers`, `credentials` and
   * `fetch` for URLs, `signal` and `onProgress`.
   */
  static async open(source, opts) {
    partialPdf.guard();
    const download = new PdfDownload(TOKEN, opts);
    try {
      if (typeof source === "string" || source instanceof URL) await download.#fromUrl(source, opts ?? {});
      else await download.#fromSource(source);
      download.#check();
      return download;
    } catch (e) {
      download.free();
      throw e;
    }
  }

  /** The file's length in bytes, if known. */
  get size() { return this.#total; }
  /** The bytes that have arrived. */
  get loaded() { return this.#loaded; }
  /** Whether parts of the file can be asked for. */
  get ranges() { return this.#ranges; }

  pageCount() { return this.#read(COUNT, (pdf) => pdf.pageCount); }
  pageInfo(page) { return this.#read(page, (pdf) => pdf.pageInfo(page)); }
  renderPage(page, opts) { return this.#read(page, (pdf) => pdf.renderPage(page, opts)); }
  renderPageImage(page, opts) { return this.#read(page, (pdf) => pdf.renderPageImage(page, opts)); }
  pageText(page, opts) { return this.#read(page, (pdf) => pdf.pageText(page, opts)); }
  textPage(page, opts) { return this.#read(page, (pdf) => pdf.textPage(page, opts)); }

  /** `Pdf.loadMissingFonts`, for what the pages read here lacked. */
  async loadMissingFonts(loader) {
    this.#check();
    return this.#pdf ? until(this.#pdf.loadMissingFonts(loader), this.#stop.signal) : false;
  }

  /**
   * Fetch what is left and resolve to an ordinary `Pdf`, which is then the
   * caller's to free. The page methods read from that same `Pdf` afterwards.
   * The same promise on every call, unless it rejected.
   */
  document() {
    this.#document ??= this.#fetchAll().catch((e) => {
      // A request that failed may work next time.
      this.#document = undefined;
      throw e;
    });
    return this.#document;
  }

  /** Stop downloading. Frees the document unless `document()` has given it away. */
  free() {
    if (this.#freed) return;
    this.#freed = true;
    this.#fail(new QuireError("freed", "this PdfDownload has been freed"));
  }

  [Symbol.dispose]() { this.free(); }

  #fail(reason) { this.#stop.abort(reason); }

  #check() {
    if (this.#freed) throw new QuireError("freed", "this PdfDownload has been freed");
    this.#stop.signal.throwIfAborted();
  }

  async #fromSource(source) {
    if (typeof source?.read !== "function" || !Number.isSafeInteger(source.size) || source.size < 0) {
      throw partialPdf.invalid("source must be a URL or { size, read(start, end) }");
    }
    this.#ranges = true;
    this.#load = async (start, end) => {
      let bytes;
      try {
        bytes = await source.read(start, end, this.#stop.signal);
      } catch (e) {
        throw failed("reading the source failed", e);
      }
      if (bytes instanceof ArrayBuffer) bytes = new Uint8Array(bytes);
      if (!(bytes instanceof Uint8Array) || bytes.length !== end - start) {
        throw failed(`read(${start}, ${end}) did not give ${end - start} bytes`);
      }
      return bytes;
    };
    this.#sized(source.size);
    if (source.size === 0) this.#done = true;
    else await this.#need([0, Math.min(BLOCK, source.size)]);
  }

  async #fromUrl(url, { headers, credentials, fetch = globalThis.fetch }) {
    const { signal } = this.#stop;
    let base;
    try { base = new Headers(headers); } catch { throw partialPdf.invalid("headers must be a HeadersInit"); }
    const get = async (start, end) => {
      const sent = new Headers(base);
      if (end !== undefined) sent.set("Range", `bytes=${start}-${end - 1}`);
      try {
        return await until(Promise.resolve(fetch(url, { headers: sent, credentials, signal })), signal);
      } catch (e) {
        signal.throwIfAborted();
        throw failed("the request failed", e);
      }
    };
    let res = await get(0, BLOCK);
    if (res.status === 206 || res.status === 416) {
      const range = res.status === 206 && identity(res) ? contentRange(res) : null;
      if (range && range.start === 0 && range.end === Math.min(BLOCK, range.total)) {
        return this.#byRanges(res, range.total, get);
      }
      // Without a range to go by: ask for all of it.
      drop(res);
      res = await get();
    }
    if (res.status !== 200) {
      drop(res);
      throw failed(`the server answered ${res.status}`);
    }
    const length = res.headers.get("content-length");
    try {
      if (/^\d+$/.test(length ?? "") && identity(res) && Number.isSafeInteger(Number(length))) this.#sized(Number(length));
    } catch (e) {
      drop(res);
      throw e;
    }
    this.#stream(res); // Runs on; it reports its failures itself.
  }

  /** Range requests, `first` being the answer for the first block. */
  async #byRanges(first, total, get) {
    const validators = ["etag", "last-modified"];
    const seen = validators.map((h) => first.headers.get(h));
    const body = async (res, length) => {
      let bytes;
      try {
        bytes = new Uint8Array(await until(res.arrayBuffer(), this.#stop.signal));
      } catch (e) {
        this.#stop.signal.throwIfAborted();
        throw failed("the response was cut off", e);
      }
      if (bytes.length !== length) throw failed(`the server sent ${bytes.length} bytes, not ${length}`);
      return bytes;
    };
    this.#load = async (start, end) => {
      const res = await get(start, end);
      const range = res.status === 206 && identity(res) ? contentRange(res) : null;
      const changed = (range && range.total !== total) || validators.some((h, i) => {
        const now = res.headers.get(h);
        return seen[i] !== null && now !== null && now !== seen[i];
      });
      if (changed || !range || range.start !== start || range.end !== end) {
        drop(res);
        throw failed(changed ? "the file changed while it was downloading" : `the server stopped honouring ranges (status ${res.status})`);
      }
      return body(res, end - start);
    };
    this.#ranges = true;
    try { this.#sized(total); } catch (e) { drop(first); throw e; }
    const end = Math.min(BLOCK, total);
    this.#arrived(0, await body(first, end), [0]);
  }

  /** The size is known: make the partial document (which checks the limit). */
  #sized(total) {
    this.#check();
    const [strict, limits, password] = this.#args;
    this.#pdf = partialPdf.open(total, strict, limits, password, this.#open.limits);
    this.#total = total;
  }

  #supply(offset, bytes) {
    partialPdf.call(() => partialPdf.raw(this.#pdf).supply(offset, bytes));
    if (this.#whole !== undefined || offset >= HEAD) return;
    const n = Math.min(HEAD, this.#total);
    this.#head ??= new Uint8Array(n);
    this.#head.set(bytes.subarray(0, n - offset), offset);
    if (offset + bytes.length >= n) this.#whole = !new TextDecoder("latin1").decode(this.#head).includes("%PDF-");
  }

  #progress() {
    try {
      this.#onProgress?.({ loaded: this.#loaded, total: this.#total });
    } catch {
      // The caller's mistake must not stop the download.
    }
  }

  /** A range request's bytes. */
  #arrived(offset, bytes, blocks) {
    this.#check();
    this.#supply(offset, bytes);
    for (const b of blocks) this.#have.add(b);
    this.#loaded += bytes.length;
    this.#done = this.#loaded === this.#total;
    this.#progress();
  }

  /** Read a 200 response's body, supplying it as it comes. */
  async #stream(res) {
    const { signal } = this.#stop;
    let reader;
    try {
      reader = res.body?.getReader();
      if (!reader) this.#chunk(new Uint8Array(await until(res.arrayBuffer(), signal)));
      else {
        for (;;) {
          const { done, value } = await until(reader.read(), signal);
          if (done) break;
          this.#chunk(value);
        }
      }
      this.#ended();
    } catch (e) {
      reader?.cancel().catch(() => {});
      this.#fail(e instanceof QuireError ? e : failed("the download failed", e));
    }
  }

  #chunk(bytes) {
    this.#check();
    if (bytes.length === 0) return;
    const offset = this.#loaded;
    this.#loaded += bytes.length;
    if (this.#loaded > this.#maxFileSize) throw new QuireError("limit:file-size", "file is too large");
    // Kept until the end has shown that Content-Length was right.
    this.#chunks.push(bytes);
    if (this.#total !== undefined && this.#loaded > this.#total) this.#unsized();
    if (this.#total !== undefined) {
      // The last piece waits for the end too: a longer body must not be
      // read as a whole file cut short.
      if (this.#loaded === this.#total) this.#held = [offset, bytes];
      else {
        this.#supply(offset, bytes);
        this.#supplied = this.#loaded;
      }
    }
    this.#progress();
    this.#wake(false);
  }

  /** The body isn't as long as Content-Length said: gather it all instead. */
  #unsized() {
    this.#pdf.free();
    this.#pdf = this.#total = this.#held = undefined;
    this.#supplied = 0;
    this.#wake(true);
  }

  #ended() {
    this.#check();
    if (this.#total !== undefined && this.#loaded < this.#total) this.#unsized();
    if (this.#held) {
      this.#supply(...this.#held);
      this.#supplied = this.#total;
      this.#held = undefined;
    }
    // The document has the bytes now.
    if (this.#pdf) this.#chunks = [];
    else this.#total = this.#loaded;
    this.#done = true;
    this.#progress();
    this.#wake(true);
  }

  /** Resolves when the stream has given the first `end` bytes, or changed course. */
  #arrive(end) {
    if (this.#done || this.#supplied >= end) return undefined;
    return until(new Promise((resolve) => this.#waiters.push({ end, resolve })), this.#stop.signal);
  }

  #wake(all) {
    this.#waiters = this.#waiters.filter(({ end, resolve }) => {
      if (!all && this.#supplied < end) return true;
      resolve();
      return false;
    });
  }

  /** Get the bytes of `ranges`, flat `start, end` pairs the document lacks. */
  #need(ranges) {
    const stuck = () => new QuireError("internal", "the document asks for bytes it has");
    if (!this.#ranges) {
      const end = ranges[ranges.length - 1];
      if (this.#supplied >= end) throw stuck();
      return this.#arrive(end);
    }
    const waits = new Set();
    let run = [];
    const send = () => {
      if (run.length) waits.add(this.#request(run));
      run = [];
    };
    for (let i = 0; i < ranges.length; i += 2) {
      for (let b = Math.floor(ranges[i] / BLOCK); b * BLOCK < ranges[i + 1]; b++) {
        if (this.#have.has(b) || run.at(-1) === b) continue;
        const pending = this.#pending.get(b);
        if (pending) {
          send();
          waits.add(pending);
        } else {
          if (run.length === MAX_RUN || (run.length && run.at(-1) !== b - 1)) send();
          run.push(b);
        }
      }
    }
    send();
    if (waits.size === 0) throw stuck();
    return until(Promise.all(waits), this.#stop.signal);
  }

  /** One request for the neighbouring `blocks`, when its turn comes. */
  #request(blocks) {
    const start = blocks[0] * BLOCK;
    const end = Math.min((blocks.at(-1) + 1) * BLOCK, this.#total);
    const request = (async () => {
      while (this.#active >= MAX_REQUESTS) await new Promise((resolve) => this.#queue.push(resolve));
      this.#active++;
      try {
        this.#check();
        this.#arrived(start, await until(this.#load(start, end), this.#stop.signal), blocks);
      } finally {
        this.#active--;
        this.#queue.shift()?.();
      }
    })().finally(() => {
      for (const b of blocks) this.#pending.delete(b);
    });
    for (const b of blocks) this.#pending.set(b, request);
    return request;
  }

  /** Every byte is here: make `#pdf` an ordinary document. */
  #finish() {
    try {
      if (this.#pdf) partialPdf.finish(this.#pdf, this.#args[3]);
      else {
        const bytes = new Uint8Array(this.#loaded);
        let at = 0;
        for (const c of this.#chunks) { bytes.set(c, at); at += c.length; }
        this.#chunks = [];
        this.#pdf = Pdf.open(bytes, this.#open);
      }
    } catch (e) {
      // The same bytes would fail the same way.
      this.#fail(e);
      throw e;
    }
    this.#finished = true;
  }

  /**
   * `fn(pdf)` once what page `page` needs is here. A read that turns out to
   * lack bytes is thrown away, its error too, and repeated with them. Each
   * attempt runs without a pause, so reads can share the one document.
   */
  async #read(page, fn) {
    if (page !== COUNT && !(Number.isInteger(page) && page >= 0 && page <= 0xffffffff)) {
      throw partialPdf.invalid("page must be a non-negative integer");
    }
    for (;;) {
      this.#check();
      if (!this.#finished && this.#done) this.#finish();
      if (this.#finished) return fn(this.#pdf);
      if (!this.#pdf) await this.#arrive(Infinity);
      // An empty file has no start to wait for, only an end.
      else if (this.#whole === undefined) await this.#arrive(Math.min(HEAD, this.#total) || Infinity);
      else if (this.#whole) await this.#need([0, this.#total]);
      else {
        const { call } = partialPdf;
        const raw = partialPdf.raw(this.#pdf);
        let ranges = call(() => (page === COUNT ? raw.prepareCount() : raw.preparePage(page)));
        if (page === COUNT && ranges.length === 1) return ranges[0];
        if (ranges.length === 0) {
          let result, error;
          try { result = fn(this.#pdf); } catch (e) { error = { e }; }
          ranges = call(() => raw.takeMissing());
          if (ranges.length === 0) {
            if (error) throw error.e;
            return result;
          }
        }
        await this.#need(ranges);
      }
    }
  }

  async #fetchAll() {
    for (;;) {
      this.#check();
      if (this.#finished) break;
      if (this.#done) this.#finish();
      else if (this.#ranges) await this.#need([0, this.#total]);
      else await this.#arrive(Infinity);
    }
    this.#handed = true;
    return this.#pdf;
  }
}
