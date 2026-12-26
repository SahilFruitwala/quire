"""Tables and Markdown (D296)."""

from __future__ import annotations

from pathlib import Path

import pytest
import quire

FIXTURES = Path(__file__).resolve().parents[2] / "tests" / "corpus" / "generated"

ROWS = [["Name", "Qty"], ["Apple", "2"]]


def document(lines: bool = True) -> quire.Document:
    """One 400 x 500 page: a 2 x 2 table, ruled unless ``lines`` is false,
    and a line of text below it."""
    doc = quire.Document.create()
    doc.insert_blank_page(1, 400, 500)
    d = quire.Drawing()
    if lines:
        for y in (100, 120, 140):
            d.move_to(40, y).line_to(240, y).stroke()
        for x in (40, 140, 240):
            d.move_to(x, 100).line_to(x, 140).stroke()
    for r, row in enumerate(ROWS):
        for c, word in enumerate(row):
            d.text(45 + 100 * c, 114 + 20 * r, word, size=10)
    d.text(40, 200, "After.", size=10)
    doc.draw(1, d)
    return doc


def test_tables():
    with document() as doc:
        [table] = doc.tables(1)
        assert list(table) == ["bbox", "borders", "columnCount", "rows", "cells"]
        assert table["bbox"] == [40, 100, 240, 140]
        assert table["borders"] == "grid"
        assert table["columnCount"] == 2
        assert table["rows"] == ROWS
        assert table["cells"][3] == {
            "row": 1,
            "column": 1,
            "rowSpan": 1,
            "columnSpan": 1,
            "bbox": [140, 120, 240, 140],
            "text": "2",
        }
        assert doc.tables(1, dedupe=False, ligatures=True) == [table]


def test_borderless_only_when_asked():
    with quire.Document.create() as doc:
        doc.insert_blank_page(1, 400, 500)
        d = quire.Drawing()
        for r, row in enumerate([["Name", "Qty"], ["Apple", "2"], ["Pear", "3"]]):
            for c, word in enumerate(row):
                d.text(45 + 100 * c, 114 + 20 * r, word, size=10)
        doc.draw(1, d)
        assert doc.tables(1) == []
        [table] = doc.tables(1, borderless=True)
        assert table["borders"] == "none"
        assert doc.markdown(1, borderless=True).startswith("| Name | Qty |\n| --- | --- |\n")
        assert "|" not in doc.markdown(1)


def test_markdown():
    with document() as doc:
        assert doc.markdown(1) == "| Name | Qty |\n| --- | --- |\n| Apple | 2 |\n\nAfter.\n"
        plain = doc.markdown(1, tables=False, reading_order=False)
        assert "|" not in plain and "Apple" in plain


def test_empty_page_and_errors():
    with quire.Document.create() as doc:
        doc.insert_blank_page(1, 400, 500)
        assert doc.tables(1) == []
        assert doc.markdown(1) == ""
        for page in (0, 2):
            with pytest.raises(quire.QuireError):
                doc.tables(page)
            with pytest.raises(quire.QuireError):
                doc.markdown(page)
    with pytest.raises(ValueError):
        doc.tables(1)


def test_fixture_text():
    with quire.open(FIXTURES / "classic.pdf") as doc:
        assert doc.tables(2) == []
        assert "Page 2" in doc.markdown(2)
