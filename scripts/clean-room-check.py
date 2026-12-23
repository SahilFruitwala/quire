#!/usr/bin/env python3
"""Clean-room provenance check: is any MuPDF code in Quire?  (docs/CLEAN_ROOM.md)

Design rule: this tool NEVER reads, downloads or prints MuPDF source. It only
reads Quire's own files (and build artefacts you point it at) and looks for
evidence of MuPDF in them. Running it cannot put MuPDF code in your head, in an
AI session's context, or in this repo. Standard library only, no network.

Checks
  1 deps       no MuPDF/PDF-engine package in any lockfile or manifest
  2 source     no MuPDF API names, file names, licence text or "ported from"
               wording in tracked files (weak mentions are listed for review)
  3 artefacts  no MuPDF symbols or strings inside built wasm/native/npm/wheel
               files (scans target/, pkg/, *.wasm, *.tgz, *.whl, *.so, ...)
  4 history    no commit ever added MuPDF API names or licence text
  5 fingerprint (optional) winnowed-hash overlap against a fingerprint file

Fingerprint file (check 5). A person on a SEPARATE machine, who is allowed to
hold the MuPDF tree, makes it with

    python3 -I clean-room-check.py --make-fingerprints /path/to/mupdf -o mupdf.fp

The file holds only 64-bit hashes of normalised token windows: no source text
can be recovered from it. Then, here:

    python3 -I scripts/clean-room-check.py --fingerprints mupdf.fp

Output names only Quire files and lines. Never run --make-fingerprints inside a
Quire working session.

Exit status: 0 clean, 1 findings, 2 usage/tool error.
"""
from __future__ import annotations

import argparse
import fnmatch
import hashlib
import io
import json
import os
import re
import struct
import subprocess
import sys
import tarfile
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

# ---------------------------------------------------------------- patterns

# Packages that mean "another PDF engine is linked in".
FORBIDDEN_PACKAGES = {
    "mupdf", "mupdf-sys", "mupdf-wasm", "pymupdf", "pymupdf4llm", "fitz",
    "mupdf-js", "mupdf-rs", "lopdf", "pdf", "poppler", "pdfium", "pdfium-render",
    "pdfium-wasm", "ghostscript", "gs", "pdf-lib-mupdf", "mutool",
}

# Strong evidence: text that only appears if MuPDF material is present.
STRONG = [
    ("fz_ API name",       re.compile(r"\bfz_[a-z][a-z0-9_]{2,}")),
    ("pdf_ C API name",    re.compile(r"\bpdf_(?:obj|dict|array|new|load|keep|drop|resolve|lookup|"
                                      r"open|run|repair|clean|document|xref|lexbuf|processor|"
                                      r"filter|annot|crypt|gstate|cmap)_[a-z0-9_]+\s*\(")),
    ("MuPDF source path",  re.compile(r"\bsource/(?:fitz|pdf|html|svg|xps|cbz)/|\bthirdparty/"
                                      r"(?:lcms2|freetype|harfbuzz|jbig2dec|openjpeg|mujs|zlib)\b")),
    ("MuPDF file name",    re.compile(r"\b(?:pdf|fitz|draw|font|filter|load|stream|path|colorspace)-"
                                      r"[a-z0-9-]+\.c\b")),
    ("Artifex",            re.compile(r"\bArtifex\b", re.I)),
    ("AGPL licence text",  re.compile(r"GNU\s+Affero|\bAGPL(?:-?v?3)?\b", re.I)),
    ("mutool/fitz",        re.compile(r"\bmutool\b|\bfitz\b|\bPyMuPDF\b", re.I)),
    ("ported from MuPDF",  re.compile(
        r"(?:mupdf[^.\n]{0,40}\b(?:source|code|port(?:ed)?|copied|translated|implementation|"
        r"algorithm|function)\b)|"
        r"(?:\b(?:ported|copied|translated|derived|based on|taken from|see|follows)\b[^.\n]{0,40}mupdf)",
        re.I)),
]
WEAK = re.compile(r"mupdf", re.I)

