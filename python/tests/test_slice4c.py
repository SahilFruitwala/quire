"""Tests for Python slice 4c (#258): low-level PDF object API (D143)."""

from __future__ import annotations

from pathlib import Path

import pytest
import quire

FIXTURES = Path(__file__).resolve().parents[2] / "tests" / "corpus" / "generated"


def test_object_api_read_write_and_streams():
    with quire.open(FIXTURES / "classic.pdf") as doc:
        refs = doc.object_refs
        assert len(refs) > 0
        assert all(isinstance(r, quire.PdfRef) for r in refs)

        p1 = doc.page_ref(1)
        assert p1 in refs
        page_dict = doc.object(p1)
        assert isinstance(page_dict, dict)
        assert page_dict["Type"] == quire.PdfName("Page")

        tr = doc.trailer
        assert isinstance(tr["Root"], quire.PdfRef)

        # Add and update an Info dictionary and point trailer /Info at it.
        info_ref = doc.add_object({"Producer": quire.PdfString(b"QuirePy")})
        doc.set_object(info_ref, {"Producer": quire.PdfString(b"QuirePy2")})
        doc.set_trailer_entry("Info", info_ref)
        assert doc.trailer["Info"] == info_ref

        # Add a new stream with encode=True and read it back decoded.
        stream_ref = doc.set_stream(None, {}, b"hello python stream", encode=True)
        obj = doc.object(stream_ref)
        assert isinstance(obj, quire.PdfStream)
        assert doc.stream_data(stream_ref, decoded=True) == b"hello python stream"

        # Update stream dictionary without touching its data.
        doc.set_stream(stream_ref, {"CustomKey": 42})
        updated = doc.object(stream_ref)
        assert isinstance(updated, quire.PdfStream)
        assert updated.dict["CustomKey"] == 42
        assert doc.stream_data(stream_ref, decoded=True) == b"hello python stream"

        # Removing /Root is refused; removing /Info succeeds.
        with pytest.raises(quire.QuireError):
            doc.set_trailer_entry("Root", None)
        doc.set_trailer_entry("Info", None)
        assert "Info" not in doc.trailer

        assert doc.save().startswith(b"%PDF-")
