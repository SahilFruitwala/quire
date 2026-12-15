"""Tests for Python slice 4a (#258): set_page_box, resize_pages, impose,
from_images, render_page_view, and extended save options."""

from __future__ import annotations

from pathlib import Path

import pytest
import quire

FIXTURES = Path(__file__).resolve().parents[2] / "tests" / "corpus" / "generated"


def test_set_page_box_and_resize_pages():
    with quire.open(FIXTURES / "classic.pdf") as doc:
        doc.set_page_box([1], "crop", [10, 20, 210, 320])
        w, h = doc.page_size(1)
        assert w == pytest.approx(200.0)
        assert h == pytest.approx(300.0)

        doc.set_page_box("1", "crop", None)
        doc.resize_pages([1], width=400, height=500)
        assert doc.page_size(1) == pytest.approx((400.0, 500.0))

        doc.resize_pages("1", scale=0.5)
        assert doc.page_size(1) == pytest.approx((200.0, 250.0))

        with pytest.raises(quire.QuireError):
            doc.set_page_box([1], "bogus", [0, 0, 100, 100])
        with pytest.raises(quire.QuireError):
            doc.resize_pages([1], width=100, height=100, scale=2.0)


def test_impose_nup():
    with quire.open(FIXTURES / "classic.pdf") as doc:
        doc.insert_pages(2, doc, [1])
        assert doc.page_count == 4

        with doc.impose(cols=2, rows=2, width=612, height=792, margin=18, gap=12) as nup:
            assert nup.page_count == 1
            assert nup.page_size(1) == pytest.approx((612.0, 792.0))
            assert nup.save().startswith(b"%PDF-")

        with doc.impose("1-2", cols=2, rows=1) as two_up:
            assert two_up.page_count == 1


def test_from_images():
    with quire.open(FIXTURES / "classic.pdf") as doc:
        png = doc.render_png(1, dpi=72)

    with quire.from_images([png, png], width=595, height=842, margin=36) as pdf:
        assert pdf.page_count == 2
        assert pdf.page_size(1) == pytest.approx((595.0, 842.0))
        assert pdf.save().startswith(b"%PDF-")

    with quire.from_images([png], dpi=144) as pdf2:
        assert pdf2.page_count == 1


def test_render_page_view_zero_copy_and_staleness():
    with quire.open(FIXTURES / "classic.pdf") as doc:
        pm = doc.render(1, scale=0.5, format="rgb")
        view = doc.render_page_view(1, scale=0.5, format="rgb")
        assert view.width == pm.width
        assert view.height == pm.height
        assert view.stride == pm.stride
        assert view.channels == pm.channels
        assert view.format == "rgb"
        assert bytes(view.data) == pm.samples

        # A second render_page_view invalidates the first view.
        view2 = doc.render_page_view(1, scale=0.25, format="rgba")
        assert len(view2.data) == view2.stride * view2.height
        with pytest.raises(quire.QuireError) as exc:
            _ = view.data
        assert exc.value.code == "stale"

    # Closing the document invalidates the latest view too.
    with pytest.raises(quire.QuireError) as exc:
        _ = view2.data
    assert exc.value.code == "stale"


def test_extended_save_options():
    with quire.open(FIXTURES / "classic.pdf") as doc:
        out = doc.save(
            compress_level=6,
            recompress_flate=False,
            subset_fonts=True,
            image_quality=80,
            max_dpi=150,
            bilevel=300,
            min_ssim=0.955,
            min_quality=40,
            min_palette_psnr=40.0,
        )
        assert out.startswith(b"%PDF-")

        with pytest.raises(quire.QuireError):
            doc.save(min_ssim=0.95)
        with pytest.raises(quire.QuireError):
            doc.save(image_quality=80, min_ssim=1.5)
        with pytest.raises(quire.QuireError):
            doc.save(image_quality=80, bilevel=True)
