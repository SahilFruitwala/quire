"""Layers (optional content, D283)."""

from __future__ import annotations

import pytest

import quire

RED, BLUE, WHITE = (255, 0, 0, 255), (0, 0, 255, 255), (255, 255, 255, 255)


def layered() -> bytes:
    """One 30 x 10 pt page: a red box in layer 5 and another in layer 6,
    which is off by default, and blue after them. They are a radio button
    group."""
    content = "/OC /A BDC 1 0 0 rg 0 0 10 10 re f EMC /OC /B BDC 1 0 0 rg 10 0 10 10 re f EMC 0 0 1 rg 20 0 10 10 re f"
    bodies = [
        "<</Type /Catalog /Pages 2 0 R /OCProperties <</OCGs [5 0 R 6 0 R]"
        " /D <</OFF [6 0 R] /RBGroups [[5 0 R 6 0 R]] /Locked [6 0 R]>>>>>>",
        "<</Type /Pages /Kids [3 0 R] /Count 1>>",
        "<</Type /Page /Parent 2 0 R /MediaBox [0 0 30 10] /Contents 4 0 R"
        " /Resources <</Properties <</A 5 0 R /B 6 0 R>>>>>>",
        f"<</Length {len(content)}>>\nstream\n{content}\nendstream",
        "<</Type /OCG /Name (One)>>",
        "<</Type /OCG /Name <FEFF00540077006F2713>>>",
    ]
    out, offsets = "%PDF-1.7\n", []
    for i, body in enumerate(bodies, 1):
        offsets.append(len(out))
        out += f"{i} 0 obj\n{body}\nendobj\n"
    xref, n = len(out), len(bodies) + 1
    out += f"xref\n0 {n}\n0000000000 65535 f \n" + "".join(f"{o:010} 00000 n \n" for o in offsets)
    out += f"trailer\n<</Size {n} /Root 1 0 R>>\nstartxref\n{xref}\n%%EOF\n"
    return out.encode("ascii")


def boxes(samples) -> list[tuple[int, ...]]:
    """The middle of each box of the 30 x 10 RGBA page."""
    samples = bytes(samples)
    return [tuple(samples[(5 * 30 + x) * 4 : (5 * 30 + x) * 4 + 4]) for x in (5, 15, 25)]


DEFAULT = [RED, WHITE, BLUE]
# 6 on turns 5 off.
CHOSEN = [WHITE, RED, BLUE]


def render(doc: quire.Document, **options: object) -> list[tuple[int, ...]]:
    return boxes(doc.render(1, **options).samples)


def test_list():
    with quire.open(layered()) as doc:
        assert doc.layers == [
            {"id": 5, "name": "One", "visible": True, "locked": False},
            {"id": 6, "name": "Two✓", "visible": False, "locked": True},
        ]
    with quire.Document.create() as empty:
        assert empty.layers == []


def test_a_render_chooses_layers_for_itself_alone():
    with quire.open(layered()) as doc:
        before = doc.save()
        png, jpeg, svg = doc.render_png(1), doc.render_jpeg(1), doc.render_svg(1)
        assert render(doc) == DEFAULT
        assert render(doc, layers={6: True}) == CHOSEN
        assert render(doc) == DEFAULT
        assert boxes(doc.render_page_view(1, layers={6: True}).data) == CHOSEN
        assert boxes(doc.render_page_view(1).data) == DEFAULT
        assert render(doc, layers={5: False}) == [WHITE, WHITE, BLUE]
        assert render(doc, layers={}) == DEFAULT
        assert render(doc, layers={5: True, 6: True}) == [RED, RED, BLUE]

        assert doc.render_png(1, layers={6: True}) != png
        assert doc.render_png(1) == png
        assert doc.render_jpeg(1, layers={6: True}) != jpeg
        assert doc.render_jpeg(1) == jpeg
        assert doc.render_svg(1, layers={6: True}) != svg
        assert doc.render_svg(1) == svg
        for render_file in (doc.render_pnm, doc.render_pam):
            assert render_file(1, layers={6: True}) != render_file(1)
        assert doc.render_cbz(layers={6: True}) != doc.render_cbz()
        with doc.to_vector_pdf(layers={6: True}) as out:
            assert render(out) == CHOSEN
        with doc.to_vector_pdf() as out:
            assert render(out) == DEFAULT

        assert doc.save() == before
        assert [layer["visible"] for layer in doc.layers] == [True, False]


def test_a_failed_render_leaves_no_choice():
    with quire.open(layered()) as doc:
        with pytest.raises(quire.QuireError):
            doc.render(2, layers={6: True})
        assert render(doc) == DEFAULT


@pytest.mark.parametrize(
    "bad", [[6], {6: 1}, {"6": True}, {True: True}, {0: True}, {1 << 32: True}, {4: True}, {6: True, 99: False}]
)
def test_bad_choices(bad):
    with quire.open(layered()) as doc:
        view = doc.render_page_view(1)
        for call in (
            lambda: doc.render(1, layers=bad),
            lambda: doc.render_page_view(1, layers=bad),
            lambda: doc.render_png(1, layers=bad),
            lambda: doc.render_jpeg(1, layers=bad),
            lambda: doc.render_svg(1, layers=bad),
            lambda: doc.to_vector_pdf(layers=bad),
            lambda: doc.set_default_layers(bad),
        ):
            with pytest.raises(quire.QuireError) as e:
                call()
            assert e.value.code == "invalid-argument"
        assert boxes(view.data) == DEFAULT
        assert render(doc) == DEFAULT


def test_save_a_new_default():
    with quire.open(layered()) as doc:
        doc.set_default_layers({})
        assert render(doc) == DEFAULT
        doc.set_default_layers({6: True})
        assert render(doc) == CHOSEN
        saved = doc.save()
    with quire.open(saved) as again:
        assert render(again) == CHOSEN
        assert [(layer["name"], layer["visible"]) for layer in again.layers] == [("One", False), ("Two✓", True)]
