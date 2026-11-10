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

## Enforcement
- CI runs `cargo deny` with a license allowlist; any GPL/AGPL/LGPL crate fails the build.
- New dependencies are recorded in `THIRD_PARTY_NOTICES` with their license.
