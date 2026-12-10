# Contributing to Quire

Thanks for helping. Bug reports, fixes, tests and documentation are all welcome. For a large feature or a design change, open an issue first so we can agree on the approach before you write code.

## Licence of contributions

Quire is licensed under MIT OR Apache-2.0 (see [`LICENSE-MIT`](LICENSE-MIT) and [`LICENSE-APACHE`](LICENSE-APACHE)). Unless you explicitly state otherwise, any contribution you intentionally submit for inclusion in Quire, as defined in the Apache-2.0 licence, is dual licensed the same way, without any additional terms or conditions. There is no CLA.

## The clean-room rule (read this first)

Quire is written clean-room so it can stay permissively licensed. Read [`docs/CLEAN_ROOM.md`](docs/CLEAN_ROOM.md) before you write engine code. In short:

- Work from the PDF specification (ISO 32000), other public standards and format documentation, and permissively licensed code (MIT, Apache-2.0, BSD, Zlib, ISC, CC0).
- **Do not read, copy, port or paraphrase code from MuPDF, Ghostscript, Poppler, Xpdf, iText, PDFium or any GPL, AGPL, LGPL, MPL or source-available PDF library**, including snippets quoted in forums or issues. Running those tools as black boxes to compare output is fine.
- This applies equally to code written with an AI assistant. You are responsible for what you submit.
- If you are unsure about the origin of something, say so in the pull request.

By submitting a contribution you confirm that you wrote it (or have the right to submit it under the licences above) and that it follows this rule.

## Dependencies

Every dependency must be permissively licensed; `cargo deny check` enforces this and rejects GPL, AGPL, LGPL and MPL crates. A new dependency needs:

1. an entry in [`THIRD_PARTY_NOTICES`](THIRD_PARTY_NOTICES) with its licence, and
2. a regenerated [`THIRD_PARTY_LICENSES`](THIRD_PARTY_LICENSES): run `python3 scripts/gen-licenses.py` (CI runs it with `--check`).

The WASM binary has a hard size budget (2.5 MiB, enforced by `scripts/build-wasm.sh`), so new dependencies in the core need a strong reason.

## Building and testing

The README's *Development* section has the full list. The usual checks before a pull request:

```sh
cargo fmt --all --check
cargo clippy --workspace -- -D warnings
cargo test --workspace
cargo deny check
python3 scripts/gen-licenses.py --check
./scripts/ci-local.sh rust wasm     # the same gates CI runs
```

The toolchain is pinned in `rust-toolchain.toml`. Parser and decoder changes should keep the fuzz targets (`fuzz/`) working, and bug fixes should come with a regression test; a small PDF in `tests/corpus/generated` is ideal. Don't add third-party PDFs to the repository: their licences are unknown. Generate a fixture instead (`scripts/gen-corpus.py`).

## Design decisions

Notable design choices are recorded in [`docs/DECISIONS.md`](docs/DECISIONS.md) (referred to as D1, D2, and so on). If your change makes or reverses a decision, add or update an entry.

## Pull requests

- Keep a pull request to one change, with a clear description of what and why.
- Match the existing style; `cargo fmt` and clippy must pass.
- Update the docs (`README.md`, `docs/GUIDE.md`, `crates/wasm/js/api.d.ts`) when behaviour or the public API changes. The JS API follows semver.
- Be kind. Reviews are about the code.

## Reporting security problems

Please don't open a public issue for a vulnerability. See [`SECURITY.md`](SECURITY.md).