# Where a mention of MuPDF is expected prose (policy docs, benchmark claims,
# licence gate). Strong patterns still fire there except for the allowances
# below; weak mentions are only counted.
PROSE = ("docs/", "site/", "README.md", "THIRD_PARTY_NOTICES", "deny.toml",
         ".github/", "CHANGELOG", "AGENTS.md", "CONTRIBUTING.md")
# Files that must name MuPDF/AGPL to do their job; skipped for STRONG.
POLICY_FILES = {"docs/CLEAN_ROOM.md", "docs/DECISIONS.md", "docs/GLOSSARY.md",
                "docs/GUIDE.md", "deny.toml", "scripts/clean-room-check.py",
                "scripts/clean-room-check.sh", "THIRD_PARTY_NOTICES"}
# Wording that docs/site may use freely (they discuss licences and black-box
# tools); in code, tests and scripts it still fails. API names, source paths and
# file names fail everywhere.
PROSE_OK = {"ported from MuPDF", "mutool/fitz", "AGPL licence text", "Artifex"}
SKIP_DIRS = {".git", "target", "node_modules", ".tools", "__pycache__", ".venv"}
TEXT_EXT_SKIP = {".pdf", ".png", ".jpg", ".jpeg", ".gif", ".webp", ".ico", ".woff", ".woff2",
                 ".ttf", ".otf", ".wasm", ".gz", ".tgz", ".zip", ".whl", ".bin", ".jp2",
                 ".jb2", ".tif", ".tiff", ".bmp", ".icc", ".so", ".dylib", ".dll", ".a"}

# Bytes that mean MuPDF is inside a build artefact.
ARTEFACT_MARKERS = [
    (re.compile(rb"\bfz_[a-z][a-z0-9_]{2,}"), "fz_ symbol"),
    (re.compile(rb"\bpdf_(?:obj|dict|array|new|load|keep|drop|resolve|lookup)_[a-z0-9_]+"), "pdf_ C symbol"),
    (re.compile(rb"Artifex", re.I), "Artifex string"),
    (re.compile(rb"MuPDF|mupdf", re.I), "mupdf string"),
    # Bare "agpl" in mixed case turns up by chance in compressed data.
    (re.compile(rb"(?i:GNU Affero)|\bAGPL\b|(?i:agpl-?v?3)"), "AGPL text"),
    (re.compile(rb"mutool|PyMuPDF"), "mutool/PyMuPDF"),
]
ARTEFACT_GLOBS = ["*.wasm", "*.tgz", "*.whl", "*.so", "*.dylib", "*.dll", "*.a", "*.rlib",
                  "*.node", "*.crate"]

# ---------------------------------------------------------------- helpers

class Report:
    def __init__(self) -> None:
        self.fail: list[str] = []
        self.review: list[str] = []
        self.ok: list[str] = []

    def section(self, title: str) -> None:
        print(f"\n== {title}")

    def f(self, msg: str) -> None:
        self.fail.append(msg)
        print(f"  FAIL  {msg}")

    def r(self, msg: str) -> None:
        self.review.append(msg)
        print(f"  note  {msg}")

    def good(self, msg: str) -> None:
        self.ok.append(msg)
        print(f"  ok    {msg}")


def tracked_files(root: Path) -> list[Path]:
    try:
        out = subprocess.run(["git", "-C", str(root), "ls-files", "-z"], check=True,
                             capture_output=True).stdout.decode("utf-8", "replace")
        files = [root / p for p in out.split("\0") if p]
    except (OSError, subprocess.CalledProcessError):
        files = [p for p in root.rglob("*") if p.is_file()
                 and not (set(p.relative_to(root).parts) & SKIP_DIRS)]
    return [p for p in files if p.is_file() and p.suffix.lower() not in TEXT_EXT_SKIP]


def read_text(p: Path) -> str | None:
    try:
        b = p.read_bytes()
    except OSError:
        return None
    if b"\0" in b[:4096]:
        return None
    return b.decode("utf-8", "replace")


def rel(p: Path, root: Path) -> str:
    try:
        return str(p.relative_to(root))
    except ValueError:
        return str(p)

# ---------------------------------------------------------------- 1 deps

