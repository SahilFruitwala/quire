#!/usr/bin/env python3
"""Generate the committed test corpus (tests/corpus/generated).

Base file is hand-written; qpdf (black box) produces the structural variants;
this script derives incremental-update and damaged variants from them.
Re-run after changing: python3 scripts/gen-corpus.py
`python3 scripts/gen-corpus.py transparency` writes only the transparency-*.pdf
fixtures (pure Python, deterministic; no qpdf); `ccitt` likewise writes only
ccitt-g4.pdf.
"""
import pathlib, re, subprocess, sys, zlib

OUT = pathlib.Path(__file__).resolve().parent.parent / "tests/corpus/generated"
OUT.mkdir(parents=True, exist_ok=True)

# --- Transparency fixtures (#121): knockout groups, /TR, group spaces ------
# One page each, a row of 100 x 100 pt panels, hand-written so the expected
# pixels follow from ISO 32000-2 §11.3.6 and §11.4.6 (crates/core/tests/render.rs
# checks them). Pure Python and deterministic.
def write_objects(path, objs):
    out = bytearray(b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n")
    offsets = {}
    for n in sorted(objs):
        offsets[n] = len(out)
        out += b"%d 0 obj\n" % n + objs[n] + b"\nendobj\n"
    xref = len(out)
    size = max(objs) + 1
    out += b"xref\n0 %d\n0000000000 65535 f \n" % size
    out += b"".join(b"%010d 00000 n \n" % offsets[n] for n in range(1, size))
    out += b"trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (size, xref)
    path.write_bytes(out)

def stream_obj(dict_body, data):
    data = data.encode()
    return (b"<< %s /Length %d >>\nstream\n" % (dict_body.encode(), len(data))) + data + b"\nendstream"

def write_transparency_page(path, panels, resources, content, objs, page_extra=""):
    """One page of `panels` 100 x 100 pt panels side by side; `objs` are the
    bodies of objects 5, 6, ... (bytes)."""
    all_objs = {
        1: b"<< /Type /Catalog /Pages 2 0 R >>",
        2: b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        3: ("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 %d 100] /Contents 4 0 R %s /Resources << %s >> >>"
            % (100 * panels, page_extra, resources)).encode(),
        4: stream_obj("", content),
    }
    for i, body in enumerate(objs):
        all_objs[5 + i] = body
    write_objects(path, all_objs)

def form(extra, content, resources=""):
    res = f"/Resources << {resources} >>" if resources else ""
    return stream_obj(f"/Type /XObject /Subtype /Form /BBox [0 0 100 100] {extra} {res}", content)

def write_transparency():
    # Knockout groups (§11.4.6.2). A green band, then seven groups of two
    # overlapping rectangles at opacity 0.5: red (x 10-60) and blue (x
    # 40.5-90.5, so column 40 is half covered). A is not a knockout group
    # (the control: red shows through the blue). B and C knock red out where
    # blue overlaps it, isolated and not; D and E use Multiply for the blue,
    # which sees the green backdrop only in the non-isolated D; F and G paint
    # the blue through a nested group (one element), at opacity 0.5 over
    # opaque content in F, and with half transparent content in G.
    two = "/H gs 1 0 0 rg 10 10 50 80 re f 0 0 1 rg 40.5 20 50 60 re f"
    multiply = "/H gs 1 0 0 rg 10 10 50 80 re f /HM gs 0 0 1 rg 40.5 20 50 60 re f"
    half = "/ExtGState << /H << /ca 0.5 >> /HM << /ca 0.5 /BM /Multiply >> >>"
    iso = "/Group << /S /Transparency /I true >>"
    ko = "/Group << /S /Transparency /K true >>"
    iso_ko = "/Group << /S /Transparency /I true /K true >>"
    objs = [
        form(iso, two, half),                       # 5  A isolated
        form(iso_ko, two, half),                    # 6  B isolated knockout
        form(ko, two, half),                        # 7  C non-isolated knockout
        form(ko, multiply, half),                   # 8  D non-isolated knockout, Multiply
        form(iso_ko, multiply, half),               # 9  E isolated knockout, Multiply
        form(iso_ko, "1 0 0 rg 10 10 50 80 re f /H gs /N Do",
             half + " /XObject << /N 12 0 R >>"),   # 10 F nested, opaque content
        form(iso_ko, "1 0 0 rg 10 10 50 80 re f /N Do",
             "/XObject << /N 13 0 R >>"),           # 11 G nested, half transparent content
        form(iso, "0 0 1 rg 40.5 20 50 60 re f"),   # 12 N, opaque
        form(iso, "/H gs 0 0 1 rg 40.5 20 50 60 re f", half),  # 13 N, half transparent
    ]
    page = "0.2 0.8 0.2 rg 0 30 700 40 re f\n" + "".join(
        f"q 1 0 0 1 {100 * i} 0 cm /{n} Do Q\n" for i, n in enumerate("ABCDEFG"))
    res = "/XObject << " + " ".join(f"/{n} {5 + i} 0 R" for i, n in enumerate("ABCDEFG")) + " >>"
    write_transparency_page(OUT / "transparency-knockout.pdf", 7, res, page, objs)

    # Soft mask transfer functions (§11.6.5.2 /TR): a luminosity mask whose
    # left half is 0.25 gray and right half 0.75, over red, through no /TR,
    # an inverting function, /Identity, and a calculator threshold.
    mask = form("/Group << /S /Transparency /CS /DeviceGray >>", "0.25 g 0 0 50 100 re f 0.75 g 50 0 50 100 re f")
    inv = "<< /FunctionType 2 /Domain [0 1] /C0 [1] /C1 [0] /N 1 >>"
    thr = stream_obj("/FunctionType 4 /Domain [0 1] /Range [0 1]", "{ 0.5 gt { 1 } { 0 } ifelse }")
    gs = lambda tr: f"<< /SMask << /S /Luminosity /G 5 0 R {tr} >> >>"
    res = ("/ExtGState << /S0 " + gs("") + " /S1 " + gs(f"/TR {inv}") + " /S2 " + gs("/TR /Identity")
           + " /S3 " + gs("/TR 6 0 R") + " >>")
    page = "".join(f"q 1 0 0 1 {100 * i} 0 cm /S{i} gs 1 0 0 rg 0 0 100 100 re f Q\n" for i in range(4))
    write_transparency_page(OUT / "transparency-smask-tr.pdf", 4, res, page, [mask, thr])

    # Group colour spaces (D188): a CMYK page group over a cyan band, and in
    # it a non-isolated and an isolated form group, each with a Multiply
    # magenta/yellow rectangle: only the non-isolated one blends with the cyan.
    m = "/M gs 0 1 1 0 k 10 10 80 80 re f"
    mres = "/ExtGState << /M << /BM /Multiply >> >>"
    objs = [form("/Group << /S /Transparency /CS /DeviceCMYK >>", m, mres),
            form("/Group << /S /Transparency /CS /DeviceCMYK /I true >>", m, mres)]
    page = "1 0 0 0 k 0 0 200 100 re f\nq /A Do Q\nq 1 0 0 1 100 0 cm /B Do Q\n"
    write_transparency_page(OUT / "transparency-cmyk-group.pdf", 2, "/XObject << /A 5 0 R /B 6 0 R >>", page, objs,
                            "/Group << /S /Transparency /CS /DeviceCMYK >>")

if sys.argv[1:] == ["transparency"]:
    write_transparency()
    sys.exit(0)

# --- CCITT Group 4 image (#300) ---------------------------------------------
# A 32 x 16 bilevel image, black right of a diagonal from x = 8 to 23, coded
# by hand from ITU-T T.6 (crates/core/tests/render.rs checks the pixels).
def write_ccitt():
    bits = "001" + "10011" + "00000010111"  # row 0, horizontal: 8 white, 24 black
    bits += ("011" + "1") * 15              # rows 1-15: VR1 (edge one right), V0
    bits += "000000000001" * 2              # EOFB
    bits += "0" * (-len(bits) % 8)
    data = int(bits, 2).to_bytes(len(bits) // 8, "big")
    content = "q 64 0 0 32 0 0 cm /Im0 Do Q"
    image = (b"<< /Type /XObject /Subtype /Image /Width 32 /Height 16 /ColorSpace /DeviceGray"
             b" /BitsPerComponent 1 /Filter /CCITTFaxDecode /DecodeParms << /K -1 /Columns 32 /Rows 16 >>"
             b" /Length %d >>\nstream\n" % len(data)) + data + b"\nendstream"
    write_objects(OUT / "ccitt-g4.pdf", {
        1: b"<< /Type /Catalog /Pages 2 0 R >>",
        2: b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        3: b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 64 32] /Contents 4 0 R /Resources << /XObject << /Im0 5 0 R >> >> >>",
        4: stream_obj("", content),
        5: image,
    })

if sys.argv[1:] == ["ccitt"]:
    write_ccitt()
    sys.exit(0)

def page(n):
    content = f"BT /F1 24 Tf 72 720 Td (Page {n}) Tj ET".encode()
    return content

def write_base(path, pages=3):
    objs = {}
    objs[1] = b"<< /Type /Catalog /Pages 2 0 R >>"
    kids = " ".join(f"{3 + 2 * i} 0 R" for i in range(pages))
    objs[2] = f"<< /Type /Pages /Kids [{kids}] /Count {pages} /MediaBox [0 0 612 792] >>".encode()
    font = 3 + 2 * pages
    for i in range(pages):
        p, c = 3 + 2 * i, 4 + 2 * i
        objs[p] = f"<< /Type /Page /Parent 2 0 R /Contents {c} 0 R /Resources << /Font << /F1 {font} 0 R >> >> >>".encode()
        body = page(i + 1)
        objs[c] = b"<< /Length %d >>\nstream\n" % len(body) + body + b"\nendstream"
    objs[font] = b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"
    out = bytearray(b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n")
    offsets = {}
    for n in sorted(objs):
        offsets[n] = len(out)
        out += b"%d 0 obj\n" % n + objs[n] + b"\nendobj\n"
    xref = len(out)
    size = max(objs) + 1
    out += b"xref\n0 %d\n0000000000 65535 f \n" % size
    for n in range(1, size):
        out += b"%010d 00000 n \n" % offsets[n]
    out += b"trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (size, xref)
    path.write_bytes(out)

def qpdf(*args, deterministic=True):
    flags = ["--deterministic-id"] if deterministic else []  # not allowed with --encrypt
    subprocess.run(["qpdf", *flags, *map(str, args)], check=True)

base = OUT / "classic.pdf"
write_base(base)
qpdf("--object-streams=generate", base, OUT / "objstm.pdf")
qpdf("--linearize", base, OUT / "linearized.pdf")
qpdf("--encrypt", "user", "owner", "128", "--use-aes=y", "--", base, OUT / "encrypted-aes128.pdf", deterministic=False)
qpdf("--encrypt", "", "owner", "256", "--", base, OUT / "encrypted-aes256.pdf", deterministic=False)
# More security handler variants (passwords: user "user", owner "owner").
qpdf("--allow-weak-crypto", "--encrypt", "user", "owner", "40", "--", base, OUT / "encrypted-rc4-40.pdf", deterministic=False)
qpdf("--allow-weak-crypto", "--encrypt", "user", "owner", "128", "--use-aes=n", "--", base, OUT / "encrypted-rc4-128.pdf", deterministic=False)
qpdf("--encrypt", "user", "owner", "256", "--force-R5", "--", base, OUT / "encrypted-aes256-r5.pdf", deterministic=False)
qpdf("--encrypt", "user", "owner", "256", "--", OUT / "objstm.pdf", OUT / "encrypted-aes256-objstm.pdf", deterministic=False)
qpdf("--encrypt", "user", "owner", "128", "--use-aes=y", "--cleartext-metadata", "--", base, OUT / "encrypted-aes128-cleartext-meta.pdf", deterministic=False)
# SASLprep (#57): passwords already in NFKC form; tests open them with unnormalized equivalents.
qpdf("--encrypt", "caf\u00e9 \u65e5\u672c", "ABC file", "256", "--", base, OUT / "encrypted-aes256-unicode.pdf", deterministic=False)

# Incremental update: append a new version of object 1 and a new object, plus a section with /Prev.
data = base.read_bytes()
prev = int(re.findall(rb"startxref\s+(\d+)", data)[-1])
size = int(re.search(rb"/Size (\d+)", data).group(1))
upd = bytearray(data)
o1 = len(upd)
upd += b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R /PageMode /UseNone >>\nendobj\n"
on = len(upd)
upd += b"%d 0 obj\n(added in update)\nendobj\n" % size
x = len(upd)
upd += b"xref\n0 2\n0000000000 65535 f \n%010d 00000 n \n%d 1\n%010d 00000 n \n" % (o1, size, on)
upd += b"trailer\n<< /Size %d /Root 1 0 R /Prev %d >>\nstartxref\n%d\n%%%%EOF\n" % (size + 1, prev, x)
(OUT / "incremental.pdf").write_bytes(upd)

# Damaged variants.
(OUT / "bad-startxref.pdf").write_bytes(re.sub(rb"startxref\s+\d+", b"startxref\n999999", data))
(OUT / "no-xref.pdf").write_bytes(data[: data.rindex(b"xref\n0 ")] + b"%%EOF\n")
cut = data.rindex(b"trailer")
(OUT / "truncated-xref.pdf").write_bytes(data[: cut - 40])
objstm = (OUT / "objstm.pdf").read_bytes()
(OUT / "objstm-bad-startxref.pdf").write_bytes(re.sub(rb"startxref\s+\d+", b"startxref\n12", objstm))
(OUT / "junk-before-header.pdf").write_bytes(b"GARBAGE" * 10 + b"\n" + data)
# #58: an encrypted file whose objects live in (encrypted) object streams,
# with a broken startxref: the rebuild scan must index the object streams
# after decryption. Derived from the committed encrypted fixture, so it
# stays deterministic.
enc_objstm = (OUT / "encrypted-aes256-objstm.pdf").read_bytes()
(OUT / "encrypted-aes256-objstm-bad-startxref.pdf").write_bytes(
    re.sub(rb"startxref\s+\d+", b"startxref\n12", enc_objstm))
# #58: an incremental update whose trailer is damaged so /Size is not a
# number and /Prev is lost: the update section alone has no page tree.
inc = (OUT / "incremental.pdf").read_bytes()
last = inc.rindex(b"trailer")
fixed = re.sub(rb"<< /Size \d+ /Root 1 0 R /Prev (\d+) >>",
               rb"<< /Root 1 0 R /Size 9\"?A]Z.gP/{ $'XU{vn/d /Prev \1 >>", inc[last:])
(OUT / "damaged-update-trailer.pdf").write_bytes(inc[:last] + fixed)
print("generated:", ", ".join(sorted(p.name for p in OUT.glob("*.pdf"))))

# A page with a photo-like 300x200 RGB image (Flate) drawn 1.5 x 1 inch
# (200 dpi): input for lossy image recompression (D23).
def write_image_pdf(path):
    import math
    w, h = 300, 200
    px = bytearray()
    for y in range(h):
        for x in range(w):
            for c in range(3):
                v = 128 + 60 * math.sin(x * 0.05 + c) + 40 * math.cos(y * 0.07 + c) + ((x * 31 + y * 17 + c * 7) % 13) - 6
                px.append(max(0, min(255, int(v))))
    img = zlib.compress(bytes(px), 6)
    content = b"q 108 0 0 72 72 600 cm /Im0 Do Q\nBT /F1 12 Tf 72 560 Td (Image page) Tj ET"
    objs = {
        1: b"<< /Type /Catalog /Pages 2 0 R >>",
        2: b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] >>",
        3: b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /XObject << /Im0 5 0 R >> /Font << /F1 6 0 R >> >> >>",
        4: b"<< /Length %d >>\nstream\n" % len(content) + content + b"\nendstream",
        5: b"<< /Type /XObject /Subtype /Image /Width %d /Height %d /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode /Length %d >>\nstream\n" % (w, h, len(img)) + img + b"\nendstream",
        6: b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
    }
    out = bytearray(b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n")
    offsets = {}
    for n in sorted(objs):
        offsets[n] = len(out)
        out += b"%d 0 obj\n" % n + objs[n] + b"\nendobj\n"
    xref = len(out)
    out += b"xref\n0 7\n0000000000 65535 f \n" + b"".join(b"%010d 00000 n \n" % offsets[n] for n in range(1, 7))
    out += b"trailer\n<< /Size 7 /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % xref
    path.write_bytes(out)

write_image_pdf(OUT / "image.pdf")
write_transparency()
write_ccitt()
