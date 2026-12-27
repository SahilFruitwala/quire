#!/usr/bin/env python3
"""Generate crates/core/tests/data/tricky.ttf, a synthetic TrueType font that
is drawn right only when its instructions run (D303). No outlines from any
real font.

Its family name is "MingLiU", only because a font of that name is one of
those skrifa takes as needing its instructions. 1000 units per em:

- "part" (gid 1): a square, 100 to 300.
- "A" (gid 2): a composite of two "part"s at the same place; its instructions
  move the second 400 to the right.
- "B" (gid 3): a square whose instructions move its right side, then never end.
- "C" (gid 4): a round contour of off-curve points only, without instructions.
- "D" (gid 5): a square whose instructions move its top up 400.
- "E" (gid 6): as "D", after an instruction that finds the stack empty.

Needs fontTools (MIT, black box).
Re-run: python3 scripts/gen-tricky-font.py
"""
import pathlib
from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.ttLib import newTable
from fontTools.ttLib.tables.ttProgram import Program

OUT = pathlib.Path(__file__).resolve().parent.parent / "crates/core/tests/data/tricky.ttf"

# Opcodes (OpenType, "The TrueType instruction set").
SVTCA_Y, SVTCA_X, SLOOP, JMPR, POP, SHPIX = 0x00, 0x01, 0x17, 0x1C, 0x21, 0x38
FDEF, ENDF = 0x2C, 0x2D


def push(*values):
    """PUSHW for each value."""
    out = []
    for v in values:
        out += [0xB8, (v >> 8) & 255, v & 255]
    return out


def shift(axis, points, units):
    """Move `points` by `units` along `axis`. One pixel is one unit."""
    return [axis, *push(*points), *push(len(points)), SLOOP, *push(units * 64), SHPIX]


def program(code):
    p = Program()
    p.fromBytecode(bytes(code))
    return p


def square(code=()):
    pen = TTGlyphPen(None)
    pen.moveTo((100, 100))
    for point in [(100, 300), (300, 300), (300, 100)]:
        pen.lineTo(point)
    pen.closePath()
    glyph = pen.glyph()
    glyph.program = program(code)
    return glyph


def composite():
    pen = TTGlyphPen({"part": None})
    for _ in range(2):
        pen.addComponent("part", (1, 0, 0, 1, 0, 0))
    glyph = pen.glyph()
    glyph.program = program(shift(SVTCA_X, [4, 5, 6, 7], 400))
    return glyph


def circle():
    pen = TTGlyphPen(None)
    pen.qCurveTo((100, 100), (100, 700), (700, 700), (700, 100), None)
    pen.closePath()
    glyph = pen.glyph()
    glyph.program = program([])
    return glyph


def main():
    order = [".notdef", "part", "A", "B", "C", "D", "E"]
    empty = TTGlyphPen(None).glyph()
    glyphs = {
        ".notdef": empty,
        "part": square(),
        "A": composite(),
        # The jump goes back to the push of its offset, for ever.
        "B": square(shift(SVTCA_X, [2, 3], 400) + push(-3) + [JMPR]),
        "C": circle(),
        # Points 1 and 2 are the top.
        "D": square(shift(SVTCA_Y, [1, 2], 400)),
        "E": square([POP] + shift(SVTCA_Y, [1, 2], 400)),
    }
    fb = FontBuilder(1000, isTTF=True)
    fb.setupGlyphOrder(order)
    fb.setupCharacterMap({ord(n): n for n in "ABCDE"})
    fb.setupGlyf(glyphs)
    fb.setupHorizontalMetrics({n: (1000, 0 if n == ".notdef" else 100) for n in order})
    fb.setupHorizontalHeader(ascent=800, descent=-200)
    fb.setupNameTable({"familyName": "MingLiU", "styleName": "Regular"})
    fb.setupOS2()
    fb.setupPost(keepGlyphNames=False)
    fb.setupMaxp()
    maxp = fb.font["maxp"]
    maxp.maxZones = 2
    maxp.maxStorage = 4
    maxp.maxFunctionDefs = 1
    maxp.maxStackElements = 64
    maxp.maxSizeOfInstructions = 64
    # A font program, as the fonts that need this have: one empty function.
    fpgm = newTable("fpgm")
    fpgm.program = program([*push(0), FDEF, ENDF])
    fb.font["fpgm"] = fpgm
    fb.font["head"].created = fb.font["head"].modified = 0
    fb.font.recalcTimestamp = False
    fb.save(OUT)
    print(f"wrote {OUT.name} ({OUT.stat().st_size} bytes)")


main()
