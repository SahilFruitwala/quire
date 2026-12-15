#!/usr/bin/env python3
"""Build the substitute-font npm packages (#116, D66) into target/fonts/.

  target/fonts/quire-fonts      Liberation Sans/Serif/Mono 2.1.5 and Courier
                                Prime 3.18 (unmodified), and Noto Sans Math,
                                Symbols and Symbols 2, cut down to the symbol
                                ranges Symbol and ZapfDingbats need
  target/fonts/quire-fonts-cjk  Noto Sans JP/KR/SC/TC 2.004 (unmodified)
  target/fonts/quire-cmaps      Adobe's CID → Unicode CMaps for the Japan1,
                                GB1, CNS1, Korea1 and KR collections
                                (unmodified, BSD-3-Clause; #125, D107)

All fonts are OFL-1.1 (docs/CLEAN_ROOM.md). Sources are pinned by URL and
SHA-256 and cached in target/fonts-cache. Needs curl, dpkg-deb (to unpack
the .debs) and fontTools (MIT, for subsetting:
pip install fonttools==4.60.1).

Re-run: python3 scripts/build-fonts.py [--latin-only] [--bundle-native] [--bundle-cmaps]
  --latin-only    skips the CJK fonts (the CMaps are small and always built)
  --bundle-native also packs the Latin/symbol fonts into
                  crates/core/src/std14_fonts.bin and the Adobe CMaps into
                  crates/core/src/cmaps.bin for native builds (skips CJK)
  --bundle-cmaps  only builds the Adobe CMaps and packs crates/core/src/cmaps.bin
"""
import hashlib
import pathlib
import shutil
import struct
import subprocess
import sys
import tempfile
import zlib

ROOT = pathlib.Path(__file__).resolve().parent.parent
CACHE = ROOT / "target/fonts-cache"
OUT = ROOT / "target/fonts"

NOTO = "https://raw.githubusercontent.com/notofonts/notofonts.github.io/noto-monthly-release-2024.12.01/fonts"
CJK = "https://raw.githubusercontent.com/notofonts/noto-cjk/Sans2.004"
SOURCES = {
    # Ubuntu 24.04's build of upstream Liberation 2.1.5.
    "fonts-liberation_2.1.5-3_all.deb": (
        "http://archive.ubuntu.com/ubuntu/pool/main/f/fonts-liberation/fonts-liberation_2.1.5-3_all.deb",
        "065c2ab1abc9108b17d401016dc594b79750904390f095845c93bb06e1153acc",
    ),
    # Ubuntu 24.04's package of upstream Courier Prime (git 2019-01-15).
    "fonts-courier-prime_0+git20190115-3_all.deb": (
        "http://archive.ubuntu.com/ubuntu/pool/universe/f/fonts-courier-prime/fonts-courier-prime_0+git20190115-3_all.deb",
        "6ab97276b313dc34b8229d1d6cad5a10fd4b1dc918d7e89047362f2efa3a63b2",
    ),
    "NotoSansMath-Regular.ttf": (
        f"{NOTO}/NotoSansMath/hinted/ttf/NotoSansMath-Regular.ttf",
        "d51afd5739c7ba6c44fcab35a88160e25dfb69a2d4ad0bd99533f8d894af1f96",
    ),
    "NotoSansSymbols-Regular.ttf": (
        f"{NOTO}/NotoSansSymbols/hinted/ttf/NotoSansSymbols-Regular.ttf",
        "d0e98e9a2c046594c5021437273943be7e79e0fd980fde125279e22302212595",
    ),
    "NotoSansSymbols2-Regular.ttf": (
        f"{NOTO}/NotoSansSymbols2/hinted/ttf/NotoSansSymbols2-Regular.ttf",
        "c4a0a80f0041ce4be81e2478faad22776d23edb98ae3f0d19bd37044820ecf9d",
    ),
    # The OFL text, as Noto CJK ships it.
    "LICENSE-noto-cjk.txt": (
        f"{CJK}/LICENSE",
        "6a73f9541c2de74158c0e7cf6b0a58ef774f5a780bf191f2d7ec9cc53efe2bf2",
    ),
}
CJK_SOURCES = {
    f"NotoSans{r}-Regular.otf": (f"{CJK}/Sans/SubsetOTF/{r}/NotoSans{r}-Regular.otf", h)
    for r, h in [
        ("JP", "dff723ba59d57d136764a04b9b2d03205544f7cd785a711442d6d2d085ac5073"),
        ("KR", "69975a0ac8472717870aefeab0a4d52739308d90856b9955313b2ad5e0148d68"),
        ("SC", "faa6c9df652116dde789d351359f3d7e5d2285a2b2a1f04a2d7244df706d5ea9"),
        ("TC", "5bab0cb3c1cf89dde07c4a95a4054b195afbcfe784d69d75c340780712237537"),
    ]
}

