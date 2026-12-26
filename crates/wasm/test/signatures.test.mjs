// Signature verification (D279) through the optional module of
// quire-pdf-codecs: files signed with the main package's `sign`, and the
// verification fixtures. The timestamp case needs pyHanko, as sign.test.mjs.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { X509Certificate } from "node:crypto";
import * as main from "../pkg/node.js";
import { loadSignatures } from "../../codecs/pkg/signatures-node.js";

const { Pdf, webCryptoSigner } = main;
const root = fileURLToPath(new URL("../../../", import.meta.url));
const codecsPkg = join(root, "crates/codecs/pkg");
const fixture = (name) => readFileSync(join(root, "tests/corpus/sign", name));
const signed = (name) => readFileSync(join(root, "tests/corpus/sign/verify", `${name}.pdf`));
const corpus = (name) => readFileSync(join(root, "tests/corpus/generated", name));
const pem = (name) => fixture(name).toString("utf8");
const der = (name) => new Uint8Array(new X509Certificate(fixture(name)).raw);

const { verifySignatures } = await loadSignatures();

async function key(name, alg) {
  const body = pem(name).replace(/-----[^-]+-----/g, "").replace(/\s+/g, "");
  return crypto.subtle.importKey("pkcs8", Buffer.from(body, "base64"), alg, false, ["sign"]);
}
const rsa = async () => ({ certificate: pem("rsa.pem"), signer: webCryptoSigner(await key("rsa.key", { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" })) });
const ec = async () => ({ certificate: pem("ec.pem"), signer: webCryptoSigner(await key("ec.key", { name: "ECDSA", namedCurve: "P-256" })) });

/** `name` of tests/corpus/generated, signed by `who` under the test CA. */
async function sign(who, opts = {}, name = "classic.pdf") {
  using pdf = Pdf.open(corpus(name));
  return await pdf.sign({ ...await who(), chain: [pem("ca.pem")], ...opts });
}

const roots = () => ({ trustedRoots: pem("ca.pem") });

function only(reports) {
  assert.equal(reports.length, 1);
  return reports[0];
}

const invalidArgument = (re) => (e) => e.name === "QuireError" && e.code === "invalid-argument" && re.test(e.message);

test("RSA: intact and covering the file; no roots, so trust is not checked", async () => {
  const bytes = await sign(rsa, { reason: "Approved", location: "Here", name: "A. Signer", date: new Date(Date.UTC(2026, 10, 12, 12)) });
  const r = only(verifySignatures(bytes));
  assert.equal(r.field, "Signature1");
  assert.equal(r.kind, "signature");
  assert.equal(r.subFilter, "ETSI.CAdES.detached");
  assert.deepEqual(r.integrity, { status: "intact" });
  assert.equal(r.weak, false);
  assert.equal(r.digestAlgorithm, "SHA-256");
  assert.equal(r.signatureAlgorithm, "RSA-PKCS1-v1_5");
  assert.deepEqual(r.coverage, { wholeFile: true, length: bytes.length });
  assert.deepEqual(r.laterChanges, { kind: "none", fields: [] });
  assert.deepEqual(r.trust, { status: "not-checked", revocation: "not-checked" });
  // The claimed time stays the string in the file.
  assert.deepEqual(r.claims, { name: "A. Signer", reason: "Approved", location: "Here", time: "D:20261112120000Z" });
  assert.ok(!("valid" in r));
});

test("dates are Dates and the certificate is bytes", async () => {
  const at = new Date(Date.UTC(2027, 0, 1, 0, 0, 0, 500));
  const r = only(verifySignatures(await sign(rsa), { ...roots(), at }));
  assert.equal(r.trust.status, "trusted");
  assert.deepEqual(r.trust.checkedAt, new Date(Date.UTC(2027, 0, 1)));
  const cert = new X509Certificate(fixture("rsa.pem"));
  assert.deepEqual(r.signer.notBefore, new Date(cert.validFrom));
  assert.deepEqual(r.signer.notAfter, new Date(cert.validTo));
  assert.ok(r.signer.certificate instanceof Uint8Array);
  assert.deepEqual(r.signer.certificate, der("rsa.pem"));
  assert.equal(r.signer.sha256, cert.fingerprint256.replaceAll(":", "").toLowerCase());
  assert.equal(r.signer.keyType, "RSA");
  assert.equal(r.signer.keyBits, 2048);
});

test("ECDSA; bytes may be an ArrayBuffer and roots DER, PEM bytes or arrays", async () => {
  const bytes = await sign(ec);
  const buffer = bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.length);
  for (const trustedRoots of [pem("ca.pem"), der("ca.pem"), fixture("ca.pem"), der("ca.pem").buffer, [der("ca.pem")], [fixture("verify/root.pem").toString(), pem("ca.pem")]]) {
    const r = only(verifySignatures(buffer, { trustedRoots }));
    assert.equal(r.signatureAlgorithm, "ECDSA-P256");
    assert.equal(r.integrity.status, "intact");
    assert.equal(r.trust.status, "trusted");
  }
});

test("`at` defaults to now", async () => {
  const before = Math.floor(Date.now() / 1000) * 1000;
  const r = only(verifySignatures(await sign(rsa), roots()));
  assert.ok(r.trust.checkedAt.getTime() >= before && r.trust.checkedAt.getTime() <= Date.now());
});

test("two signatures: the first stays intact", async () => {
  const once = await sign(ec, {}, "objstm.pdf");
  using pdf = Pdf.open(once);
  const twice = await pdf.sign(await rsa());
  const [first, second] = verifySignatures(twice, roots());
  assert.deepEqual([first.field, second.field], ["Signature1", "Signature2"]);
  assert.deepEqual([first.integrity.status, second.integrity.status], ["intact", "intact"]);
  assert.deepEqual([first.coverage.wholeFile, second.coverage.wholeFile], [false, true]);
  assert.equal(first.coverage.length, once.length);
  assert.equal(first.laterChanges.kind, "signatures");
  assert.equal(second.laterChanges.kind, "none");
  assert.deepEqual([first.trust.status, second.trust.status], ["trusted", "trusted"]);
});

test("a changed byte is altered, and then never trusted", async () => {
  const bytes = await sign(rsa, { reason: "Approved" });
  const at = Buffer.from(bytes).indexOf("(Approved)");
  assert.ok(at > 0);
  bytes[at + 1] ^= 1;
  const r = only(verifySignatures(bytes, roots()));
  assert.equal(r.integrity.status, "altered");
  assert.ok(r.integrity.problem);
  assert.deepEqual(r.trust, { status: "not-checked", reason: "the signature is not intact", revocation: "not-checked" });
  assert.equal(r.laterChanges.kind, "unknown");
});

test("a wrong root, or a time outside the certificate's validity, is untrusted", async () => {
  const bytes = await sign(rsa);
  const wrong = only(verifySignatures(bytes, { trustedRoots: fixture("verify/root.pem").toString() }));
  assert.equal(wrong.integrity.status, "intact");
  assert.equal(wrong.trust.status, "untrusted");
  assert.ok(wrong.trust.reason);
  for (const at of [new Date("1990-01-01T00:00:00Z"), new Date("2090-01-01T00:00:00Z")]) {
    const r = only(verifySignatures(bytes, { ...roots(), at }));
    assert.equal(r.trust.status, "untrusted", at.toISOString());
    assert.deepEqual(r.trust.checkedAt, at);
  }
});

test("a page edit after signing: still intact, later changes \"other\"", async () => {
  using pdf = Pdf.open(await sign(rsa));
  pdf.rotate([1], 90);
  const r = only(verifySignatures(pdf.save({ incremental: true })));
  assert.equal(r.integrity.status, "intact");
  assert.equal(r.coverage.wholeFile, false);
  assert.equal(r.laterChanges.kind, "other");
});

test("certification, a document timestamp and a signature timestamp fixture", () => {
  const opts = { trustedRoots: [pem("ca.pem"), fixture("verify/root.pem").toString()], at: new Date("2027-01-01T00:00:00Z") };
  const [certified] = verifySignatures(signed("certified-p2"), opts);
  assert.deepEqual(certified.certification, { allows: "form-filling" });
  const stamp = verifySignatures(signed("doc-timestamp"), opts).find((r) => r.kind === "document-timestamp");
  assert.ok(stamp.timestampTime instanceof Date && !Number.isNaN(stamp.timestampTime.getTime()));
  const r = only(verifySignatures(signed("timestamp"), opts));
  assert.ok(r.timestamp.time instanceof Date);
  assert.equal(r.timestamp.integrity.status, "intact");
  assert.equal(r.timestamp.trust.status, "trusted");
  assert.deepEqual(r.timestamp.trust.checkedAt, opts.at);
  assert.ok(r.timestamp.signer.notAfter instanceof Date);
  assert.ok(r.timestamp.signer.certificate instanceof Uint8Array);
  // The trusted timestamp dates the signature.
  assert.deepEqual(r.trust.checkedAt, r.timestamp.time);
});

const hasPyHanko = spawnSync("python3", ["-c", "import pyhanko"]).status === 0;

test("timestamp (PAdES B-T) made with `sign`", { skip: !hasPyHanko && "pyHanko not installed" }, async () => {
  const timestamp = async (req) => {
    const r = spawnSync("python3", [join(root, "scripts/test-tsa.py"), join(root, "tests/corpus/sign")], { input: Buffer.from(req) });
    assert.equal(r.status, 0, String(r.stderr));
    return new Uint8Array(r.stdout);
  };
  const before = Date.now() - 60_000;
  const r = only(verifySignatures(await sign(rsa, { timestamp }, "linearized.pdf"), roots()));
  assert.equal(r.integrity.status, "intact");
  assert.equal(r.timestamp.integrity.status, "intact");
  assert.equal(r.timestamp.trust.status, "trusted");
  assert.ok(r.timestamp.time.getTime() >= before && r.timestamp.time.getTime() <= Date.now() + 60_000);
});

test("password", () => {
  const bytes = signed("encrypted");
  assert.equal(only(verifySignatures(bytes, { password: "user" })).integrity.status, "intact");
  assert.throws(() => verifySignatures(bytes), (e) => e.name === "QuireError" && e.code === "password");
  assert.throws(() => verifySignatures(bytes, { password: "nope" }), (e) => e.code === "password");
});

test("an unsigned file gives an empty list; garbage is an error", () => {
  assert.deepEqual(verifySignatures(corpus("classic.pdf")), []);
  for (const bytes of [new Uint8Array(), new TextEncoder().encode("not a PDF at all")]) {
    assert.throws(() => verifySignatures(bytes), (e) => e.name === "QuireError" && typeof e.code === "string" && e.code !== "internal");
  }
});

test("argument errors", () => {
  const bytes = corpus("classic.pdf");
  const rejects = (args, re) => assert.throws(() => verifySignatures(...args), invalidArgument(re));
  rejects([], /bytes/);
  rejects(["%PDF-1.7"], /bytes/);
  rejects([[1, 2, 3]], /bytes/);
  rejects([bytes, null], /object/);
  rejects([bytes, "password"], /object/);
  rejects([bytes, { bogus: 1 }], /bogus/);
  rejects([bytes, { roots: pem("ca.pem") }], /roots/);
  rejects([bytes, { password: 1 }], /password/);
  rejects([bytes, { trustedRoots: 1 }], /trustedRoots/);
  rejects([bytes, { trustedRoots: [pem("ca.pem"), null] }], /trustedRoots/);
  rejects([bytes, { intermediates: {} }], /intermediates/);
  rejects([bytes, { trustedRoots: "nope" }], /root certificate/);
  rejects([bytes, { intermediates: new Uint8Array([1, 2, 3]) }], /intermediate certificate/);
  rejects([bytes, { at: "2027-01-01" }], /at must/);
  rejects([bytes, { at: 1_798_761_600 }], /at must/);
  rejects([bytes, { at: new Date("x") }], /at must/);
});

/** Run an ES module in its own Node process, so nothing is loaded yet. */
function fresh(code, cwd = codecsPkg) {
  const r = spawnSync(process.execPath, ["--input-type=module", "--eval", code], { cwd, encoding: "utf8" });
  assert.equal(r.status, 0, r.stderr);
  return r.stdout;
}

/** The web entry, loaded as `load` says, verifying a fixture. */
const web = (load) => `
  import assert from "node:assert/strict";
  import { readFileSync } from "node:fs";
  import { createServer } from "node:http";
  import { loadSignatures } from "./signatures.js";
  const wasm = readFileSync("quire_signatures_bg.wasm");
  const pdf = readFileSync(${JSON.stringify(join(root, "tests/corpus/sign/verify/rsa.pdf"))});
  ${load}
  const { verifySignatures } = await loading;
  assert.equal(await loadSignatures(), await loading); // loaded once
  assert.equal(verifySignatures(pdf)[0].integrity.status, "intact");
  assert.throws(() => verifySignatures(pdf, { bogus: 1 }), (e) => e.code === "invalid-argument");
  process.stdout.write("ok");
`;

test("the web entry loads from bytes", () => {
  assert.equal(fresh(web("const loading = loadSignatures(wasm);")), "ok");
});

test("the web entry loads from a URL", () => {
  assert.equal(fresh(web(`
    let asked = 0;
    const server = createServer((_, res) => { asked++; res.writeHead(200, { "content-type": "application/wasm" }); res.end(wasm); });
    await new Promise((done) => server.listen(0, "127.0.0.1", done));
    const loading = loadSignatures(new URL(\`http://127.0.0.1:\${server.address().port}/s.wasm\`));
    await loading;
    assert.equal(asked, 1);
    server.close();
  `)), "ok");
});

test("the package exports ./signatures, and \".\" does not load it", () => {
  assert.equal(fresh(`
    import assert from "node:assert/strict";
    import fs from "node:fs";
    import { syncBuiltinESMExports } from "node:module";
    const read = [];
    const readFileSync = fs.readFileSync;
    fs.readFileSync = (path, ...rest) => { read.push(String(path)); return readFileSync(path, ...rest); };
    syncBuiltinESMExports();
    const { loadCodecs } = await import("@sahil_fruitwala/quire-pdf-codecs");
    await loadCodecs();
    assert.ok(read.some((p) => p.endsWith("quire_codecs_bg.wasm")));
    assert.ok(!read.some((p) => p.includes("signatures")), read.join());
    const { loadSignatures } = await import("@sahil_fruitwala/quire-pdf-codecs/signatures");
    await loadSignatures();
    assert.ok(read.some((p) => p.endsWith("quire_signatures_bg.wasm")));
    assert.match(import.meta.resolve("@sahil_fruitwala/quire-pdf-codecs/quire_signatures_bg.wasm"), /quire_signatures_bg\\.wasm$/);
    process.stdout.write("ok");
  `), "ok");
  // The web entry of "." fetches nothing of the signatures module either.
  for (const file of ["index.js", "node.js", "quire_codecs.js"]) {
    assert.doesNotMatch(readFileSync(join(codecsPkg, file), "utf8"), /signatures/, file);
  }
});

test("the main package is unchanged by it", () => {
  const pkg = JSON.parse(readFileSync(join(root, "crates/wasm/pkg/package.json"), "utf8"));
  assert.deepEqual(Object.keys(pkg.exports), [".", "./quire_bg.wasm"]);
  assert.deepEqual(Object.keys(main).filter((k) => /verify|loadSignatures/i.test(k)), []);
});
