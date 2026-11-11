# Test corpus and black-box validators

Research for issue #4. Facts checked on 2026-11-10; file counts and sizes come from the GitHub tree API for the default branch on that date unless stated otherwise. Nothing here is legal advice; licensing points that need a human decision are collected in [Open questions](#open-questions).

Clean-room note: every copyleft tool below (MuPDF, Poppler, veraPDF, diff-pdf) is used only as an executable. No copyleft source was read for this document. pdf.js, qpdf, PDFium and the Arlington model are permissively licensed, so their source and docs may be read.

## Recommendation

### Starting corpus (about 330 files, about 45 MB)

Three tiers. Only tier A is committed; everything third-party is fetched by a script from a manifest that pins each file to a commit SHA and a SHA-256, and is cached in CI. That keeps the repo small and keeps every licence option open while the package licence is undecided.

| Tier | What | Files | Where it lives | Runs |
|---|---|---|---|---|
| A. Generated | Hand-written minimal PDFs, plus variants produced by running `qpdf` as a black box over them, plus deterministic mutations (see below) | ~60, under 5 MB | Committed in `tests/corpus/generated/` (our own copyright) | Every PR, offline |
| B. Curated third-party | PDF Association `pdf-differences` (37), `safedocs` targeted files (26), `pdf20examples` (7); OPF "Cabinet of Horrors" (24); `py-pdf/sample-files` (38); qpdf `qtest` files whose names mark them as damaged, xref-stream, object-stream or encrypted (~130); about 10 pdf.js password and bad-xref files | ~270, about 40 MB | Fetched by `scripts/fetch-corpus` into a git-ignored directory; `actions/cache` keyed on the manifest hash | Every PR |
| C. Wild sample | One 1,000-PDF zip of CC-MAIN-2021-31-PDF-UNTRUNCATED (`0000.zip`, about 1–2.8 GB) or one GovDocs1 subset thread | 1,000 | Fetched in a scheduled job only, never committed | Nightly or weekly, robustness comparison against MuPDF |

Tier A is what guarantees coverage of the four skeleton features, because public corpora do not label files by xref type. Build it like this:

- 6–8 seed PDFs written by hand or by a permissive generator (one page, many pages, nested page tree with inherited `Resources`/`MediaBox`/`Rotate`, shared resources, incremental update, hybrid-reference file).
- For each seed, `qpdf` variants: `--object-streams=disable` (classic xref table), `--object-streams=generate` (xref stream plus object streams), `--linearize`, `--compress-streams=n`, `--qdf`, and `--encrypt` at RC4-40, RC4-128, AES-128 and AES-256 for the "rejected with a clear error" tests. Use `--static-id` or `--deterministic-id` so regenerated files are byte-stable.
- For each variant, seeded mutations for the lenient-reconstruction tests: truncate at 25/50/75/99 %, wrong `startxref` offset, missing `startxref`, xref table deleted, xref offsets shifted by a constant, junk bytes before `%PDF-`, wrong stream `/Length`, missing `endobj`, `/Prev` cycle, `/Size` too small, LF to CRLF conversion.

Every corpus file gets tags in the manifest (`xref-table`, `xref-stream`, `objstm`, `encrypted`, `damaged`, `linearized`) and an expected outcome (`ok`, `ok-with-warnings`, `reject-encrypted`, `reject-unrecoverable`). Tag tier B automatically with `qpdf --check` and `qpdf --is-encrypted` output plus a byte search for `/Type /XRef`, `/ObjStm` and `/Encrypt`, then review by hand.

### Validation pipeline

Each merge case takes input files `in_1..in_n` and produces `out.pdf`.