# Adobe's mapping-resources-pdf (BSD-3-Clause), pinned to a commit.
CMAPS = "https://raw.githubusercontent.com/adobe-type-tools/mapping-resources-pdf/2dd5e53fb74a01718b9dfd448a0d1cce6fff2aa5"
CMAP_SOURCES = {
    f"Adobe-{c}-UCS2": (f"{CMAPS}/pdf2unicode/Adobe-{c}-UCS2", h)
    for c, h in [
        ("Japan1", "6a9693361647a37996312cc57071bb79f8c06411207be7c730a83fda1254cd82"),
        ("GB1", "368b40ec05568faf323cfbbddf23c60d566bbc88e366981eb6541b026381a3b8"),
        ("CNS1", "8375afd535e153a7e3bcf448be93e5012b26229547a20d52520e46e3c386351f"),
        ("Korea1", "45bcf869acdcec2507f75836919e589e7137b9f9dbaa8e4975747035024248ef"),
        ("KR", "6861a3208f331ecd73369c5d51eacf3b72c820fe3c87524f79c9ac1bb16830ec"),
    ]
}
CMAP_SOURCES["LICENSE-mapping-resources-pdf.txt"] = (
    f"{CMAPS}/LICENSE.txt",
    "feb8b068a417681821823ef2e8995072aa111121fa11f8664038f78717f4497c",
)

# Courier Prime file → name in the package (same bytes, no spaces).
COURIER_PRIME = {
    "Courier Prime.otf": "CourierPrime-Regular.otf",
    "Courier Prime Bold.otf": "CourierPrime-Bold.otf",
    "Courier Prime Italic.otf": "CourierPrime-Italic.otf",
    "Courier Prime Bold Italic.otf": "CourierPrime-BoldItalic.otf",
}

LIBERATION = [
    f"Liberation{f}-{s}.ttf"
    for f in ("Sans", "Serif", "Mono")
    for s in ("Regular", "Bold", "Italic", "BoldItalic")
]

# What Symbol and ZapfDingbats reach through the Adobe Glyph List and the
# Zapf Dingbats list, with room to spare: Latin-1, Greek, punctuation,
# letterlike, arrows, mathematical operators, technical (bracket pieces),
# enclosed numbers, shapes, miscellaneous symbols, dingbats and math A.
SYMBOL_RANGES = [
    (0x20, 0x7E), (0xA0, 0xFF), (0x370, 0x3FF), (0x2000, 0x206F),
    (0x2100, 0x214F), (0x2190, 0x21FF), (0x2200, 0x22FF), (0x2300, 0x23FF),
    (0x2460, 0x24FF), (0x25A0, 0x25FF), (0x2600, 0x26FF), (0x2700, 0x27BF),
    (0x27C0, 0x27EF),
]


