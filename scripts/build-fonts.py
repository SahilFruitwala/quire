#!/usr/bin/env python3
"""Build the substitute-font npm packages (#116, D66) into target/fonts/.

  target/fonts/quire-fonts      Liberation Sans/Serif/Mono 2.1.5 and Courier
                                Prime 3.18 (unmodified), and Noto Sans Math,
                                Symbols and Symbols 2, cut down to the symbol
                                ranges Symbol and ZapfDingbats need
  target/fonts/quire-fonts-cjk  Noto Sans JP/KR/SC/TC 2.004 (unmodified)
  target/fonts/quire-cmaps      Adobe's CID → Unicode CMaps for the Japan1,
                                GB1, CNS1, Korea1 and KR collections, and
                                its predefined code → CID CMaps, one file
                                per collection (unmodified, concatenated;
                                BSD-3-Clause; #125, D107, #268)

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

# Adobe's cmap-resources (BSD-3-Clause), pinned to a commit: the predefined
# code → CID CMaps of ISO 32000-1 Table 118 that aren't Unicode ones (#268).
# Per collection: its directory there, and the files.
RESOURCES = "https://raw.githubusercontent.com/adobe-type-tools/cmap-resources/f5cf3bca7fdfeaceb77aa82847e974f2306c20b4"
ENCODING_SOURCES = {
    "Japan1": ("Adobe-Japan1-7", [
        ("83pv-RKSJ-H", "77f7a0f11fe2ee160baa6446b47b8a66cda41aac4ab777fb92c192198a521377"),
        ("90ms-RKSJ-H", "e0b104bcc8dfb3c2d3e025e12c59182d7e0ee1b5df6f55bc8550d4b3fc83ecd3"),
        ("90ms-RKSJ-V", "a588f7d20d0c8dbf09693480e62bf3ab80b7453858e4425d4b47650d48e7757b"),
        ("90msp-RKSJ-H", "10b15c3b208d35f9b2764b0dd00e52de59170aa3f102387e7c388dfaa2290fc0"),
        ("90msp-RKSJ-V", "05b5adf56096c0f1baeb267ec63f4018c85e3c3cff01f3457ffa10672a225c09"),
        ("90pv-RKSJ-H", "bda3f87262c61ef5a34097737f7306fb160d769f357b72ad251d11384a3848d2"),
        ("Add-RKSJ-H", "630d4689f3d17000208452c855d9360dc1f769f102b7d29c17ea11973b28aaa7"),
        ("Add-RKSJ-V", "5664073e91e61009d72d5f007207f29bb8561c05939f3b185909ab92424bf039"),
        ("EUC-H", "5cceeaf017e9f813079bbc17d8e750072e50042a01e521c9f9c18efabd596cba"),
        ("EUC-V", "d35c5ce976385980244040037152d92d321b738bca885ad0976c10658cd0acab"),
        ("Ext-RKSJ-H", "00cd02206daf64e633d1c13b979fb20652a554d87fd9f2f0ca94065156ea8b71"),
        ("Ext-RKSJ-V", "8a84926990144b043f2e5ebda194bf3560cc5f29096cafab8a6079a9d86e2d6b"),
        ("H", "f90323c3fd16e107b02c888167739f210af7144beba1bda83949069535db3346"),
        ("V", "1ccdbf3451794ddb929a9e2e43f562b20a8d9de5ec44174317c8a149ab498aa1"),
    ]),
    "GB1": ("Adobe-GB1-6", [
        ("GB-EUC-H", "9c2b268c5fbcc9a23aa76d2f199c97fa9fbfcc0ef43f9f320bb367a6b0a47b20"),
        ("GB-EUC-V", "5acf07ba8e65be8aad1c7a4535574e41cb326abd295e9e5c1eb3e96037260397"),
        ("GBpc-EUC-H", "ec6132762b28650eb0c8483ea9387af39acb9d8aca432cb1e4f79a1058e1cd40"),
        ("GBpc-EUC-V", "5fec79fd4f5f95d7638a150eec9b551268b8c29103446f0eee26866769ff384f"),
        ("GBK-EUC-H", "6c88b308f122966de14696d819800bc89be2538fa14fa41f474e36b20cea11c6"),
        ("GBK-EUC-V", "73381a5bc2d0aacbf6b2ec211f34e042e7c74895342fcee073b0f9be2dbc8703"),
        ("GBKp-EUC-H", "d6ef0e6c393bd065f5b646b7dc87fe8df88f3608a9264fb5727b552418352d5a"),
        ("GBKp-EUC-V", "43c8fa12dcef0b1b584fdd077996fff388fc0e9a9d332e08556640ceefa9fa0e"),
        ("GBK2K-H", "7d945768331212eadca4a9c35390405efa72cf1be7f064cef170aa68cdab0be9"),
        ("GBK2K-V", "49e81ae0d4b7b35901fbaeff63558bb133d9d0398ac2d0e33fab75404ea71cd2"),
    ]),
    "CNS1": ("Adobe-CNS1-7", [
        ("B5pc-H", "7a2af623d66158fd9b2eae590d3b0373b2e73125f008befda26c40a6c5d396fb"),
        ("B5pc-V", "f1b09f3752437a802f0992297a18361fd3bceed8e208cfbb97f2e6c035a29d2e"),
        ("HKscs-B5-H", "46b4d44a0d38cf188a88f42688f10a03aed8d67be80c141a1404abacc01ee191"),
        ("HKscs-B5-V", "1f6f7f06216987d973c18e23d1a8c79044d9f1b301e01c738867ca1fdf50e237"),
        ("ETen-B5-H", "b6e5e42d94f6642842f6a42445c1df29d3874c6d1a91a38a05c9d7e4b57f0ce6"),
        ("ETen-B5-V", "0e6f041edd60516e92c9470254c4d45522b4cf079f1809b82862d43a3f1e1663"),
        ("ETenms-B5-H", "051a38392481d6069608f41962ef9393e142797a8977d7f7fbd534b051a6e231"),
        ("ETenms-B5-V", "477e42501dd0c27301b992ab004d6044bf5406277ee7a353d3b04cc08092a9e0"),
        ("CNS-EUC-H", "61a5163ddf2dcbeed5efc4c8e9a612c7b3c5a0c062df75b2b3d73e3e46e7a299"),
        ("CNS-EUC-V", "91faeda86c64df62c57b434a5b1322e1a6236c8520db3d4ee58b6ae5fee4c01e"),
    ]),
    "Korea1": ("Adobe-Korea1-2", [
        ("KSC-EUC-H", "90e9250027a7a84fc7a2542f91fe61e3a71299214aaa75c617e12a55dfaa0943"),
        ("KSC-EUC-V", "a51f69ff435ff83b3c200b2043572492be05ac08e98f4662f3938b3f6a1b9a6c"),
        ("KSCms-UHC-H", "f3e3719b2db01f1c27e5f8b85cfec0d6f018239fb999cd03bbe10084a9f4645a"),
        ("KSCms-UHC-V", "1ca4c9a90aa3079ffdc8ceb7e288f034d0afbc7142a7fae705416368fc581186"),
        ("KSCms-UHC-HW-H", "129c4892d7d21a5f188af469d06673994c9395bd61c33987a0652261d27a7f7b"),
        ("KSCms-UHC-HW-V", "b6052023250b12413fe7ac8552d64362720374df3c0d1beb2406922856a504fa"),
        ("KSCpc-EUC-H", "6d2ec35d3aad68c4cba6d93849d8b7b9b8c34572c50b7361ccb6bf338c36f330"),
    ]),
}
RESOURCES_LICENSE = (
    f"{RESOURCES}/LICENSE.md",
    "742665db9c8e1bc72603c6d319ca3e90b83bd6d95202f0cd4ef11068a07a9c29",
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
    """The quire-cmaps package: Adobe's files as they are, plus licences."""
    files = {n: fetch(n, u, h) for n, (u, h) in CMAP_SOURCES.items()}
    out = OUT / "quire-cmaps"
    if out.exists():
        shutil.rmtree(out)
    out.mkdir(parents=True)
    for f in ("package.json", "manifest.js", "load.js", "index.js", "node.js", "index.d.ts",
              "README.md"):
        shutil.copy(ROOT / "fonts/cmaps" / f, out / f)
    maps = [n for n in CMAP_SOURCES if n.endswith("-UCS2")]
    manifest = (out / "manifest.js").read_text()
    for n in maps:
        if f'"{n}"' not in manifest:
            sys.exit(f"quire-cmaps: {n} is not in manifest.js")
        shutil.copy(files[n], out / n)
    shutil.copy(files["LICENSE-mapping-resources-pdf.txt"], out / "LICENSE.txt")
    lic = fetch("LICENSE-cmap-resources.md", *RESOURCES_LICENSE)
    shutil.copy(lic, out / "LICENSE-cmap-resources.txt")
    # One file per collection, so a browser asks for few: each CMap ends with
    # its %%EOF line, where the package splits them again.
    encodings = {}
    for coll, (folder, sources) in ENCODING_SOURCES.items():
        group = f"Adobe-{coll}-encodings"
        if f'"{group}"' not in manifest:
            sys.exit(f"quire-cmaps: {group} is not in manifest.js")
        data = b""
        for n, h in sources:
            url = f"{RESOURCES}/{folder}/CMap/{n}"
            raw = fetch(f"cmap-resources-{n}", url, h).read_bytes()
            if not raw.endswith(b"%%EOF\n") or raw.count(b"%%EOF") != 1:
                sys.exit(f"{n}: expected one %%EOF line, at the end")
            data += raw
            encodings.setdefault(group, []).append((n, url))
        (out / group).write_bytes(data)
    notes = [
        "The CMaps in this package are Adobe's ToUnicode mapping resources for",
        "PDF, unmodified, under the BSD 3-Clause licence (LICENSE.txt). Quire uses",
        "them to extract text from CJK fonts that have no /ToUnicode (#125).",
        "",
    ]
    for n in maps:
        notes += [f"{n}, from", f"  {CMAP_SOURCES[n][0]}", ""]
    notes += [
        "The *-encodings files are Adobe's predefined code to CID CMaps, unmodified",
        "and concatenated, from cmap-resources, under the BSD 3-Clause licence",
        "(LICENSE-cmap-resources.txt).",
        "",
    ]
    for group, members in encodings.items():
        notes += [f"{group}, from"] + [f"  {url}" for _, url in members] + [""]
    (out / "NOTICE.txt").write_text("\n".join(notes))
    total = sum((out / n).stat().st_size for n in [*maps, *encodings])
    count = len(maps) + sum(len(m) for m in encodings.values())
    print(f"{out.relative_to(ROOT)}: {count} CMaps, {total:,} bytes")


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