| Step | Tool | Gate | When |
|---|---|---|---|
| 1. Output is structurally sound | `qpdf --check out.pdf` | Exit code 0 (2 = errors, 3 = warnings; both fail) | Every PR |
| 2. Opens in pdf.js without recovery | `pdfjs-dist` in Node with `stopAtErrors: true` | Loads; no "Indexing all PDF objects" warning; page count equals the sum of the inputs | Every PR |
| 3. Page content preserved | pdf.js: per-page text items and box/rotation compare; pdf.js raster of input page versus output page with `pixelmatch` | Zero text differences; zero differing pixels (same renderer, same machine, same scale) | Every PR |
| 4. Opens in Chrome's engine | PDFium through `pdfium-render` or the `pdfium-binaries` CLI | Loads, same page count, raster compare as in step 3 | Every PR or nightly |
| 5. No new object-model errors | Arlington checker (TestGrammar or veraPDF Arlington) on inputs and output | Output has no error that is absent from all inputs | Nightly |
| 6. Second opinion | `pdfcpu validate`, `mutool` and `pdftoppm` as black boxes | Loads, same page count | Nightly |
| 7. Robustness against MuPDF | `mutool` and Quire over the damaged files of tiers A–C | Quire never crashes or hangs; every file `mutool` opens, Quire opens with the same page count | Nightly, release blocker |
| 8. Acrobat | Manual open of a fixed sample of outputs | No repair prompt | Before each release |

Reasons for these choices:

- `qpdf --check` and pdf.js are both permissively licensed, fast, scriptable and available on macOS and Ubuntu runners, so they carry the per-PR gate.
- pdf.js and MuPDF silently repair damaged files, so "it rendered" is not proof that the output is clean. Steps 1 and 2 therefore fail on warnings and on recovery mode, not only on errors.
- Real-world inputs are full of Arlington deviations, so step 5 is differential: only errors introduced by Quire count.
- Acrobat has no scriptable headless validator that I could find, so D6's "opens cleanly in Acrobat" stays a manual release check.

### Tools to install

| Tool | Version seen | Licence | macOS | GitHub Actions (ubuntu) |
|---|---|---|---|---|
| qpdf | 12.4.2 | Apache-2.0 | `brew install qpdf` | `sudo apt-get install -y qpdf` (distro version lags; pin with a release binary if needed) |
| Node.js | 22.13+ or 24 (required by `pdfjs-dist` 6.5) | MIT | already present | `actions/setup-node` |
| pdfjs-dist, @napi-rs/canvas, pixelmatch, pngjs | 6.5.438, 1.1.0, 8.0.0, 7.0.0 | Apache-2.0, MIT, ISC, MIT | `npm ci` in a test-only package | same |
| PDFium | chromium/8152 | BSD-3-Clause and Apache-2.0 (prebuilt by `bblanchon/pdfium-binaries`, MIT packaging) | download release archive | download release archive |
| MuPDF tools (`mutool`) | 1.28.6 | AGPL-3.0-or-later, black box only | `brew install mupdf` | `sudo apt-get install -y mupdf-tools` |
| Poppler tools | 26.10.0 | GPL-2.0-only or GPL-3.0-only, black box only | `brew install poppler` (already on this machine) | `sudo apt-get install -y poppler-utils` |
| pdfcpu | 0.16.4 | Apache-2.0 | `brew install pdfcpu` | release binary or `go install` |
| veraPDF | 1.30.3 | GPL-3.0-or-later or MPL-2.0, black box only | `brew install verapdf` (needs Java) | `docker run verapdf/cli` |
| Arlington TestGrammar | v0.5 tag, no binaries | Apache-2.0 | build with CMake | build with CMake and cache |

## A. Corpora

Coverage columns: XS = cross-reference streams, OS = object streams, DMG = damaged or malformed, ENC = encrypted. "Unlabelled" means files of that kind are certainly present but the corpus does not say which.

### Small and curated

