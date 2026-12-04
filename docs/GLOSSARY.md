# Glossary

- **Engine** — the Rust core library that reads, edits and writes PDFs.
- **Binding** — a thin layer exposing the engine to one language/runtime (WASM, Python, C ABI).
- **Object model** — parsed PDF objects, xref tables, object streams, encryption.
- **Renderer** — turns a page into pixels, or into vectors (SVG, or a PDF of plain drawing commands); output is pluggable behind a device interface.
- **True redaction** — removing the underlying text/images/paths, not just covering them.