def check_deps(root: Path, rep: Report) -> None:
    rep.section("1  dependencies (lockfiles and manifests)")
    seen = 0
    for p in root.rglob("Cargo.lock"):
        if set(p.relative_to(root).parts) & SKIP_DIRS:
            continue
        seen += 1
        for name in re.findall(r'^name = "([^"]+)"', p.read_text(), re.M):
            if name.lower() in FORBIDDEN_PACKAGES:
                rep.f(f"{rel(p, root)}: forbidden crate `{name}`")
    for p in root.rglob("package-lock.json"):
        if set(p.relative_to(root).parts) & SKIP_DIRS:
            continue
        seen += 1
        try:
            data = json.loads(p.read_text())
        except ValueError:
            rep.r(f"{rel(p, root)}: unreadable JSON")
            continue
        names = {k.split("node_modules/")[-1] for k in data.get("packages", {}) if k}
        names |= set(data.get("dependencies", {}) or {})
        for n in sorted(names):
            if n.lower() in FORBIDDEN_PACKAGES or n.lower().startswith("mupdf"):
                rep.f(f"{rel(p, root)}: forbidden npm package `{n}`")
    for pat in ("package.json", "Cargo.toml", "pyproject.toml", "setup.py", "requirements*.txt"):
        for p in root.rglob(pat):
            if set(p.relative_to(root).parts) & SKIP_DIRS:
                continue
            seen += 1
            txt = p.read_text(errors="replace")
            for n in FORBIDDEN_PACKAGES | {"mupdf-sys"}:
                if re.search(r'(?<![\w@/-])["\']?%s["\']?\s*(?:=|:|>=|==|<|~|\^)' % re.escape(n), txt):
                    rep.f(f"{rel(p, root)}: manifest names `{n}`")
    # Cargo's own view of the build graph, when cargo can answer offline.
    try:
        out = subprocess.run(["cargo", "metadata", "--locked", "--offline", "--format-version", "1",
                              "--manifest-path", str(root / "Cargo.toml")],
                             capture_output=True, timeout=120, cwd=root)
        if out.returncode == 0:
            pk = {x["name"].lower() for x in json.loads(out.stdout)["packages"]}
            bad = sorted(pk & FORBIDDEN_PACKAGES)
            if bad:
                rep.f(f"cargo metadata resolves forbidden packages: {', '.join(bad)}")
            else:
                rep.good(f"cargo metadata: {len(pk)} packages resolved, none forbidden")
        else:
            rep.r("cargo metadata unavailable offline; lockfile scan only")
    except (OSError, subprocess.TimeoutExpired, ValueError):
        rep.r("cargo not runnable; lockfile scan only")
    if not rep.fail:
        rep.good(f"{seen} manifests/lockfiles scanned, no forbidden package")

# ---------------------------------------------------------------- 2 source

def check_source(root: Path, rep: Report, verbose: bool) -> None:
    rep.section("2  tracked source files")
    files = tracked_files(root)
    strong_hits = weak_code = weak_prose = 0
    weak_lines: list[str] = []
    for p in files:
        rp = rel(p, root)
        txt = read_text(p)
        if txt is None:
            continue
        is_prose = rp.startswith(PROSE) or rp in PROSE
        is_policy = rp in POLICY_FILES
        for ln, line in enumerate(txt.splitlines(), 1):
            if not is_policy:
                for label, rx in STRONG:
                    m = rx.search(line)
                    if m:
                        # Benchmark/prose files may say "MuPDF ... implementation"
                        # about speed; only code-ish files fail on that pattern.
                        if is_prose and label in PROSE_OK:
                            continue
                        strong_hits += 1
                        rep.f(f"{rp}:{ln}: {label}: {line.strip()[:140]}")
            if WEAK.search(line):
                if is_prose:
                    weak_prose += 1
                else:
                    weak_code += 1
                    weak_lines.append(f"{rp}:{ln}: {line.strip()[:150]}")
    if not strong_hits:
        rep.good(f"{len(files)} files: no MuPDF API names, source paths, licence text or porting wording")
    rep.good(f"{weak_prose} plain mentions in prose files (docs/site/README: policy and benchmark claims)")
    if weak_lines:
        rep.r(f"{weak_code} plain mentions in code/tests/comments: a human reads each ONE to confirm it "
              "describes MuPDF's observable behaviour, not its source")
        for w in weak_lines if verbose else weak_lines[:40]:
            print(f"        {w}")
        if not verbose and len(weak_lines) > 40:
            print(f"        ... {len(weak_lines) - 40} more (use --verbose)")

