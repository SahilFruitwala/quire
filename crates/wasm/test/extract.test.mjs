// images(), extractImage(), fonts() and extractFont(), run against the built
// package.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { deflateSync, inflateSync } from "node:zlib";
import { Pdf, QuireError, PdfName, PdfString, PdfRef, imageInfo, registerCodecs, clearCodecs } from "../pkg/node.js";
import { loadCodecs } from "../../codecs/pkg/node.js";

const corpus = (name) => readFileSync(new URL(`../../../tests/corpus/generated/${name}`, import.meta.url));
const data = (name) => new Uint8Array(readFileSync(new URL(`../../core/tests/data/${name}`, import.meta.url)));
const throwsCode = (fn, code, msg) =>
  assert.throws(fn, (e) => e instanceof QuireError && e.code === code && (!msg || msg.test(e.message)), `expected QuireError ${code} ${msg ?? ""}`);
const N = (s) => PdfName.of(s);
const bytes = (s) => new Uint8Array(Buffer.from(s, "latin1"));
const same = (a, b, msg) => assert.ok(Buffer.from(a).equals(Buffer.from(b)), msg ?? "bytes differ");

/** A document of `pages` blank 100 × 100 pages. */
function blank(pages = 1) {
  const pdf = Pdf.create();
  for (let i = 1; i <= pages; i++) pdf.insertBlankPage(i, { width: 100, height: 100 });
  return pdf;
}

/** Merge `entries` into page `page`'s dictionary. */
function patch(pdf, page, entries) {
  const ref = pdf.pageRef(page);
  pdf.setObject(ref, { ...pdf.object(ref), ...entries });
}

/** An image XObject of 8-bit gray samples unless `extra` says otherwise;
 * `data` is given decoded unless `extra` names a filter. */
function image(pdf, width, height, samples, extra = {}) {
  const dict = { Type: N("XObject"), Subtype: N("Image"), Width: width, Height: height, BitsPerComponent: 8, ColorSpace: N("DeviceGray"), ...extra };
  for (const k of Object.keys(dict)) if (dict[k] === undefined) delete dict[k];
  return pdf.addStream(dict, Uint8Array.from(samples), { encode: dict.Filter === undefined });
}
const rgb = { ColorSpace: N("DeviceRGB") };

const form = (pdf, resources) => pdf.addStream({ Type: N("XObject"), Subtype: N("Form"), BBox: [0, 0, 1, 1], Resources: resources }, bytes("q Q"));

/** The pixels of an 8-bit, non-interlaced PNG, one array per pixel. */
function readPng(png) {
  const b = Buffer.from(png);
  const width = b.readUInt32BE(16), height = b.readUInt32BE(20), type = b[25];
  assert.equal(b[24], 8);
  const channels = { 0: 1, 2: 3, 4: 2, 6: 4 }[type];
  const idat = [];
  for (let at = 8; at < b.length; at += 12 + b.readUInt32BE(at)) {
    if (b.toString("latin1", at + 4, at + 8) === "IDAT") idat.push(b.subarray(at + 8, at + 8 + b.readUInt32BE(at)));
  }
  const raw = inflateSync(Buffer.concat(idat));
  const stride = width * channels;
  const out = Buffer.alloc(stride * height);
  for (let y = 0; y < height; y++) {
    const filter = raw[y * (stride + 1)];
    for (let x = 0; x < stride; x++) {
      const a = x >= channels ? out[y * stride + x - channels] : 0;
      const up = y ? out[(y - 1) * stride + x] : 0;
      const c = y && x >= channels ? out[(y - 1) * stride + x - channels] : 0;
      const p = a + up - c, pa = Math.abs(p - a), pb = Math.abs(p - up), pc = Math.abs(p - c);
      const predicted = [0, a, up, (a + up) >> 1, pa <= pb && pa <= pc ? a : pb <= pc ? up : c][filter];
      out[y * stride + x] = (raw[y * (stride + 1) + 1 + x] + predicted) & 255;
    }
  }
  const pixels = [];
  for (let i = 0; i < out.length; i += channels) pixels.push([...out.subarray(i, i + channels)]);
  return { width, height, type, pixels, flat: [...out] };
}

/** The samples `extractImage` gives for one image. */
const pixels = (pdf, ref) => readPng(pdf.extractImage(ref, { type: "png" }).data).flat;

/** A real JPEG, gray or RGB. */
function jpeg(format = "rgb") {
  using pdf = blank();
  patch(pdf, 0, { Contents: pdf.addStream({}, bytes("1 0 0 rg 0 0 50 100 re f 0 0 1 rg 50 0 50 50 re f")) });
  return pdf.renderPageImage(0, { type: "jpeg", format, width: 24 }).data.slice();
}

/** An 8 × 8 mid-gray baseline JPEG of `n` components (there is no CMYK encoder here). */
function flatJpeg(n) {
  const seg = (marker, body) => [0xff, marker, (body.length + 2) >> 8, (body.length + 2) & 255, ...body];
  const table = (cls) => seg(0xc4, [cls << 4, 1, ...Array(15).fill(0), 0]); // one 1-bit code, for symbol 0
  const ids = Array.from({ length: n }, (_, i) => i + 1);
  const bits = 2 * n; // per block: DC difference 0, end of block
  const scan = Array(Math.ceil(bits / 8)).fill(0);
  if (bits % 8) scan[scan.length - 1] = 0xff >> (bits % 8);
  return Uint8Array.from([
    0xff, 0xd8, ...seg(0xdb, [0, ...Array(64).fill(1)]), ...seg(0xc0, [8, 0, 8, 0, 8, n, ...ids.flatMap((i) => [i, 0x11, 0])]),
    ...table(0), ...table(1), ...seg(0xda, [n, ...ids.flatMap((i) => [i, 0]), 0, 63, 0]), ...scan, 0xff, 0xd9,
  ]);
}

