# Clean-Room Policy

Copyright protects code, not ideas or the PDF format. This policy keeps the engine's provenance clean.

## Allowed references
- ISO 32000 (PDF 1.7 / 2.0) specification and errata; Adobe/PDF Association technical notes.
- Public articles, talks, and format documentation (JPEG, Flate/zlib RFC 1950/1951, TrueType/OpenType, CFF).
- Permissively licensed code (MIT, Apache-2.0, BSD, Zlib) — attribution kept in `THIRD_PARTY_NOTICES`.
- Running any tool (including MuPDF) as a black box for benchmarks and output comparison.
- The author's own non-MuPDF filemite code (page-range parser, UI, tests).

## Forbidden while writing engine code
- Reading source of MuPDF, Ghostscript, Poppler, Xpdf, iText, or any GPL/AGPL PDF library.
- Porting filemite's MuPDF engine-layer code.
- Applies equally to human and AI-generated code.

## Closed-source use
Quire is open source under the Quire Attribution License and is also used in closed-source products, so every reference and dependency must allow use in a closed-source product.
- Reading or borrowing code is limited to licences that allow that: MIT, MIT-0, Apache-2.0, BSD-2/3-Clause, ISC, Zlib, BSL-1.0, CC0, IJG, Unicode, FTL (the `deny.toml` allowlist; FTL, the FreeType Project licence, covers the FreeType-derived code inside skrifa). Bundled fonts: OFL-1.1 or Apache-2.0 only. Bundled data (such as Adobe's CMaps, D107): a licence on that allowlist, shipped with its notice.
- Never read code under GPL, AGPL, LGPL, MPL, EPL, CDDL, SSPL, "source-available" or unclear licences, including forks, ports and snippets copied from them (e.g. forum answers quoting MuPDF or Poppler).
- MuPDF is used only as a black box (run it, compare outputs). Not its source, not ports of it.
- Renderer, font, colour and decoder work cites specs (ISO 32000, ITU T.4/T.6/T.88/T.800, OpenType, CFF, Type 1, ICC) or papers and blogs in the decision that records it.

## Enforcement
- CI runs `cargo deny` with a license allowlist; any GPL/AGPL/LGPL crate fails the build.
- New dependencies are recorded in `THIRD_PARTY_NOTICES` with their license.

## Verifying it (`scripts/clean-room-check.sh`)
The check reads only Quire's files and build artefacts, offline (it runs in a network namespace
when the OS allows). It never fetches, opens or prints MuPDF source, so running it, by a person or
an AI session, cannot bring MuPDF code into the working context.
- **deps:** no MuPDF/other-engine package in any lockfile, manifest or `cargo metadata`.
- **source:** no `fz_*`/`pdf_*` API names, MuPDF source paths or file names, "ported from" wording,
  Artifex or AGPL text in code, tests or scripts. Plain "MuPDF" mentions in code are listed for a
  person to confirm each states observable behaviour only.
- **artefacts:** no MuPDF symbols or strings in `.wasm`, native libraries, npm tarballs or wheels
  (archives are opened in memory). Pass built files with `--artefact`.
- **history:** no commit ever added the above.
- **fingerprints (optional):** the only check that sees a hand-typed, renamed port. Someone on a
  separate machine who may hold the MuPDF tree runs `--make-fingerprints DIR -o mupdf.fp` (64-bit
  hashes of normalised token windows; no text can be recovered). Here, `--fingerprints mupdf.fp`
  reports Quire files that overlap, by Quire path only. Never make the file in a Quire session.
- `--log docs/CLEAN_ROOM_LOG.md` appends a timestamped result line; the log is committed.
- `--self-test` shows each detector fires, using fixtures that are not MuPDF.