# ---------------------------------------------------------------- 3 artefacts

def scan_blob(name: str, data: bytes, rep: Report, depth: int = 0) -> int:
    hits = 0
    for rx, label in ARTEFACT_MARKERS:
        m = rx.search(data)
        if m:
            hits += 1
            n = len(rx.findall(data))
            if label == "mupdf string" and name.endswith((".d.ts", ".md", ".txt")):
                rep.r(f"{name}: {n} plain mention(s) in a doc/type file; read the line, "
                      "it must describe behaviour only")
                continue
            rep.f(f"{name}: {label} ({n}x), first: {m.group(0)[:40].decode('latin1')!r}")
    if depth < 2:
        bio = io.BytesIO(data)
        try:
            if tarfile.is_tarfile(bio):
                bio.seek(0)
                with tarfile.open(fileobj=bio) as t:
                    for mem in t.getmembers():
                        if mem.isfile() and mem.size < 256 * 2**20:
                            f = t.extractfile(mem)
                            if f:
                                hits += scan_blob(f"{name}!{mem.name}", f.read(), rep, depth + 1)
            elif zipfile.is_zipfile(bio):
                with zipfile.ZipFile(bio) as z:
                    for zi in z.infolist():
                        if not zi.is_dir() and zi.file_size < 256 * 2**20:
                            hits += scan_blob(f"{name}!{zi.filename}", z.read(zi), rep, depth + 1)
        except (tarfile.TarError, zipfile.BadZipFile, OSError):
            pass
    return hits


def check_artefacts(root: Path, rep: Report, extra: list[str]) -> None:
    rep.section("3  build artefacts")
    cands: list[Path] = [Path(x) for x in extra]
    for pat in ARTEFACT_GLOBS:
        for p in root.rglob(pat):
            if ".git" in p.relative_to(root).parts:
                continue
            if "node_modules" in p.parts:
                continue
            cands.append(p)
    # Also the node/pkg output of the wasm build and the release binaries.
    cands = sorted({c.resolve() for c in cands if c.is_file()})
    if not cands:
        rep.r("no built artefacts found. Build them (scripts/build-wasm.sh, cargo build --release, "
              "scripts/build-wheel.sh) or pass paths with --artefact, then re-run")
        return
    bad_before = len(rep.fail)
    for c in cands:
        try:
            data = c.read_bytes()
        except OSError:
            continue
        scan_blob(rel(c, root), data, rep)
    if len(rep.fail) == bad_before:
        rep.good(f"{len(cands)} artefacts scanned (including archives' members): no MuPDF symbols or strings")

# ---------------------------------------------------------------- 4 history

def check_history(root: Path, rep: Report) -> None:
    rep.section("4  git history (lines ever added)")
    if not (root / ".git").exists():
        rep.r("no .git directory; skipped")
        return
    pats = [r"\bfz_[a-z]{3,}", r"Artifex", r"GNU Affero", r"source/(fitz|pdf)/",
            r"(pdf|fitz|draw)-[a-z0-9-]+\.c\b"]
    skip = {"scripts/clean-room-check.py", "scripts/clean-room-check.sh", "docs/CLEAN_ROOM.md",
            "docs/DECISIONS.md", "deny.toml", "THIRD_PARTY_NOTICES"}
    bad = 0
    for pat in pats:
        try:
            out = subprocess.run(["git", "-C", str(root), "log", "--all", "-G" + pat, "--format=%h %s",
                                  "--name-only", "--", "."], capture_output=True, timeout=300,
                                 check=True).stdout.decode("utf-8", "replace")
        except (OSError, subprocess.CalledProcessError, subprocess.TimeoutExpired) as e:
            rep.r(f"git log failed for /{pat}/: {e}")
            continue
        commit = None
        for line in out.splitlines():
            if not line.strip():
                continue
            if re.match(r"^[0-9a-f]{7,} ", line):
                commit = line
            elif line not in skip and commit and not (
                    pat in (r"Artifex", r"GNU Affero") and line.startswith(PROSE)):
                bad += 1
                rep.f(f"history: /{pat}/ touched in {commit[:80]!r}: {line}")
    if not bad:
        rep.good("no commit ever added MuPDF API names, source paths or licence text (outside policy files)")

