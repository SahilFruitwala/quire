#!/usr/bin/env python3
"""Generate the font-subsetting test files (D41) in tests/corpus/generated.

The embedded font is DejaVu Sans (Bitstream Vera licence; free to
redistribute when embedded), cut down with fontTools (MIT, black box) to
Basic Latin + Latin-1 so the files stay small while still holding far more
glyphs than they draw. Needs fontTools and /usr/share/fonts/truetype/dejavu.
Re-run: python3 scripts/gen-font-corpus.py
"""
import io, pathlib, zlib
from fontTools.ttLib import TTFont
from fontTools import subset

OUT = pathlib.Path(__file__).resolve().parent.parent / "tests/corpus/generated"
SRC = "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"

def font_program():
    # Keep the source's timestamps so reruns give identical files.
    f = TTFont(SRC, recalcTimestamp=False)
    opts = subset.Options()
    opts.layout_features = ["*"]       # keep GSUB/GPOS/kern: Quire drops them
    opts.glyph_names = True             # post format 2
    opts.notdef_outline = True
    opts.recalc_bounds = True
    opts.name_IDs = ["*"]
    opts.drop_tables = []
    s = subset.Subsetter(opts)
    s.populate(unicodes=list(range(0x20, 0x7F)) + list(range(0xA0, 0x100)))
    s.subset(f)
    buf = io.BytesIO()
    f.save(buf)
    return buf.getvalue(), f

PROG, FONT = font_program()
CMAP = FONT.getBestCmap()
ORDER = FONT.getGlyphOrder()
HMTX = FONT["hmtx"]
UPM = FONT["head"].unitsPerEm

def width(ch):
    return round(HMTX[CMAP[ord(ch)]][0] * 1000 / UPM)

def stream(body, extra=b""):
    data = zlib.compress(body)
    return b"<< /Length %d /Filter /FlateDecode %s>>\nstream\n" % (len(data), extra) + data + b"\nendstream"

