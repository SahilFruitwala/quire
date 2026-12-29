#!/usr/bin/env python3
"""Generate ocr/font.js: the font of the OCR text layer.

The text is invisible, so the font needs no outlines: a .notdef and a space,
each half an em wide. Quire gives hidden text one code a character, with or
without a glyph, so this carries any script.

Usage: python3 scripts/gen-ocr-font.py (needs fontTools, MIT). The output is
the same on every run.
"""
import base64
import io
import pathlib
import textwrap

from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen

OUT = pathlib.Path(__file__).resolve().parent.parent / "ocr/font.js"
GLYPHS = [".notdef", "space"]

f = FontBuilder(1000, isTTF=True)
f.setupGlyphOrder(GLYPHS)
f.setupCharacterMap({32: "space"})
f.setupGlyf({name: TTGlyphPen(None).glyph() for name in GLYPHS})
f.setupHorizontalMetrics({name: (500, 0) for name in GLYPHS})
f.setupHorizontalHeader(ascent=800, descent=-200)
f.setupNameTable({"familyName": "Glyphless", "styleName": "Regular", "psName": "Glyphless"})
f.setupOS2(sTypoAscender=800, sTypoDescender=-200, usWinAscent=800, usWinDescent=200, fsType=0)
f.setupPost(keepGlyphNames=False)
# No timestamps.
f.font.recalcTimestamp = False
f.font["head"].created = f.font["head"].modified = 0

data = io.BytesIO()
f.save(data)
lines = textwrap.wrap(base64.b64encode(data.getvalue()).decode(), 100)
joined = " +\n".join(f'  "{line}"' for line in lines)
OUT.write_text(f"""// Written by scripts/gen-ocr-font.py; don't edit. The font of the text layer:
// no outlines, as the text is never drawn, only a .notdef and a space, each
// half an em wide.
const BASE64 =
{joined};

export const FONT = Uint8Array.from(atob(BASE64), (c) => c.charCodeAt(0));
""", encoding="ascii", newline="\n")
print(f"wrote {OUT} ({len(data.getvalue())} bytes of font)")