# ---------------------------------------------------------------- 5 fingerprints

K = 14        # tokens per k-gram
W = 10        # winnowing window
SRC_EXT = {".c", ".h", ".cc", ".cpp", ".hpp", ".rs", ".js", ".mjs", ".ts", ".py", ".java", ".cs",
           ".inl"}
TOKEN = re.compile(r"[A-Za-z_][A-Za-z0-9_]*|0[xX][0-9a-fA-F]+|\d+\.?\d*|\S")
KEYWORDS = {"if", "else", "for", "while", "do", "switch", "case", "break", "continue", "return",
            "goto", "struct", "union", "enum", "typedef", "static", "const", "unsigned", "signed",
            "int", "char", "short", "long", "float", "double", "void", "sizeof", "fn", "let", "mut",
            "match", "loop", "impl", "pub", "use", "mod", "u8", "u16", "u32", "u64", "i8", "i16",
            "i32", "i64", "f32", "f64", "usize", "isize", "as", "default", "while"}
COMMENTS = re.compile(r"/\*.*?\*/|//[^\n]*|#[^\n]*", re.S)
STRINGS = re.compile(r'"(?:\\.|[^"\\\n])*"')


def norm_tokens(text: str) -> list[str]:
    """Strip comments/strings, fold identifiers to one symbol, keep keywords, operators and numbers.
    Folding identifiers makes a C->Rust rename-and-reformat port still produce the same stream."""
    text = STRINGS.sub('"S"', COMMENTS.sub(" ", text))
    out = []
    for t in TOKEN.findall(text):
        if t[0].isalpha() or t[0] == "_":
            out.append(t if t in KEYWORDS else "I")
        else:
            out.append(t)
    # Casts, braces and `;` differ between C and Rust; drop pure punctuation noise.
    return [t for t in out if t not in {"{", "}", ";", "(", ")", ","}]


def h64(seq: list[str]) -> int:
    d = hashlib.blake2b(" ".join(seq).encode(), digest_size=8).digest()
    return struct.unpack("<Q", d)[0]


def winnow(tokens: list[str]) -> list[tuple[int, int]]:
    """Return (hash, token index) fingerprints, one per window minimum (Schleimer et al.)."""
    n = len(tokens) - K + 1
    if n < W:
        return []
    hs = [h64(tokens[i:i + K]) for i in range(n)]
    out: dict[int, int] = {}
    last = -1
    for i in range(len(hs) - W + 1):
        window = hs[i:i + W]
        m = min(window)
        j = i + len(window) - 1 - window[::-1].index(m)
        if j != last:
            out[j] = m
            last = j
    return [(h, i) for i, h in out.items()]


MAGIC = b"QFP1"


def make_fingerprints(src: Path, out: Path) -> int:
    hashes: set[int] = set()
    files = 0
    for p in src.rglob("*"):
        if p.is_file() and p.suffix.lower() in SRC_EXT and ".git" not in p.parts:
            try:
                t = p.read_text(errors="replace")
            except OSError:
                continue
            files += 1
            hashes.update(h for h, _ in winnow(norm_tokens(t)))
    with out.open("wb") as f:
        f.write(MAGIC + struct.pack("<Q", len(hashes)))
        f.write(b"".join(struct.pack("<Q", h) for h in sorted(hashes)))
    # Counts only. Nothing from the source is printed.
    print(f"wrote {len(hashes)} fingerprints from {files} files to {out}")
    return 0


