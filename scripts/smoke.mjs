// End-to-end check: Node imports the built package and calls into Rust.
import assert from "node:assert/strict";
import { version, looksLikePdf } from "../crates/wasm/pkg/node.js";

assert.equal(typeof version(), "string");
assert.equal(looksLikePdf(new TextEncoder().encode("%PDF-1.7\n")), true);
assert.equal(looksLikePdf(new Uint8Array([1, 2, 3])), false);
// Full API tests: node --test crates/wasm/test/*.test.mjs
console.log(`smoke ok: quire ${version()}`);