/** `jpg` with an EXIF orientation. */
function exif(jpg, orientation) {
  const tiff = [0x49, 0x49, 42, 0, 8, 0, 0, 0, 1, 0, 0x12, 1, 3, 0, 1, 0, 0, 0, orientation, 0, 0, 0, 0, 0, 0, 0];
  const body = [...bytes("Exif\0\0"), ...tiff];
  return Uint8Array.from([0xff, 0xd8, 0xff, 0xe1, 0, body.length + 2, ...body, ...jpg.subarray(2)]);
}

// ---- listing --------------------------------------------------------------

const font = (pdf, name, extra = {}) => pdf.addObject({ Type: N("Font"), Subtype: N("TrueType"), BaseFont: N(name), ...extra });

test("listing follows every kind of resources, once per object", () => {
  using pdf = blank(3);
  const names = ["direct", "inForm", "inPattern", "inType3", "inAp", "inState", "inSoftMask", "inDr"];
  const img = Object.fromEntries(names.map((k, i) => [k, image(pdf, i + 1, 1, Array(i + 1).fill(0))]));
  const one = (ref) => ({ XObject: { I: ref } });
  const fontIn = Object.fromEntries(["Plain", "Shared", "State", "Dr", "InForm"].map((k) => [k, font(pdf, k)]));
  const type3 = pdf.addObject({ Type: N("Font"), Subtype: N("Type3"), Name: N("T3"), Resources: one(img.inType3) });
  const resources = pdf.addObject({
    XObject: { F: form(pdf, { ...one(img.inForm), Font: { A: fontIn.InForm, B: fontIn.Shared } }), I: img.direct },
    Pattern: { P: pdf.addStream({ PatternType: 1, Resources: one(img.inPattern) }, bytes("")) },
    Font: { A: fontIn.Plain, B: fontIn.Shared, C: type3, D: { Type: N("Font"), Subtype: N("Type1"), BaseFont: N("ABCDEF+Direct"), Encoding: N("WinAnsiEncoding") } },
    ExtGState: {
      G: { Font: [fontIn.State, 12], SMask: { S: N("Alpha"), G: form(pdf, one(img.inSoftMask)) } },
      H: { SMask: N("None") },
    },
  });
  // Pages 0 and 2 share the resources; page 1 inherits its own from /Pages.
  patch(pdf, 0, { Resources: resources });
  patch(pdf, 2, { Resources: resources });
  const parent = pdf.object(pdf.pageRef(1)).Parent;
  pdf.setObject(parent, { ...pdf.object(parent), Resources: { XObject: { I: img.direct }, Font: { A: fontIn.Shared } } });
  const second = pdf.object(pdf.pageRef(1));
  delete second.Resources;
  second.Annots = [pdf.addObject({ Type: N("Annot"), Subtype: N("Stamp"), Rect: [0, 0, 1, 1], AP: { N: { On: form(pdf, one(img.inAp)) }, D: form(pdf, { XObject: { I: img.inState } }) } })];
  pdf.setObject(pdf.pageRef(1), second);
  const catalog = pdf.object(pdf.catalogRef);
  catalog.AcroForm = { Fields: [], DR: { Font: { Helv: fontIn.Dr, Again: fontIn.Plain }, XObject: { I: img.inDr } } };
  pdf.setObject(pdf.catalogRef, catalog);

  const images = pdf.images();
  const seen = images.map((i) => [names[i.width - 1], i.pages]);
  assert.deepEqual(seen, [
    ["inForm", [0, 2]], ["direct", [0, 1, 2]], ["inPattern", [0, 2]], ["inType3", [0, 2]], ["inSoftMask", [0, 2]],
    ["inAp", [1]], ["inState", [1]], ["inDr", []],
  ]);
  assert.deepEqual(images[1], {
    ref: img.direct, width: 1, height: 1, bitsPerComponent: 8, colorSpace: "DeviceGray",
    filter: null, stencil: false, mask: null, pages: [0, 1, 2],
  });
  assert.deepEqual(pdf.images(1).map((i) => [names[i.width - 1], i.pages]), [["direct", [1]], ["inAp", [1]], ["inState", [1]]]);

  const fonts = pdf.fonts();
  assert.deepEqual(fonts.map((f) => [f.name, f.pages]), [
    ["InForm", [0, 2]], ["Shared", [0, 1, 2]], ["Plain", [0, 2]], ["T3", [0, 2]], ["Direct", [0, 2]], ["State", [0, 2]], ["Dr", []],
  ]);
  const direct = fonts[4];
  assert.deepEqual(direct, { ref: null, name: "Direct", subset: true, type: "Type1", encoding: "WinAnsiEncoding", format: null, file: null, pages: [0, 2] });
  assert.equal(fonts[3].type, "Type3");
  assert.deepEqual(pdf.fonts(1).map((f) => f.name), ["Shared"]);
  for (const bad of [3, -1, 0.5, null, "0"]) {
    throwsCode(() => pdf.images(bad), "invalid-argument");
    throwsCode(() => pdf.fonts(bad), "invalid-argument");
  }
  // The same after a save.
  using back = Pdf.open(pdf.save());
  assert.deepEqual(back.images().map((i) => i.width).sort(), images.map((i) => i.width).sort());
});

