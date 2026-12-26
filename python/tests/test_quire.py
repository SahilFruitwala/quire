"""Tests for the Python package (#146, D149). Run with scripts/python-test.sh,
which builds libquire first."""

from __future__ import annotations

import gc
import io
import re
import threading
import zipfile
import zlib
from pathlib import Path

import pytest

import quire
from quire import _lib

ROOT = Path(__file__).resolve().parents[2]
FIXTURES = ROOT / "tests" / "corpus" / "generated"
HEADER = ROOT / "crates" / "ffi" / "include" / "quire.h"


def fixture(name: str) -> bytes:
    return (FIXTURES / name).read_bytes()


@pytest.fixture
def classic():
    with quire.open(FIXTURES / "classic.pdf") as doc:
        yield doc


def test_every_header_function_is_bound():
    header = HEADER.read_text()
    declared = set(re.findall(r"\b(quire_[a-z_]+)\(", header))
    assert declared == set(_lib.FUNCTIONS), "quire.h and _lib.FUNCTIONS differ"


def test_version_matches_the_package():
    from quire._version import __version__

    assert quire.version() == __version__


def test_open_from_path_and_bytes(classic):
    assert classic.page_count == 3
    assert len(classic) == 3
    assert classic.page_size(1) == (612.0, 792.0)
    assert classic.text(2).strip() == "Page 2"
    with quire.open(fixture("classic.pdf")) as again:
        assert again.page_count == 3
    with quire.open(memoryview(fixture("classic.pdf"))) as again:
        assert again.page_count == 3


def test_errors_carry_status_code_and_message(classic):
    with pytest.raises(quire.QuireError) as e:
        quire.open(b"not a pdf")
    assert e.value.code and e.value.message
    with pytest.raises(quire.QuireError) as e:
        classic.text(0)
    assert e.value.status == "invalid-argument"
    assert e.value.code == "invalid-argument"
    with pytest.raises(quire.QuireError):
        classic.text(4)
    with pytest.raises(quire.QuireError):
        classic.rotate([1], 45)


def test_passwords():
    data = fixture("encrypted-aes256-r5.pdf")
    with pytest.raises(quire.QuireError) as e:
        quire.open(data, password="wrong")
    assert e.value.status == "password" and e.value.code == "password"
    with quire.open(data, password="user") as doc:
        assert doc.page_count > 0


def test_edit_save_and_reopen(classic):
    classic.delete_pages([2])
    classic.reorder([2, 1])
    classic.rotate([1], 90)
    saved = classic.save(compress_level=6, classic_xref=True)
    assert saved.startswith(b"%PDF-")
    with quire.open(saved) as again:
        assert again.page_count == 2
        assert again.text(1).strip() == "Page 3"
        assert again.text(2).strip() == "Page 1"
        assert again.page_size(1) == (792.0, 612.0)


def test_save_options_are_checked(classic):
    with pytest.raises(quire.QuireError):
        classic.save(subset_fonts=True)
    with pytest.raises(quire.QuireError):
        classic.save(grayscale_images=True)
    with pytest.raises(quire.QuireError):
        classic.save(compress_level=300)
    assert classic.save().startswith(b"%PDF-")


def test_render_pixels_and_png(classic):
    pm = classic.render(1, dpi=36, format="rgb")
    assert (pm.width, pm.height, pm.channels, pm.format) == (306, 396, 3, "rgb")
    assert len(pm.samples) == pm.stride * pm.height
    fit = classic.render(1, width=100, format="gray")
    assert fit.width == 100 and fit.channels == 1
    png = classic.render_png(1, scale=0.5)
    assert png.startswith(b"\x89PNG")
    # The IHDR chunk holds the size.
    assert int.from_bytes(png[16:20], "big") == 306
    with pytest.raises(quire.QuireError):
        classic.render(1, format="cmyk")
    with pytest.raises(TypeError):
        classic.render_png(1, colour="red")


def test_svg_and_vector_pdf():
    with quire.open(FIXTURES / "fonts-truetype-simple.pdf") as doc:
        svg = doc.render_svg(1)
        assert svg.startswith("<?xml") and "<use" in svg
        assert "<path" in doc.render_svg(1, annotations=False, raster_dpi=72)
        assert "<text" not in svg
        selectable = doc.render_svg(1, selectable_text=True)
        assert 'class="quire-text"' in selectable and "<tspan " in selectable
        with doc.to_vector_pdf() as out:
            assert out.page_count == doc.page_count
            assert min(out.render(1, dpi=36, format="gray").samples) < 128
        with doc.to_vector_pdf([1, 1], raster_dpi=300) as two:
            assert two.page_count == 2
        with pytest.raises(quire.QuireError):
            doc.render_svg(9)
        with pytest.raises(quire.QuireError):
            doc.to_vector_pdf([9])


def test_render_pnm_and_pam(classic):
    pm = classic.render(1, dpi=36, format="rgb")
    pnm = classic.render_pnm(1, dpi=36, format="rgb")
    assert pnm == b"P6\n306 396\n255\n" + pm.samples
    gray = classic.render_pnm(1, dpi=36, format="gray")
    assert gray.startswith(b"P5\n306 396\n255\n")
    pam = classic.render_pam(1, dpi=36, transparent=True)
    header = b"P7\nWIDTH 306\nHEIGHT 396\nDEPTH 4\nMAXVAL 255\nTUPLTYPE RGB_ALPHA\nENDHDR\n"
    assert pam == header + classic.render(1, dpi=36, transparent=True).samples
    assert pam[len(header) + 3] == 0, "alpha is kept"
    with pytest.raises(quire.QuireError, match="transparency"):
        classic.render_pnm(1, transparent=True)
    for render in (classic.render_pnm, classic.render_pam):
        for page in (0, 4):
            with pytest.raises(quire.QuireError):
                render(page)
        with pytest.raises(TypeError):
            render(1, quality=80)


