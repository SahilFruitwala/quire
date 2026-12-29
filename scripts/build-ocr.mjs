// Build the OCR npm package (D309) into target/ocr/quire-ocr/: the sources in
// ocr/ with tesseract-wasm's engine and the English model beside them. The
// models the tests read other languages with go into target/ocr/test-models/.
//
//   node scripts/build-ocr.mjs
//
// The downloads are pinned by URL and SHA-256 and cached in target/ocr-cache.
// Needs curl and tar.
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = fileURLToPath(new URL("..", import.meta.url));
const CACHE = join(ROOT, "target", "ocr-cache");
const OUT = join(ROOT, "target", "ocr", "quire-ocr");

const TESSDATA = "https://raw.githubusercontent.com/tesseract-ocr/tessdata_fast/4.1.0";
const SOURCES = {
  "tesseract-wasm-0.11.0.tgz": [
    "https://registry.npmjs.org/tesseract-wasm/-/tesseract-wasm-0.11.0.tgz",
    "0d1b399a55028330a3779c331725993ad727db219b9112a899e7bf215ca55014",
  ],
  // Tesseract's model for English (and its licence, which is Tesseract's too).
  "eng.traineddata": [`${TESSDATA}/eng.traineddata`, "7d4322bd2a7749724879683fc3912cb542f19906c83bcc1a52132556427170b2"],
  // For the tests only, not in the package.
  "deu.traineddata": [`${TESSDATA}/deu.traineddata`, "19d219bbb6672c869d20a9636c6816a81eb9a71796cb93ebe0cb1530e2cdb22d"],
  "heb.traineddata": [`${TESSDATA}/heb.traineddata`, "11f9e43ab227f786352a50f75c94c2e9906f1baba86d93276da19da7ce0904db"],
  "jpn.traineddata": [`${TESSDATA}/jpn.traineddata`, "1f5de9236d2e85f5fdf4b3c500f2d4926f8d9449f28f5394472d9e8d83b91b4d"],
  "rus.traineddata": [`${TESSDATA}/rus.traineddata`, "e16e5e036cce1d9ec2b00063cf8b54472625b9e14d893a169e2b0dedeb4df225"],
  "LICENSE-tesseract.txt": [`${TESSDATA}/LICENSE`, "cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30"],
  "LICENSE-leptonica.txt": [
    "https://raw.githubusercontent.com/DanBloomberg/leptonica/1.83.1/leptonica-license.txt",
    "87829abb5bbb00b55a107365da89e9a33f86c4250169e5a1e5588505be7d5806",
  ],
};
// The tarball's integrity as npm publishes it.
const INTEGRITY = "a6TTRXTRKL6/zVa7lijMWEglLipqY10n7kG9QWr7rckknHkox+5PAzLbSluk+MfpbLgeXm6uoDI9ytezmJJr7Q==";

const hash = (kind, path, to) => createHash(kind).update(readFileSync(path)).digest(to);

/** The cached download `name`, fetched and checked first when needed. */
function source(name) {
  const [url, sha256] = SOURCES[name];
  const path = join(CACHE, name);
  if (existsSync(path) && hash("sha256", path, "hex") === sha256) return path;
  mkdirSync(CACHE, { recursive: true });
  const part = `${path}.part`;
  execFileSync("curl", ["-fsSL", "--retry", "4", "-o", part, url], { stdio: "inherit" });
  const got = hash("sha256", part, "hex");
  if (got !== sha256) throw new Error(`${url}: SHA-256 is ${got}, expected ${sha256}`);
  renameSync(part, path);
  return path;
}

rmSync(OUT, { recursive: true, force: true });
mkdirSync(OUT, { recursive: true });
// The package's own files; directories (the tests) stay behind.
for (const f of readdirSync(join(ROOT, "ocr"), { withFileTypes: true })) {
  if (f.isFile()) copyFileSync(join(ROOT, "ocr", f.name), join(OUT, f.name));
}
copyFileSync(join(ROOT, "LICENSE"), join(OUT, "LICENSE"));
for (const name of ["eng.traineddata", "LICENSE-tesseract.txt", "LICENSE-leptonica.txt"]) {
  copyFileSync(source(name), join(OUT, name));
}

const tarball = source("tesseract-wasm-0.11.0.tgz");
if (hash("sha512", tarball, "base64") !== INTEGRITY) throw new Error("tesseract-wasm: integrity mismatch");
// Unpacked into a directory of its own; nothing is run from it.
const unpacked = mkdtempSync(join(CACHE, "unpack-"));
try {
  const files = ["package/dist/lib.js", "package/dist/tesseract-core.wasm", "package/LICENSE.md"];
  execFileSync("tar", ["-xzf", tarball, "-C", unpacked, ...files], { stdio: "inherit" });
  const from = (f) => join(unpacked, "package", f);
  // The fallback build without SIMD isn't shipped: Quire needs SIMD anyway.
  copyFileSync(from("dist/tesseract-core.wasm"), join(OUT, "tesseract-core.wasm"));
  copyFileSync(from("LICENSE.md"), join(OUT, "LICENSE-tesseract-wasm.txt"));
  // Its own worker's URL, which a bundler would look for; we ship no such file.
  const workerUrl = 'new URL("./tesseract-worker.js", import.meta.url).href';
  const parts = readFileSync(from("dist/lib.js"), "utf8").split(workerUrl);
  if (parts.length !== 2) throw new Error(`lib.js: expected one ${workerUrl}, found ${parts.length - 1}`);
  writeFileSync(join(OUT, "tesseract.js"), parts.join('""'));
} finally {
  rmSync(unpacked, { recursive: true, force: true });
}
console.log(`built ${OUT}`);

const MODELS = join(ROOT, "target", "ocr", "test-models");
rmSync(MODELS, { recursive: true, force: true });
mkdirSync(MODELS, { recursive: true });
for (const name of ["deu", "heb", "jpn", "rus"]) copyFileSync(source(`${name}.traineddata`), join(MODELS, `${name}.traineddata`));
console.log(`test models in ${MODELS}`);