def check_fingerprints(root: Path, rep: Report, fp: Path, max_share: float) -> None:
    rep.section("5  fingerprint overlap (hashes only; no MuPDF text is held)")
    raw = fp.read_bytes()
    if raw[:4] != MAGIC:
        rep.f(f"{fp}: not a fingerprint file")
        return
    (n,) = struct.unpack("<Q", raw[4:12])
    ref = set(struct.unpack(f"<{n}Q", raw[12:12 + 8 * n]))
    flagged = 0
    for p in tracked_files(root):
        if p.suffix.lower() not in SRC_EXT:
            continue
        txt = read_text(p)
        if txt is None:
            continue
        fps = winnow(norm_tokens(txt))
        if len(fps) < 8:
            continue
        hit = [i for h, i in fps if h in ref]
        share = len(hit) / len(fps)
        if share > max_share or len(hit) >= 25:
            flagged += 1
            lines = txt.splitlines()
            rep.f(f"{rel(p, root)}: {len(hit)}/{len(fps)} windows match the reference "
                  f"({share:.1%}); a human compares this file's design record, not MuPDF's code")
            _ = lines
    if not flagged:
        rep.good(f"{n} reference fingerprints; no Quire file crosses {max_share:.0%} or 25 windows")

# ---------------------------------------------------------------- self test

def self_test() -> int:
    """Prove each detector can fire, using fixtures written here (not MuPDF)."""
    import tempfile
    ok = True
    with tempfile.TemporaryDirectory() as d:
        root = Path(d)
        (root / "crates").mkdir()
        (root / "crates/a.rs").write_text("fn x() { let c = fz_new_context(); }\n")
        (root / "crates/b.rs").write_text("// Ported from the mupdf implementation of the xref reader\n")
        (root / "Cargo.lock").write_text('[[package]]\nname = "mupdf-sys"\nversion = "0.1.0"\n')
        (root / "blob.wasm").write_bytes(b"\0asm" + b"\0" * 8 + b"fz_drop_document\0")
        rep = Report()
        import contextlib
        with contextlib.redirect_stdout(io.StringIO()):
            check_deps(root, rep)
            check_source(root, rep, False)
            check_artefacts(root, rep, [])
        kinds = {"forbidden crate": 0, "fz_ API name": 0, "ported from MuPDF": 0, "fz_ symbol": 0}
        for m in rep.fail:
            for k in kinds:
                if k in m:
                    kinds[k] += 1
        for k, v in kinds.items():
            print(f"  self-test {'ok  ' if v else 'MISS'} detector fires: {k}")
            ok &= bool(v)
        # Fingerprints: a renamed, reformatted copy of a fixture must match; unrelated code must not.
        a = ("int sum(int *a, int n) { int s = 0; for (int i = 0; i < n; i++) { if (a[i] > 3) { s += a[i] * 7; } "
             "else { s -= a[i] ^ 0x1f; } } while (s > 1000) { s >>= 1; } return s + 42; }\n") * 6
        b = a.replace("sum", "total").replace("a[", "v[").replace("int *a", "int *v").replace("s", "acc")
        fx = root / "ref"
        fx.mkdir()
        (fx / "r.c").write_text(a)
        make_fingerprints(fx, root / "r.fp")
        (root / "crates/c.c").write_text(b + "\n")
        (root / "crates/d.c").write_text("int main(void){ puts(\"hello\"); return 0; }\n" * 30)
        rep2 = Report()
        with contextlib.redirect_stdout(io.StringIO()):
            check_fingerprints(root, rep2, root / "r.fp", 0.2)
        hit = any("c.c" in m for m in rep2.fail)
        clean = not any("d.c" in m for m in rep2.fail)
        print(f"  self-test {'ok  ' if hit else 'MISS'} fingerprint catches a renamed copy")
        print(f"  self-test {'ok  ' if clean else 'MISS'} fingerprint ignores unrelated code")
        ok &= hit and clean
        # Rule files may name MuPDF and AGPL but not hold API names; random bytes are not a licence.
        # A tree of its own, so these fixtures cannot satisfy the checks above.
        pol = root / "policy"
        pol.mkdir()
        (pol / "AGENTS.md").write_text("Never read MuPDF or any AGPL source.\nfz_new_context\n")
        (pol / "upper.wasm").write_bytes(b"\0asm\0AGPL-3.0\0")
        (pol / "lower.wasm").write_bytes(b"\0asm\0agpl-3.0\0")
        (pol / "random.wasm").write_bytes(b"\0asm\x01agPl\x02")
        rep3 = Report()
        with contextlib.redirect_stdout(io.StringIO()):
            check_source(pol, rep3, False)
            check_artefacts(pol, rep3, [])
        def failed(s: str) -> bool:
            return any(s in m for m in rep3.fail)
        for k, v in {
            "fz_ API name fails in AGENTS.md": failed("AGENTS.md:2: fz_ API name"),
            "rule sentence passes in AGENTS.md": not failed("AGENTS.md:1:"),
            "AGPL-3.0 fails in an artefact": failed("upper.wasm: AGPL text"),
            "agpl-3.0 fails in an artefact": failed("lower.wasm: AGPL text"),
            "stray agPl passes in an artefact": not failed("random.wasm"),
        }.items():
            print(f"  self-test {'ok  ' if v else 'MISS'} {k}")
            ok &= v
    print("self-test", "passed" if ok else "FAILED")
    return 0 if ok else 1