test("image entries name the stored format and the mask", () => {
  using pdf = blank();
  const soft = image(pdf, 2, 1, [0, 255]);
  const hard = image(pdf, 8, 1, [0x0f], { ImageMask: true, BitsPerComponent: 1, ColorSpace: undefined });
  const indexed = image(pdf, 2, 1, [0, 1], { ColorSpace: [N("Indexed"), N("DeviceRGB"), 1, new PdfString(Uint8Array.of(1, 2, 3, 4, 5, 6))], Mask: hard });
  const both = image(pdf, 3, 1, [0, 0, 0], { SMask: soft, Mask: hard, Filter: [N("ASCIIHexDecode"), N("DCTDecode")] });
  const keyed = image(pdf, 4, 1, [0, 0, 0, 0], { Mask: [0, 0] });
  patch(pdf, 0, { Resources: { XObject: { A: indexed, B: both, C: keyed, D: hard } } });
  const [a, b, c, d] = pdf.images();
  assert.equal(a.colorSpace, "Indexed");
  assert.ok(a.mask.equals(hard));
  assert.ok(b.mask.equals(soft));
  assert.equal(b.filter, "DCTDecode");
  assert.equal(c.mask, null);
  assert.deepEqual([d.stencil, d.colorSpace, d.bitsPerComponent], [true, null, 1]);
});

test("cycles and deep nesting end", () => {
  using pdf = blank(2);
  const img = image(pdf, 1, 1, [0]);
  const self = pdf.addObject(null);
  const res = pdf.addObject(null);
  const type3 = pdf.addObject(null);
  const a = pdf.addObject(null), b = pdf.addObject(null);
  pdf.setObject(a, b);
  pdf.setObject(b, a);
  const loop = form(pdf, res);
  const pattern = pdf.addStream({ PatternType: 1, Resources: res }, bytes(""));
  pdf.setObject(type3, { Type: N("Font"), Subtype: N("Type3"), Resources: res });
  let deep = { XObject: { I: img } };
  let chain;
  for (let i = 0; i < 5000; i++) { chain = form(pdf, deep); deep = { XObject: { F: chain } }; }
  pdf.setObject(res, { XObject: { L: loop, A: a, D: chain }, Pattern: { P: pattern, A: a }, Font: { T: type3, A: a }, ExtGState: { G: a } });
  pdf.setObject(self, self);
  patch(pdf, 0, { Resources: res, Annots: a });
  const second = pdf.object(pdf.pageRef(1));
  delete second.Resources;
  second.Parent = pdf.pageRef(1);
  second.Annots = [a, self, { AP: a }, { AP: { N: self } }];
  pdf.setObject(pdf.pageRef(1), second);
  assert.deepEqual(pdf.images().map((i) => i.pages), [[0]]);
  assert.equal(pdf.fonts().length, 1);
  throwsCode(() => pdf.extractImage(a), "invalid-argument");
  throwsCode(() => pdf.extractFont(self), "invalid-argument");
  // A colour space and a mask that lead back to the image.
  const cyclic = image(pdf, 1, 1, [9]);
  const space = pdf.addObject(null);
  pdf.setObject(space, [N("Indexed"), space, 1, space]);
  const d = pdf.object(cyclic).dict;
  pdf.setStream(cyclic, { ...d, SMask: cyclic, ColorSpace: space, DecodeParms: a });
  assert.doesNotThrow(() => { try { pdf.extractImage(cyclic); } catch (e) { if (!(e instanceof QuireError)) throw e; } });
});

test("a value of any wrong type is only ever a QuireError or a result", () => {
  using pdf = blank();
  const soft = image(pdf, 2, 2, [1, 2, 3, 4]);
  const space = pdf.addObject([N("ICCBased"), pdf.addStream({ N: 1 }, bytes("x"))]);
  const img = image(pdf, 2, 2, [1, 2, 3, 4], { SMask: soft, ColorSpace: space, Decode: [0, 1] });
  const jpg = image(pdf, 8, 8, deflateSync(flatJpeg(1)), { Filter: [N("FlateDecode"), N("DCTDecode")], DecodeParms: [null, {}] });
  const file = pdf.addStream({ Subtype: N("Type1C") }, Uint8Array.of(1, 0, 4, 1));
  const descriptor = pdf.addObject({ Type: N("FontDescriptor"), FontFile3: file });
  const cid = pdf.addObject({ Type: N("Font"), Subtype: N("CIDFontType0"), BaseFont: N("ABCDEF+C"), FontDescriptor: descriptor });
  const type0 = pdf.addObject({ Type: N("Font"), Subtype: N("Type0"), BaseFont: N("C"), Encoding: N("Identity-H"), DescendantFonts: [cid] });
  const appearance = form(pdf, { XObject: { I: img } });
  const resources = pdf.addObject({
    XObject: { I: img, J: jpg, F: form(pdf, { XObject: { I: img } }) },
    Pattern: { P: pdf.addStream({ PatternType: 1, Resources: { XObject: { I: img } } }, bytes("")) },
    Font: { F: type0 },
    ExtGState: { G: { Font: [type0, 1], SMask: { G: appearance } } },
  });
  const annot = pdf.addObject({ AP: { N: { On: appearance } } });
  patch(pdf, 0, { Resources: resources, Annots: [annot] });
  const catalog = pdf.object(pdf.catalogRef);
  catalog.AcroForm = pdf.addObject({ DR: resources });
  pdf.setObject(pdf.catalogRef, catalog);

  const wrong = [null, true, -1, 0, 1.5, 1e300, "x", N("Foo"), [], [null], [N("Foo")], {}, new PdfRef(99999), pdf.catalogRef, resources];
  const tolerate = (fn) => {
    try { return fn(); } catch (e) {
      if (!(e instanceof QuireError)) throw e;
    }
  };
  const exercise = () => {
    for (const e of tolerate(() => pdf.images()) ?? []) tolerate(() => pdf.extractImage(e));
    for (const e of tolerate(() => pdf.fonts()) ?? []) tolerate(() => pdf.extractFont(e));
    for (const r of [img, jpg]) tolerate(() => pdf.extractImage(r));
    tolerate(() => pdf.extractFont(type0));
  };
  // Every key and array element of `value`, as a function that rebuilds the
  // value with that one replaced.
  function* places(value) {
    if (value === null || typeof value !== "object" || value instanceof PdfRef || value instanceof PdfName || value instanceof PdfString) return;
    for (const k of Object.keys(value)) {
      const put = (v) => {
        const copy = Array.isArray(value) ? [...value] : { ...value };
        copy[k] = v;
        return copy;
      };
      yield put;
      for (const inner of places(value[k])) yield (v) => put(inner(v));
    }
  }
  const page = pdf.pageRef(0);
  for (const ref of [page, pdf.catalogRef, resources, img, jpg, soft, space, descriptor, cid, type0, annot, appearance, file]) {
    const value = pdf.object(ref);
    const stream = value?.dict !== undefined;
    const original = stream ? value.dict : value;
    // The page must stay a page for pageRef.
    const write = (v) => (stream ? pdf.setStream(ref, v) : pdf.setObject(ref, v));
    for (const put of places(original)) {
      for (const bad of wrong) {
        write(put(bad));
        if (tolerate(() => pdf.pageRef(0))) exercise();
        write(original);
      }
    }
  }
  assert.equal(pdf.images().length, 2);
});