# Order must match `bundled::ORDERINGS` in crates/core/src/unicode.rs.
BUNDLED_CMAP_COLLECTIONS = ["Japan1", "GB1", "CNS1", "Korea1", "KR"]
# Entries 5 onwards of cmaps.bin, in this order, which must match
# `bundled::ENCODINGS` in crates/core/src/unicode.rs.
BUNDLED_CMAP_ENCODINGS = [n for _, sources in ENCODING_SOURCES.values() for n, _ in sources]


def bundle_native_cmaps():
    """Pack Adobe's five CID → Unicode CMaps and its code → CID CMaps into a
    single zlib-compressed archive at crates/core/src/cmaps.bin, inflated and
    parsed lazily one by one on first use by native builds (`bundled-cmaps`
    feature).

    Format:
      b"QCM1" (4 bytes)
      u16 entry count (big-endian)
      per entry: u8 index, u32 offset, u32 compressed_len (9 bytes)
      payloads: zlib-compressed CMap files at the given offsets
    """
    entries = []
    payloads = []
    files = [OUT / "quire-cmaps" / f"Adobe-{c}-UCS2" for c in BUNDLED_CMAP_COLLECTIONS]
    # `cmaps()` has fetched and checked these.
    files += [CACHE / f"cmap-resources-{n}" for n in BUNDLED_CMAP_ENCODINGS]
    for idx, path in enumerate(files):
        raw = path.read_bytes()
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
        bundle_native_cmaps()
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
        bundle_native_cmaps()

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
