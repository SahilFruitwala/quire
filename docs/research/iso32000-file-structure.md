# ISO 32000 file-structure checklist for the skeleton reader and writer

Resolves issue #3. Scope: what the skeleton must **accept** (reader) and **emit** (writer) to open, merge and save modern unencrypted PDFs — classic xref tables, xref streams, object streams, Flate only, lenient xref reconstruction, encrypted files detected and rejected, merge carrying pages and their resources only.

Clean-room: everything here comes from the specification text and public format documentation listed under [Sources](#sources). No PDF library source code was consulted.

## How to read this

- **Clause** numbers are ISO 32000-1:2008 (PDF 1.7). Clause 7, 14.4 and Annexes C/F/H carry the same top-level numbers in ISO 32000-2:2020 (PDF 2.0); where the two editions are known to differ, the row says so as **2.0:**. See [Verification status](#verification-status) for what was and was not checked against the 2.0 text.
- **Reader / Writer** columns: `Req` = required for the skeleton, `Opt` = optional (later milestone), `Lenient` = required, but only in the default lenient mode (D10) and with a structured warning, `Never` = the writer must not emit it, `—` = not applicable.
- "Writer" means a **full rewrite** save (one body, one cross-reference section). Incremental-append saving is out of the skeleton; see note [N9](#n9-save-strategy-full-rewrite-now-incremental-later).

## Checklist

### A. Header, `startxref`, `%%EOF`

| # | Item | Reader | Writer | Clause |
|---|------|--------|--------|--------|
| A1 | First line `%PDF-1.N`, N = 0–7. **2.0:** also `%PDF-2.0`. | Req | Req | 7.5.2 |
| A2 | Unknown later version (e.g. `1.9`, `2.1`): keep going, warn. A reader "may be able to process" later versions. | Req | — | 7.5.2, I.2 |
| A3 | Binary-marker comment as line 2: `%` followed by at least four bytes ≥ 128, when the file contains binary data. | Ignore (it is a comment) | Req | 7.5.2 |
| A4 | Header not at byte 0: accept anywhere in the first 1024 bytes. | Lenient | Never | PDF Ref 1.7 App. H note 13 |
| A5 | Header of the form `%!PS-Adobe-N.n PDF-M.m`. | Opt | Never | PDF Ref 1.7 App. H note 14 |
| A6 | Last line is `%%EOF`; the two lines before it are `startxref` and a decimal byte offset. Reader reads the file from its end. | Req | Req | 7.5.5 |
| A7 | `%%EOF` not last: accept anywhere in the last 1024 bytes (trailing junk, missing final EOL). | Lenient | Never | PDF Ref 1.7 App. H note 18 |
| A8 | `startxref` offset points at the `xref` keyword (classic) **or** at the `N G obj` of a cross-reference stream. Reader must peek to tell which. | Req | Req | 7.5.5, 7.5.8.1 |
| A9 | `startxref` missing, or its offset does not land on `xref` / an `/XRef` stream: fall back to reconstruction (section I). | Lenient | — | Annex C.2 (last bullet) |
| A10 | Lines are ended by CR, LF or CRLF. Non-stream lines ≤ 255 bytes is only a NOTE; do not enforce on read. Writer should stay under it where practical. | Req | Opt | 7.5.1; App. H note 12 |
| A11 | Effective version = catalog `/Version` if present and later than the header, else the header. `/Version` is a **name** (`/1.7`). | Req | Opt (see N10) | 7.5.2, 7.7.2 Table 28 |

### B. Lexical conventions and objects

| # | Item | Reader | Writer | Clause |
|---|------|--------|--------|--------|
| B1 | Six white-space bytes: 00, 09, 0A, 0C, 0D, 20. Any run is one separator. CR, LF, CRLF are each one EOL. | Req | Req | 7.2.2 Table 1 |
| B2 | Ten delimiters `( ) < > [ ] { } / %` end the preceding token. Everything else, including bytes ≥ 128, is a regular character. Case-sensitive. | Req | Req | 7.2.2 Table 2 |
| B3 | Comment: `%` to end of line, outside strings and streams; acts as one white-space character. Not preserved on save. | Req | Only header, binary marker, `%%EOF` | 7.2.3 |
| B4 | No comments inside a cross-reference table or stream. | Lenient (skip them) | Never | 7.5.8.4 (closing bullets) |
| B5 | Booleans `true` / `false`; `null`. | Req | Req | 7.3.2, 7.3.9 |
| B6 | Integer: optional sign, one or more digits. Real: optional sign, digits with a leading, trailing or embedded `.` (`4.`, `-.002`). No radix, no exponent. An integer is acceptable wherever a real is expected. | Req | Req | 7.3.3 |
| B7 | Literal string `( … )`: balanced parentheses nest unescaped; escapes `\n \r \t \b \f \( \) \\ \ddd` (1–3 octal digits, overflow ignored); backslash before any other byte is dropped; backslash + EOL is a line continuation; a raw EOL in the string reads as a single LF. | Req | Req (see N2) | 7.3.4.2 Table 3 |
| B8 | Hex string `< … >`: white space ignored; odd digit count means a trailing `0`. | Req | Req | 7.3.4.3 |
| B9 | Name `/…`: `#xx` is a two-hex-digit escape (PDF 1.2+). `/` alone is the valid empty name. NUL cannot be part of a name. Names compare by decoded bytes. | Req | Req | 7.3.5 |
| B10 | Writing names: escape `#`, white space, delimiters, and (recommended) anything outside `!`–`~` as `#xx`. | — | Req | 7.3.5 rules a–c |
| B11 | `#` not followed by two hex digits (PDF 1.1-era names like `/A#B`): keep the `#` literally. | Lenient | Never | PDF Ref 1.7 App. H note 3 |
| B12 | Array `[ … ]`, heterogeneous, nestable, may be empty. | Req | Req | 7.3.6 |
| B13 | Dictionary `<< … >>`: keys are names; unordered; a `null` value means the key is absent. Duplicate keys are forbidden. | Req; duplicates Lenient (pick one policy, warn) | Req; never emit `null` values or duplicates | 7.3.7 |
| B14 | Indirect object `N G obj … endobj`: N positive, G non-negative. Reference `N G R`. | Req | Req | 7.3.10 |
| B15 | A reference to an undefined or free object is **not an error**; it is the null object. | Req | — | 7.3.9, 7.3.10 |
| B16 | Any value may be direct or indirect unless a table says otherwise. | Req | Req | 7.3.10 |
| B17 | Stream = direct dictionary + `stream` + EOL + bytes + `endstream`. Streams are always indirect objects. | Req | Req | 7.3.8.1 |
| B18 | EOL after `stream` is CRLF or LF, **never CR alone**. | Req; CR-alone and trailing spaces Lenient | Req (emit LF) | 7.3.8.1 |
| B19 | `/Length` = number of encoded bytes between that EOL and `endstream`. An extra EOL before `endstream` is allowed and not counted. | Req | Req (emit the EOL) | 7.3.8.2 Table 5 |
| B20 | `/Length` may be an indirect reference, including one defined after the stream. | Req (see N1) | Opt; emit direct | 7.3.10 Example 3 |
| B21 | `/Length` wrong or unresolvable: scan forward for `endstream`. | Lenient | — | Annex C.2 (last bullet) |
| B22 | Only white space between `endstream` and `endobj`. Missing `endobj` / `endstream`. | Lenient | Never | 7.3.8.1 |
| B23 | External-file streams (`/F`, `/FFilter`, `/FDecodeParms`): inline bytes are ignored by definition. Skeleton treats the object as opaque. **2.0:** these keys are deprecated on cross-reference streams (Arlington model). | Opt | Never | 7.3.8.2 Table 5 |

### C. Filters needed for structure

The skeleton only has to **decode** cross-reference streams and object streams. Page content, images and fonts are copied as raw encoded bytes with their dictionaries, so no other filter needs an implementation for merge/save.

| # | Item | Reader | Writer | Clause |
|---|------|--------|--------|--------|
| C1 | `/Filter` is a name or an array (possibly empty); array order is decode order. | Req | Req | 7.3.8.2 Table 5, 7.4.1 |
| C2 | `/DecodeParms` is a dictionary or an array parallel to `/Filter`, with `null` for filters without parameters; may be omitted when all defaults. | Req | Req | 7.3.8.2 Table 5 |
| C3 | `FlateDecode`: zlib-wrapped deflate (RFC 1950 / 1951). | Req | Req | 7.4.4.1 |
| C4 | Unencoded (no `/Filter`) xref and object streams. | Req | Opt | 7.5.8, App. H note 20 |
| C5 | Other filters on xref/object streams (ASCIIHex, ASCII85, LZW, RunLength). The spec's own examples use ASCIIHex "for readability"; Acrobat supports only Flate or none on xref streams. | Opt (typed "unsupported filter" error) | Never | 7.4.2–7.4.5; App. H note 20 |
| C6 | `Crypt` filter on an xref stream is forbidden. | Reject | Never | 7.5.8.2 |
| C7 | Predictor parameters: `Predictor` (default 1), `Colors` (1), `BitsPerComponent` (8), `Columns` (1). | Req | Opt | 7.4.4.3 Table 8 |
| C8 | PNG predictors, `Predictor` ≥ 10: every row starts with a tag byte choosing None/Sub/Up/Average/Paeth; the actual 10–15 value is irrelevant on decode. | Req | Opt (Up, `Predictor 12`) | 7.4.4.4 Tables 9, 10 |
| C9 | TIFF Predictor 2: no tag byte, per-component horizontal differencing. | Opt (8-bit is trivial) | Never | 7.4.4.4 |
| C10 | Abbreviated filter names (`Fl`, `AHx`, …) and `/DP` for `/DecodeParms` outside inline images. | Opt | Never | PDF Ref 1.7 App. H notes 7, 9 |

### D. Classic cross-reference table and trailer

| # | Item | Reader | Writer | Clause |
|---|------|--------|--------|--------|
| D1 | Section = `xref` line, then one or more subsections. Subsection header `first count`. Subsections may appear in any order. | Req | Req (exactly one subsection, starting at 0) | 7.5.4 |
| D2 | Entry is exactly 20 bytes: `nnnnnnnnnn ggggg n` or `… f`, then a 2-byte EOL (`SP CR`, `SP LF` or `CR LF`). | Req | Req (emit `SP LF` or `CR LF`) | 7.5.4 |
| D3 | 19-byte entries (bare LF), extra spaces, entries not on 20-byte strides. | Lenient (tokenise instead of fixed-stride) | Never | field experience; cf. H.2 NOTE |
| D4 | In-use entry: 10-digit byte offset from the start of the file, 5-digit generation. | Req | Req | 7.5.4 |
| D5 | Free entry: next free object number + generation to use on reuse. Object 0 is always free, generation 65535, head of the free list; the tail links back to 0. | Req (treat as null; the list itself can be ignored) | Req (object 0 only when numbering is dense) | 7.5.4 |
| D6 | The whole table covers every object number 0 … Size−1. | Lenient (gaps = free) | Req | 7.5.4; App. H note 17 |
| D7 | Same object number in two subsections of one section: forbidden; Acrobat uses the first one seen. | Lenient (first wins) | Never | 7.5.4; App. H note 15 |
| D8 | New files: all generations 0 except object 0. Max generation 65535. | Req | Req | 7.3.10, 7.5.4 |
| D9 | `trailer` keyword + dictionary, then `startxref`. | Req | Req | 7.5.5 |
| D10 | `/Size`: integer, **direct**, = highest object number + 1 across all sections. Entries with a number ≥ Size are ignored. | Req | Req | 7.5.5 Table 15 |
| D11 | `/Root`: required, **indirect** reference to the catalog. | Req | Req | Table 15 |
| D12 | `/Prev`: byte offset of the previous section. The 32000-1 text says "shall be an indirect reference", which is a known typo; it is a direct integer (every example, and the Arlington model, agree). | Req | Never (full rewrite) | Table 15 |
| D13 | `/Info`: optional, indirect in 1.x. **2.0:** Info dictionary deprecated apart from `CreationDate` / `ModDate`; need not be indirect. | Opt | Opt | Table 15, 14.3.3 |
| D14 | `/ID`: array of two byte strings. Optional but "should be used" in 1.x; required when `/Encrypt` is present. **2.0:** required always. | Opt | Req (see N8) | Table 15, 14.4 |
| D15 | `/Encrypt`: presence means the document is encrypted. | Req (detect, section H) | Never | Table 15, 7.6.1 |
| D16 | Classic tables cap the file at 10^10 bytes (10-digit offsets). | — | Req (error, or switch to an xref stream) | Annex C.2 |

### E. Cross-reference streams

| # | Item | Reader | Writer | Clause |
|---|------|--------|--------|--------|
| E1 | A stream object with `/Type /XRef` replaces both table and trailer; its dictionary carries the trailer keys. No `xref` / `trailer` keywords in a pure xref-stream file. | Req | Opt (required if object streams are written) | 7.5.8.1 |
| E2 | `/Size` required. `/W` required: three integers, the byte width of each field. `/Index`: pairs `first count`, ascending, non-overlapping, default `[0 Size]`. | Req | Req when E1 | 7.5.8.2 Table 17 |
| E3 | All Table 17 values, the elements of `/W` and `/Index`, and `/Filter` / `/DecodeParms` are direct. **2.0:** `/Length` must be direct too (pdf-issues #246, via Arlington). | Req | Req | 7.5.8.2 |
| E4 | Fields are big-endian. A zero width means the field is absent and takes its default: type defaults to **1**; field 3 of a type 1 entry defaults to 0. | Req | Req | 7.5.8.2, 7.5.8.3 Table 18 |
| E5 | Type 0 = free (next free object, next generation). Type 1 = in use, uncompressed (byte offset, generation). Type 2 = compressed (object-stream number, index within it; generation is implicitly 0). | Req | Req | Table 18 |
| E6 | Any other type value is a reference to the null object, not an error. | Req | Never | 7.5.8.3 |
| E7 | The xref stream is an indirect object and has an entry for itself (normally in itself). | Req | Req | 7.5.8.3 |
| E8 | The xref stream is never encrypted, nor are strings in its dictionary. | Req | — | 7.5.8.2 |
| E9 | `/Prev` gives the offset of the previous xref stream. | Req | Never (full rewrite) | Table 17 |
| E10 | Offsets may exceed the 32-bit integer limit; widen `/W[1]` as needed. | Req (64-bit offsets, cap width at 8) | Req | App. H note 21; Annex C.2 |
| E11 | `/Prev` chains that mix classic sections and xref streams. Not described by the spec outside hybrid files, but produced by incremental updaters. | Lenient | Never | field experience |

### F. Object streams

| # | Item | Reader | Writer | Clause |
|---|------|--------|--------|--------|
| F1 | `/Type /ObjStm`, `/N` (object count), `/First` (offset of the first object in the decoded data). | Req | Opt | 7.5.7 Table 16 |
| F2 | Decoded data = N pairs `objnum offset` (offset relative to `/First`, increasing), then the objects, with no `obj` / `endobj`. | Req | Opt | 7.5.7 |
| F3 | Reader must use `/First` to find the objects rather than assuming they start right after the pairs. | Req | Writer puts the first object immediately after the last offset | 7.5.7 |
| F4 | Lookup goes xref type 2 entry → stream number + index. `/Extends` is not needed for lookup. | Req; `/Extends` Opt (ignore, guard against cycles) | Never emit `/Extends` | 7.5.7 |
| F5 | Must **not** be stored in an object stream: stream objects; objects with generation ≠ 0; the encryption dictionary; the object holding an object stream's own `/Length`. In linearized files also the catalog, the linearization dictionary and page objects. | Lenient on violations | Req | 7.5.7 |
| F6 | An object in an object stream must not consist solely of a reference. | Lenient | Req | 7.5.7 |
| F7 | Object streams and compressed objects always have generation 0. | Req | Req | 7.5.7 |
| F8 | Index in the type 2 entry disagrees with the pair table. | Lenient (trust the object number in the pair table) | — | field experience |
| F9 | Keep each stream small: Acrobat caps at 200 objects per stream (100 when linearized). | — | Opt (recommended) | 7.5.7 NOTE 4; App. H note 19 |

### G. Updates, hybrid files, linearization

| # | Item | Reader | Writer | Clause |
|---|------|--------|--------|--------|
| G1 | Incremental updates append body + xref section + trailer + `%%EOF`. The newest section is found from the final `startxref`; older ones via `/Prev`. The most recent definition of each object wins. | Req | Never (N9) | 7.5.6 |
| G2 | A free entry in a newer section deletes an object defined in an older one. | Req | — | 7.5.6 |
| G3 | Each update trailer repeats every entry of the previous trailer, so the newest trailer alone is authoritative for `/Root`, `/Info`, `/ID`, `/Encrypt`. | Req | — | 7.5.6 |
| G4 | `/Prev` loops, offsets outside the file, offsets not landing on a section. | Lenient (visited set; then reconstruct) | — | D10 |
| G5 | Hybrid-reference file: a classic trailer carrying `/XRefStm`. Lookup order per section is: its table, then its `/XRefStm` stream, then `/Prev`. | Req | Never | 7.5.8.4 Table 19 |
| G6 | In a hybrid file the "hidden" objects have a free entry (generation 65535) in an older classic section; the xref-stream entry must win over that. G5's order gives this for free. | Req | — | 7.5.8.4 |
| G7 | `/Prev` inside the xref stream reached through `/XRefStm` is "not meaningful"; do not follow it. | Req | — | Table 17 |
| G8 | Linearized file: read it as an ordinary PDF. The final `startxref` points at the first-page section near the top of the file, whose `/Prev` points at the main section near the end; a non-linearizing reader treats that as update + original. | Req | — | F.3.4, F.3.11 |
| G9 | The `startxref 0` / `%%EOF` after the first-page trailer is a dummy and is ignored. Never take the *first* `startxref` in a file. | Req | — | F.3.4 |
| G10 | Linearization dictionary (`/Linearized`, first object, within the first 1024 bytes) and hint streams: ignore. If `/L` ≠ actual file length, the file is not linearized anyway. | Opt (detect, for reporting) | Never (must not survive a save) | F.3.3 Table F.1 |
| G11 | The main trailer of a linearized file may hold only `/Size`; `/Root` lives in the first-page trailer. Another reason to merge trailer keys newest-first rather than read one trailer. | Req | — | F.3.11 |

### H. Encryption detection

| # | Item | Reader | Writer | Clause |
|---|------|--------|--------|--------|
| H1 | The document is encrypted if and only if the trailer dictionary (or xref-stream dictionary) has `/Encrypt`. | Req | — | 7.6.1, Table 15 |
| H2 | Reject with a typed "encrypted" error before resolving any other object. | Req | — | D-scope |
| H3 | In reconstruction mode there may be no trusted trailer: check every recovered trailer / `/XRef` dictionary for `/Encrypt`. | Lenient | — | — |
| H4 | Still readable without the key: all structure (numbers, names, booleans, arrays, dictionaries, references), cross-reference tables and streams, the `/ID` strings, the encryption dictionary and its strings. | Opt (for diagnostics) | — | 7.6.1, 7.5.8.2 |
| H5 | **Not** readable: every string and every stream's data — including object streams as a whole, so in a modern encrypted file the catalog and page tree are usually opaque. | — | — | 7.6.1, 7.5.7 |
| H6 | The encryption dictionary cannot be in an object stream, so `/Filter`, `/V`, `/Length` can be reported in the error. | Opt | — | 7.5.7, Table 20 |
| H7 | Unencrypted document with only embedded files encrypted through crypt filters: still has `/Encrypt`; skeleton rejects it like any other. | Req (reject) | — | 7.6.1, 7.6.5 |

### I. Reconstruction of damaged files

| # | Item | Reader | Writer | Clause |
|---|------|--------|--------|--------|
| I1 | Rebuild the table by scanning the file for `N G obj`. The spec sanctions this; generations of deleted objects are lost. | Lenient | — | Annex C.2 (last bullet) |
| I2 | For a duplicated object number, the definition **latest in the file** wins (matches append-only updates). | Lenient | — | 7.5.6 (by implication) |
| I3 | Recover `/Root` from the last `trailer` dictionary or `/XRef` stream dictionary found; failing that, from an object with `/Type /Catalog`. | Lenient | — | — |
| I4 | Objects inside object streams are invisible to a byte scan: decode every `/Type /ObjStm` found and index its pair table. | Lenient | — | 7.5.7 |
| I5 | Stream extents during the scan cannot rely on indirect `/Length`; find `endstream`. | Lenient | — | Annex C.2 |
| I6 | To make files rebuildable: put object identifiers, `endobj` and `endstream` at the start of a line. | — | Req | Annex C.2 (last bullet) |

### J. Catalog and page tree

| # | Item | Reader | Writer | Clause |
|---|------|--------|--------|--------|
| J1 | Catalog: `/Type /Catalog` required; `/Pages` required and indirect. **2.0:** catalog is Table 29. | Req; missing `/Type` Lenient | Req | 7.7.2 Table 28 |
| J2 | Page tree node: `/Type /Pages`, `/Kids` (array of indirect references), `/Count` (number of **leaf** descendants), `/Parent` (required except in the root, forbidden in the root, indirect). | Req | Req | 7.7.3.2 Table 29 |
| J3 | "Conforming products shall be prepared to handle any form of tree structure": arbitrary depth and fan-out, unbalanced. | Req | A single flat node is valid | 7.7.3.1 |
| J4 | Products need not preserve the tree's shape. | — | Req (rebuild the tree) | 7.7.3.2 |
| J5 | Page object: `/Type /Page`, `/Parent` (indirect) required; `/Resources` and `/MediaBox` required but inheritable. | Req | Req | 7.7.3.3 Table 30 |
| J6 | Exactly four inheritable attributes: `/Resources`, `/MediaBox`, `/CropBox`, `/Rotate`. Nothing else inherits. | Req | Req (flatten onto each page, N7) | 7.7.3.3, 7.7.3.4 |
| J7 | Defaults: `/CropBox` = MediaBox; `/Rotate` = 0 (must be a multiple of 90). A page that needs no resources has an empty `/Resources`. | Req | Req | Table 30 |
| J8 | `/Contents`: one stream or an array of streams, concatenated; absent = empty page. Never write an empty array. | Req (carry as-is) | Req | Table 30 |
| J9 | `/Count` wrong, `/Type` missing, cycles in `/Kids`, a kid listed twice, missing `/Parent`. | Lenient (walk `/Kids`, recount, visited set, depth limit) | Never | D10 |
| J10 | Missing `/MediaBox` with nothing to inherit. | Lenient (warn, default) | Never | field experience |
| J11 | Zero-page document (`/Kids []`, `/Count 0`): not ruled out by the text, but not reliably opened by viewers. | Req (open) | Avoid | 7.7.3.2 |

### K. Implementation limits (Annex C)

32000-1 Annex C is "Implementation Limits" (normative-style "should"). **2.0:** Annex C is "Advice on maximising portability" (informative).

| # | Item | Reader | Writer | Clause |
|---|------|--------|--------|--------|
| K1 | Integers: 32-bit signed range is the *minimum* to accommodate. | Req (use 64-bit; overflow → real or error, never wrap) | Req | C.2 Table C.1 |
| K2 | Reals: about ±3.403×10^38, ~5 fractional digits. | Req | Req (no exponent form, bounded digits) | C.2, 7.3.3 |
| K3 | Names: 127 bytes after `#` decoding. | Lenient (accept longer) | Req (never generate longer; pass existing ones through) | C.2, 7.3.5 |
| K4 | Strings: 32,767 bytes applies only inside content streams. | No limit beyond D10 caps | — | C.2 |
| K5 | Indirect objects: 8,388,607. | Lenient (configurable cap, D10) | Warn above it | C.2 |
| K6 | Generation number ≤ 65535. | Req | Req | 7.5.4 |
| K7 | File size ≤ 10^10 bytes with a classic table; no limit with xref streams. | Req | Req (D16) | C.2 |
| K8 | Page size 3–14,400 units per side. | Do not enforce | Do not enforce | C.2 |

### L. Minimal valid output

A conforming file from the skeleton writer needs exactly this (Annex H.2 minus its optional extras):

1. `%PDF-1.x` line and the binary-marker comment line (A1, A3).
2. Catalog `<< /Type /Catalog /Pages P 0 R >>`.
3. Page tree root `<< /Type /Pages /Kids [...] /Count n >>` with no `/Parent`.
4. Each page `<< /Type /Page /Parent P 0 R /MediaBox [...] /Resources << ... >> >>`, plus `/Contents` if it has any.
5. One cross-reference section covering objects 0 … Size−1, object 0 free with generation 65535.
6. Trailer with `/Size`, `/Root`, and `/ID` (recommended in 1.x, required in 2.0).
7. `startxref`, the offset, `%%EOF`.

## Notes on tricky points

### N1. Parsing a stream needs the object resolver

`/Length` may be an indirect reference (B20), may be defined *after* the stream, and nothing stops that integer living in an object stream (only an object stream's *own* length is barred, F5). So "parse object at offset X" can recurse into "resolve object Y", which can require decoding another object stream. The parser therefore needs a resolver handle, a recursion guard, and the `endstream` scan as a fallback (B21). During reconstruction (I5) there is no resolver yet, so the scan is the only option.

### N2. Literal strings do not round-trip raw CR

A raw CR or CRLF inside `( … )` is read as LF (B7). The writer must therefore emit `\r` (or use a hex string) for byte 0x0D, or binary strings such as `/ID` get corrupted. Simplest safe policy: write every string containing bytes outside printable ASCII as hex, and escape `\`, `(`, `)` in the rest.

### N3. Tokenising `N G R`

`1 0 R` is three tokens that only become a reference at the `R`; `[1 0 2]` is three integers. The object parser needs two tokens of look-ahead (or a small integer stack) whenever it sees an integer. The same applies to recognising `N G obj` during reconstruction.

### N4. Building the cross-reference map

Process sections newest first and never overwrite an entry already recorded:

1. Start at the offset from the last `startxref`.
2. For a classic section: record its table entries, then — if the trailer has `/XRefStm` — record that stream's entries, then follow the trailer's `/Prev`.
3. For an xref stream: record its entries, then follow its `/Prev`.
4. Merge trailer keys the same way (first seen wins), which handles linearized main trailers that hold only `/Size` (G11).
5. Keep a visited set of offsets; drop entries with object number ≥ `/Size`.

A free entry counts as "recorded", so it shadows older in-use entries (G2). The hybrid rule (G6) falls out of step 2's ordering.

### N5. Cross-reference stream decoding details

- Row width for the PNG predictor is `Columns` bytes plus one tag byte; producers set `Columns` = W0+W1+W2 with `Colors 1`, `BitsPerComponent 8`. Do not assume that — compute bytes-per-pixel and row length from the parameters, and check the decoded length is a multiple of the row width.
- Decode the type from field 1 (default 1 when W0 = 0), then apply per-type defaults (E4).
- Bound `/W` values (0–8) and `/Index` counts before allocating; this is hostile-input territory (D10).
- Verify a type 1 offset actually lands on `N G obj` with the expected N before trusting it; a mismatch is the cue for reconstruction.

### N6. Junk before the header shifts offsets

The spec measures every offset "from the beginning of the file". When bytes precede `%PDF-` (A4), real files exist both with offsets still counted from byte 0 and with offsets counted from the header. Recommended lenient strategy: try the offset as written; if it does not land on the expected token, retry with the header position added; if that fails, reconstruct. This is field experience rather than spec text — validate it against the corpus (D6).

### N7. Merging pages: flatten, then cut the back-pointers

- Before a page leaves its tree, copy the four inheritable attributes down onto it (J6); otherwise `/MediaBox`, `/Rotate` or `/Resources` silently change or vanish in the new tree.
- Set `/Parent` to the new tree and do **not** follow the old `/Parent` when copying the page's object graph, or the whole source document comes along.
- Other page keys also point back into the source document: `/Annots` (annotation `/P`, link destinations, form-field `/Parent`), `/B` (article beads), `/StructParents`. "Pages and their resources only" means these are dropped or need an explicit policy; decide it in the merge ticket.
- The output catalog is new and minimal. Catalog-level features that page content depends on are lost — notably `/OCProperties` (optional-content layers referenced from `/Resources /Properties` lose their visibility state) and `/AcroForm`.
- Copy stream objects as raw bytes plus dictionary; nothing but xref/object streams needs decoding (section C). Re-emit `/Length` as a direct integer.

### N8. `/ID` policy

14.4: the first string identifies the original document and stays fixed across saves; the second changes on every save; both are equal when a file is first written. For the skeleton: a merge result is a new document, so generate one fresh 16-byte value and write it twice; a plain re-save keeps the source's first string (if any) and generates a new second one. The MD5 recipe in 14.4 is a "should"; any sufficiently unique 16 bytes will do, and no particular algorithm is needed. Always write `/ID` — it is required in 2.0.

### N9. Save strategy: full rewrite now, incremental later

A full rewrite lets the writer ignore free lists, generations, `/Prev`, hybrid tables and linearization entirely: renumber reachable objects densely from 1, all generation 0, one section. Consequences worth designing for now:

- Writing only objects **reachable from the trailer** drops the linearization dictionary and hint streams automatically (nothing references them, F.3.3). A writer that instead dumps every xref entry must drop them explicitly, or the output claims to be linearized with a wrong `/L`.
- A full rewrite invalidates existing digital signatures (they cover byte ranges). v1 "sign" will need incremental append (7.5.6), so the object model should keep original (number, generation) identities and a dirty flag per object even though the skeleton writer renumbers.
- Classic-table output cannot contain object streams (type 2 entries exist only in xref streams). So the two writer modes are: (a) classic table, every object uncompressed — smallest code, required; (b) xref stream + object streams — optional, smaller files, header must be ≥ 1.5.

### N10. Output version

Header version should be the highest effective version (A11) among the inputs, raised to 1.5 if mode (b) is used. On a full rewrite the catalog `/Version` is redundant; write the right header and omit it. If any input is 2.0, the output header is `%PDF-2.0` and `/ID` becomes mandatory. Mixing 1.x and 2.0 inputs produces a 2.0 file containing constructs deprecated in 2.0; that is acceptable for the skeleton but worth a warning.

### N11. Real-world deviations a lenient reader should tolerate

Documented by Adobe (PDF Reference 1.7, Appendix H.3) or the spec itself:

- Header anywhere in the first 1024 bytes; `%!PS-Adobe-N.n PDF-M.m` headers (notes 13, 14).
- `%%EOF` anywhere in the last 1024 bytes (note 18).
- Overlapping xref subsections — first one wins; gaps between subsections are free objects (notes 15, 17).
- Lines longer than 255 bytes (note 12).
- Abbreviated filter names and `/DP` in ordinary stream dictionaries (notes 7, 9).
- `#` in names without two hex digits, from PDF 1.1 producers (note 3).
- Damaged or missing xref: rebuild by scanning (Annex C.2).
- Acrobat no longer recycles free object numbers (note 16), so free-list quality in the wild is poor; never rely on it.

Field experience, **not** traced to a citable spec passage — confirm each against the corpus before relying on it: 19/21-byte xref entries; first subsection starting at 1 instead of 0; `stream` followed by CR alone or by spaces; wrong `/Length`; missing `endobj` / `endstream`; wrong `/Count`; `startxref` off by a few bytes; offsets relative to a displaced header (N6); mixed classic/stream `/Prev` chains (E11); numbers such as `--5`, `1.2.3` or exponent forms; `/Kids` holding direct dictionaries.

## Verification status

- **ISO 32000-1:2008**: every clause, table number and rule above was checked against the text of Adobe's free copy (7.2–7.7, 14.3.3, 14.4, Annex C, F.3, H.2).
- **PDF Reference 1.7, Appendix H.3** implementation notes 3, 7, 9, 12–21: checked against Adobe's copy.
- **ISO 32000-2:2020**: the full text sits behind a (no-cost) account checkout and was **not** read for this ticket. Checked only: the top-level structure (7.2, 7.5, 14.4, Annexes C/F/H and the Annex C retitle) from ISO's public preview, and the 2.0 key rules for the trailer and xref-stream dictionaries (`/ID` required, `/Prev` direct, `/Info` indirection, xref-stream `/Length` direct) from the PDF Association's Arlington PDF Model. Stated from memory and still to be confirmed against the 2.0 text: `%PDF-2.0` header wording, sub-clause numbers below the second level being identical to 32000-1, catalog/page tables being numbered 29/30/31, the Info dictionary deprecation, and whether Table C.1's limits are unchanged.
- Items tagged "field experience" have no spec citation by design.

## Sources

Specifications and where to get them:

- **ISO 32000-1:2008 (PDF 1.7)** — Adobe's free, ISO-approved copy: <https://opensource.adobe.com/dc-acrobat-sdk-docs/pdfstandards/PDF32000_2008.pdf>
- **ISO 32000-2:2020 (PDF 2.0)**, with Errata Collection 3 — no cost from the PDF Association (sponsored by Adobe, Apryse and Foxit; requires a free store checkout): <https://pdfa.org/sponsored-standards/> → <https://www.pdfa-inc.org/product/iso-32000-2-pdf-2-0-bundle-sponsored-access/>. Resource page: <https://pdfa.org/resource/iso-32000-2/>
- **PDF 2.0 errata** (public issue tracker): <https://pdf-issues.pdfa.org/> — issues #106 (Info) and #246 (xref-stream dictionary) are referenced above.
- **PDF Reference, sixth edition (PDF 1.7)**, Adobe, 2006 — Appendix H "Compatibility and Implementation Notes", Appendix C: <https://opensource.adobe.com/dc-acrobat-sdk-docs/pdfstandards/pdfreference1.7old.pdf>
- **ISO 32000-2:2020 public preview** (front matter and table of contents only): <https://cdn.standards.iteh.ai/samples/75839/b0970522e8464fffa9081aa71b03ca6c/ISO-32000-2-2020.pdf>

Supporting public documentation:

- **Arlington PDF Model**, PDF Association (Apache-2.0; a machine-readable data model of every dictionary in ISO 32000-2, not an implementation): <https://github.com/pdf-association/arlington-pdf-model> — `FileTrailer.tsv`, `XRefStream.tsv`.
- **RFC 1950** (zlib format), **RFC 1951** (deflate) — referenced by 7.4.4.1.
- **RFC 2083** (PNG 1.0), section 6 "Filter algorithms" — the PNG predictor arithmetic referenced by 7.4.4.4.
- **TIFF 6.0**, section 14 "Differencing Predictor" — TIFF Predictor 2.
