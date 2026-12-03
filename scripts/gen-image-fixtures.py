#!/usr/bin/env python3
"""Image and archive fixtures for the format readers (#143, D145).

Writes small files to crates/core/tests/data/images/ with Pillow and
ImageMagick as black-box encoders, and next to each the pixels Pillow decodes
from it (`<name>.expect`, 8-bit RGBA, or CMYK for CMYK files; pages one after
another). `manifest.txt` lists: file, expect file, channels, tolerance, pages.

Run again only to change the fixtures:  python3 scripts/gen-image-fixtures.py
Needs Pillow (with WebP and libtiff) and ImageMagick's `convert`.
"""
import io, os, random, subprocess, tarfile, zipfile
from PIL import Image

OUT = os.path.join(os.path.dirname(__file__), "..", "crates/core/tests/data/images")
os.makedirs(OUT, exist_ok=True)
rng = random.Random(143)
W, H = 37, 23
manifest = []


def base(mode="RGB", w=W, h=H):
    im = Image.new("RGBA", (w, h))
    px = im.load()
    for y in range(h):
        for x in range(w):
            px[x, y] = (x * 255 // (w - 1), y * 255 // (h - 1), (x * y) % 256,
                        255 if (x + y) % 5 else (x * 7) % 256)
    for _ in range(40):
        px[rng.randrange(w), rng.randrange(h)] = tuple(rng.randrange(256) for _ in range(3)) + (255,)
    return im if mode == "RGBA" else im.convert(mode)


def expect(path):
    im = Image.open(path)
    pages = []
    for i in range(getattr(im, "n_frames", 1) if path.endswith((".tif", ".tiff")) else 1):
        im.seek(i)
        if im.mode.startswith("I;16"):
            # Pillow clips 16-bit samples when converting; the readers keep
            # the high byte.
            hi = bytes(v >> 8 for v in im.get_flattened_data())
            pages.append(b"".join(bytes((v, v, v, 255)) for v in hi))
            continue
        pages.append(im.convert("CMYK" if im.mode == "CMYK" else "RGBA").tobytes())
    return im.mode == "CMYK", pages


def add(name, tol=0, cmyk=None, pages=None):
    path = os.path.join(OUT, name)
    is_cmyk, data = expect(path)
    with open(path + ".expect", "wb") as f:
        f.write(b"".join(data))
    manifest.append(f"{name} {name}.expect {'cmyk' if is_cmyk else 'rgba'} {tol} {len(data)}")


def save(name, im, tol=0, **kw):
    im.save(os.path.join(OUT, name), **kw)
    add(name, tol)


def magick(name, src, *args, tol=0):
    tmp = os.path.join(OUT, "_src.png")
    src.save(tmp)
    subprocess.run(["convert", tmp, *args, os.path.join(OUT, name)], check=True)
    os.remove(tmp)
    add(name, tol)


rgb, rgba = base(), base("RGBA")
gray = rgb.convert("L")
pal = rgb.quantize(16)
bw = gray.point(lambda v: 255 if v > 120 else 0).convert("1")