| Corpus | URL | Size | Licence and redistribution | Commit or fetch | XS | OS | DMG | ENC |
|---|---|---|---|---|---|---|---|---|
| qpdf test suite | https://github.com/qpdf/qpdf (`qpdf/qtest/qpdf/`, `fuzz/`) | 706 PDFs, 37 MB in the repo; 628 in the main test directory | Repo is Apache-2.0. No separate statement for individual test PDFs | Could be vendored with the NOTICE; recommended as pinned fetch | Yes: 20 files named `*xref*` | Yes: 8 files named for object streams | Yes: 62 files named `bad*`, `damaged*` and similar; 78 fuzz regression inputs in `fuzz/qpdf_extra/` | Yes: about 42 files named for encryption variants (RC4, AES, V4, V5, R6) |
| pdf.js regression corpus | https://github.com/mozilla/pdf.js/tree/master/test/pdfs with `test/test_manifest.json` | 1,092 PDFs committed (149 MB) plus 464 `.link` files pointing at external URLs; 1,504 manifest entries | Repo is Apache-2.0, but files come from bug reports and the web, and a third are kept only as links. I found no written statement on the rights in individual PDFs | Fetch only; do not commit | Unlabelled | Unlabelled | Yes: bug-report files, for example `xref_command_missing.pdf`, `*-bad.pdf` | 7 manifest entries carry a `password` |
| PDF Association `pdf-differences` | https://github.com/pdf-association/pdf-differences | 37 PDFs, about 1 MB | PDFs are CC BY 4.0, code is Apache-2.0 | Either; attribution required | No, deliberately classic xref tables | No | No: valid files that expose interpretation differences, mostly rendering | No |
| PDF Association `safedocs` | https://github.com/pdf-association/safedocs | 26 PDFs, under 1 MB | Apache-2.0 | Either | Not verified | Not verified | Yes: `Dual-startxref.pdf`, dialect and compacted-syntax lexer tests, a recursive Type 3 negative test | Unicode-password test files are in the repo |
| PDF Association `pdf20examples` | https://github.com/pdf-association/pdf20examples | 7 PDFs, about 100 KB | CC BY-SA 4.0 | Fetch (share-alike, see open questions) | Not verified | Not verified | Edge cases: PDF data not starting at byte 0, incremental update from 1.7 to 2.0 | No |
| OPF format-corpus, "PDF Cabinet of Horrors" | https://github.com/openpreserve/format-corpus/tree/master/pdfCabinetOfHorrors | 24 PDFs, 9.6 MB (whole repo: 293 PDFs, 371 MB) | CC0 "unless otherwise stated" | Either | Unlabelled | Unlabelled | `corruptionOneByteMissing.pdf`, `pdf-17-header18.pdf`, `veraPDFHiResWrongObjectID.pdf` | 4 files: open password, no-copy, no-print, no-text-access |
| `py-pdf/sample-files` | https://github.com/py-pdf/sample-files | 38 PDFs, 13 MB, with `files.json` metadata (producer, pages, encrypted) | CC BY-SA 4.0 for every file | Fetch (share-alike) | Unlabelled; wide producer mix (pdfTeX, LibreOffice, Skia, ReportLab, Qt, WeasyPrint, Ghostscript) | Unlabelled | One unreadable-metadata file | 1 |
| veraPDF corpus | https://github.com/veraPDF/veraPDF-corpus | 2,906 PDFs, 159 MB | CC BY 4.0 | Either; too large to vendor whole | Unlabelled | Unlabelled | Not in the syntax sense: files violate PDF/A or PDF/UA rules one at a time and are otherwise well-formed | Not verified |
| Isartor (PDF/A-1b) | https://pdfa.org/resource/isartor-test-suite/ ; now also a folder in the veraPDF corpus | About 200 files (count not verified) | The PDF Association page describes it as freely downloadable and usable without restriction, behind a terms-of-use download page that I did not read | Fetch through the veraPDF corpus | No: PDF/A-1 forbids both | No | A few file-structure tests (header, trailer, xref layout) | PDF/A-1 forbids encryption; a negative test may exist |
| BFO PDF/A test suite | https://github.com/bfocom/pdfa-testsuite | 33 PDFs, 8 MB | CC BY 3.0 | Either | Likely (PDF/A-2) but not verified | Likely but not verified | No | No |
| PDFium test resources | https://pdfium.googlesource.com/pdfium/+/refs/heads/main/testing/resources/ and https://pdfium.googlesource.com/pdfium_tests/ | 302 PDFs plus 238 `.in` templates in `testing/resources` | PDFium is BSD-3-Clause and Apache-2.0; no per-file statement checked | Fetch | Unlabelled | Unlabelled | Yes: bug regressions | Yes, some |
| corkami `pocs` | https://github.com/corkami/pocs/tree/master/pdf | 161 PDFs, 10 MB | No licence file detected | Fetch only | Not verified | Not verified | Yes: hand-made minimal, polyglot and oddly structured files | A few |
| Apache PDFBox test files | https://github.com/apache/pdfbox-testfiles | Not measured | The README warns that files may be third-party copyright and not redistributable | Fetch only, low priority | Unlabelled | Unlabelled | Some | Some |
| iText regression files | https://github.com/itext/itext-java | Just under 4,000 PDFs per the PDF Association index | Repo is AGPL. Test PDFs are data, not engine source, but they sit inside an AGPL source tree | Skip for now (see open questions) | Unlabelled | Unlabelled | Some | A dedicated encryption test folder |

