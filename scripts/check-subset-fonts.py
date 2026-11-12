#!/usr/bin/env python3
"""Black-box check of subset TrueType fonts with fontTools (D41).

Usage: check-subset-fonts.py ORIGINAL.ttf SUBSET.ttf ...pairs
Every table of the subset must load; glyph count, cmap and hmtx must match
the original; every glyph the subset still has must be identical to the
original's. Exit 1 on any difference.
"""
import sys
from fontTools.ttLib import TTFont

def check(orig_path, sub_path):
    o, s = TTFont(orig_path), TTFont(sub_path)
    for tag in s.keys():
        if tag != "GlyphOrder":
            s[tag]  # decompile every table
    assert s["maxp"].numGlyphs == o["maxp"].numGlyphs, "glyph count changed"
    assert s.getGlyphOrder() == o.getGlyphOrder(), "glyph order changed"
    assert s.getBestCmap() == o.getBestCmap(), "cmap changed"
    assert s["hmtx"].metrics == o["hmtx"].metrics, "hmtx changed"
    og, sg = o["glyf"], s["glyf"]
    kept = 0
    for name in s.getGlyphOrder():
        g = sg[name]
        if g.numberOfContours == 0:
            continue
        kept += 1
        a, b = og[name], g
        a.expand(og); b.expand(sg)
        if a.isComposite():
            assert [c.glyphName for c in a.components] == [c.glyphName for c in b.components], name
        else:
            assert list(a.coordinates) == list(b.coordinates), f"outline of {name} differs"
            assert list(a.endPtsOfContours) == list(b.endPtsOfContours), name
    dropped = sorted(set(o.keys()) - set(s.keys()) - {"GlyphOrder"})
    return kept, len(o.getGlyphOrder()), dropped

ok = True
args = sys.argv[1:]
for orig, sub in zip(args[::2], args[1::2]):
    try:
        kept, total, dropped = check(orig, sub)
        print(f"ok   {sub}: {kept}/{total} glyphs kept; dropped tables {dropped}")
    except Exception as e:  # noqa: BLE001
        ok = False
        print(f"FAIL {sub}: {e}")
sys.exit(0 if ok else 1)
