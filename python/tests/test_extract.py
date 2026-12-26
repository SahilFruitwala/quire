"""Listing and extracting images and fonts (D296)."""

from __future__ import annotations

from pathlib import Path

import pytest
import quire

FIXTURES = Path(__file__).resolve().parents[2] / "tests" / "corpus" / "generated"


def name(n: str) -> quire.PdfName:
    return quire.PdfName(n)


def document(resources) -> quire.Document:
    """One blank page whose resources ``resources(doc)`` gives."""
    doc = quire.Document.create()
    doc.insert_blank_page(1, 100, 100)
    page = doc.page_ref(1)
    doc.set_object(page, {**doc.object(page), "Resources": resources(doc)})
    return doc


def image(doc, width, height, data, **extra) -> quire.PdfRef:
    d = {
        "Type": name("XObject"),
        "Subtype": name("Image"),
        "Width": width,
        "Height": height,
        "BitsPerComponent": 8,
        "ColorSpace": name("DeviceGray"),
        **extra,
    }
    return doc.set_stream(None, d, data, encode="Filter" not in d)


def test_images_are_listed_and_extracted():
    refs = []

    def resources(doc):
        mask = image(doc, 2, 1, bytes([0, 255]))
        plain = image(doc, 2, 1, bytes([10, 20]), SMask=mask)
        jpeg = doc.render_jpeg(1, width=16, height=16)
        stored = image(doc, 16, 16, jpeg, ColorSpace=name("DeviceRGB"), Filter=name("DCTDecode"))
        refs.extend([mask, plain, jpeg, stored])
        return {"XObject": {"A": plain, "B": stored}}

    with document(resources) as doc:
        mask, plain, jpeg, stored = refs
        entries = doc.images()
        assert entries[0] == {
            "ref": plain,
            "width": 2,
            "height": 1,
            "bitsPerComponent": 8,
            "colorSpace": "DeviceGray",
            "filter": None,
            "stencil": False,
            "mask": mask,
            "pages": [1],
        }
        assert [e["ref"] for e in entries] == [plain, stored]
        assert doc.images(1) == entries

        out = doc.extract_image(entries[1])
        assert (out["type"], out["ext"], out["width"], out["height"], out["warnings"]) == (
            "image/jpeg",
            "jpg",
            16,
            16,
            [],
        )
        assert out["data"] == jpeg
        for given in (stored, (stored.num, 0), stored.num):
            assert doc.extract_image(given, type="png")["data"].startswith(b"\x89PNG")
        out = doc.extract_image(entries[0])
        assert (out["type"], out["data"][25]) == ("image/png", 4)

        short = image(doc, 4, 4, b"\x09\x09\x09")
        assert [w["code"] for w in doc.extract_image(short)["warnings"]] == ["short-image-data"]

        for bad in (dict(type="jpeg"), dict(max_bytes=0), dict(max_bytes=True), dict(max_bytes=2**32)):
            with pytest.raises(quire.QuireError) as e:
                doc.extract_image(plain, **bad)
            assert e.value.code == "invalid-argument"
        with pytest.raises(quire.QuireError, match="max_bytes of at least 8"):
            doc.extract_image(plain, max_bytes=7)
        for given in (99999, {"ref": None}, "1", doc.trailer["Root"]):
            with pytest.raises(quire.QuireError) as e:
                doc.extract_image(given)
            assert e.value.code == "invalid-argument"
        for page in (0, 2, True, 1.0):
            with pytest.raises(quire.QuireError) as e:
                doc.images(page)
            assert e.value.code == "invalid-argument"


def test_fonts_are_listed_and_extracted():
    with quire.open(FIXTURES / "fonts-truetype-simple.pdf") as doc:
        entry = doc.fonts()[0]
        assert list(entry) == ["ref", "name", "subset", "type", "encoding", "format", "file", "pages"]
        assert isinstance(entry["ref"], quire.PdfRef)
        assert (entry["type"], entry["format"], entry["pages"]) == ("TrueType", "ttf", [1, 2])
        out = doc.extract_font(entry)
        assert (out["name"], out["ext"]) == (entry["name"], "ttf")
        assert out["data"] == doc.stream_data(entry["file"])
        assert doc.extract_font(entry["ref"]) == out
        # By the program stream: no name, unless the entry says it.
        assert doc.extract_font(entry["file"]) == {**out, "name": ""}
        assert doc.extract_font({**entry, "ref": None}) == out


def test_a_font_written_in_the_resources():
    files = []

    def resources(doc):
        program = doc.set_stream(None, {"Length1": 4}, b"\x00\x01\x00\x00", encode=True)
        empty = doc.set_stream(None, {}, b"", encode=True)
        files.extend([program, empty])
        descriptor = doc.add_object({"Type": name("FontDescriptor"), "FontFile2": program})
        direct = {
            "Type": name("Font"),
            "Subtype": name("TrueType"),
            "BaseFont": name("ABCDEF+Direct"),
            "FontDescriptor": descriptor,
        }
        plain = {"Type": name("Font"), "Subtype": name("Type1"), "BaseFont": name("Plain")}
        return {"Font": {"A": direct, "B": plain}}

    with document(resources) as doc:
        direct, plain = doc.fonts()
        assert (direct["ref"], direct["subset"], direct["file"]) == (None, True, files[0])
        assert doc.extract_font(direct) == {"name": "Direct", "ext": "ttf", "data": b"\x00\x01\x00\x00"}
        with pytest.raises(quire.QuireError, match='font "Plain" is not embedded') as e:
            doc.extract_font(plain)
        assert e.value.code == "unsupported"
        with pytest.raises(quire.QuireError, match='font "Direct" has no readable font program'):
            doc.extract_font({**direct, "file": files[1]})
        for bad in ({}, {"ref": None}, {"ref": None, "file": 3}):
            with pytest.raises(quire.QuireError) as e:
                doc.extract_font(bad)
            assert e.value.code == "invalid-argument"
