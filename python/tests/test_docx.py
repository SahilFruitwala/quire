"""Word documents (D315)."""

from __future__ import annotations

import io
import zipfile

import pytest
import quire


def document() -> quire.Document:
    """Two 400 x 500 pages: a line of text each."""
    doc = quire.Document.create()
    for n, word in enumerate(("First", "Second"), 1):
        doc.insert_blank_page(n, 400, 500)
        d = quire.Drawing()
        d.text(40, 100, word, size=12)
        doc.draw(n, d)
    return doc


def body(result: dict) -> str:
    with zipfile.ZipFile(io.BytesIO(result["data"])) as z:
        assert z.testzip() is None
        return z.read("word/document.xml").decode()


def test_to_docx():
    with document() as doc:
        before = doc.save()
        result = doc.to_docx()
        assert result["warnings"] == []
        xml = body(result)
        assert "First" in xml and "Second" in xml
        assert "txbxContent" not in xml
        assert doc.save() == before

        xml = body(doc.to_docx([2], mode="fixed"))
        assert "Second" in xml and "First" not in xml
        assert "txbxContent" in xml

        xml = body(
            doc.to_docx(
                [2, 1],
                mode="flow",
                page_breaks=False,
                headers=False,
                borderless=True,
                picture_dpi=72,
                keep_fonts=True,
            )
        )
        assert xml.index("Second") < xml.index("First")
        assert 'w:type="page"' not in xml and "pageBreakBefore" not in xml


def test_warnings():
    with document() as doc:
        doc.insert_blank_page(3, 200, 200)
        d = quire.Drawing()
        d.rect(0, 0, 200, 200).fill()
        doc.draw(3, d)
        [warning] = doc.to_docx()["warnings"]
        assert (warning["code"], warning["page"]) == ("page-as-picture", 3)
        assert warning["msg"]


@pytest.mark.parametrize(
    "options",
    [
        {"mode": "words"},
        {"pages": []},
        {"pages": [0]},
        {"pages": [3]},
        {"picture_dpi": 10},
        {"picture_dpi": float("nan")},
    ],
)
def test_bad_options(options):
    with document() as doc:
        with pytest.raises(quire.QuireError) as e:
            doc.to_docx(**options)
        assert e.value.code == "invalid-argument"


def test_render_without_text():
    with document() as doc:
        d = quire.Drawing()
        d.rect(0, 400, 100, 100).fill()
        doc.draw(1, d)
        with_text = doc.render(1, format="gray").samples
        without = doc.render(1, format="gray", text=False).samples
        assert 0 in without
        assert doc.render_png(1, text=False)
        assert sum(without) > sum(with_text)
