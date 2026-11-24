#!/usr/bin/env python3
"""Generate crates/core/src/saslprep.bin: the tables of SASLprep (RFC 4013), the
stringprep profile (RFC 3454) that prepares AES-256 passwords (ISO 32000-2
§7.6.4.3.3), and crates/core/tests/data/saslprep-vectors.bin, reference
results to test against (D80).

Data only, all from Python's standard library (PSF licence): the RFC 3454
tables in the `stringprep` module and the Unicode 3.2 database
(`unicodedata.ucd_3_2_0`), which RFC 3454 is defined on.

The tables are a packed file (D70): zlib data inflating to sections, each a
little-endian u32 length and that many bytes. Sections 6, 9 and 10 are
little-endian u32s; the others are sorted, so they hold each number's
difference from the one before as a LEB128 varint (far smaller once
deflated):
  0  B.1, mapped to nothing (code points)
  1  C.1.2, non-ASCII spaces, mapped to U+0020 (code points)
  2  prohibited output, C.1.2 and C.2.1–C.9 (start, end pairs)
  3  A.1, unassigned in Unicode 3.2 (start, end pairs)
  4  D.1, RandALCat (start, end pairs)
  5  D.2, LCat (start, end pairs)
  6  canonical combining classes (start, end, class triples)
  7  full compatibility decompositions: code points that have one
  8  where each one's expansion starts in section 9 (one more than 7)
  9  the expansions, concatenated
  10 canonical compositions (first, second, composite triples, sorted)
Hangul syllables are decomposed and composed algorithmically.

Usage: python3 scripts/gen-saslprep.py
"""
import pathlib
import random
import stringprep
import struct
import unicodedata
import zlib

ucd = unicodedata.ucd_3_2_0
ROOT = pathlib.Path(__file__).resolve().parent.parent
BIN = ROOT / "crates/core/src/saslprep.bin"
VECTORS = ROOT / "crates/core/tests/data/saslprep-vectors.bin"
MAX = 0x10FFFF
SURROGATES = range(0xD800, 0xE000)
HANGUL = range(0xAC00, 0xD7A4)


def chars():
    return (cp for cp in range(MAX + 1) if cp not in SURROGATES)


def ranges(pred):
    out, start = [], None
    for cp in range(MAX + 2):
        hit = cp <= MAX and cp not in SURROGATES and pred(chr(cp))
        if hit and start is None:
            start = cp
        if not hit and start is not None:
            out += [start, cp - 1]
            start = None
    return out


def prohibited(c):
    t = stringprep
    return (t.in_table_c12(c) or t.in_table_c21_c22(c) or t.in_table_c3(c) or t.in_table_c4(c)
            or t.in_table_c5(c) or t.in_table_c6(c) or t.in_table_c7(c) or t.in_table_c8(c)
            or t.in_table_c9(c))


def saslprep(s):
    """RFC 4013 on Unicode 3.2; None where the string is rejected."""
    mapped = "".join(" " if stringprep.in_table_c12(c) else c for c in s if not stringprep.in_table_b1(c))
    n = ucd.normalize("NFKC", mapped)
    if any(prohibited(c) for c in n):
        return None
    if any(stringprep.in_table_d1(c) for c in n):
        if any(stringprep.in_table_d2(c) for c in n):
            return None
        if not (stringprep.in_table_d1(n[0]) and stringprep.in_table_d1(n[-1])):
            return None
    if any(stringprep.in_table_a1(c) for c in n):
        return None
    return n