// ---- image pixels ---------------------------------------------------------

test("PNGs hold the image's exact samples", () => {
  using pdf = blank();
  const colours = [255, 0, 0, 1, 2, 3, 100, 150, 200, 9, 8, 7, 0, 0, 0, 255, 255, 255];
  const colour = image(pdf, 3, 2, colours, rgb);
  const out = pdf.extractImage(colour);
  assert.deepEqual([out.type, out.ext, out.width, out.height, out.warnings], ["image/png", "png", 3, 2, []]);
  assert.deepEqual(readPng(out.data).flat, colours);
  const gray = [0, 1, 127, 128, 254, 255];
  assert.deepEqual(pixels(pdf, image(pdf, 2, 3, gray)), gray);
  const bits = image(pdf, 10, 2, [0b10110010, 0b01000000, 0b00000001, 0b11000000], { BitsPerComponent: 1 });
  assert.deepEqual(pixels(pdf, bits).map((v) => v / 255).join(""), "10110010010000000111");
  const palette = new PdfString(Uint8Array.of(10, 20, 30, 40, 50, 60, 70, 80, 90));
  const indexed = image(pdf, 3, 1, [2, 0, 1], { ColorSpace: [N("Indexed"), N("DeviceRGB"), 2, palette] });
  assert.deepEqual(pixels(pdf, indexed), [70, 80, 90, 10, 20, 30, 40, 50, 60]);
  // 16 bits become 8, and /Decode is applied.
  assert.deepEqual(pixels(pdf, image(pdf, 2, 1, [255, 255, 0, 0], { BitsPerComponent: 16 })), [255, 0]);
  assert.deepEqual(pixels(pdf, image(pdf, 2, 1, [0, 200], { Decode: [1, 0] })), [255, 55]);
  // By entry, ref or number.
  patch(pdf, 0, { Resources: { XObject: { I: colour } } });
  for (const given of [pdf.images()[0], colour, colour.num]) assert.deepEqual(readPng(pdf.extractImage(given).data).flat, colours);
  // Long thin images keep their size.
  assert.equal(pdf.extractImage(image(pdf, 20000, 1, Array(20000).fill(5))).width, 20000);
});

test("soft masks become alpha, at the finer size of the two", () => {
  using pdf = blank();
  const mask = image(pdf, 2, 2, [255, 128, 64, 0]);
  const masked = image(pdf, 2, 2, [200, 0, 0, 200, 0, 0, 200, 0, 0, 200, 0, 0], { ...rgb, SMask: mask });
  const got = readPng(pdf.extractImage(masked).data);
  assert.equal(got.type, 6);
  assert.deepEqual(got.pixels.map((p) => p[3]), [255, 128, 64, 0]);
  assert.deepEqual(got.pixels[0].slice(0, 3), [200, 0, 0]);
  assert.ok(Math.abs(got.pixels[1][0] - 200) <= 1);
  // The mask on its own is a gray picture.
  assert.deepEqual(pixels(pdf, mask), [255, 128, 64, 0]);

  const fine = image(pdf, 4, 2, [255, 255, 255, 255, 0, 255, 0, 255]);
  const coarse = image(pdf, 2, 1, [50, 250], { SMask: fine });
  const out = pdf.extractImage(coarse);
  assert.deepEqual([out.width, out.height], [4, 2]);
  const big = readPng(out.data);
  assert.deepEqual(big.pixels.slice(0, 4), [[50, 255], [50, 255], [250, 255], [250, 255]]);
  assert.deepEqual(big.pixels.map((p) => p[1]), [255, 255, 255, 255, 0, 255, 0, 255]);

  // An explicit /Mask stencil: sample 1 is masked out.
  const hard = image(pdf, 8, 1, [0b00001111], { ImageMask: true, BitsPerComponent: 1, ColorSpace: undefined });
  const holed = image(pdf, 8, 1, Array(8).fill(90), { Mask: hard });
  assert.deepEqual(readPng(pdf.extractImage(holed).data).pixels.map((p) => p[1]), [255, 255, 255, 255, 0, 0, 0, 0]);
});

