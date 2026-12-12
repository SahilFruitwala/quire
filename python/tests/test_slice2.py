"""The second C ABI slice through Python (D151): open options, page
selections, insertion, metadata, outline, links, labels, attachments, text
and JPEG."""

from __future__ import annotations

import datetime
import threading
from pathlib import Path

import pytest

import quire

FIXTURES = Path(__file__).resolve().parents[2] / "tests" / "corpus" / "generated"


def fixture(name: str) -> bytes:
    return (FIXTURES / name).read_bytes()


@pytest.fixture
def classic():
    with quire.open(FIXTURES / "classic.pdf") as doc:
        yield doc


def texts(doc: quire.Document) -> list[str]:
    return [doc.text(p).strip() for p in range(1, doc.page_count + 1)]


def test_open_options():
    bad = fixture("bad-startxref.pdf")
    quire.open(bad).close()
    with pytest.raises(quire.QuireError) as e:
        quire.open(bad, strict=True)
    assert e.value.status == "syntax" and e.value.code not in ("", "syntax")
    with pytest.raises(quire.QuireError) as e:
        quire.open(FIXTURES / "classic.pdf", limits={"max_objects": 1})
    assert e.value.code == "limit:objects"
    with quire.open(FIXTURES / "classic.pdf", format="pdf", limits={"max_nesting_depth": 64}) as d:
        assert d.page_count == 3
    with pytest.raises(quire.QuireError):
        quire.open(FIXTURES / "classic.pdf", format="cbz")
    for kwargs in ({"format": "docx"}, {"limits": {"max_pages": 1}}, {"limits": {"max_objects": -1}}):
        with pytest.raises(quire.QuireError) as e:
            quire.open(FIXTURES / "classic.pdf", **kwargs)
        assert e.value.code == "invalid-argument"


def test_merge_selections_and_titles(classic):
    with quire.merge(
        [
            {"doc": classic, "pages": [3, 1], "title": "Picked"},
            {"doc": classic, "pages": "3-2", "title": "Backwards"},
            classic,
        ],
        bookmarks=True,
    ) as out:
        assert texts(out) == ["Page 3", "Page 1", "Page 3", "Page 2", "Page 1", "Page 2", "Page 3"]
        titles = [(i["title"], i["page"]) for i in out.outline]
        assert titles[:2] == [("Picked", 1), ("Backwards", 3)]
    for bad in ({"doc": classic, "pages": []}, {"doc": classic, "pages": "x"}, {"doc": 1}, {"doc": classic, "x": 1}):
        with pytest.raises(quire.QuireError):
            quire.merge([bad])


def tagged_pdf() -> bytes:
    """One tagged page with a link annotation, as a classic-xref file."""
    bodies = [
        "<</Type /Catalog /Pages 2 0 R /StructTreeRoot 5 0 R /MarkInfo <</Marked true>>>>",
        "<</Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100]>>",
        "<</Type /Page /Parent 2 0 R /StructParents 0 /Annots [7 0 R]>>",
        "null",
        "<</Type /StructTreeRoot /K 6 0 R /ParentTree 8 0 R /ParentTreeNextKey 2>>",
        "<</Type /StructElem /S /P /P 5 0 R /Pg 3 0 R /K 0>>",
        "<</Type /Annot /Subtype /Link /Rect [0 0 10 10] /StructParent 1 /A <</S /URI /URI (https://example.com)>>>>",
        "<</Nums [0 [6 0 R] 1 6 0 R]>>",
    ]
    out = b"%PDF-1.7\n"
    offsets = []
    for i, body in enumerate(bodies):
        offsets.append(len(out))
        out += f"{i + 1} 0 obj\n{body}\nendobj\n".encode()
    xref = len(out)
    out += f"xref\n0 {len(bodies) + 1}\n0000000000 65535 f \n".encode()
    out += b"".join(f"{o:010} 00000 n \n".encode() for o in offsets)
    out += f"trailer\n<</Size {len(bodies) + 1} /Root 1 0 R>>\nstartxref\n{xref}\n%%EOF\n".encode()
    return out


def test_merge_drop_structure_tree():
    tags = (b"StructTreeRoot", b"StructElem", b"MarkInfo", b"StructParent")
    with quire.open(tagged_pdf()) as doc:
        with quire.merge([doc, doc]) as kept:
            assert all(t in kept.save(classic_xref=True) for t in tags)
            with quire.merge([doc, doc], drop_structure_tree=False) as same:
                assert same.save() == kept.save()
        with quire.merge([doc, doc], bookmarks=True, drop_structure_tree=True) as dropped:
            assert dropped.page_count == 2
            data = dropped.save(classic_xref=True)
            assert not any(t in data for t in tags)
            assert b"example.com" in data
            assert [i["title"] for i in dropped.outline] == ["Document 1", "Document 2"]
        for bad in (1, None, "yes"):
            with pytest.raises(quire.QuireError) as e:
                quire.merge([doc], drop_structure_tree=bad)
            assert e.value.code == "invalid-argument"


