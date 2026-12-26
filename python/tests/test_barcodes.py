"""Barcodes: making, drawing and reading them."""

from __future__ import annotations

import pytest
import quire

QR = [72, 72, 222, 222]
BARS = [72, 300, 372, 360]


def page_with_barcodes() -> quire.Document:
    doc = quire.Document.create()
    doc.insert_blank_page(1, 612, 792)
    with quire.Drawing() as d:
        assert d.barcode("qrcode", 'quire "qr" é', QR) is d
        d.barcode("code128", "Quire-128", BARS)
        doc.draw(1, d)
    return doc


def pixels(code: dict, scale: int = 4) -> tuple[bytes, int, int]:
    """``quire.barcode``'s modules as a gray image."""
    w, h = code["width"], code["height"]
    rows = [code["modules"][y * w : (y + 1) * w] for y in range(h)]
    lines = [bytes(0 if m == "1" else 255 for m in row for _ in range(scale)) for row in rows]
    return b"".join(line * scale for line in lines), w * scale, h * scale


def invalid(match: str, call, *args, **kwargs):
    with pytest.raises(quire.QuireError, match=match) as e:
        call(*args, **kwargs)
    assert e.value.code == "invalid-argument"


def test_drawn_barcodes_are_read_back():
    with page_with_barcodes() as doc:
        found = doc.barcodes(1)
        assert [(b["kind"], b["text"]) for b in found] == [("qrcode", 'quire "qr" é'), ("code128", "Quire-128")]
        x0, y0, x1, y1 = found[0]["rect"]
        assert QR[0] - 2 <= x0 < x1 <= QR[2] + 2
        assert QR[1] - 2 <= y0 < y1 <= QR[3] + 2
        assert [b["kind"] for b in doc.barcodes(1, kinds=["code128"])] == ["code128"]
        assert [b["kind"] for b in doc.barcodes(1, kinds=("qrcode",), dpi=150.0)] == ["qrcode"]
        assert doc.barcodes(1, kinds=[]) == found
        assert doc.barcodes(1, max=1) == found[:1]
        assert doc.barcodes(1, max=0) == []


def test_modules_are_read_back_from_pixels():
    code = quire.barcode("qrcode", "pixels")
    assert (code["kind"], code["text"], code["width"], code["height"]) == ("qrcode", "pixels", 29, 29)
    assert len(code["modules"]) == 29 * 29 and set(code["modules"]) == {"0", "1"}
    gray, w, h = pixels(code)
    found = quire.read_barcodes(gray, w, h)
    assert [(b["kind"], b["text"]) for b in found] == [("qrcode", "pixels")]
    x0, y0, x1, y1 = found[0]["rect"]
    assert 12 <= x0 < x1 <= w - 12 and 12 <= y0 < y1 <= h - 12
    assert quire.read_barcodes(bytearray(gray), w, h) == found
    assert quire.read_barcodes(memoryview(gray), w, h) == found
    assert quire.read_barcodes(gray, w, h, kinds=["code128"]) == []
    assert quire.read_barcodes(gray, w, h, max=0) == []
    assert quire.read_barcodes(b"", 0, 0) == []


def test_options():
    plain = quire.barcode("qrcode", "quire")
    assert quire.barcode("qrcode", "quire", correction="medium", quiet_zone=4) == plain
    assert quire.barcode("qrcode", "quire", quiet_zone=0)["width"] == plain["width"] - 8
    long = "the quick brown fox jumps over the lazy dog"
    widths = [quire.barcode("qrcode", long, correction=c)["width"] for c in ("low", "medium", "quartile", "high")]
    assert widths == sorted(widths) and widths[0] < widths[-1]
    ean = quire.barcode("ean13", "400638133393")
    assert ean["text"] == "4006381333931" and ean["height"] == 1


@pytest.mark.parametrize(
    "args, kwargs, match",
    [
        (("nope", "x"), {}, "unknown barcode kind"),
        (("qrcode", ""), {}, "empty"),
        (("ean13", "12"), {}, "ean13 takes"),
        (("code128", "x"), {"correction": "low"}, "error correction"),
        (("qrcode", "x"), {"correction": "L"}, "correction"),
        (("qrcode", "x"), {"quiet_zone": -1}, "quiet_zone"),
        (("qrcode", "x"), {"quiet_zone": 101}, "quiet_zone"),
        (("qrcode", "x"), {"quiet_zone": 2**32}, "quiet_zone"),
        (("qrcode", "x"), {"quiet_zone": 1.5}, "quiet_zone"),
        ((b"qrcode", "x"), {}, "kind"),
        (("qrcode", None), {}, "text"),
        (("qrcode", "a\0b"), {}, "text"),
        (("qr\0code", "x"), {}, "kind"),
    ],
)
def test_making_errors(args, kwargs, match):
    invalid(match, quire.barcode, *args, **kwargs)
    with quire.Drawing() as d:
        invalid(match, d.barcode, *args, QR, **kwargs)


