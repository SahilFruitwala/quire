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

Needs fontTools and /usr/share/fonts/truetype/dejavu.
Re-run: python3 scripts/gen-text-fonts.py
"""
import io, pathlib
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
    for n in ("text-latin.ttf", "text-cjk.ttf", "text-cjk.ttc"):
        print(f"wrote {n} ({(OUT / n).stat().st_size} bytes)")


main()