def test_insert_blank_and_copied_pages(classic):
    classic.insert_blank_page(1, 300, 400)
    classic.insert_blank_page(classic.page_count + 1)
    assert classic.page_count == 5
    assert classic.page_size(1) == (300.0, 400.0)
    assert classic.page_size(5) == (612.0, 792.0)
    with pytest.raises(quire.QuireError):
        classic.insert_blank_page(1, 300)
    with pytest.raises(quire.QuireError):
        classic.insert_blank_page(9)
    with quire.open(FIXTURES / "classic.pdf") as other:
        classic.insert_pages(3, other, [2])
    assert classic.text(3).strip() == "Page 2"
    classic.insert_pages(1, classic, "2-3")  # from itself
    assert texts(classic)[:2] == ["Page 1", "Page 2"]
    n = classic.page_count
    classic.insert_pages(n + 1, classic)
    assert classic.page_count == 2 * n


def test_metadata(classic):
    when = datetime.datetime(2024, 5, 1, 14, 0, tzinfo=datetime.timezone(datetime.timedelta(hours=2)))
    classic.metadata = {"title": 'A "quoted" title', "author": "Ann", "creation_date": when}
    m = classic.metadata
    assert m["title"] == 'A "quoted" title' and m["author"] == "Ann"
    assert m["creation_date"].startswith("2024-05-01T12:00")
    assert "subject" not in m
    classic.metadata = {**m, "title": None}
    assert "title" not in classic.metadata and classic.metadata["author"] == "Ann"
    with pytest.raises(quire.QuireError):
        classic.metadata = {"colour": "red"}


def test_outline_round_trip(classic):
    classic.outline = [
        {
            "title": "Part",
            "open": True,
            "bold": True,
            "color": [1, 0, 0],
            "children": [
                {"title": "Two", "page": 2, "view": {"type": "XYZ", "left": 10, "top": 700}},
                {"title": "Three", "page": 3},
            ],
        },
        {"title": "Web", "uri": "https://example.com/"},
    ]
    part, web = classic.outline
    assert part["title"] == "Part" and part["open"] and part["bold"] and part["color"] == [1, 0, 0]
    two, three = part["children"]
    assert two["page"] == 2 and two["view"] == {"type": "XYZ", "left": 10, "top": 700, "zoom": None}
    assert three["view"] == {"type": "Fit"}
    assert web["uri"] == "https://example.com/" and "page" not in web

    # Through a save, items have ids; a rewrite of the tree read keeps them.
    with quire.open(classic.save()) as again:
        tree = again.outline
        assert all("id" in i for i in tree)
        tree[0]["title"] = "Renamed"
        tree[0]["children"].reverse()
        again.outline = tree
        assert again.outline[0]["title"] == "Renamed"
        assert [c["title"] for c in again.outline[0]["children"]] == ["Three", "Two"]
        again.outline = []
        assert again.outline == []

    for bad in (
        [{"title": "x", "page": 0}],
        [{"title": "x", "page": 1, "uri": "u"}],
        [{"title": "x", "view": {"type": "Fit"}}],
        [{"title": "x", "page": 1, "view": {"type": "FitR"}}],
        [{"title": "x", "page": 1, "view": {"type": "Zoom"}}],
        [{"page": 1}],
    ):
        with pytest.raises(quire.QuireError):
            classic.outline = bad


def test_links_and_destinations(classic):
    lid = classic.add_link(1, [72, 72, 200, 100], to_page=3, view={"type": "FitH", "top": 500})
    classic.add_link(1, (72, 120, 200, 150), uri="https://example.com/")
    links = classic.links(1)
    assert links[0] == {"id": lid, "rect": [72, 72, 200, 100], "page": 3, "view": {"type": "FitH", "top": 500}}
    assert links[1]["uri"] == "https://example.com/"
    classic.delete_link(1, lid)
    assert [link.get("uri") for link in classic.links(1)] == ["https://example.com/"]
    for kwargs in ({}, {"to_page": 1, "uri": "u"}, {"uri": "u", "view": {"type": "Fit"}}):
        with pytest.raises(quire.QuireError):
            classic.add_link(1, [0, 0, 1, 1], **kwargs)
    assert classic.destination("nowhere") is None


