"""The third C ABI slice through Python (D156): forms, annotations,
redaction, encryption and save-to-target."""

from __future__ import annotations

from pathlib import Path

import pytest

import quire

FIXTURES = Path(__file__).resolve().parents[2] / "tests" / "corpus" / "generated"


@pytest.fixture
def classic():
    with quire.open(FIXTURES / "classic.pdf") as doc:
        yield doc


def test_forms(classic):
    classic.add_field(1, {"type": "text", "name": "who", "rect": [50, 50, 250, 80]})
    classic.add_field(1, {"type": "checkbox", "name": "ok", "rect": [50, 100, 70, 120]})
    names = {f["name"] for f in classic.fields}
    assert {"who", "ok"} <= names
    classic.fill({"who": "Ada", "ok": True})
    by = {f["name"]: f for f in classic.fields}
    assert by["who"]["value"] == ["Ada"]
    assert classic.reset_fields(["who"]) == 1
    assert isinstance(classic.calculation_order, list)
    r = classic.flatten()
    assert r["drawn"] >= 1
    assert classic.fields == []
    with pytest.raises(quire.QuireError):
        classic.add_field(1, {"type": "nope", "name": "x", "rect": [0, 0, 1, 1]})


def test_annotations(classic):
    i = classic.add_annotation(1, {"type": "square", "rect": [10, 10, 100, 100], "fill": [1, 0, 0], "contents": "hi"})
    assert i > 0
    a = next(a for a in classic.annotations(1) if a["id"] == i)
    assert a["type"] == "square" and a["contents"] == "hi" and a["fill"] == [1, 0, 0]
    classic.update_annotation(1, i, {"contents": "bye"})
    classic.update_annotation(1, i, {"rect": [20, 20, 90, 90]})
    a = next(a for a in classic.annotations(1) if a["id"] == i)
    assert a["contents"] == "bye" and a["rect"] == [20, 20, 90, 90]
    classic.delete_annotation(1, i)
    assert all(a["id"] != i for a in classic.annotations(1))
    assert classic.add_annotation(1, {"type": "freetext", "rect": [10, 10, 200, 40], "text": "x"}, mode="content") == 0


def test_redact(classic):
    before = classic.text(1)
    r = classic.redact(1, [[0, 0, 10000, 10000]])
    assert isinstance(r, dict)
    assert classic.text(1).strip() == "" != before.strip()


def test_encrypt_and_trim(classic):
    data = classic.save(encrypt={"userPassword": "u", "ownerPassword": "o", "permissions": {"copy": False}})
    with pytest.raises(quire.QuireError) as e:
        quire.open(data)
    assert e.value.status == "password"
    quire.open(data, password="u").close()
    assert len(classic.save(trim_vectors=True)) > 0
    with pytest.raises(quire.QuireError):
        classic.save(encrypt={"method": "rc4"})


def test_save_to_target():
    with quire.open(FIXTURES / "image.pdf") as doc:
        size = len(doc.save())
        r = doc.save_to_target(size * 10)
        assert r["fit"] and r["step"] == 0 and r["tries"] >= 1
        r = doc.save_to_target(1)
        assert not r["fit"] and len(r["bytes"]) > 1
        with pytest.raises(quire.QuireError):
            doc.save_to_target(0)
    ladder = quire.target_ladder()
    assert len(ladder) >= 1 and isinstance(ladder[0], dict)