test("a mask that can't be decoded is reported", () => {
  using pdf = blank();
  const mask = image(pdf, 2, 1, [1, 2, 3], { Filter: N("JBIG2Decode"), BitsPerComponent: 1 });
  const out = pdf.extractImage(image(pdf, 2, 1, [10, 20], { SMask: mask }));
  assert.deepEqual(readPng(out.data).flat, [10, 20]);
  assert.deepEqual(out.warnings.map((w) => w.code), ["undecoded-mask"]);
  // The renderer takes one component only.
  const colour = image(pdf, 24, 24, jpeg(), { ...rgb, Filter: N("DCTDecode") });
  assert.deepEqual(pdf.extractImage(image(pdf, 2, 1, [10, 20], { SMask: colour })).warnings.map((w) => w.code), ["undecoded-mask"]);
  // A mask that is opaque throughout is fine, and so is one that masks itself.
  const ref = image(pdf, 2, 1, [255, 255]);
  pdf.setStream(ref, { ...pdf.object(ref).dict, SMask: ref });
  assert.deepEqual(pdf.extractImage(image(pdf, 2, 1, [10, 20], { SMask: ref })).warnings, []);
});

test("the size is the data's own, never scaled down", () => {
  using pdf = blank();
  const big = image(pdf, 5, 4, jpeg(), { ...rgb, Filter: N("DCTDecode") }); // 24 × 24
  const png = pdf.extractImage(big, { type: "png" });
  assert.deepEqual([png.width, png.height], [24, 24]);
  throwsCode(() => pdf.extractImage(big, { type: "png", maxBytes: 24 * 24 * 4 - 1 }), "invalid-argument", /maxBytes/);
});

test("missing samples are reported", () => {
  using pdf = blank();
  const codes = (ref) => pdf.extractImage(ref).warnings.map((w) => w.code);
  assert.deepEqual(codes(image(pdf, 4, 4, [9, 9, 9])), ["short-image-data"]);
  assert.deepEqual(codes(image(pdf, 4, 4, [])), ["short-image-data"]);
  assert.deepEqual(codes(image(pdf, 9, 2, [1, 2, 3, 4], { BitsPerComponent: 1 })), []);
  assert.deepEqual(codes(image(pdf, 9, 2, [1, 2, 3], { BitsPerComponent: 1 })), ["short-image-data"]);
});

test("a colour space only a page can name is refused, not guessed", () => {
  using pdf = blank();
  const named = image(pdf, 2, 1, [0, 1], { ColorSpace: N("CS0") });
  throwsCode(() => pdf.extractImage(named), "unsupported", /CS0/);
});

test("too many pages times objects is refused, one page is not", () => {
  using pdf = blank(3000);
  const xobjects = {};
  for (let i = 0; i < 2000; i++) xobjects[`I${i}`] = image(pdf, 1, 1, [0]);
  const shared = form(pdf, { XObject: xobjects });
  for (let i = 0; i < 3000; i++) patch(pdf, i, { Resources: { XObject: { F: shared } } });
  throwsCode(() => pdf.images(), "limit:objects", /one page/);
  assert.equal(pdf.images(2999).length, 2000);
});

test("a stencil is black where it paints", () => {
  using pdf = blank();
  const stencil = (extra) => image(pdf, 8, 1, [0b00001111], { ImageMask: true, BitsPerComponent: 1, ColorSpace: undefined, ...extra });
  assert.deepEqual(pixels(pdf, stencil()), [0, 0, 0, 0, 255, 255, 255, 255]);
  assert.deepEqual(pixels(pdf, stencil({ Decode: [0, 1] })), [0, 0, 0, 0, 255, 255, 255, 255]);
  assert.deepEqual(pixels(pdf, stencil({ Decode: [1, 0] })), [255, 255, 255, 255, 0, 0, 0, 0]);
});

test("a JPEG is returned as stored, through any leading filters", () => {
  using pdf = blank();
  const colour = jpeg("rgb"), gray = jpeg("gray");
  const { width, height } = imageInfo(colour);
  const dct = { Filter: N("DCTDecode") };
  const cases = [
    [image(pdf, width, height, colour, { ...rgb, ...dct }), colour],
    [image(pdf, width, height, colour, { ...rgb, ...dct, ImageMask: false, Decode: [0, 1, 0, 1, 0, 1], ColorSpace: undefined }), colour],
    [image(pdf, width, height, gray, dct), gray],
    [image(pdf, width, height, deflateSync(colour), { ...rgb, Filter: [N("FlateDecode"), N("DCTDecode")] }), colour],
    [image(pdf, width, height, bytes(Buffer.from(colour).toString("hex") + ">"), { ...rgb, Filter: [N("ASCIIHexDecode"), N("DCTDecode")], DecodeParms: [null, null] }), colour],
    [image(pdf, width, height, deflateSync(Buffer.concat([...colour].map((v) => Buffer.from([0, v])))), { ...rgb, Filter: [N("FlateDecode"), N("DCTDecode")], DecodeParms: [pdf.addObject({ Predictor: 12, Columns: 1 }), null] }), colour],
    [image(pdf, width, height, colour, { ...dct, ColorSpace: [N("ICCBased"), pdf.addStream({ N: 3 }, bytes("x"))] }), colour],
  ];
  for (const [ref, want] of cases) {
    const got = pdf.extractImage(ref);
    assert.deepEqual([got.type, got.ext, got.width, got.height, got.warnings], ["image/jpeg", "jpg", width, height, []]);
    same(got.data, want);
  }
  assert.equal(pdf.extractImage(cases[0][0], { type: "png" }).type, "image/png");
});