def write(path, objs, root=1):
    out = bytearray(b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n")
    offsets = {}
    for n in sorted(objs):
        offsets[n] = len(out)
        out += b"%d 0 obj\n" % n + objs[n] + b"\nendobj\n"
    xref = len(out)
    size = max(objs) + 1
    out += b"xref\n0 %d\n0000000000 65535 f \n" % size
    for n in range(1, size):
        out += b"%010d 00000 n \n" % offsets.get(n, 0) if n in offsets else b"0000000000 00000 f \n"
    out += b"trailer\n<< /Size %d /Root %d 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (size, root, xref)
    path.write_bytes(out)
    print(f"wrote {path.name} ({len(out)} bytes)")

def descriptor(name):
    return (b"<< /Type /FontDescriptor /FontName /%s /Flags 32 /FontBBox [-1021 -463 1793 1232] "
            b"/ItalicAngle 0 /Ascent 928 /Descent -236 /CapHeight 729 /StemV 80 /FontFile2 9 0 R >>" % name)

def pages_doc(contents, font_obj, extra_catalog=b"", extra_objs=None, annots=None):
    """1 catalog, 2 pages, 3.. page/content pairs, 8 font, 9 program, 10 descriptor."""
    objs = {}
    n = len(contents)
    kids = []
    page_ids = []
    nxt = 20
    for i, body in enumerate(contents):
        p, c = nxt, nxt + 1
        nxt += 2
        kids.append(b"%d 0 R" % p)
        page_ids.append(p)
        a = b" /Annots [%s]" % annots[i] if annots and annots[i] else b""
        objs[p] = (b"<< /Type /Page /Parent 2 0 R /Contents %d 0 R /Resources << /Font << /F1 8 0 R >> >>%s >>" % (c, a))
        objs[c] = stream(body)
    objs[1] = b"<< /Type /Catalog /Pages 2 0 R %s>>" % extra_catalog
    objs[2] = b"<< /Type /Pages /Kids [%s] /Count %d /MediaBox [0 0 612 792] >>" % (b" ".join(kids), n)
    objs[8] = font_obj
    objs[9] = stream(PROG, b"/Length1 %d " % len(PROG))
    objs[10] = descriptor(b"DejaVuSans")
    objs.update(extra_objs or {})
    return objs

def lit(s):
    return s.encode("cp1252").replace(b"\\", b"\\\\").replace(b"(", b"\\(").replace(b")", b"\\)")

def simple_font(enc=b"/WinAnsiEncoding"):
    widths = b" ".join(b"%d" % (width(chr(c)) if ord(chr(c)) in CMAP else 0) for c in range(32, 256))
    return (b"<< /Type /Font /Subtype /TrueType /BaseFont /DejaVuSans /FirstChar 32 /LastChar 255 "
            b"/Widths [%s] /Encoding %s /FontDescriptor 10 0 R >>" % (widths, enc))

# 1. Simple TrueType, WinAnsi, two pages with different text (one composite: é).
texts = ["Hello World café", "Quire subsets fonts"]
write(OUT / "fonts-truetype-simple.pdf", pages_doc(
    [b"BT /F1 28 Tf 72 700 Td (" + lit(t) + b") Tj ET" for t in texts], simple_font()))

# 2. Type0 / CIDFontType2, Identity-H, CIDToGIDMap Identity, codes = glyph IDs.
def gids(s):
    return "".join(f"{ORDER.index(CMAP[ord(ch)]):04X}" for ch in s).encode()
w_arr = b" ".join(b"%d [%d]" % (ORDER.index(CMAP[ord(ch)]), width(ch)) for ch in sorted(set("Identity H été Pages two")))
tounicode = stream(b"/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapName /Q def "
                   b"1 begincodespacerange <0000> <FFFF> endcodespacerange endcmap CMapName currentdict /CMap defineresource pop end end")
objs = pages_doc([b"BT /F1 28 Tf 72 700 Td <" + gids("Identity H été") + b"> Tj ET",
                  b"BT /F1 28 Tf 72 700 Td [<" + gids("Pages") + b"> -200 <" + gids("two") + b">] TJ ET"],
                 b"<< /Type /Font /Subtype /Type0 /BaseFont /DejaVuSans /Encoding /Identity-H "
                 b"/DescendantFonts [11 0 R] /ToUnicode 12 0 R >>",
                 extra_objs={11: b"<< /Type /Font /Subtype /CIDFontType2 /BaseFont /DejaVuSans "
                                 b"/CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> "
                                 b"/FontDescriptor 10 0 R /CIDToGIDMap /Identity /DW 600 /W [%s] >>" % w_arr,
                             12: tounicode})
write(OUT / "fonts-truetype-type0.pdf", objs)

# 3. The same font in the AcroForm /DR: must be left alone.
write(OUT / "fonts-truetype-acroform.pdf", pages_doc(
    [b"BT /F1 28 Tf 72 700 Td (Form) Tj ET"], simple_font(),
    extra_catalog=b"/AcroForm << /Fields [30 0 R] /DR << /Font << /F1 8 0 R >> >> /DA (/F1 12 Tf 0 g) >> ",
    extra_objs={30: b"<< /FT /Tx /T (name) /Type /Annot /Subtype /Widget /Rect [72 600 300 630] /P 20 0 R /DA (/F1 12 Tf 0 g) >>"},
    annots=[b"30 0 R"]))

# 4. /Differences names (resolved through post names and the glyph list).
diff_enc = b"<< /Type /Encoding /BaseEncoding /WinAnsiEncoding /Differences [65 /eacute /Aring /ae] >>"
write(OUT / "fonts-truetype-differences.pdf", pages_doc(
    [b"BT /F1 28 Tf 72 700 Td (ABC xyz) Tj ET"], simple_font(diff_enc)))

# 5. One program shared by a simple font and a Type 0 font whose CIDFont is
#    inline (as some generators write): glyphs of both must survive.
objs = pages_doc([b"BT /F1 28 Tf 72 700 Td (Hello) Tj /F2 28 Tf 72 650 Td <" + gids("xyz") + b"> Tj ET"],
                 simple_font())
page = [k for k, v in objs.items() if v.startswith(b"<< /Type /Page ")][0]
objs[page] = objs[page].replace(b"/Font << /F1 8 0 R >>", b"/Font << /F1 8 0 R /F2 13 0 R >>")
objs[13] = (b"<< /Type /Font /Subtype /Type0 /BaseFont /DejaVuSans /Encoding /Identity-H /DescendantFonts "
            b"[<< /Type /Font /Subtype /CIDFontType2 /BaseFont /DejaVuSans "
            b"/CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> "
            b"/FontDescriptor 10 0 R /DW 600 >>] >>")
write(OUT / "fonts-truetype-shared-inline.pdf", objs)
