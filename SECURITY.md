# Security policy

Quire parses untrusted files, so security reports are taken seriously.

## Reporting a vulnerability

Please report vulnerabilities **privately**, not in a public issue or pull request. Use GitHub's private vulnerability reporting: open the repository's **Security** tab and choose **Report a vulnerability**.

Include, if you can:

- the affected version (`version()`, the npm package version or the commit),
- a minimal file or script that reproduces the problem (a crash, a hang, unbounded memory use, a wrong signature or decryption result, redacted content that is still recoverable, and so on),
- what you expected and what happened, and the impact you see.

You can expect an acknowledgement within a few working days. We'll confirm the issue, work on a fix, and agree a disclosure date with you; we aim to publish fixes promptly and credit reporters who want credit. This is a volunteer-maintained project, so these are goals rather than guarantees.

## Supported versions

Fixes go to the latest release. Older versions are not patched; upgrade to the current release.

## What counts as a vulnerability

Quire aims to be safe on hostile input: parsing runs under resource limits, and malformed files should produce typed errors or warnings, never a crash. These are in scope:

- a panic, abort or WASM trap on any input (the engine reports internal errors as bugs),
- memory use, CPU time or output size that escapes the documented limits,
- memory-safety problems in the `unsafe` code or the C ABI (`crates/ffi`),
- incorrect results in security features: signature validation or creation, encryption and decryption, and redaction that leaves the removed content recoverable,
- supply-chain problems in the published packages.

Out of scope: features the documentation lists as unsupported, and issues that need a modified build of the library or a malicious host environment.

## Hardening notes

- `cargo deny` gates dependencies on licence, bans and known advisories; the engine is fuzzed (`fuzz/`).
- Redaction removes the underlying content, but always check the output of a redaction in your own pipeline before you publish it.