test("a JPEG the file alone doesn't show becomes a PNG", () => {
  using pdf = blank();
  const colour = jpeg("rgb");
  const { width, height } = imageInfo(colour);
  const stored = (extra, file = colour, w = width, h = height) => image(pdf, w, h, file, { ...rgb, Filter: N("DCTDecode"), ...extra });
  const smask = image(pdf, 1, 1, [128]);
  const hard = image(pdf, 1, 1, [0], { ImageMask: true, BitsPerComponent: 1, ColorSpace: undefined });
  const cmyk = flatJpeg(4);
  const cases = {
    smask: stored({ SMask: smask }),
    mask: stored({ Mask: hard }),
    decode: stored({ Decode: [1, 0, 1, 0, 1, 0] }),
    colorTransform: stored({ DecodeParms: { ColorTransform: 0 } }),
    cmyk: stored({ ColorSpace: N("DeviceCMYK") }, cmyk, 8, 8),
    cmykNoSpace: stored({ ColorSpace: undefined }, cmyk, 8, 8),
    components: stored({ ColorSpace: N("DeviceGray") }),
    profile: stored({ ColorSpace: [N("ICCBased"), pdf.addStream({ N: 4 }, bytes("x"))] }),
    orientation: stored({}, exif(colour, 6)),
  };
  for (const [name, ref] of Object.entries(cases)) {
    const got = pdf.extractImage(ref);
    assert.equal(got.type, "image/png", name);
    assert.deepEqual([got.width, got.height], name.startsWith("cmyk") ? [8, 8] : [width, height], name);
  }
  assert.equal(pdf.extractImage(stored({}, exif(colour, 1))).type, "image/jpeg");
  // PDF ignores the EXIF orientation: not turned.
  same(pdf.extractImage(cases.orientation).data, pdf.extractImage(stored({}), { type: "png" }).data);
});

test("JPEG 2000 is returned as stored; a PNG needs the codecs", async () => {
  using pdf = blank();
  const jp2 = data("jpx-rgb.jp2"), j2k = data("jpx-index.j2k");
  const jpx = (file, extra) => image(pdf, 16, 8, file, { Filter: N("JPXDecode"), ColorSpace: undefined, BitsPerComponent: undefined, ...extra });
  const a = jpx(jp2), b = jpx(j2k, { ColorSpace: N("DeviceGray") });
  for (const [ref, file, type, ext] of [[a, jp2, "image/jp2", "jp2"], [b, j2k, "image/j2c", "j2k"]]) {
    const got = pdf.extractImage(ref);
    assert.deepEqual([got.type, got.ext, got.width, got.height], [type, ext, 16, 8]);
    same(got.data, file);
    throwsCode(() => pdf.extractImage(ref, { type: "png" }), "unsupported", /JPXDecode.*registerCodecs/);
  }
  // The size is the file's own. Colours the dictionary overrides, and alpha it
  // doesn't mention, need a PNG.
  assert.equal(pdf.extractImage(jpx(jp2, { Width: 1000, Height: 3 })).width, 16);
  const rgba = data("jpx-rgba.jp2");
  assert.equal(pdf.extractImage(jpx(rgba, { SMaskInData: 1 })).ext, "jp2");
  for (const ref of [jpx(rgba), jpx(jp2, { ColorSpace: N("DeviceGray") }), jpx(jp2.subarray(0, 40))]) {
    throwsCode(() => pdf.extractImage(ref), "unsupported", /registerCodecs/);
  }
  // Neither signature: not a file of its own.
  throwsCode(() => pdf.extractImage(jpx(bytes("junk"))), "unsupported", /registerCodecs/);
  const jbig2 = image(pdf, 8, 8, [0], { Filter: N("JBIG2Decode"), BitsPerComponent: 1 });
  throwsCode(() => pdf.extractImage(jbig2), "unsupported", /JBIG2Decode.*registerCodecs/);
  registerCodecs(await loadCodecs());
  try {
    for (const ref of [a, b]) {
      const png = readPng(pdf.extractImage(ref, { type: "png" }).data);
      assert.deepEqual([png.width, png.height], [16, 8]);
    }
  } finally {
    clearCodecs();
  }
});

