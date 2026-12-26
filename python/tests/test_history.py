"""Undo and redo (D297)."""

from __future__ import annotations

import threading

import pytest

import quire


def form() -> quire.Document:
    """One blank page with two text fields."""
    doc = quire.Document.create()
    doc.insert_blank_page(1, width=300, height=200)
    doc.add_field(1, {"type": "text", "name": "first", "rect": [10, 10, 150, 30]})
    doc.add_field(1, {"type": "text", "name": "last", "rect": [10, 40, 150, 60]})
    return doc


def values(doc: quire.Document) -> list[str]:
    return ["".join(f["value"]) for f in doc.fields]


def steps(doc: quire.Document) -> tuple[int, int]:
    return doc.undo_steps, doc.redo_steps


def invalid(call) -> None:
    with pytest.raises(quire.QuireError) as e:
        call()
    assert e.value.code == "invalid-argument"


def test_off_until_enabled() -> None:
    with form() as doc:
        doc.rotate([1], 90)
        assert steps(doc) == (0, 0)
        assert not doc.undo()
        assert not doc.redo()
        invalid(lambda: doc.edit().__enter__())
        invalid(lambda: doc.enable_undo(-1))
        doc.enable_undo()
        assert not doc.undo()


def test_each_call_is_a_step() -> None:
    with form() as doc:
        doc.enable_undo()
        before = doc.save()
        doc.rotate([1], 90)
        turned = doc.save()
        doc.insert_blank_page(2)
        assert steps(doc) == (2, 0)
        assert doc.undo()
        assert doc.save() == turned
        assert doc.undo()
        assert doc.save() == before
        assert not doc.undo()
        assert doc.redo()
        assert doc.save() == turned
        assert steps(doc) == (1, 1)

        doc.enable_undo(1)
        assert steps(doc) == (0, 1)
        doc.enable_undo(0)
        assert steps(doc) == (0, 0)


def test_fill_is_one_step() -> None:
    with form() as doc:
        doc.enable_undo()
        doc.fill({"first": "Ada", "last": "Lovelace"})
        assert steps(doc) == (1, 0)
        assert doc.undo()
        assert values(doc) == ["", ""]
        assert doc.redo()

        # What was set before the error stays, as one step.
        invalid(lambda: doc.fill({"first": "Grace", "nobody": "x"}))
        assert values(doc) == ["Grace", "Lovelace"]
        assert doc.undo_steps == 2
        assert doc.undo()
        assert values(doc) == ["Ada", "Lovelace"]


def test_edit_keeps_or_reverts() -> None:
    with form() as doc:
        doc.enable_undo()
        before = doc.save()
        with doc.edit() as same:
            assert same is doc
            doc.rotate([1], 90)
            doc.fill({"first": "Ada"})
            doc.insert_blank_page(2)
            invalid(doc.undo)
            invalid(doc.redo)
            invalid(doc.enable_undo)
            invalid(lambda: doc.edit().__enter__())
        assert steps(doc) == (1, 0)
        assert doc.undo()
        assert doc.save() == before

        mine = KeyError("mine")
        with pytest.raises(KeyError) as e:
            with doc.edit():
                doc.fill({"first": "gone"})
                doc.insert_blank_page(2)
                raise mine
        assert e.value is mine
        assert doc.save() == before
        assert steps(doc) == (0, 1)
        assert doc.redo()
        assert doc.page_count == 2


def test_other_threads_wait_for_the_edit() -> None:
    with form() as doc:
        doc.enable_undo()
        other = threading.Thread(target=lambda: doc.rotate([1], 90))
        with pytest.raises(KeyError):
            with doc.edit():
                other.start()
                other.join(0.05)
                assert other.is_alive()
                raise KeyError
        other.join()
        # Its edit is a step of its own, not reverted with the block.
        assert steps(doc) == (1, 0)


def test_closing_inside_edit() -> None:
    doc = form()
    doc.enable_undo()
    with doc.edit():
        doc.close()
    with pytest.raises(ValueError):
        doc.undo()
