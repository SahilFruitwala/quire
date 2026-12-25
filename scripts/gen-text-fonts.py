#!/usr/bin/env python3
"""Generate the fonts the text-writing tests (#138) embed, in
crates/core/tests/data.

- text-latin.ttf: DejaVu Sans (Bitstream Vera licence; free to redistribute)
  cut down with fontTools (MIT, black box) to Latin, Greek and Cyrillic,
  with its layout tables kept (Quire drops them when it subsets).
- text-cjk.ttf: a synthetic font with one box-shaped glyph of a different
  size per character, mapped to CJK characters, a Hangul syllable and a
  supplementary-plane ideograph (so the cmap needs format 12). No outlines
  from any real font.
- text-cjk.ttc: a collection of text-cjk.ttf and a copy with another name.
- text-arabic.ttf, text-hebrew.ttf, text-devanagari.ttf, text-thai.ttf: small
  cuts of Noto Naskh Arabic, Noto Sans Hebrew, Noto Sans Devanagari and Noto
  Sans Thai for the shaping tests (D273), with their layout tables kept.
  Copyright the Noto Project Authors, SIL Open Font License 1.1; the notice
  and licence stay in each font's `name` table. The sources are the TTFs of
  the npm packages @expo-google-fonts/noto-naskh-arabic, noto-sans-hebrew,
  noto-sans-devanagari and noto-sans-thai
  (node_modules/@expo-google-fonts/NAME/400Regular/*.ttf).

Needs fontTools and /usr/share/fonts/truetype/dejavu.
Re-run: python3 scripts/gen-text-fonts.py [NOTO_DIR]
NOTO_DIR is the node_modules/@expo-google-fonts directory; without it only
the first three are written.
"""
import io, pathlib, sys
from fontTools.ttLib import TTFont, TTCollection
from fontTools import subset
from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen

OUT = pathlib.Path(__file__).resolve().parent.parent / "crates/core/tests/data"
DEJAVU = "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"

CJK = "日本語ですかな中文字。、「」한국어𠮟"


def latin():
    f = TTFont(DEJAVU, recalcTimestamp=False)
    opts = subset.Options()
    opts.layout_features = ["*"]
    opts.glyph_names = True
    opts.notdef_outline = True
    opts.name_IDs = ["*"]
    opts.drop_tables = []
    s = subset.Subsetter(opts)
    unicodes = (list(range(0x20, 0x7F)) + list(range(0xA0, 0x100))
                + list(range(0x370, 0x400)) + list(range(0x400, 0x460))
                + [0x2013, 0x2014, 0x2018, 0x2019, 0x201C, 0x201D, 0x2026, 0x20AC])
    s.populate(unicodes=unicodes)
    s.subset(f)
    buf = io.BytesIO()
    f.save(buf)
    return buf.getvalue()


def span(lo, hi):
    return list(range(lo, hi + 1))


# Space, digits, brackets, common punctuation and Latin letters (where the
# font has them), then the script's own
# characters (and ZWNJ, ZWJ, the dotted circle).
ASCII = [0x20] + span(0x28, 0x3A) + [0x21, 0x3F, 0x5B, 0x5D] + span(0x41, 0x5A) + span(0x61, 0x7A)
JOINERS = [0x200C, 0x200D, 0x25CC]
NOTO = {
    "text-arabic.ttf": ("noto-naskh-arabic", [0x60C, 0x61F] + span(0x621, 0x63A)
                        + span(0x640, 0x652) + span(0x660, 0x663)
                        + [0x67E, 0x686, 0x698, 0x6A9, 0x6AF, 0x6CC]),
    "text-hebrew.ttf": ("noto-sans-hebrew", span(0x5B0, 0x5C7) + span(0x5D0, 0x5EA)),
    # Few consonants: the layout tables pull in every conjunct of those kept.
    "text-devanagari.ttf": ("noto-sans-devanagari", [0x905]
                            + [0x915, 0x924, 0x926, 0x928, 0x92C, 0x92F, 0x930, 0x937, 0x939]
                            + [0x93E, 0x93F, 0x940, 0x94D, 0x964]),
    "text-thai.ttf": ("noto-sans-thai", span(0xE01, 0xE3A) + span(0xE3F, 0xE4E)),
}


def noto(root, package, unicodes):
    (source,) = pathlib.Path(root, package, "400Regular").glob("*.ttf")
    f = TTFont(source, recalcTimestamp=False)
    opts = subset.Options()
    opts.layout_features = ["*"]
    opts.notdef_outline = True
    opts.hinting = False
    opts.name_IDs = [0, 1, 2, 4, 6, 13, 14]
    s = subset.Subsetter(opts)
    s.populate(unicodes=ASCII + JOINERS + unicodes)
    s.subset(f)
    buf = io.BytesIO()
    f.save(buf)
    return buf.getvalue()


def box(inset):
    pen = TTGlyphPen(None)
    lo, hi = 50 + inset, 950 - inset
    pen.moveTo((lo, lo - 120))
    pen.lineTo((lo, hi - 120))
    pen.lineTo((hi, hi - 120))
    pen.lineTo((hi, lo - 120))
    pen.closePath()
    return pen.glyph()


def cjk(family):
    names = [".notdef", "space", "A"] + [f"u{ord(c):04X}" for c in CJK]
    fb = FontBuilder(1000, isTTF=True)
    fb.setupGlyphOrder(names)
    cmap = {0x20: "space", 0x41: "A"}
    cmap.update({ord(c): f"u{ord(c):04X}" for c in CJK})
    fb.setupCharacterMap(cmap)
    glyphs = {".notdef": box(0), "space": TTGlyphPen(None).glyph(), "A": box(200)}
    for i, c in enumerate(CJK):
        glyphs[f"u{ord(c):04X}"] = box(10 + 15 * i)
    fb.setupGlyf(glyphs)
    metrics = {n: (1000, 0) for n in names}
    metrics["space"] = (500, 0)
    metrics["A"] = (600, 0)
    fb.setupHorizontalMetrics(metrics)
    fb.setupHorizontalHeader(ascent=880, descent=-120)
    fb.setupNameTable({"familyName": family, "styleName": "Regular",
                       "psName": family + "-Regular"})
    fb.setupOS2(sTypoAscender=880, sTypoDescender=-120, usWinAscent=880,
                usWinDescent=120, fsType=0, sCapHeight=700, version=4)
    fb.setupPost()
    fb.font["head"].created = fb.font["head"].modified = 0
    fb.font.recalcTimestamp = False
    return fb.font


def main():
    (OUT / "text-latin.ttf").write_bytes(latin())
    a = cjk("QuireTestCJK")
    buf = io.BytesIO()
    a.save(buf)
    (OUT / "text-cjk.ttf").write_bytes(buf.getvalue())
    c = TTCollection()
    c.fonts = [TTFont(io.BytesIO(buf.getvalue()), recalcTimestamp=False), cjk("QuireTestCJKAlt")]
    buf = io.BytesIO()
    c.save(buf)
    (OUT / "text-cjk.ttc").write_bytes(buf.getvalue())
    names = ["text-latin.ttf", "text-cjk.ttf", "text-cjk.ttc"]
    if len(sys.argv) > 1:
        for n, (package, unicodes) in NOTO.items():
            (OUT / n).write_bytes(noto(sys.argv[1], package, unicodes))
            names.append(n)
    for n in names:
        print(f"wrote {n} ({(OUT / n).stat().st_size} bytes)")


main()