### Large, from the wild

| Corpus | URL | Size | Licence and redistribution | Commit or fetch | Coverage |
|---|---|---|---|---|---|
| SafeDocs CC-MAIN-2021-31-PDF-UNTRUNCATED | https://digitalcorpora.org/corpora/file-corpora/cc-main-2021-31-pdf-untruncated/ | 7.9 million PDFs, nearly 8 TB, in 7,933 zips of 1,000 files (1.0–2.8 GB each) | No licence on the documents themselves; governed by Common Crawl's terms of use; individual files remain their authors' copyright | Fetch one zip in a scheduled job; never commit | Representative of the public web in 2021: all four kinds present and unlabelled. Metadata tables are published alongside |
| GovDocs1 | https://digitalcorpora.org/corpora/file-corpora/files/ | About 986,000 files of many types, about 231,000 of them PDF; 1,000 zips, about 308 GB; ten 1,000-file "subset threads" | Described by its curators as freely available for research and, to the best of their knowledge, freely redistributable (US .gov sources) | Fetch a subset thread; do not commit | Collected in 2010, so weighted towards classic xref tables; xref streams less common |
| SafeDocs issue-tracker corpus | https://corpora.tika.apache.org/base/packaged/pdfs/ ; background at https://www.pdfa.org/a-new-stressful-pdf-corpus/ | More than 32,000 files, more than 31 GB, six tarballs | Attachments from public bug trackers; no licence; some trip antivirus | Fetch only, in a sandbox | The best public source of damaged files. The host did not resolve on 2026-11-10 |
| UNSAFE-DOCS | https://digitalcorpora.org/corpora/file-corpora/unsafe-docs-cc-main-2021-31-unsafe/ | More than 5 million files | Contains malformed and malicious files by design | Not for the skeleton | Damaged and synthetic-malformed |
| Library of Congress 1,000 .gov PDFs | https://www.loc.gov/item/2020445568/ | 1,000 PDFs | Rights statement not verified (page blocked automated access) | Fetch | A smaller, newer GovDocs1-style sample |
| IUST-PDFCorpus | https://zenodo.org/records/3484013 | 6,141 PDFs, 455 MB zip | CC BY 4.0 | Fetch | Built for fuzzing research; unlabelled |

### Not usable