def test_page_labels(classic):
    assert classic.page_labels == []
    assert classic.page_label(2) == "2"
    classic.set_page_labels([{"page": 1, "style": "r"}, {"page": 3, "style": "D", "prefix": "A-", "start": 5}])
    assert classic.page_labels == [
        {"page": 1, "style": "r", "start": 1},
        {"page": 3, "style": "D", "prefix": "A-", "start": 5},
    ]
    assert [classic.page_label(p) for p in (1, 2, 3)] == ["i", "ii", "A-5"]
    with pytest.raises(quire.QuireError):
        classic.set_page_labels([{"page": 1, "style": "x"}])
    classic.set_page_labels([])
    assert classic.page_labels == []


def test_attachments(classic):
    assert classic.attachments == []
    data = b"a,b\n1,2\n"
    classic.add_attachment(
        "data.csv",
        data,
        description="Numbers",
        mime="text/csv",
        modified=datetime.datetime(2024, 5, 1, 12, 0, tzinfo=datetime.timezone.utc),
        relationship="Data",
    )
    classic.add_attachment("empty.txt", b"")
    entries = {a["name"]: a for a in classic.attachments}
    csv = entries["data.csv"]
    assert csv["kind"] == "embedded" and csv["mime"] == "text/csv" and csv["size"] == 8
    assert csv["relationship"] == "Data" and csv["modified"].startswith("2024-05-01T12:00")
    assert classic.attachment("data.csv") == data
    assert classic.attachment(csv) == data
    assert classic.attachment("empty.txt") == b""
    with quire.open(classic.save()) as again:
        assert again.attachment("data.csv") == data
    for kwargs in ({"mime": "csv"}, {"relationship": "Not a name"}):
        with pytest.raises(quire.QuireError):
            classic.add_attachment("x", data, **kwargs)
    with pytest.raises(quire.QuireError):
        classic.attachment("missing")
    classic.remove_attachment("data.csv")
    assert [a["name"] for a in classic.attachments] == ["empty.txt"]


def test_text_options_structured_text_and_search(classic):
    assert classic.text(2) == classic.text(2, dedupe=True, reading_order=True)
    html = classic.text(2, format="html")
    assert html.startswith("<") and "Page 2" in html
    with pytest.raises(quire.QuireError):
        classic.text(2, format="html", dehyphenate=True)
    with pytest.raises(quire.QuireError):
        classic.text(2, format="markdown")
    page = classic.text_page(2, chars=True)
    assert (page["width"], page["height"]) == (612, 792)
    span = page["blocks"][0]["lines"][0]["spans"][0]
    assert span["text"] == "Page 2" and span["chars"][0]["c"] == "P"
    assert "chars" not in classic.text_page(2)["blocks"][0]["lines"][0]["spans"][0]

    hits = classic.search("PAGE")
    assert [h["page"] for h in hits] == [1, 2, 3]
    assert all(len(h["quads"]) == 1 and len(h["quads"][0]) == 8 for h in hits)
    assert [h["page"] for h in classic.search("page 3", page=3)] == [3]
    assert classic.search("PAGE", case_sensitive=True) == []
    with pytest.raises(quire.QuireError):
        classic.search("x", page=4)


def test_render_jpeg(classic):
    jpeg = classic.render_jpeg(1, quality=80, dpi=36)
    assert jpeg[:3] == b"\xff\xd8\xff" and jpeg[-2:] == b"\xff\xd9"
    gray = classic.render_jpeg(1, format="gray", dpi=36)
    assert gray[:2] == b"\xff\xd8"
    for kwargs in ({"quality": 0}, {"quality": 101}, {"transparent": True}):
        with pytest.raises(quire.QuireError):
            classic.render_jpeg(1, **kwargs)


def test_insert_pages_between_documents_in_threads():
    """insert_pages takes both documents' locks in a fixed order, so two
    threads copying in opposite directions don't deadlock."""
    a = quire.open(FIXTURES / "classic.pdf")
    b = quire.open(FIXTURES / "classic.pdf")
    errors = []

    def copy(dst, src):
        try:
            for _ in range(20):
                dst.insert_pages(1, src, [1])
        except Exception as e:  # noqa: BLE001
            errors.append(e)

    threads = [threading.Thread(target=copy, args=p) for p in ((a, b), (b, a))]
    for t in threads:
        t.start()
    for t in threads:
        t.join(timeout=60)
    assert not any(t.is_alive() for t in threads), "deadlock"
    assert not errors
    assert a.page_count == b.page_count == 23
    a.close()
    b.close()