def fetch(name, url, sha):
    CACHE.mkdir(parents=True, exist_ok=True)
    path = CACHE / name
    if not path.exists() or hashlib.sha256(path.read_bytes()).hexdigest() != sha:
        print(f"fetch {url}")
        subprocess.run(["curl", "-fsSL", "--retry", "3", "-o", str(path), url], check=True)
    got = hashlib.sha256(path.read_bytes()).hexdigest()
    if got != sha:
        sys.exit(f"{name}: SHA-256 {got}, expected {sha}")
    return path


def copyright_of(path):
    from fontTools.ttLib import TTFont

    names = TTFont(path, lazy=True)["name"]
    return names.getDebugName(0), names.getDebugName(5)


def subset(src, dst):
    from fontTools import subset as fts
    from fontTools.ttLib import TTFont

    font = TTFont(src, recalcTimestamp=False)
    opts = fts.Options()
    opts.layout_features = []     # Quire positions glyphs from the PDF
    opts.hinting = False          # outlines are drawn unhinted
    opts.notdef_outline = True
    opts.name_IDs = ["*"]         # keep the copyright and licence records
    opts.name_languages = ["*"]
    s = fts.Subsetter(opts)
    s.populate(unicodes=[u for a, b in SYMBOL_RANGES for u in range(a, b + 1)])
    s.subset(font)
    font.save(dst)


def package(name, src_dir, fonts, notes):
    out = OUT / name
    if out.exists():
        shutil.rmtree(out)
    out.mkdir(parents=True)
    for f in ("package.json", "manifest.js", "index.js", "node.js", "index.d.ts", "README.md"):
        shutil.copy(ROOT / "fonts" / src_dir / f, out / f)
    for f in fonts:
        shutil.copy(f, out / f.name)
    ofl = (CACHE / "LICENSE-noto-cjk.txt").read_text()
    (out / "OFL.txt").write_text(ofl)
    (out / "NOTICE.txt").write_text(notes)
    manifest = (out / "manifest.js").read_text()
    for f in fonts:
        if f'"{f.name}"' not in manifest:
            sys.exit(f"{name}: {f.name} is not in manifest.js")
    total = sum(f.stat().st_size for f in fonts)
    print(f"{out.relative_to(ROOT)}: {len(fonts)} fonts, {total:,} bytes")


def cmaps():
    """The quire-cmaps package: Adobe's files as they are, plus licence."""
    files = {n: fetch(n, u, h) for n, (u, h) in CMAP_SOURCES.items()}
    out = OUT / "quire-cmaps"
    if out.exists():
        shutil.rmtree(out)
    out.mkdir(parents=True)
    for f in ("package.json", "manifest.js", "index.js", "node.js", "index.d.ts", "README.md"):
        shutil.copy(ROOT / "fonts/cmaps" / f, out / f)
    maps = [n for n in CMAP_SOURCES if n.endswith("-UCS2")]
    manifest = (out / "manifest.js").read_text()
    for n in maps:
        if f'"{n}"' not in manifest:
            sys.exit(f"quire-cmaps: {n} is not in manifest.js")
        shutil.copy(files[n], out / n)
    shutil.copy(files["LICENSE-mapping-resources-pdf.txt"], out / "LICENSE.txt")
    notes = [
        "The CMaps in this package are Adobe's ToUnicode mapping resources for",
        "PDF, unmodified, under the BSD 3-Clause licence (LICENSE.txt). Quire uses",
        "them to extract text from CJK fonts that have no /ToUnicode (#125).",
        "",
    ]
    for n in maps:
        notes += [f"{n}, from", f"  {CMAP_SOURCES[n][0]}", ""]
    (out / "NOTICE.txt").write_text("\n".join(notes))
    total = sum((out / n).stat().st_size for n in maps)
    print(f"{out.relative_to(ROOT)}: {len(maps)} CMaps, {total:,} bytes")


