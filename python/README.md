# Quire for Python

The [Quire](https://github.com/SahilFruitwala/quire) PDF engine for Python 3.9+. Merge, split, edit, fill, redact, compress, render, and extract text, tables, images and fonts. It calls the native library through `ctypes`, so there are no Python dependencies.

## Install

```sh
pip install quire-pdf-engine
```

`quire` and `quirepdf` on PyPI are unrelated projects. Don't install `quire` beside this package: both have a module of that name. There are wheels for Linux (glibc 2.28 or later) and macOS, each on x86-64 and arm64, and for Windows on x86-64.

New versions reach PyPI about once a week. Every release has its wheels on [GitHub](https://github.com/SahilFruitwala/quire/releases). To build one yourself:

```sh
git clone https://github.com/SahilFruitwala/quire && cd quire
scripts/build-wheel.sh            # needs Rust; writes dist/quire_pdf_engine-*.whl
pip install dist/quire_pdf_engine-*.whl
```

To work from a checkout without a wheel:

```sh
cargo build --release -p quire-ffi
export QUIRE_LIBRARY=$PWD/target/release/libquire.so   # .dylib on macOS
export PYTHONPATH=$PWD/python
```

## Use

Page numbers are **1-based**.

```python
import quire

with quire.open("in.pdf") as doc:          # a path or bytes
    print(doc.page_count, doc.warnings)

    doc.rotate([1], 90)
    doc.delete_pages([3])

    with open("out.pdf", "wb") as f:
        f.write(doc.save(compress_level=6))
```

### Merge and extract

```python
with quire.open("a.pdf") as a, quire.open("b.pdf") as b:
    with quire.merge([{"doc": a, "pages": "1-3"}, b], bookmarks=True) as merged:
        data = merged.save()
```

By default a merge keeps the tagging (structure tree) of tagged inputs. With
`drop_structure_tree=True` the output has none, which is faster on tagged
files:

```python
with quire.merge([a, b], drop_structure_tree=True) as merged:
    data = merged.save()
```

### Compress

```python
doc.save(compress_level=9, subset_fonts=True)             # lossless
doc.save(compress_level=6, image_quality=75, max_dpi=150) # lossy images
result = doc.save_to_target(1_000_000)                    # {"bytes", "fit", "step", "tries"}
```

### Render and extract text

```python
png = doc.render_png(1, dpi=150)
jpg = doc.render_jpeg(1, quality=80, width=300)
pnm = doc.render_pnm(1, dpi=150)          # PGM or PPM, uncompressed
pam = doc.render_pam(1, transparent=True) # PAM, uncompressed, with alpha
cbz = doc.render_cbz(dpi=150)             # every page, PNG
some = doc.render_cbz([1, 2], quality=80, dpi=150)  # chosen pages, JPEG
svg = doc.render_svg(1)                   # selectable_text=True: text can be selected and searched

text = doc.text(1)
hits = doc.search("total")                # [{"page": 2, "quads": [...]}]
doc.search(re.compile(r"total \d+"))      # a pattern (import re)
doc.search("cafe", ignore_accents=True)   # also finds "Café"
```

PNM and PAM are files that command-line image tools read directly. PNM has no transparency, and PAM keeps it. A CBZ (comic book archive) holds one PNG or JPEG a page and records each image's resolution, so its pages open at their original size. The default `scale` of 1 is 72 dpi, so give `dpi` for a readable archive.

Tables and Markdown ([what is found](https://github.com/SahilFruitwala/quire/blob/master/docs/GUIDE.md#tables-and-markdown)):

```python
for table in doc.tables(1):               # borderless=True: also tables with no lines
    print(table["rows"])                  # [["Name", "Qty"], ["Apple", "2"]]
md = doc.markdown(1)                      # GitHub Flavored Markdown
```

Images and fonts as files ([limits](https://github.com/SahilFruitwala/quire/blob/master/docs/GUIDE.md#extract-images-and-fonts)):

```python
for image in doc.images():                # or doc.images(1) for one page
    out = doc.extract_image(image)        # {"type", "ext", "width", "height", "data", "warnings"}
for font in doc.fonts():
    if font["format"] is not None:        # embedded
        out = doc.extract_font(font)      # {"name", "ext", "data"}
```

Text in fonts the PDF doesn't embed is drawn only if you register a substitute: `quire.register_font("sans", font_bytes)`.

Layers (optional content):

```python
doc.layers                                  # [{"id": 12, "name": "Dimensions", "visible": True, "locked": False}]
png = doc.render_png(1, layers={12: False}) # this render only
doc.set_default_layers({12: False})         # the default that save() writes
```

### Forms, metadata, outline

```python
doc.fill({"name": "Ada", "agree": True})
doc.flatten()

doc.metadata = {**doc.metadata, "title": "Report"}
doc.outline = [{"title": "Intro", "page": 1}, {"title": "Results", "page": 2}]
```

### Undo and redo

`doc.enable_undo()` starts recording edits; then `doc.undo()` and `doc.redo()` work, one editing call at a time. `with doc.edit():` makes several calls one step, and reverts them if the block raises. See [Undo and redo](https://github.com/SahilFruitwala/quire/blob/master/docs/GUIDE.md#undo-and-redo).

### Verify signatures

```python
from pathlib import Path

for r in quire.verify_signatures(Path("signed.pdf").read_bytes(),
                                 trusted_roots=Path("root.pem").read_bytes()):
    print(r["field"], r["integrity"]["status"], r["laterChanges"]["kind"], r["trust"]["status"])
```

The reports have the keys of the JavaScript API; times are aware `datetime`s and `signer["certificate"]` is bytes. `at=` (a `datetime` with a time zone, default now) is when certificates must be valid. There is no single "valid" answer: an intact signature is not a trusted one, Quire ships no root certificates, and revocation isn't checked. See [Verify signatures](https://github.com/SahilFruitwala/quire/blob/master/docs/GUIDE.md#verify-signatures) for the limits.

### Barcodes

```python
d = quire.Drawing().barcode("qrcode", "https://example.com", [72, 72, 172, 172])
doc.draw(1, d)
doc.barcodes(1)                      # [{"kind": "qrcode", "text": ..., "rect": [...]}]

quire.barcode("ean13", "400638133393")   # {"width", "height", "modules", ...}
quire.read_barcodes(gray, width, height) # gray pixels, one byte each
```

`rect` is `[x0, y0, x1, y1]` in points from the page's top left (pixels for `read_barcodes`). Kinds that can be made: `qrcode`, `datamatrix`, `aztec`, `pdf417`, `code128`, `code93`, `code39`, `codabar`, `itf`, `ean13`, `ean8`, `upca`, `upce`. Reading also finds `databar`, `databarexpanded`, `maxicode`, `microqrcode` and `rmqrcode`.

### Passwords

```python
doc = quire.open("locked.pdf", password="secret")
doc.save(encrypt={"userPassword": "new-secret", "permissions": {"copy": False}})
```

### Errors

Failures raise `quire.QuireError`, whose `code` matches the JavaScript API (`password`, `syntax`, `invalid-argument`, …).

Calls release the GIL, so separate documents can be processed in parallel threads.

## Licence

Quire Attribution License (see the repository [`LICENSE`](https://github.com/SahilFruitwala/quire/blob/master/LICENSE)).