# BMP
save("rgb24.bmp", rgb)
save("rgba32.bmp", rgba)
save("pal8.bmp", rgb.quantize(200))
save("bw1.bmp", bw)
magick("pal4.bmp", pal, "-type", "Palette", "-colors", "16", "-define", "bmp:format=bmp3")
magick("rle8.bmp", rgb.quantize(60), "-compress", "RLE", "-type", "Palette")
# Top-down: rgb24.bmp with its rows reversed and a negative height.
d = bytearray(open(os.path.join(OUT, "rgb24.bmp"), "rb").read())
off, stride = int.from_bytes(d[10:14], "little"), (W * 3 + 3) // 4 * 4
rows = [d[off + i * stride:off + (i + 1) * stride] for i in range(H)]
d[off:off + stride * H] = b"".join(reversed(rows))
d[22:26] = (-H).to_bytes(4, "little", signed=True)
open(os.path.join(OUT, "topdown.bmp"), "wb").write(d)
add("topdown.bmp")
# GIF
save("pal.gif", rgb.quantize(64))
t = rgb.quantize(32)
save("trans-interlaced.gif", t, transparency=3, interlace=True)
frames = [rgb.quantize(64), rgb.rotate(180).quantize(64)]
frames[0].save(os.path.join(OUT, "anim.gif"), save_all=True, append_images=frames[1:], duration=100)
add("anim.gif")
# TIFF
save("rgb-none.tif", rgb)
save("rgb-lzw.tif", rgb, compression="tiff_lzw")
save("rgb-deflate-pred.tif", rgb, compression="tiff_adobe_deflate", predictor=2)
save("gray-packbits.tif", gray, compression="packbits")
save("rgba-lzw.tif", rgba, compression="tiff_lzw")
save("pal.tif", pal)
save("bw-g4.tif", bw, compression="group4")
save("bw-g3.tif", bw, compression="group3")
save("bw-none.tif", bw)
save("cmyk.tif", rgb.convert("CMYK"), compression="tiff_lzw")
save("gray16.tif", gray.convert("I").point(lambda v: v * 257 + 3).convert("I;16"))
save("jpeg.tif", rgb, tol=12, compression="jpeg")
save("bw-g4-strips.tif", bw, compression="group4", tiffinfo={278: 4})
magick("jpeg-strips.tif", rgb, "-compress", "JPEG", "-define", "tiff:rows-per-strip=8", tol=12)
magick("tiled.tif", rgb, "-define", "tiff:tile-geometry=16x16", "-compress", "zip")
magick("planar.tif", rgb, "-interlace", "plane", "-compress", "lzw")
magick("gray-lsb.tif", gray, "-define", "tiff:fill-order=lsb", "-compress", "none")
pages = [rgb, gray.convert("RGB"), pal.convert("RGB")]
pages[0].save(os.path.join(OUT, "multi.tif"), save_all=True, append_images=pages[1:], compression="tiff_lzw")
add("multi.tif")
# WebP
save("lossless.webp", rgba, lossless=True)
save("lossy.webp", rgb, tol=40, quality=95)
frames = [rgba, rgba.rotate(180)]
frames[0].save(os.path.join(OUT, "anim.webp"), save_all=True, append_images=frames[1:], lossless=True)
add("anim.webp")

# Archives: pages out of order, a non-image member, a resource fork, a
# directory, deflated and stored members.
def png(im):
    b = io.BytesIO()
    im.save(b, "PNG")
    return b.getvalue()

members = [("vol/p10.png", png(rgb.rotate(180)), zipfile.ZIP_DEFLATED),
           ("vol/p2.gif", open(os.path.join(OUT, "pal.gif"), "rb").read(), zipfile.ZIP_STORED),
           ("vol/P1.jpg", None, zipfile.ZIP_STORED),
           ("ComicInfo.xml", b"<ComicInfo/>", zipfile.ZIP_DEFLATED),
           ("__MACOSX/vol/._p2.gif", b"\0\5\26\7junk", zipfile.ZIP_DEFLATED),
           ("vol/broken.png", b"\x89PNG\r\n\x1a\nnot really", zipfile.ZIP_DEFLATED)]
b = io.BytesIO()
rgb.save(b, "JPEG", quality=90)
members[2] = (members[2][0], b.getvalue(), members[2][2])
with zipfile.ZipFile(os.path.join(OUT, "comic.cbz"), "w") as z:
    z.writestr(zipfile.ZipInfo("vol/"), b"")
    for name, data, method in members:
        z.writestr(name, data, compress_type=method)
with tarfile.open(os.path.join(OUT, "comic.cbt"), "w", format=tarfile.GNU_FORMAT) as t:
    for name, data, _ in members:
        info = tarfile.TarInfo(name)
        info.size = len(data)
        t.addfile(info, io.BytesIO(data))
    long = "vol/" + "x" * 120 + "/p20.png"
    info = tarfile.TarInfo(long)
    d = png(gray.convert("RGB"))
    info.size = len(d)
    t.addfile(info, io.BytesIO(d))

# A PDF whose LZW image stream passes 511 table entries (D145 found the
# decoder widening codes one step late).
subprocess.run(["convert", os.path.join(OUT, "rgb-none.tif"), "-compress", "LZW",
                os.path.join(OUT, "lzw.pdf")], check=True)

with open(os.path.join(OUT, "manifest.txt"), "w") as f:
    f.write("\n".join(manifest) + "\n")
print(f"{len(manifest)} images, 2 archives in {os.path.relpath(OUT)}")