# Slot order matches SLOTS[0..14] in crates/core/src/render/fonts/substitute.rs.
NATIVE_SLOTS = [
    ("sans", ["LiberationSans-Regular.ttf"]),
    ("sans-bold", ["LiberationSans-Bold.ttf"]),
    ("sans-italic", ["LiberationSans-Italic.ttf"]),
    ("sans-bolditalic", ["LiberationSans-BoldItalic.ttf"]),
    ("serif", ["LiberationSerif-Regular.ttf"]),
    ("serif-bold", ["LiberationSerif-Bold.ttf"]),
    ("serif-italic", ["LiberationSerif-Italic.ttf"]),
    ("serif-bolditalic", ["LiberationSerif-BoldItalic.ttf"]),
    ("mono", ["CourierPrime-Regular.otf", "LiberationMono-Regular.ttf"]),
    ("mono-bold", ["CourierPrime-Bold.otf", "LiberationMono-Bold.ttf"]),
    ("mono-italic", ["CourierPrime-Italic.otf", "LiberationMono-Italic.ttf"]),
    ("mono-bolditalic", ["CourierPrime-BoldItalic.otf", "LiberationMono-BoldItalic.ttf"]),
    ("symbol", ["NotoSansMath-Regular.subset.ttf", "NotoSansSymbols-Regular.subset.ttf"]),
    ("dingbats", ["NotoSansSymbols2-Regular.subset.ttf"]),
]


def bundle_native(fonts_dir):
    """Pack the 14 standard-font slots into crates/core/src/std14_fonts.bin.

    Format:
      b"QFT1" | count: u16 BE | count * (slot_idx: u8, offset: u32 BE, len: u32 BE) | payloads
    Each font is zlib-compressed independently at level 9 so native builds can
    inflate only the slot(s) a document actually uses.
    """
    entries = []
    payloads = []
    for slot_idx, (_, files) in enumerate(NATIVE_SLOTS):
        for fname in files:
            raw = (fonts_dir / fname).read_bytes()
            comp = zlib.compress(raw, level=9)
            entries.append((slot_idx, len(comp)))
            payloads.append(comp)
    header_len = 4 + 2 + len(entries) * 9
    buf = bytearray()
    buf += b"QFT1"
    buf += struct.pack(">H", len(entries))
    offset = header_len
    for slot_idx, comp_len in entries:
        buf += struct.pack(">BII", slot_idx, offset, comp_len)
        offset += comp_len
    for comp in payloads:
        buf += comp
    dst = ROOT / "crates/core/src/std14_fonts.bin"
    dst.write_bytes(buf)
    print(f"{dst.relative_to(ROOT)}: {len(entries)} fonts, {len(buf):,} bytes")


# Order must match `bundled::COLLECTIONS` in crates/core/src/unicode.rs.
BUNDLED_CMAP_COLLECTIONS = ["Japan1", "GB1", "CNS1", "Korea1", "KR"]


def bundle_native_cmaps(cmaps_dir):
    """Pack Adobe's five CID → Unicode CMaps into a single zlib-compressed
    archive at crates/core/src/cmaps.bin, inflated and parsed lazily per
    collection on first use by native builds (`bundled-cmaps` feature).

    Format:
      b"QCM1" (4 bytes)
      u16 entry count (big-endian)
      per entry: u8 collection_index, u32 offset, u32 compressed_len (9 bytes)
      payloads: zlib-compressed CMap files at the given offsets
    """
    entries = []
    payloads = []
    for idx, coll in enumerate(BUNDLED_CMAP_COLLECTIONS):
        raw = (cmaps_dir / f"Adobe-{coll}-UCS2").read_bytes()
        comp = zlib.compress(raw, level=9)
        entries.append((idx, len(comp)))
        payloads.append(comp)
    header_len = 4 + 2 + len(entries) * 9
    buf = bytearray()
    buf += b"QCM1"
    buf += struct.pack(">H", len(entries))
    offset = header_len
    for idx, comp_len in entries:
        buf += struct.pack(">BII", idx, offset, comp_len)
        offset += comp_len
    for comp in payloads:
        buf += comp
    dst = ROOT / "crates/core/src/cmaps.bin"
    dst.write_bytes(buf)
    print(f"{dst.relative_to(ROOT)}: {len(entries)} CMaps, {len(buf):,} bytes")