def test_drawing_errors():
    with quire.Drawing() as d:
        for rect in ([0, 0, 0, 10], [0, 0, 10], [0, 0, float("nan"), 10], "rect", None):
            invalid("rect", d.barcode, "qrcode", "x", rect)
        with pytest.raises(quire.QuireError) as e:
            d.barcode("maxicode", "x", QR)
        assert e.value.code == "unsupported"
    with pytest.raises(ValueError, match="closed"):
        d.barcode("qrcode", "x", QR)


@pytest.mark.parametrize(
    "kwargs, match",
    [
        ({"kinds": ["nope"]}, "unknown barcode kind"),
        ({"kinds": "qrcode"}, "kinds"),
        ({"kinds": [None]}, "kinds"),
        ({"kinds": [1]}, "kinds"),
        ({"kinds": ["qrcode\0"]}, "kinds"),
        ({"max": -1}, "max"),
        ({"max": 1.5}, "max"),
    ],
)
def test_reading_errors(kwargs, match):
    invalid(match, quire.read_barcodes, bytes(16), 4, 4, **kwargs)
    with page_with_barcodes() as doc:
        invalid(match, doc.barcodes, 1, **kwargs)


def test_page_and_image_errors():
    with page_with_barcodes() as doc:
        for dpi in (35, 601, float("nan"), "200"):
            invalid("dpi", doc.barcodes, 1, dpi=dpi)
        for page in (0, -1):
            invalid("page", doc.barcodes, page)
        with pytest.raises(quire.QuireError):
            doc.barcodes(2)
    with pytest.raises(ValueError, match="closed"):
        doc.barcodes(1)

    # A buffer of the wrong length never reaches the library.
    for data, w, h in ((bytes(15), 4, 4), (bytes(17), 4, 4), (b"", 4, 4), (bytes(4), 2**32 - 1, 2**32 - 1)):
        invalid("width \\* height", quire.read_barcodes, data, w, h)
    invalid("width", quire.read_barcodes, b"", -1, 0)
    invalid("height", quire.read_barcodes, b"", 0, 2**32)
    invalid("gray", quire.read_barcodes, "pixels", 6, 1)


def test_a_read_chooses_layers_for_itself_alone():
    code = quire.barcode("qrcode", "layered")
    n = code["width"]
    rects = "".join(
        f"{i % n} {n - 1 - i // n} 1 1 re " for i, m in enumerate(code["modules"]) if m == "1"
    )
    # The code is in layer 5, which is off by default.
    content = f"/OC /A BDC 5 0 0 5 20 20 cm {rects}f EMC"
    bodies = [
        "<</Type /Catalog /Pages 2 0 R /OCProperties <</OCGs [5 0 R] /D <</OFF [5 0 R]>>>>>>",
        "<</Type /Pages /Kids [3 0 R] /Count 1>>",
        "<</Type /Page /Parent 2 0 R /MediaBox [0 0 250 250] /Contents 4 0 R"
        " /Resources <</Properties <</A 5 0 R>>>>>>",
        f"<</Length {len(content)}>>\nstream\n{content}\nendstream",
        "<</Type /OCG /Name (Code)>>",
    ]
    out, offsets = "%PDF-1.7\n", []
    for i, body in enumerate(bodies, 1):
        offsets.append(len(out))
        out += f"{i} 0 obj\n{body}\nendobj\n"
    xref = len(out)
    out += "xref\n0 6\n0000000000 65535 f \n" + "".join(f"{o:010} 00000 n \n" for o in offsets)
    out += f"trailer\n<</Size 6 /Root 1 0 R>>\nstartxref\n{xref}\n%%EOF\n"
    with quire.open(out.encode("ascii")) as doc:
        assert doc.barcodes(1) == []
        assert [b["text"] for b in doc.barcodes(1, layers={5: True})] == ["layered"]
        assert doc.barcodes(1) == []