test("what can't be decoded, or is too large, is refused", () => {
  using pdf = blank();
  throwsCode(() => pdf.extractImage(image(pdf, 4, 4, [1], { Filter: N("Foo") })), "unsupported", /Foo/);
  throwsCode(() => pdf.extractImage(image(pdf, 0, 4, [1])), "unsupported");
  for (const [w, h] of [[30000, 30000], [4e9, 4e9], [1e300, 2]]) {
    throwsCode(() => pdf.extractImage(image(pdf, w, h, [0])), "unsupported", /268 million/);
  }
  const huge = image(pdf, 30000, 30000, [0]);
  throwsCode(() => pdf.extractImage(image(pdf, 2, 2, [0, 0, 0, 0], { SMask: huge })), "unsupported", /268 million/);
  // Never scaled down: refused, or whole with a larger maxBytes.
  const large = image(pdf, 200, 100, new Uint8Array(20000));
  throwsCode(() => pdf.extractImage(large, { maxBytes: 79999 }), "invalid-argument", /80000/);
  assert.equal(pdf.extractImage(large, { maxBytes: 80000 }).width, 200);
  const over = image(pdf, 8193, 8192, new Uint8Array(1025 * 8192), { BitsPerComponent: 1 });
  throwsCode(() => pdf.extractImage(over), "invalid-argument", /maxBytes/);
  assert.equal(pdf.extractImage(over, { maxBytes: 2 ** 29 }).width, 8193);
  const img = image(pdf, 1, 1, [0]);
  for (const opts of [{ type: "jpeg" }, { size: 1 }, { maxBytes: 0 }, 3]) throwsCode(() => pdf.extractImage(img, opts), "invalid-argument");
  for (const given of [undefined, null, "1", {}, -1, 99999, pdf.catalogRef, form(pdf, {}), { ref: null }]) {
    throwsCode(() => pdf.extractImage(given), "invalid-argument");
  }
});

test("strict mode, limits and warnings carry over to the decode", () => {
  let saved;
  {
    using pdf = blank();
    const damaged = deflateSync(Buffer.alloc(10000, 7)).subarray(0, 20);
    const a = image(pdf, 100, 100, damaged, { Filter: N("FlateDecode") });
    const b = image(pdf, 100, 100, Array(10000).fill(1));
    const c = image(pdf, 8, 8, deflateSync(Buffer.concat([flatJpeg(1), Buffer.alloc(5000)])), { Filter: [N("FlateDecode"), N("DCTDecode")] });
    patch(pdf, 0, { Resources: { XObject: { A: a, B: b, C: c } } });
    saved = pdf.save();
  }
  {
    using pdf = Pdf.open(saved);
    const [a] = pdf.images();
    const got = pdf.extractImage(a);
    assert.equal(got.warnings[0].code, "corrupt-flate");
    assert.deepEqual(Object.keys(got.warnings[0]), ["code", "msg"]);
  }
  {
    using pdf = Pdf.open(saved, { strict: true });
    assert.throws(() => pdf.extractImage(pdf.images()[0]), (e) => e.code === "corrupt-flate" && e.objId === undefined && e.offset === undefined);
  }
  const limits = { maxDecodedPerStream: 1000 };
  using pdf = Pdf.open(saved, { limits });
  limits.maxDecodedPerStream = 1e9; // taken at open
  for (const e of pdf.images().slice(1)) {
    throwsCode(() => pdf.extractImage(e), "limit:decoded-per-stream");
    throwsCode(() => pdf.extractImage(e, { type: "png" }), "limit:decoded-per-stream");
  }
  // A mask that can't be decoded is an error, not an opaque picture.
  using tight = blank();
  const mask = image(tight, 100, 100, Array(10000).fill(0));
  const masked = image(tight, 10, 10, Array(100).fill(1), { SMask: mask });
  patch(tight, 0, { Resources: { XObject: { I: masked } } });
  using capped = Pdf.open(tight.save(), { limits: { maxDecodedPerStream: 1000 } });
  throwsCode(() => capped.extractImage(capped.images()[0]), "limit:decoded-per-stream");
});

test("encrypted files extract, and nothing changes the document", () => {
  let locked, plain, program;
  {
    using pdf = Pdf.open(corpus("fonts-truetype-simple.pdf"));
    const img = image(pdf, 2, 1, [3, 4]);
    const page = pdf.object(pdf.pageRef(0));
    const resources = { ...pdf.resolve(page.Resources), XObject: { I: img } };
    patch(pdf, 0, { Resources: resources });
    plain = pdf.save();
    program = pdf.extractFont(pdf.fonts()[0]).data;
    locked = pdf.save({ encrypt: { userPassword: "pw" } });
  }
  using pdf = Pdf.open(locked, { password: "pw" });
  assert.deepEqual(pixels(pdf, pdf.images()[0].ref), [3, 4]);
  same(pdf.extractFont(pdf.fonts()[0]).data, program);
  using open = Pdf.open(plain);
  const before = open.save();
  for (const e of open.images()) open.extractImage(e);
  for (const e of open.fonts()) open.extractFont(e);
  same(open.save(), before);
});

// ---- fonts ----------------------------------------------------------------

/** A font with `program` as its `key` file. */
function embedded(pdf, key, program, extra = {}, dict = {}) {
  const file = pdf.addStream(extra, program, { encode: true });
  const descriptor = pdf.addObject({ Type: N("FontDescriptor"), [key]: file });
  return font(pdf, "XYZABC+Face", { FontDescriptor: descriptor, ...dict });
}

