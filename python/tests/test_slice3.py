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


def test_annotations_d186(classic, tmp_path):
    stamp = classic.add_annotation(1, {"type": "stamp", "name": "Approved", "rect": [10, 10, 160, 40]})
    note = classic.add_annotation(1, {"type": "note", "at": [200, 200], "contents": "look", "author": "Ada"})
    popup = classic.add_annotation(1, {"type": "popup", "parent": note, "rect": [210, 100, 290, 190], "open": True})
    reply = classic.add_annotation(1, {"type": "reply", "replyTo": note, "contents": "agreed", "author": "Bob"})
    classic.add_annotation(1, {"type": "reply", "replyTo": reply, "group": True, "contents": "+1"})
    classic.add_annotation(
        1,
        {"type": "attachment", "at": [10, 100], "file": b"hello", "fileName": "hi.txt", "icon": "Paperclip", "mime": "text/plain"},
    )
    classic.add_annotation(
        1, {"type": "line", "from": [20, 250], "to": [120, 250], "lineEnds": ["OpenArrow", "Diamond"], "fill": [1, 0, 0]}
    )
    classic.add_annotation(
        1,
        {
            "type": "freetext", "rect": [100, 120, 180, 150], "text": "Here",
            "callout": [[40, 60], [60, 135], [100, 135]], "lineEnds": ["ClosedArrow"],
        },
    )
    classic.add_annotation(1, {"type": "caret", "rect": [150, 60, 165, 75], "paragraph": True})
    classic.add_annotation(1, {"type": "square", "rect": [180, 20, 280, 80], "cloud": 2})
    png = _png(4, 4)
    img = classic.add_annotation(1, {"type": "stamp", "image": png, "rect": [200, 220, 260, 280], "fit": "fill"})
    assert min(stamp, note, popup, reply, img) > 0

    with quire.open(classic.save()) as back:
        lst = back.annotations(1)
        by = lambda t: next(a for a in lst if a.get("type") == t)  # noqa: E731
        assert by("stamp")["name"] == "Approved" and by("stamp")["rect"] == [10, 10, 160, 40]
        n = next(a for a in lst if a["subtype"] == "Text" and a.get("contents") == "look")
        p = next(a for a in lst if a["subtype"] == "Popup")
        assert n["popup"] == p["id"]
        replies = [a for a in lst if "replyTo" in a]
        assert [r["replyTo"] for r in replies] == [n["id"], replies[0]["id"]]
        assert replies[0]["contents"] == "agreed" and replies[0]["author"] == "Bob"
        att = [a for a in back.attachments if a["kind"] == "annotation"]
        assert len(att) == 1 and att[0]["fileName"] == "hi.txt" and att[0]["mime"] == "text/plain"
        assert back.attachment(att[0]) == b"hello"
        assert by("line")["lineEnds"] == ["OpenArrow", "Diamond"]
        ft = by("freetext")
        assert ft["callout"] == [[40, 60], [60, 135], [100, 135]] and ft["rect"] == [100, 120, 180, 150]
        assert by("caret")["paragraph"] is True
        assert by("square")["cloud"] == 2
        assert sum(1 for a in lst if a["subtype"] == "Stamp") == 2
        # Edit a stamp and a callout; deleting the note takes its popup and replies.
        back.update_annotation(1, by("stamp")["id"], {"name": "Final"})
        back.update_annotation(1, ft["id"], {"callout": [[20, 20], [100, 135]], "lineEnds": [None, None]})
        lst = back.annotations(1)
        assert next(a for a in lst if a.get("type") == "stamp")["name"] == "Final"
        ft2 = next(a for a in lst if a.get("type") == "freetext")
        assert ft2["callout"] == [[20, 20], [100, 135]] and "lineEnds" not in ft2
        back.delete_annotation(1, n["id"])
        assert not [a for a in back.annotations(1) if a["subtype"] == "Popup" or "replyTo" in a]

    bad = [
        {"type": "stamp", "name": "Nope", "rect": [0, 0, 10, 10]},
        {"type": "stamp", "rect": [0, 0, 10, 10]},
        {"type": "stamp", "name": "Draft", "image": png, "rect": [0, 0, 10, 10]},
        {"type": "popup", "parent": 999, "rect": [0, 0, 10, 10]},
        {"type": "popup", "rect": [0, 0, 10, 10]},
        {"type": "reply", "replyTo": 999},
        {"type": "attachment", "at": [0, 0], "file": b"x"},
        {"type": "attachment", "at": [0, 0], "file": b"x", "fileName": "a", "icon": "Star"},
        {"type": "line", "from": [0, 0], "to": [9, 9], "lineEnds": ["Blob"]},
        {"type": "square", "rect": [0, 0, 9, 9], "cloud": 3},
        {"type": "freetext", "rect": [0, 0, 9, 9], "text": "x", "callout": [[0, 0]]},
    ]
    for spec in bad:
        with pytest.raises(quire.QuireError):
            classic.add_annotation(1, spec)
    with pytest.raises(quire.QuireError):
        classic.add_annotation(1, {"type": "reply", "replyTo": note}, mode="content")


def test_squiggly_and_dash(classic):
    classic.add_annotation(1, {"type": "squiggly", "rects": [[10, 10, 110, 24]]})
    classic.add_annotation(1, {"type": "square", "rect": [20, 40, 80, 90], "dash": [6, 3]})
    with quire.open(classic.save()) as back:
        by = {a["type"]: a for a in back.annotations(1) if "type" in a}
        assert len(by["squiggly"]["quads"]) == 1
        assert by["square"]["dash"] == [6, 3]

        def square():
            return next(a for a in back.annotations(1) if a.get("type") == "square")

        back.update_annotation(1, square()["id"], {"color": [1, 0, 0]})
        assert square()["dash"] == [6, 3]
        back.update_annotation(1, square()["id"], {"dash": []})
        assert "dash" not in square()
    for dash in (3, [-1], [0, 0], [float("nan")]):
        with pytest.raises(quire.QuireError):
            classic.add_annotation(1, {"type": "square", "rect": [0, 0, 9, 9], "dash": dash})


def _png(w, h):
    """An opaque black RGB PNG (CRCs aren't checked)."""
    import struct
    import zlib

    def chunk(kind, body):
        return struct.pack(">I", len(body)) + kind + body + b"\0\0\0\0"

    raw = (b"\0" + b"\0" * (3 * w)) * h
    ihdr = struct.pack(">II", w, h) + bytes([8, 2, 0, 0, 0])
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b"")


def test_redact(classic):
    before = classic.text(1)
    r = classic.redact(1, [[0, 0, 10000, 10000]])
    assert isinstance(r, dict)
    assert (r["unreadable"], r["keptUnreadable"]) == (0, 0)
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