- Stillhq / Mikal "pdfdb" (`stillhq.com/pdfdb`, `madebymikal.com/pdfdb`): both links are dead per the PDF Association index; only a Wayback Machine capture of the index page remains.
- Artifex MuPDF and Ghostscript test corpus (`cgit.ghostscript.com/.../tests.git`): test data rather than engine source, but hosted by the copyleft project with no clear terms. Skipped to keep provenance simple.
- Qiqqa "Evil Base" (https://github.com/GerHobbelt/Evil-PDF-Library-for-Qiqqa): 8.6 GB, GPL-3.0 repo, contains malicious files.
- CIC-Evasive-PDFMal2022: malware samples; wrong tool for parser correctness.

The PDF Association's index at https://github.com/pdf-association/pdf-corpora is the best single list and is where most of the above were found.

## B. Validators

### Permissive licence (may be dev-dependencies or CI tools)

| Tool | What it checks | Licence | Scripting |
|---|---|---|---|
| qpdf | `--check` verifies file structure, encryption and linearization and decodes every stream. It does not judge page-content semantics | Apache-2.0 | `qpdf --check f.pdf`; exit 0 clean, 2 errors, 3 warnings. `--show-npages` prints the page count. `--is-encrypted` exits 0 if encrypted, 2 if not. `--requires-password`. `--json` dumps the object graph for independent comparison |
| pdf.js (`pdfjs-dist`) | Loads, page count, text extraction, operator lists, rendering. The same engine as Firefox, so it stands in for "opens in pdf.js" directly | Apache-2.0 | `import { getDocument } from "pdfjs-dist/legacy/build/pdf.mjs"`; `doc.numPages`; `page.getTextContent()`; `page.render()` onto `doc.canvasFactory.create(w, h)` then `canvas.toBuffer("image/png")`. Rendering in Node uses the optional dependency `@napi-rs/canvas` (MIT). Pass `cMapUrl`, `standardFontDataUrl` and `wasmUrl` as in the upstream `examples/node/pdf2png` |
| PDFium | Loads and renders with Chrome's PDF engine | BSD-3-Clause and Apache-2.0 | Rust: `pdfium-render` 0.9.5 (MIT or Apache-2.0) with a library from `bblanchon/pdfium-binaries`. Usable as a dev-dependency in an integration-test crate |
| pdfcpu | Validates against its own reading of the spec, relaxed or strict | Apache-2.0 | `pdfcpu validate -mode strict f.pdf`; non-zero exit on failure |
| Arlington TestGrammar | Checks every dictionary, array and stream in the file against the Arlington model of ISO 32000-2: required keys, types, allowed values, version rules | Apache-2.0; uses a bundled PDFium (permissive) or the free closed-source PDFix SDK | `TestGrammar --tsvdir arlington-pdf-model/tsv/latest --brief --no-color --pdf out.pdf --out report.txt`, then grep `^Error:`. Exit 0 means processed, 255 a fatal error. Proof-of-concept quality; no release binaries, so build with CMake and cache |
| pixelmatch, odiff | Image diff for rasters | ISC, MIT | `pixelmatch(a, b, diff, w, h, { threshold })` returns the count of differing pixels |
| hayro | Pure-Rust PDF rasteriser (0.9.0). Not evaluated here; a candidate third renderer and possibly relevant to the D5 `Renderer` interface | Apache-2.0 or MIT | Rust crate |
| pikepdf | Python bindings over qpdf for ad-hoc object-level scripts | MPL-2.0 (weak copyleft; tooling only) | `pikepdf.open(f)` |

`lopdf` and `pdf` (pdf-rs) are MIT, so reading them is allowed, but D8 excludes them as engine dependencies. They add little as validators beyond qpdf and pdf.js.

### Copyleft (run as a CLI only; never link, never read source)

| Tool | What it checks | Licence | Scripting |
|---|---|---|---|
| MuPDF `mutool` | The D6 baseline. Loads, counts pages, renders, merges | AGPL-3.0-or-later | `mutool info f.pdf`; `mutool show f.pdf trailer`; `mutool draw -r 72 -o p%d.png f.pdf`; `mutool merge -o out.pdf a.pdf b.pdf`. Record exit code, stderr warnings and wall time |
| MuPDF WASM (`mupdf` on npm) | The exact comparison target in D6 (speed, bundle size) | AGPL-3.0-or-later | Keep it in a separate benchmark package that nothing in the Quire workspace depends on |
| Poppler `pdfinfo`, `pdftotext`, `pdftoppm` | Third independent parser and renderer | GPL-2.0-only or GPL-3.0-only | `pdfinfo f.pdf` (page count, encryption flag); `pdftoppm -r 72 -png f.pdf out` |
| veraPDF | PDF/A and PDF/UA conformance. It is not a general "valid PDF" checker, so for the skeleton it is useful only to confirm that a conformant input is still conformant after open and save | GPL-3.0-or-later or MPL-2.0 | `verapdf -f 0 --format json f.pdf` (`-f 0` auto-detects the flavour), or `docker run --rm -v "$PWD:/data" verapdf/cli:latest -f 0 --format json f.pdf` |
| veraPDF Arlington | The Arlington model run on veraPDF's own parser; a second implementation of step 5 | Same as veraPDF | Development builds at https://software.verapdf.org/develop/arlington/ (1.31 dated 2026-11-09) and Docker Hub `verapdf/arlington` (REST service with web client). CLI flags not verified |
| PDFix Arlington checker | Arlington on the PDFix SDK | Closed-source SDK, free to use | Docker Hub `pdfix/arlington-pdf-model` (last pushed 2024-11) or the web form at https://pdfix.io/arlington-pdf-model/ |
| diff-pdf | Visual diff of two PDFs | GPL-2.0-or-later | `diff-pdf --output-diff=d.pdf a.pdf b.pdf`; redundant once the pdf.js diff exists |

Not recommended: JHOVE (shallow PDF module), caradoc (archived since 2018), Adobe Acrobat preflight (no headless automation found).

## C. Malformed files and fuzzing seeds

| Source | What it gives | Notes |
|---|---|---|
| Own mutator over tier A | Deterministic, labelled damage with a known expected outcome | The only source where the correct answer is known in advance |
| qpdf `qtest` `bad*.pdf` and `fuzz/qpdf_extra/` | 62 hand-damaged files plus 78 inputs that once crashed or hung qpdf under OSS-Fuzz | Small files, ideal `cargo fuzz` seeds; Apache-2.0 repo |
| Fuzzing dictionary `pdf.dict` | PDF keywords and tokens for libFuzzer's `-dict=` | https://github.com/google/fuzzing/blob/master/dictionaries/pdf.dict (Apache-2.0); qpdf carries a copy in `fuzz/` |
| pdf.js bug files | Real files that broke a viewer | Fetch only |
| PDFium `testing/resources` | Regression files and `.in` templates with deliberately wrong offsets | Permissive project |
| `safedocs` targeted files, Cabinet of Horrors | A handful of precise cases (two `startxref`, one byte missing, wrong header version) | Apache-2.0 and CC0 |
| corkami `pocs/pdf` | Minimal and adversarial hand-made files | No licence; fetch only |
| SafeDocs issue-tracker corpus | 32,000 files that people attached to parser bug reports | Best volume source; fetch into a sandbox; host unreachable today |
| CC-MAIN zip | Naturally damaged files from the web at their natural rate | Use for the nightly MuPDF comparison |
| IUST-PDFCorpus | 6,141 files plus extracted objects, built for fuzzing | CC BY 4.0 |

For `cargo fuzz`, keep seeds small (under about 64 KB), start from tier A plus the qpdf files, pass the dictionary, and run `cargo fuzz cmin` periodically. Every crash found becomes a committed regression file in tier A, since a fuzzer-generated file is our own.

Measuring "robustness at least equal to MuPDF": run both engines over every `damaged` file with a timeout and record one of `opened(n pages)`, `rejected`, `crashed`, `timed out`. Quire must have no `crashed` or `timed out`; the set of files Quire opens must include the set `mutool` opens; and page counts must agree with the majority of qpdf, pdf.js and `mutool`.

## D. Checking that page content is preserved

A merge in the skeleton copies pages without rewriting content, so the output page should be equivalent to the input page at three levels. Check all three; each catches failures the others miss.

| Level | Method | Catches | Misses |
|---|---|---|---|
| 1. Structure | For each output page, resolve inherited attributes and compare with the source page: `MediaBox`, `CropBox`, `Rotate`, `UserUnit`; SHA-256 of the decoded, concatenated content streams; a canonical hash of the resource graph (keys sorted, object numbers ignored, streams replaced by a hash of their decoded bytes, cycles broken) | Dropped or reordered pages, lost inherited attributes, truncated streams, missing resources | Bugs shared by Quire's reader and writer if Quire computes both sides. Compute the reference side from `qpdf --json` to keep it independent |
| 2. Text | pdf.js `getTextContent()` on input page and output page; compare the list of `str`, `transform`, `width`, `height` | Lost fonts, broken `ToUnicode`, wrong encoding | Images, vector graphics |
| 3. Pixels | Render input page and output page with the same renderer at the same scale (about 100 dpi) and diff with `pixelmatch` | Anything visible: missing images, wrong colour space, lost `ExtGState`, broken fonts | Non-visual content: links, outlines, form field values, metadata, optional-content settings |

Notes:

- Because both sides go through the same renderer on the same machine, a lossless merge should give zero differing pixels. Start with zero tolerance and loosen only for a documented cause.
- Render with annotations enabled so appearance streams are compared too.
- Run level 3 with two renderers (pdf.js and PDFium). A renderer that tolerates a broken reference can hide a bug the other exposes.
- pdf.js operator lists (`page.getOperatorList()`) are a possible fourth check, but they embed document-scoped font and image identifiers, so they need normalising before hashing.
- Non-visual page-level data (annotations, link destinations, form fields) needs its own object-level comparison once merge handles them; rasters will not show a lost link.

## Open questions

1. CC BY-SA 4.0 files (`pdf20examples`, `py-pdf/sample-files`). Storing unmodified copies with attribution, even in a repo that is later published under a permissive licence, is normally treated as aggregation and does not affect the code's licence. Fetching instead of committing avoids the question entirely, which is why the recommendation fetches them.
2. pdf.js and qpdf test PDFs have no per-file rights statement. The repos are Apache-2.0, but many files originate from third-party bug reports. Fetching for testing is low risk; committing copies is a redistribution decision for the owner.
3. iText's test PDFs live in an AGPL source tree. They are data, and the clean-room policy forbids reading engine source, not opening test files; still, I left them out until the owner decides whether cloning that repo is acceptable.
4. The AGPL `mupdf` npm package as a benchmark dependency: keeping it in a separate, unpublished package that Quire does not import should not affect Quire's licence, but this deserves an explicit decision since D1 is strict.
5. Isartor's terms-of-use page and the Library of Congress rights statement were not read.
6. Not verified: veraPDF Arlington CLI flags; whether TestGrammar builds cleanly on macOS arm64; exact size of a GovDocs1 subset thread; current availability of `corpora.tika.apache.org`.
7. Acrobat cannot be automated here, so the "opens cleanly in Acrobat" criterion in D6 is a manual step unless a licensed automation route is found.

## Sources

Corpora
- PDF Association index of corpora: https://github.com/pdf-association/pdf-corpora
- pdf.js test files and manifest: https://github.com/mozilla/pdf.js/tree/master/test/pdfs , https://github.com/mozilla/pdf.js/blob/master/test/test_manifest.json
- qpdf repository, test suite and fuzz inputs: https://github.com/qpdf/qpdf , https://github.com/qpdf/qpdf/tree/main/fuzz , https://github.com/qpdf/qpdf/blob/main/NOTICE.md
- PDF Association repositories: https://github.com/pdf-association/pdf-differences , https://github.com/pdf-association/safedocs , https://github.com/pdf-association/pdf20examples (licence: https://github.com/pdf-association/pdf20examples/blob/master/LICENSE.md)
- OPF format-corpus: https://github.com/openpreserve/format-corpus
- py-pdf sample files: https://github.com/py-pdf/sample-files
- veraPDF corpus: https://github.com/veraPDF/veraPDF-corpus
- Isartor: https://pdfa.org/resource/isartor-test-suite/
- BFO PDF/A suite: https://github.com/bfocom/pdfa-testsuite
- PDFium tests: https://pdfium.googlesource.com/pdfium_tests/ , https://pdfium.googlesource.com/pdfium/+/refs/heads/main/testing/resources/
- corkami: https://github.com/corkami/pocs
- PDFBox test files: https://github.com/apache/pdfbox-testfiles
- SafeDocs CC-MAIN corpus: https://digitalcorpora.org/corpora/file-corpora/cc-main-2021-31-pdf-untruncated/ , https://github.com/tballison/CC-MAIN-2021-31-PDF-UNTRUNCATED , https://pdfa.org/new-large-scale-pdf-corpus-now-publicly-available/ , https://commoncrawl.org/terms-of-use
- GovDocs1: https://digitalcorpora.org/corpora/file-corpora/files/
- UNSAFE-DOCS: https://digitalcorpora.org/corpora/file-corpora/unsafe-docs-cc-main-2021-31-unsafe/
- Issue-tracker corpus: https://www.pdfa.org/a-new-stressful-pdf-corpus/ , https://www.pdfa.org/stressful-pdf-corpus-grows/
- Library of Congress dataset: https://www.loc.gov/item/2020445568/
- IUST-PDFCorpus: https://zenodo.org/records/3484013

Validators
- qpdf CLI manual (exit status, `--check`, `--is-encrypted`, `--show-npages`): https://qpdf.readthedocs.io/en/stable/cli.html
- pdf.js Node rendering example: https://github.com/mozilla/pdf.js/blob/master/examples/node/pdf2png/pdf2png.mjs ; package: https://www.npmjs.com/package/pdfjs-dist
- pdf.js recovery-mode warning: https://github.com/mozilla/pdf.js/blob/master/src/core/xref.js
- @napi-rs/canvas: https://github.com/Brooooooklyn/canvas ; pixelmatch: https://github.com/mapbox/pixelmatch ; odiff: https://github.com/dmtrKovalenko/odiff
- PDFium binaries and Rust wrapper: https://github.com/bblanchon/pdfium-binaries , https://crates.io/crates/pdfium-render
- hayro: https://github.com/LaurenzV/hayro
- pdfcpu: https://github.com/pdfcpu/pdfcpu
- Arlington PDF Model and TestGrammar: https://github.com/pdf-association/arlington-pdf-model , https://github.com/pdf-association/arlington-pdf-model/blob/master/TestGrammar/README.md
- veraPDF: https://docs.verapdf.org/install/ , https://docs.verapdf.org/cli/validation/ , https://github.com/veraPDF/veraPDF-apps , https://hub.docker.com/r/verapdf/cli
- veraPDF Arlington: https://openpreservation.org/news/development-preview-pdf-file-checker-based-on-the-arlington-pdf-model/ , https://software.verapdf.org/develop/arlington/ , https://hub.docker.com/r/verapdf/arlington
- PDFix Arlington: https://pdfix.io/arlington-pdf-model/ , https://hub.docker.com/r/pdfix/arlington-pdf-model
- Homebrew formulae (versions and licences as reported by `brew info` on 2026-11-10): qpdf, verapdf, mupdf, poppler, pdfcpu, diff-pdf, odiff
- Fuzzing dictionary: https://github.com/google/fuzzing/blob/master/dictionaries/pdf.dict ; cargo-fuzz: https://github.com/rust-fuzz/cargo-fuzz