def tables():
    b1 = [cp for cp in chars() if stringprep.in_table_b1(chr(cp))]
    c12 = [cp for cp in chars() if stringprep.in_table_c12(chr(cp))]
    ccc, run = [], None
    for cp in range(MAX + 2):
        k = ucd.combining(chr(cp)) if cp <= MAX and cp not in SURROGATES else 0
        if run and (k != run[2] or cp != run[1] + 1):
            ccc += run
            run = None
        if k and run is None:
            run = [cp, cp, k]
        elif k:
            run[1] = cp
    keys, offsets, values = [], [], []
    comps = []
    for cp in chars():
        c = chr(cp)
        if cp in HANGUL:
            continue
        d = ucd.normalize("NFKD", c)
        if d != c:
            keys.append(cp)
            offsets.append(len(values))
            values += [ord(x) for x in d]
        dec = ucd.decomposition(c)
        if dec and not dec.startswith("<"):
            parts = [int(p, 16) for p in dec.split()]
            # A primary composite: NFC puts the pair back together.
            if len(parts) == 2 and ucd.normalize("NFC", chr(parts[0]) + chr(parts[1])) == c:
                comps.append((parts[0], parts[1], cp))
    offsets.append(len(values))
    comps.sort()
    return [
        b1, c12, ranges(prohibited), ranges(stringprep.in_table_a1), ranges(stringprep.in_table_d1),
        ranges(stringprep.in_table_d2), ccc, keys, offsets, values, [v for t in comps for v in t],
    ]


U32_SECTIONS = {6, 9, 10}


def delta_varints(xs):
    out, prev = bytearray(), 0
    for x in xs:
        d = x - prev
        assert d >= 0, "delta sections must be sorted"
        prev = x
        while True:
            b, d = d & 0x7F, d >> 7
            out.append(b | (0x80 if d else 0))
            if not d:
                break
    return bytes(out)


def pack(sections):
    out = b""
    for i, s in enumerate(sections):
        body = struct.pack(f"<{len(s)}I", *s) if i in U32_SECTIONS else delta_varints(s)
        out += struct.pack("<I", len(body)) + body
    return zlib.compress(out, 9)


def vectors():
    """Strings and their SASLprep result: every code point the tables
    concern alone, sequences of combining marks and Hangul, and random
    mixes. Each record: input, then output (or one 0xFFFFFFFF for
    rejected), as u32 counts and code points."""
    rng = random.Random(4013)
    interesting = [cp for cp in chars() if cp < 0x30000 and (
        ucd.normalize("NFKD", chr(cp)) != chr(cp) or ucd.combining(chr(cp)) or stringprep.in_table_b1(chr(cp))
        or stringprep.in_table_c12(chr(cp)) or prohibited(chr(cp)) or stringprep.in_table_d1(chr(cp)))]
    marks = [cp for cp in interesting if ucd.combining(chr(cp))]
    letters = [ord(c) for c in "aeiouAEIOUnNcCsSzZ"] + [0x05D0, 0x0627, 0x3131, 0x1100, 0x1161, 0x11A8, 0xAC00]
    cases = [[cp] for cp in interesting]
    for _ in range(4000):
        n = rng.randint(1, 6)
        pool = rng.choice([interesting, marks, letters, list(range(0x20, 0x7F))])
        s = [rng.choice(letters)] + [rng.choice(pool) for _ in range(n)]
        cases.append(s)
    # Hangul jamo sequences, composed and not.
    for _ in range(300):
        cases.append([rng.randint(0x1100, 0x1112), rng.randint(0x1161, 0x1175)] + ([rng.randint(0x11A8, 0x11C2)] if rng.random() < 0.5 else []))
    out = []
    for s in cases:
        r = saslprep("".join(map(chr, s)))
        res = [0xFFFFFFFF] if r is None else [ord(c) for c in r]
        out += [len(s), *s, len(res), *res]
    return zlib.compress(struct.pack(f"<{len(out)}I", *out), 9)


if __name__ == "__main__":
    BIN.write_bytes(pack(tables()))
    VECTORS.parent.mkdir(parents=True, exist_ok=True)
    VECTORS.write_bytes(vectors())
    print(f"{BIN.relative_to(ROOT)}: {BIN.stat().st_size} bytes; {VECTORS.relative_to(ROOT)}: {VECTORS.stat().st_size} bytes")