def main():
    cmaps()
    if "--bundle-cmaps" in sys.argv:
        bundle_native_cmaps(OUT / "quire-cmaps")
        return
    for name, (url, sha) in SOURCES.items():
        fetch(name, url, sha)
    work = pathlib.Path(tempfile.mkdtemp())
    deb = CACHE / "fonts-liberation_2.1.5-3_all.deb"
    subprocess.run(["dpkg-deb", "-x", str(deb), str(work / "deb")], check=True)
    lib_dir = work / "deb/usr/share/fonts/truetype/liberation"
    latin = [lib_dir / f for f in LIBERATION]
    cp_deb = CACHE / "fonts-courier-prime_0+git20190115-3_all.deb"
    subprocess.run(["dpkg-deb", "-x", str(cp_deb), str(work / "cp")], check=True)
    for src, dst in COURIER_PRIME.items():
        shutil.copy(work / "cp/usr/share/fonts/opentype/courier-prime" / src, work / dst)
        latin.append(work / dst)
    notes = [
        "Fonts in this package are licensed under the SIL Open Font License 1.1",
        "(OFL.txt). They are used by Quire to draw text whose font a PDF does",
        "not embed (#116).",
        "",
    ]
    _, lib_version = copyright_of(latin[0])
    notes += [
        f"Liberation Sans, Serif and Mono ({lib_version}), unmodified, from",
        f"  {SOURCES['fonts-liberation_2.1.5-3_all.deb'][0]}",
        "  Digitized data copyright (c) 2010 Google Corporation with Reserved Font",
        "  Arimo, Tinos and Cousine.",
        "  Copyright (c) 2012 Red Hat, Inc. with Reserved Font Name Liberation.",
        "",
    ]
    c, v = copyright_of(work / "CourierPrime-Regular.otf")
    notes += [
        f"CourierPrime-*.otf: Courier Prime ({v.strip()}), unmodified (files renamed",
        "  without spaces), from",
        f"  {SOURCES['fonts-courier-prime_0+git20190115-3_all.deb'][0]}",
        "  https://github.com/quoteunquoteapps/CourierPrime",
        f"  {c}",
        "",
    ]
    for src in ("NotoSansMath", "NotoSansSymbols", "NotoSansSymbols2"):
        path = CACHE / f"{src}-Regular.ttf"
        dst = work / f"{src}-Regular.subset.ttf"
        subset(path, dst)
        latin.append(dst)
        c, v = copyright_of(path)
        notes += [
            f"{src}-Regular.subset.ttf: {src.replace('NotoSans', 'Noto Sans ')} ({v}),",
            "  a Modified Version under the OFL: cut down to symbol ranges, without",
            "  hinting or layout tables, by scripts/build-fonts.py. From",
            f"  {SOURCES[src + '-Regular.ttf'][0]}",
            f"  {c}",
            "",
        ]
    package("quire-fonts", "latin", latin, "\n".join(notes))

    if "--bundle-native" in sys.argv:
        bundle_native(OUT / "quire-fonts")
        bundle_native_cmaps(OUT / "quire-cmaps")

    if "--latin-only" in sys.argv or "--bundle-native" in sys.argv:
        return
    cjk = [fetch(n, u, h) for n, (u, h) in CJK_SOURCES.items()]
    notes = [
        "Fonts in this package are licensed under the SIL Open Font License 1.1",
        "(OFL.txt). They are used by Quire to draw CJK text whose font a PDF",
        "does not embed (#116).",
        "",
    ]
    for f in cjk:
        c, v = copyright_of(f)
        notes += [f"{f.name} ({v}), unmodified, from", f"  {CJK_SOURCES[f.name][0]}", f"  {c}", ""]
    package("quire-fonts-cjk", "cjk", cjk, "\n".join(notes))


if __name__ == "__main__":
    main()