# ---------------------------------------------------------------- main

def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--root", type=Path, default=ROOT)
    ap.add_argument("--artefact", action="append", default=[], help="extra file/archive to scan")
    ap.add_argument("--fingerprints", type=Path, help="fingerprint file made by --make-fingerprints")
    ap.add_argument("--max-share", type=float, default=0.15,
                    help="flag a file when more than this share of its windows match (default 0.15)")
    ap.add_argument("--make-fingerprints", type=Path, metavar="DIR",
                    help="(separate machine only) hash a source tree to -o FILE")
    ap.add_argument("-o", "--out", type=Path)
    ap.add_argument("--skip", action="append", default=[], choices=["deps", "source", "artefacts", "history"])
    ap.add_argument("--self-test", action="store_true")
    ap.add_argument("--verbose", action="store_true")
    ap.add_argument("--log", type=Path, metavar="FILE",
                    help="append a timestamped result line (UTC, commit, checks run) to FILE")
    a = ap.parse_args()

    if a.self_test:
        return self_test()
    if a.make_fingerprints:
        if not a.out:
            ap.error("--make-fingerprints needs -o FILE")
        return make_fingerprints(a.make_fingerprints, a.out)

    root = a.root.resolve()
    rep = Report()
    print(f"clean-room check of {root}")
    print("reads Quire files only; no network; never opens MuPDF source")
    if "deps" not in a.skip:
        check_deps(root, rep)
    if "source" not in a.skip:
        check_source(root, rep, a.verbose)
    if "artefacts" not in a.skip:
        check_artefacts(root, rep, a.artefact)
    if "history" not in a.skip:
        check_history(root, rep)
    if a.fingerprints:
        check_fingerprints(root, rep, a.fingerprints, a.max_share)
    else:
        rep.section("5  fingerprint overlap")
        rep.r("not run: no --fingerprints file (see --help); checks 1-4 cannot see a hand-typed, "
              "renamed port, only this one can")

    print("\n== result")
    print(f"  {len(rep.fail)} failures, {len(rep.review)} notes")
    if a.log:
        import datetime
        try:
            c = subprocess.run(["git", "-C", str(root), "rev-parse", "--short", "HEAD"],
                               capture_output=True, text=True).stdout.strip() or "n/a"
            dirty = subprocess.run(["git", "-C", str(root), "status", "--porcelain"],
                                   capture_output=True, text=True).stdout.strip()
        except OSError:
            c, dirty = "n/a", ""
        ran = [n for n in ("deps", "source", "artefacts", "history") if n not in a.skip]
        if a.fingerprints:
            ran.append("fingerprints")
        art = "artefacts-found" if any("no built artefacts" in x for x in rep.review) is False else "no-artefacts"
        line = (f"| {datetime.datetime.now(datetime.timezone.utc):%Y-%m-%d %H:%M:%SZ} | {c}{'+dirty' if dirty else ''} "
                f"| {'PASS' if not rep.fail else 'FAIL'} | {len(rep.fail)} | {', '.join(ran)} | {art} |\n")
        new = not a.log.exists()
        with a.log.open("a") as f:
            if new:
                f.write("# Clean-room check log\n\nAppended by `scripts/clean-room-check.sh --log docs/CLEAN_ROOM_LOG.md`.\n\n"
                        "| When (UTC) | Commit | Result | Failures | Checks run | Artefacts |\n|---|---|---|---|---|---|\n")
            f.write(line)
        print(f"  logged to {a.log}")
    return 1 if rep.fail else 0


if __name__ == "__main__":
    sys.exit(main())