test("TrueType, Type0, CFF and OpenType programs come out as stored", () => {
  using pdf = Pdf.open(corpus("fonts-truetype-simple.pdf"));
  const [f] = pdf.fonts();
  assert.deepEqual([f.name, f.type, f.format, f.pages], ["DejaVuSans", "TrueType", "ttf", [0, 1]]);
  const got = pdf.extractFont(f);
  assert.deepEqual([got.name, got.ext], ["DejaVuSans", "ttf"]);
  same(got.data, pdf.streamData(f.file, { decoded: true }));
  for (const given of [f.ref, f.ref.num]) same(pdf.extractFont(given).data, got.data);

  using two = Pdf.open(corpus("fonts-truetype-type0.pdf"));
  const [t] = two.fonts();
  assert.deepEqual([t.type, t.encoding, t.format], ["CIDFontType2", "Identity-H", "ttf"]);
  same(two.extractFont(t.ref).data, two.streamData(t.file, { decoded: true }));

  const cff = Uint8Array.of(1, 0, 4, 2, 9);
  const otf = bytes("OTTOxxxx");
  const cases = [
    ["FontFile3", cff, { Subtype: N("Type1C") }, "cff", "cff"],
    ["FontFile3", otf, { Subtype: N("OpenType") }, "otf", "otf"],
    ["FontFile3", cff, { Subtype: N("OpenType") }, "otf", "cff"],
    ["FontFile3", bytes("????"), { Subtype: N("CIDFontType0C") }, "cff", "cff"],
    ["FontFile2", bytes("ttcf...."), {}, "ttf", "ttc"],
    ["FontFile2", bytes("true...."), {}, "ttf", "ttf"],
    ["FontFile2", bytes("????"), {}, "ttf", "ttf"],
    ["FontFile", Uint8Array.of(0x80, 1, 0, 0, 0, 0, 0x80, 3), {}, "pfb", "pfb"],
  ];
  for (const [key, program, extra, format, ext] of cases) {
    const ref = embedded(pdf, key, program, extra);
    patch(pdf, 0, { Resources: { Font: { F: ref } } });
    const [entry] = pdf.fonts();
    assert.deepEqual([entry.name, entry.subset, entry.format], ["Face", true, format]);
    for (const given of [entry, ref]) {
      const out = pdf.extractFont(given);
      assert.deepEqual([out.name, out.ext], ["Face", ext]);
      same(out.data, program);
    }
  }
});

test("a font that isn't embedded, or isn't a font, is refused", () => {
  using pdf = Pdf.open(corpus("classic.pdf"));
  const [f] = pdf.fonts();
  assert.deepEqual([f.name, f.format, f.file], ["Helvetica", null, null]);
  throwsCode(() => pdf.extractFont(f), "unsupported", /"Helvetica" is not embedded/);
  throwsCode(() => pdf.extractFont(f.ref), "unsupported", /not embedded/);
  throwsCode(() => pdf.extractFont({ name: "Bad", file: pdf.addStream({}, new Uint8Array(0)) }), "unsupported", /no readable/);
  const img = image(pdf, 1, 1, [0]);
  patch(pdf, 0, { Resources: { XObject: { I: img } } });
  for (const given of [img, pdf.images()[0], pdf.catalogRef, 99999, -1, null, undefined, "F", {}, { file: 3 }]) {
    throwsCode(() => pdf.extractFont(given), "invalid-argument");
  }
});

/** The `[type, bytes]` segments of a PFB file. */
function segments(pfb) {
  const b = Buffer.from(pfb);
  const out = [];
  let at = 0;
  for (;;) {
    assert.equal(b[at], 0x80);
    if (b[at + 1] === 3) break;
    const n = b.readUInt32LE(at + 2);
    out.push([b[at + 1], b.subarray(at + 6, at + 6 + n)]);
    at += 6 + n;
  }
  assert.equal(at + 2, b.length);
  return out;
}

test("a Type 1 program becomes a PFB", () => {
  using pdf = blank();
  const clear = bytes("%!PS-AdobeFont-1.0\n/FontName /Face def\ncurrentfile eexec\n");
  // Binary, ending in '0' bytes, which belong to it and not to the trailer.
  const binary = Buffer.from([0xd9, 0xd6, 0x6f, 0x63, 0, 255, 0x30, 0x30, 10]);
  const trailer = bytes(("0".repeat(64) + "\n").repeat(8) + "cleartomark");
  // Stray bytes after `cleartomark` are dropped.
  const extract = (parts, extra = {}) => {
    const out = pdf.extractFont(embedded(pdf, "FontFile", Buffer.concat(parts.includes(trailer) ? [...parts, bytes("\n\0")] : parts), extra));
    assert.equal(out.ext, "pfb");
    return segments(out.data);
  };
  // /Length1 to /Length3 are ignored: wrong ones change nothing.
  for (const lengths of [{}, { Length1: 3, Length2: 1000, Length3: 0 }]) {
    const got = extract([clear, binary, trailer], lengths);
    assert.deepEqual(got.map(([type]) => type), [1, 2, 1]);
    same(got[0][1], clear);
    same(got[1][1], binary);
    same(got[2][1], trailer);
  }
  // PostScript there is kept.
  const closed = Buffer.concat([trailer, bytes("\n{restore}if")]);
  same(extract([clear, binary, closed, bytes("\n\0" + "0")])[2][1], closed);
  const hex = bytes("D9D66F63 00FF\n3030 0A\n");
  const got = extract([clear, hex, trailer]);
  assert.deepEqual(got.map(([type]) => type), [1, 2, 1]);
  same(got[1][1], binary);
  same(got[2][1], trailer);
  const open = extract([clear, binary]);
  assert.deepEqual(open.map(([type]) => type), [1, 2]);
  same(open[1][1], binary);
  const odd = extract([clear, bytes("D9D6 not hex")]);
  assert.deepEqual(odd.map(([type]) => type), [1, 1]);
  const whole = extract([bytes("%!PS no encryption")]);
  assert.deepEqual(whole.map(([type]) => type), [1]);
});

test("a freed Pdf refuses", () => {
  const pdf = blank();
  const img = image(pdf, 1, 1, [0]);
  pdf.free();
  throwsCode(() => pdf.images(), "freed");
  throwsCode(() => pdf.fonts(0), "freed");
  throwsCode(() => pdf.extractImage(img), "freed");
  throwsCode(() => pdf.extractFont(img), "freed");
});
