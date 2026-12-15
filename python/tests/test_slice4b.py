"""Tests for Python slice 4b (#258): place_image, add_font, draw_text,
Drawing, and sign."""

from __future__ import annotations

from pathlib import Path

import pytest
import quire

CORPUS = Path(__file__).resolve().parents[2] / "tests" / "corpus"
FIXTURES = CORPUS / "generated"


def test_place_image_draw_text_and_drawing():
    with quire.open(FIXTURES / "classic.pdf") as src:
        png = src.render_png(1, dpi=72)

    with quire.Document.create() as doc:
        doc.insert_blank_page(1, 612, 792)
        doc.place_image(1, png, [72, 500, 272, 700], fit="contain", mode="content", opacity=0.9)

        layout = doc.draw_text(
            1,
            "Hello from Python",
            [72, 350, 540, 450],
            font="Helvetica",
            size=14,
            color=(0.1, 0.2, 0.3),
            align="center",
        )
        assert layout["lines"] >= 1
        assert layout["fits"] is True
        assert layout["missing"] == 0

        with quire.Drawing() as d:
            (
                d.save()
                .fill_color((0.8, 0.2, 0.1))
                .stroke_color(0.0)
                .line_width(2.0)
                .dash([4.0, 2.0], 0.0)
                .opacity(0.7, 1.0)
                .blend_mode("Multiply")
                .rect(72, 100, 200, 80)
                .fill_stroke()
                .image(png, [300, 100, 400, 200], fit="fill")
                .text(72, 220, "Vector label", font="Helvetica", size=12)
                .restore()
            )
            rep = doc.draw(1, d, mode="append")
            assert rep["missing"] == 0

        saved = doc.save()

    with quire.open(saved) as reopened:
        txt = reopened.text(1)
        assert "Hello from Python" in txt
        assert "Vector label" in txt


def test_add_font_rejects_invalid_bytes():
    with quire.Document.create() as doc:
        doc.insert_blank_page(1, 612, 792)
        with pytest.raises(quire.QuireError):
            doc.add_font(b"not a truetype font")


def test_sign_and_prepare_signature():
    cert = (CORPUS / "sign" / "rsa.pem").read_bytes()
    ca = (CORPUS / "sign" / "ca.pem").read_bytes()
    seen: list[tuple[int, str, str]] = []

    def fake_signer(attrs: bytes, digest: str, key_type: str) -> bytes:
        seen.append((len(attrs), digest, key_type))
        return bytes([0x5A] * 256)

    with quire.open(FIXTURES / "classic.pdf") as doc:
        signed = doc.sign(
            fake_signer,
            cert,
            chain=[ca],
            time="D:20261215120000Z",
            reason="Approved",
        )
    assert b"/ByteRange" in signed
    assert len(seen) == 1
    assert seen[0][0] > 0
    assert seen[0][1] == "SHA-256"
    assert seen[0][2] == "RSA"