def test_render_cbz(classic):
    data = classic.render_cbz()
    with zipfile.ZipFile(io.BytesIO(data)) as z:
        assert z.testzip() is None
        assert z.namelist() == ["0001.png", "0002.png", "0003.png"]
        assert all(z.read(name).startswith(b"\x89PNG") for name in z.namelist())
    with quire.open(data) as again:
        assert again.page_count == 3
        assert again.page_size(1) == pytest.approx((612.0, 792.0), abs=0.1)

    jpeg = classic.render_cbz([3, 1], quality=80, dpi=36)
    with zipfile.ZipFile(io.BytesIO(jpeg)) as z:
        assert z.testzip() is None
        assert z.namelist() == ["0001.jpg", "0002.jpg"]
        assert z.read("0001.jpg") != z.read("0002.jpg")
        assert all(z.read(name).startswith(b"\xff\xd8\xff") for name in z.namelist())
    with quire.open(jpeg) as again:
        assert again.page_count == 2
        assert again.page_size(1) == pytest.approx((612.0, 792.0), abs=0.1)
    assert classic.render_cbz([1], transparent=True).startswith(b"PK")

    for pages, kwargs in [
        ([], {}),
        ([0], {}),
        ([4], {}),
        (None, {"quality": 0}),
        (None, {"quality": 101}),
        (None, {"quality": 80, "transparent": True}),
        (None, {"region": (0, 0, 8, 8)}),
    ]:
        with pytest.raises(quire.QuireError) as e:
            classic.render_cbz(pages, **kwargs)
        assert e.value.code == "invalid-argument", (pages, kwargs)
    with pytest.raises(TypeError):
        classic.render_cbz(colour="red")


def test_render_region_is_that_part_of_the_page(classic):
    whole = classic.render(1, dpi=36, format="rgb")
    x, y, w, h = 10, 20, 30, 15
    part = classic.render(1, dpi=36, format="rgb", region=(x, y, w, h))
    assert (part.width, part.height) == (w, h)
    for row in range(h):
        a = (y + row) * whole.stride + x * 3
        assert part.samples[row * part.stride : row * part.stride + w * 3] == whole.samples[a : a + w * 3]
    assert classic.render_png(1, dpi=36, region=(0, 0, 8, 8))[:8] == b"\x89PNG\r\n\x1a\n"
    for bad in [(0, 0, 0, 5), (0, 0, 5), (whole.width, 0, 1, 1)]:
        with pytest.raises(quire.QuireError):
            classic.render(1, dpi=36, region=bad)


def test_render_draws_embedded_text():
    # fonts-truetype-simple.pdf embeds its font: no substitute needed.
    with quire.open(FIXTURES / "fonts-truetype-simple.pdf") as doc:
        pm = doc.render(1, dpi=36, format="gray")
        assert min(pm.samples) < 128, "text is drawn"


def test_render_draws_standard_14_by_default(classic):
    # classic.pdf uses non-embedded Helvetica: drawn by default via bundled
    # standard-14 substitute fonts without calling register_font().
    pm = classic.render(1, dpi=36, format="gray")
    assert min(pm.samples) < 128, "standard-14 text is drawn by default"


def test_font_registration_is_checked(classic):
    with pytest.raises(quire.QuireError):
        quire.register_font("no-such-slot", b"1234")
    with pytest.raises(quire.QuireError):
        quire.register_font("sans", b"")
    quire.clear_fonts()
    pm = classic.render(1, dpi=36, format="gray")
    assert min(pm.samples) == 255, "clear_fonts disables bundled fallbacks"


def test_merge_keeps_inputs_and_warnings(classic):
    with quire.open(FIXTURES / "bad-startxref.pdf") as broken:
        with quire.merge([classic, broken, classic], bookmarks=True) as merged:
            assert merged.page_count == 6 + broken.page_count
            warnings = merged.warnings
            assert isinstance(warnings, list) and warnings
            assert all("code" in w and "msg" in w for w in warnings)
    assert classic.page_count == 3
    with pytest.raises(quire.QuireError):
        quire.merge([])


def test_create_close_and_gc():
    doc = quire.Document.create()
    assert doc.page_count == 0
    doc.close()
    doc.close()
    with pytest.raises(ValueError):
        doc.page_count
    # Dropped without close: freed by __del__.
    quire.open(fixture("classic.pdf"))
    gc.collect()


def test_empty_text_is_an_empty_string():
    with quire.open(FIXTURES / "image.pdf") as doc:
        assert isinstance(doc.text(1), str)


def test_threads_share_a_document_safely(classic):
    """Calls release the GIL; the document's lock keeps them one at a time."""
    errors: list[BaseException] = []
    pngs: list[int] = []

    def work():
        try:
            for _ in range(5):
                pngs.append(zlib.crc32(classic.render_png(1, dpi=24)))
                assert classic.text(1).strip() == "Page 1"
        except BaseException as e:  # pragma: no cover - reported below
            errors.append(e)

    threads = [threading.Thread(target=work) for _ in range(4)]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    assert not errors, errors
    assert len(set(pngs)) == 1 and len(pngs) == 20


def test_threads_render_documents_in_parallel():
    docs = [quire.open(FIXTURES / "classic.pdf") for _ in range(4)]
    out: dict[int, int] = {}

    def work(i: int):
        out[i] = len(docs[i].render(1, dpi=72).samples)

    threads = [threading.Thread(target=work, args=(i,)) for i in range(4)]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    assert set(out.values()) == {612 * 792 * 4}
    for d in docs:
        d.close()
