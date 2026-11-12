// Signing (D38) through the JS API with real WebCrypto keys. Signatures are
// checked with node:crypto here, and with pyHanko (black box) when it is
// installed (`pip install pyhanko`); CI installs it.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync, writeFileSync, mkdtempSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { X509Certificate, createHash, verify } from "node:crypto";
import { Pdf, QuireError, webCryptoSigner } from "../pkg/node.js";

const root = new URL("../../../", import.meta.url).pathname;
const fixture = (name) => readFileSync(join(root, "tests/corpus/sign", name));
const corpus = (name) => readFileSync(join(root, "tests/corpus/generated", name));
const pem = (name) => fixture(name).toString("utf8");

async function key(name, alg) {
  const body = pem(name).replace(/-----[^-]+-----/g, "").replace(/\s+/g, "");
  return crypto.subtle.importKey("pkcs8", Buffer.from(body, "base64"), alg, false, ["sign"]);
}
const rsaKey = () => key("rsa.key", { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" });
const ecKey = () => key("ec.key", { name: "ECDSA", namedCurve: "P-256" });

const hasPyHanko = spawnSync("python3", ["-c", "import pyhanko"]).status === 0;
const dir = mkdtempSync(join(tmpdir(), "quire-sign-"));

function pyhanko(bytes, name) {
  const path = join(dir, name);
  writeFileSync(path, bytes);
  const r = spawnSync("python3", [join(root, "scripts/validate-signatures.py"), join(root, "tests/corpus/sign/ca.pem"), path], { encoding: "utf8" });
  assert.equal(r.status, 0, `pyHanko rejected ${name}:\n${r.stdout}${r.stderr}`);
  return r.stdout.trim().split("\n").map((l) => JSON.parse(l));
}

function byteRange(bytes) {
  const s = Buffer.from(bytes).toString("latin1");
  const m = [...s.matchAll(/\/ByteRange\s*\[\s*(\d+)\s+(\d+)\s+(\d+)\s+(\d+)\s*\]/g)].at(-1);
  return m.slice(1).map(Number);
}

/** A signer that records what it signed. */
function recording(signer) {
  const seen = {};
  return { seen, signer: async (data, info) => { seen.data = data; seen.info = info; seen.sig = await signer(data, info); return seen.sig; } };
}

test("RSA: signs, covers the whole file, verifies", async () => {
  using pdf = Pdf.open(corpus("classic.pdf"));
  const { seen, signer } = recording(webCryptoSigner(await rsaKey()));
  const out = await pdf.sign({ certificate: pem("rsa.pem"), chain: [pem("ca.pem")], signer, reason: "Approved", date: new Date(Date.UTC(2026, 10, 12, 12)) });
  assert.deepEqual(seen.info, { digestAlgorithm: "SHA-256", keyType: "RSA" });
  const [a, b, c, d] = byteRange(out);
  assert.equal(a, 0);
  assert.equal(c + d, out.length);
  const digest = createHash("sha256").update(out.subarray(0, b)).update(out.subarray(c)).digest();
  assert.ok(Buffer.from(seen.data).includes(digest), "messageDigest covers the byte range");
  const pub = new X509Certificate(fixture("rsa.pem")).publicKey;
  assert.ok(verify("sha256", seen.data, pub, Buffer.from(seen.sig)), "signature verifies with the certificate");
  using back = Pdf.open(out, { strict: true });
  assert.deepEqual(back.fields.map((f) => [f.name, f.kind]), [["Signature1", "signature"]]);
  if (hasPyHanko) {
    const [row] = pyhanko(out, "rsa.pdf");
    assert.equal(row.coverage, "ENTIRE_FILE");
  }
});

test("ECDSA visible signature, then a second signature keeps the first valid", async () => {
  using pdf = Pdf.open(corpus("objstm.pdf"));
  const once = await pdf.sign({ certificate: pem("ec.pem"), chain: [pem("ca.pem")], signer: webCryptoSigner(await ecKey()), rect: [40, 40, 260, 100], location: "Test" });
  using pdf2 = Pdf.open(once);
  const twice = await pdf2.sign({ certificate: pem("rsa.pem"), signer: webCryptoSigner(await rsaKey()), digest: "SHA-256" });
  assert.deepEqual(Buffer.from(twice.subarray(0, once.length)), Buffer.from(once));
  if (hasPyHanko) {
    const rows = pyhanko(twice, "twice.pdf");
    assert.deepEqual(rows.map((r) => [r.field, r.coverage]), [["Signature1", "ENTIRE_REVISION"], ["Signature2", "ENTIRE_FILE"]]);
  }
});

test("SHA-384 with ECDSA; DER signatures pass through", async () => {
  using pdf = Pdf.open(corpus("classic.pdf"));
  const k = await ecKey();
  const { seen, signer } = recording(webCryptoSigner(k));
  const out = await pdf.sign({ certificate: fixture("ec.pem"), chain: [fixture("ca.pem")], signer, digest: "SHA-384" });
  assert.equal(seen.info.digestAlgorithm, "SHA-384");
  if (hasPyHanko) pyhanko(out, "ec384.pdf");
});

test("fills, then signs an existing empty field in one update", async () => {
  using pdf = Pdf.open(fixture("empty-sig-field.pdf"));
  const out = await pdf.sign({ certificate: pem("rsa.pem"), chain: [pem("ca.pem")], signer: webCryptoSigner(await rsaKey()), field: "Approval" });
  using back = Pdf.open(out);
  assert.equal(back.fields.length, 1);
  await assert.rejects(back.sign({ certificate: pem("rsa.pem"), signer: webCryptoSigner(await rsaKey()), field: "Approval" }), (e) => e instanceof QuireError && /already signed/.test(e.message));
  if (hasPyHanko) pyhanko(out, "field.pdf");
});

test("timestamp (PAdES B-T) through a callback", { skip: !hasPyHanko && "pyHanko not installed" }, async () => {
  using pdf = Pdf.open(corpus("linearized.pdf"));
  let asked = 0;
  const timestamp = async (req) => {
    asked++;
    const r = spawnSync("python3", [join(root, "scripts/test-tsa.py"), join(root, "tests/corpus/sign")], { input: Buffer.from(req) });
    assert.equal(r.status, 0, String(r.stderr));
    return new Uint8Array(r.stdout);
  };
  const out = await pdf.sign({ certificate: pem("rsa.pem"), chain: [pem("ca.pem")], signer: webCryptoSigner(await rsaKey()), timestamp });
  assert.equal(asked, 1);
  const [row] = pyhanko(out, "ts.pdf");
  assert.equal(row.timestamp, true);
});

test("argument errors", async () => {
  using pdf = Pdf.open(corpus("classic.pdf"));
  const signer = webCryptoSigner(await rsaKey());
  const rejects = (opts, re) => assert.rejects(pdf.sign(opts), (e) => e instanceof QuireError && e.code === "invalid-argument" && (!re || re.test(e.message)));
  await rejects({ certificate: pem("rsa.pem") }, /signer/);
  await rejects({ certificate: pem("rsa.pem"), signer, bogus: 1 }, /bogus/);
  await rejects({ certificate: "nope", signer }, /certificate/);
  await rejects({ certificate: pem("rsa.pem"), signer, rect: [1, 2] }, /rect/);
  await rejects({ certificate: pem("rsa.pem"), signer, digest: "MD5" }, /digest/);
  await rejects({ certificate: pem("rsa.pem"), signer, page: 99 }, /page/);
  await rejects({ certificate: pem("ec.pem"), signer }, /certificate is not|ECDSA/);
  await rejects({ certificate: pem("rsa.pem"), signer, contentsSize: 64 }, /reserved/);
  await rejects({ certificate: pem("rsa.pem"), signer: () => new Uint8Array(0) }, /empty/);
  // A failing signer's error comes through unchanged.
  await assert.rejects(pdf.sign({ certificate: pem("rsa.pem"), signer: async () => { throw new Error("HSM offline"); } }), /HSM offline/);
});

test("encrypted documents cannot be signed", async () => {
  using pdf = Pdf.open(corpus("encrypted-aes128.pdf"), { password: "user" });
  await assert.rejects(pdf.sign({ certificate: pem("rsa.pem"), signer: webCryptoSigner(await rsaKey()) }), (e) => e.code === "unsupported");
});
