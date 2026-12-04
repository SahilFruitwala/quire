"""Quire: the Quire PDF engine for Python (#146, D149).

A thin layer over libquire, the C ABI (D148)::

    import quire

    with quire.open("in.pdf") as doc:
        doc.rotate([1], 90)
        doc.delete_pages([3])
        open("out.pdf", "wb").write(doc.save(compress_level=6))
        png = doc.render_png(1, dpi=150)
        text = doc.text(1)
        hits = doc.search("invoice")

Pages are numbered from 1, everywhere: arguments, and the ``page`` fields
of outline items, links, labels, attachments and search results. Errors raise :class:`QuireError`, whose ``code``
is the JS API's (``syntax``, ``password``, ``limit:objects``, ...). Calls
release the GIL, so documents can be worked on in parallel threads; each
document serialises its own calls with a lock.
"""

from __future__ import annotations

import builtins
import ctypes
import datetime
import json
import math
import os
import threading
from dataclasses import dataclass
from typing import Any, Iterable, Sequence, Union

from . import _lib
from ._lib import lib

__all__ = [
    "Document",
    "Pixmap",
    "QuireError",
    "clear_fonts",
    "merge",
    "open",
    "register_font",
    "version",
]


class QuireError(Exception):
    """An engine error. ``code`` is the JS API's ``QuireError.code``;
    ``status`` the C ABI's status name (``syntax``, ``password``, ...)."""

    def __init__(self, status: str, code: str, message: str):
        super().__init__(f"{code}: {message}")
        self.status = status
        self.code = code
        self.message = message


def _check(status: int) -> None:
    if status == 0:
        return
    code = lib.quire_last_error_code()
    msg = lib.quire_last_error_message()
    raise QuireError(
        _lib.STATUS_NAMES.get(status, str(status)),
        code.decode("utf-8", "replace") if code else "internal",
        msg.decode("utf-8", "replace") if msg else "",
    )


def _take(buf: _lib.Buffer) -> bytes:
    """The buffer's bytes; frees it."""
    try:
        return ctypes.string_at(buf.data, buf.len) if buf.data else b""
    finally:
        lib.quire_buffer_free(ctypes.byref(buf))


def _invalid(message: str) -> QuireError:
    return QuireError("invalid-argument", "invalid-argument", message)


def _pages(pages: Iterable[int]) -> tuple[ctypes.Array, int]:
    values = [int(p) for p in pages]
    for p in values:
        if not 1 <= p <= 0xFFFFFFFF:
            raise _invalid("page numbers are 1-based")
    return (ctypes.c_uint32 * len(values))(*values), len(values)


Pages = Union[str, Iterable[int], None]
"""A page selection: a range string such as ``"1, 3-5, 9-7"`` (ranges may
run backwards), page numbers in the order wanted, or None for every page."""


def _selection(pages: Pages) -> tuple[Any, int, bytes | None]:
    """A selection as the C ABI takes it: (list, count, spec)."""
    if pages is None:
        return None, 0, None
    if isinstance(pages, str):
        return None, 0, pages.encode()
    arr, n = _pages(pages)
    if n == 0:
        raise _invalid("no pages selected")
    return arr, n, None


def _str(v: str | None, name: str) -> bytes | None:
    if v is None:
        return None
    if not isinstance(v, str):
        raise _invalid(f"{name} must be a string")
    return v.encode()


def _date(v: Any, name: str) -> bytes | None:
    """A date as the engine takes it: ISO 8601. An aware datetime is
    written in UTC; a naive one as it is."""
    if isinstance(v, datetime.datetime):
        if v.tzinfo is not None:
            return v.astimezone(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ").encode()
        return v.strftime("%Y-%m-%dT%H:%M:%S").encode()
    if isinstance(v, datetime.date):
        return v.isoformat().encode()
    return _str(v, name)


def _check_keys(d: dict, allowed: Sequence[str], what: str) -> None:
    if not isinstance(d, dict):
        raise _invalid(f"{what} must be a dict")
    unknown = set(d) - set(allowed)
    if unknown:
        raise _invalid(f"unknown {what} field: {', '.join(sorted(unknown))}")


def _view(view: dict | None, what: str) -> tuple[int, tuple[float, float, float, float]]:
    """A view dict (``{"type": "XYZ", "left": 0, "top": 792}``) as a
    QUIRE_VIEW_* value and its four numbers (NaN for null)."""
    if view is None:
        view = {"type": "Fit"}
    if not isinstance(view, dict) or view.get("type") not in _lib.VIEWS:
        raise _invalid(f"{what} must be a dict whose type is one of {', '.join(_lib.VIEWS)}")
    keys = _lib.VIEWS[view["type"]]
    _check_keys(view, ("type", *keys), f"{view['type']} view")
    nums = [math.nan] * 4
    for i, k in enumerate(keys):
        v = view.get(k)
        if v is not None:
            if isinstance(v, bool) or not isinstance(v, (int, float)) or not math.isfinite(v):
                raise _invalid(f"view {k} must be a finite number or None")
            nums[i] = float(v)
    return _lib.VIEW_KINDS[view["type"]], (nums[0], nums[1], nums[2], nums[3])


def _page_target(page: Any, view: dict | None, what: str) -> _lib.Target:
    if isinstance(page, bool) or not isinstance(page, int) or not 1 <= page <= 0xFFFFFFFF:
        raise _invalid(f"{what} page must be a page number (1-based)")
    kind, nums = _view(view, f"{what} view")
    t = _lib.Target()
    t.kind = _lib.TARGET_PAGE
    t.page = page
    t.view = kind
    t.view_nums[:] = nums
    return t


def version() -> str:
    """The engine version, such as ``1.28.0``."""
    return lib.quire_version().decode()


def register_font(slot: str, data: bytes) -> None:
    """Register a substitute font (``.ttf``, ``.otf``, ``.pfb``, ``.pfa``)
    for ``slot`` (``sans``, ``serif-bold``, ``symbol``, ``cjk-japanese``,
    ...), used by every later render in the process. Without one, text in
    fonts that aren't embedded is not drawn."""
    data = bytes(data)
    _check(lib.quire_register_font(slot.encode(), data, len(data)))


def clear_fonts() -> None:
    """Remove every registered substitute font."""
    lib.quire_clear_fonts()


@dataclass(frozen=True)
class Pixmap:
    """A rendered page: ``height`` rows of ``stride`` bytes, top to bottom,
    ``channels`` bytes per pixel in ``format`` (``rgba``, ``rgb``, ``gray``
    or ``graya``; alpha is straight)."""

    width: int
    height: int
    stride: int
    channels: int
    format: str
    samples: bytes


class Document:
    """An open document. Use :func:`open`, :meth:`create` or :func:`merge`.

    Close it with :meth:`close` or a ``with`` block; it is also freed when
    garbage-collected.
    """

    __slots__ = ("_doc", "_lock", "__weakref__")

    def __init__(self, handle: int):
        # Internal: wraps a QuireDoc * the library made.
        self._doc = _lib.Doc(handle)
        self._lock = threading.Lock()

    @classmethod
    def create(cls) -> Document:
        """A new document with no pages."""
        out = _lib.Doc()
        _check(lib.quire_create(ctypes.byref(out)))
        return cls(out.value)

    def close(self) -> None:
        """Free the document. Further calls raise ``ValueError``; closing
        twice is fine."""
        with self._lock:
            if self._doc:
                lib.quire_free(self._doc)
                self._doc = None

    def __enter__(self) -> Document:
        return self

    def __exit__(self, *exc: object) -> None:
        self.close()

    def __del__(self) -> None:
        doc = getattr(self, "_doc", None)
        if doc:
            lib.quire_free(doc)
            self._doc = None

    def _handle(self) -> _lib.Doc:
        if not self._doc:
            raise ValueError("document is closed")
        return self._doc

    # ---- Inspecting ----

    @property
    def page_count(self) -> int:
        n = ctypes.c_uint32()
        with self._lock:
            _check(lib.quire_page_count(self._handle(), ctypes.byref(n)))
        return n.value

    def __len__(self) -> int:
        return self.page_count

    def page_size(self, page: int) -> tuple[float, float]:
        """Page ``page``'s displayed size in points: the crop box after
        rotation, times the user unit."""
        w, h = ctypes.c_double(), ctypes.c_double()
        with self._lock:
            _check(lib.quire_page_size(self._handle(), page, ctypes.byref(w), ctypes.byref(h)))
        return w.value, h.value

    @property
    def warnings(self) -> list[dict]:
        """Problems found while reading, as dicts with ``code``, ``msg`` and,
        when known, ``objId`` and ``offset``. A merged document includes its
        inputs' warnings."""
        buf = _lib.Buffer()
        with self._lock:
            _check(lib.quire_warnings_json(self._handle(), ctypes.byref(buf)))
        return json.loads(_take(buf))

    def _buffer(self, fn: Any, *args: Any) -> bytes:
        """Call ``fn(handle, *args, &buffer)`` under the lock; the bytes."""
        buf = _lib.Buffer()
        with self._lock:
            _check(fn(self._handle(), *args, ctypes.byref(buf)))
        return _take(buf)

    def _json(self, fn: Any, *args: Any) -> Any:
        return json.loads(self._buffer(fn, *args))

    # ---- Text ----

    @staticmethod
    def _text_options(dedupe: bool, ligatures: bool, reading_order: bool) -> _lib.TextOptions:
        o = _lib.TextOptions()
        lib.quire_text_options_init(ctypes.byref(o))
        o.dedupe = dedupe
        o.ligatures = ligatures
        o.reading_order = reading_order
        return o

    def text(
        self,
        page: int,
        *,
        format: str = "text",
        dedupe: bool = True,
        ligatures: bool = False,
        reading_order: bool = True,
        dehyphenate: bool = False,
    ) -> str:
        """Page ``page``'s text: plain text in reading order, each line
        followed by a newline and a blank line after each block; or, with
        ``format="html"``, an HTML fragment with each block, line and styled
        span placed as on the page. ``dedupe`` keeps text drawn twice over
        itself (fake bold) once; ``ligatures`` keeps ligature characters
        instead of spelling them out; ``reading_order`` orders blocks by
        layout (columns) rather than drawing order; ``dehyphenate`` (plain
        text only) joins words broken across lines with a hyphen."""
        if format not in _lib.TEXT_FORMATS:
            raise _invalid('format is "text" or "html"')
        o = self._text_options(dedupe, ligatures, reading_order)
        o.dehyphenate = dehyphenate
        o.format = _lib.TEXT_FORMATS[format]
        return self._buffer(lib.quire_page_text_with, page, ctypes.byref(o)).decode("utf-8")

    def text_page(
        self,
        page: int,
        *,
        chars: bool = False,
        dedupe: bool = True,
        ligatures: bool = False,
        reading_order: bool = True,
    ) -> dict:
        """Page ``page``'s structured text: ``{"width", "height", "blocks"}``,
        blocks of ``lines`` of ``spans`` (runs of one font, size and colour)
        with ``bbox`` es in displayed-page coordinates (points, origin
        top-left, y down, after rotation). With ``chars``, each span lists
        its characters with their ``quad`` and ``origin``. Other options as
        for :meth:`text`."""
        o = self._text_options(dedupe, ligatures, reading_order)
        return self._json(lib.quire_page_text_json, page, ctypes.byref(o), chars)

    def search(self, query: str, *, page: int | None = None, case_sensitive: bool = False) -> list[dict]:
        """Find ``query``: case-insensitive unless ``case_sensitive``,
        whitespace and line breaks matching a space, and a hyphen that ends a
        line optional. Searches every page, or only ``page``. Returns
        ``[{"page", "quads"}]`` in page and reading order, one quad
        (``[x0, y0, x1, y1, x2, y2, x3, y3]``, as :meth:`text_page` gives
        them) per line a match touches."""
        if page is not None and not 1 <= page <= 0xFFFFFFFF:
            raise _invalid("page numbers are 1-based")
        q = _str(query, "query")
        return self._json(lib.quire_search, q, page or 0, case_sensitive)

    # ---- Metadata ----

    _METADATA = (
        ("title", "title"),
        ("author", "author"),
        ("subject", "subject"),
        ("keywords", "keywords"),
        ("creator", "creator"),
        ("producer", "producer"),
        ("creation_date", "creationDate"),
        ("mod_date", "modDate"),
    )

    @property
    def metadata(self) -> dict[str, str]:
        """The metadata: ``title``, ``author``, ``subject``, ``keywords``,
        ``creator``, ``producer``, ``creation_date`` and ``mod_date`` (ISO
        8601 strings), each left out when absent.

        Assigning a dict replaces it: keys given are set, keys left out (or
        None) are removed. Dates may be ``datetime`` objects. To change one
        field: ``doc.metadata = {**doc.metadata, "title": "New"}``."""
        raw = self._json(lib.quire_metadata_json)
        return {py: raw[js] for py, js in self._METADATA if js in raw}

    @metadata.setter
    def metadata(self, values: dict[str, Any]) -> None:
        _check_keys(values, [py for py, _ in self._METADATA], "metadata")
        m = _lib.Metadata()
        for py, _ in self._METADATA:
            v = values.get(py)
            setattr(m, py, _date(v, py) if py.endswith("_date") else _str(v, py))
        with self._lock:
            _check(lib.quire_set_metadata(self._handle(), ctypes.byref(m)))

    # ---- Outline ----

    @property
    def outline(self) -> list[dict]:
        """The outline (bookmarks) as a tree of ``{"id", "title", "open",
        "bold", "italic", "color", "children"}`` items (``id`` when read from
        the file, ``color`` ``[r, g, b]`` when set), each with ``page`` and
        ``view`` (``{"type": "XYZ", "left": ..., "top": ..., "zoom": ...}``),
        ``uri``, ``other: True`` (a target Quire keeps but does not model),
        or none of these.

        Assigning a tree shaped the same way replaces it; ``[]`` removes it.
        Keep ``id`` on items read from this document so they keep what Quire
        does not model. ``view`` defaults to ``{"type": "Fit"}``."""
        return self._json(lib.quire_outline_json)

    @outline.setter
    def outline(self, items: list[dict]) -> None:
        if not isinstance(items, list):
            raise _invalid("outline must be a list")
        flat: list[_lib.OutlineItem] = []
        keys = ("id", "title", "page", "view", "uri", "other", "open", "bold", "italic", "color", "children")
        # Preorder with an explicit stack: deep trees must not overflow.
        stack = [(it, 0) for it in reversed(items)]
        while stack:
            it, level = stack.pop()
            _check_keys(it, keys, "outline item")
            o = _lib.OutlineItem()
            o.title = _str(it.get("title"), "outline item title")
            if o.title is None:
                raise _invalid("outline item title must be a string")
            o.level = level
            ident = it.get("id")
            if ident is not None:
                if isinstance(ident, bool) or not isinstance(ident, int) or not 1 <= ident <= 0xFFFFFFFF:
                    raise _invalid("outline item id must be a positive integer")
                o.id = ident
            for k in ("open", "bold", "italic"):
                v = it.get(k)
                if v is not None and not isinstance(v, bool):
                    raise _invalid(f"outline item {k} must be a bool")
                setattr(o, k, bool(v))
            color = it.get("color")
            if color is not None:
                if not isinstance(color, (list, tuple)) or len(color) != 3:
                    raise _invalid("outline item color must be [r, g, b]")
                o.has_color = True
                o.color[:] = [float(c) for c in color]
            # `is`, not `in (None, False)`: page 0 == False, and must be refused.
            targets = [k for k in ("page", "uri", "other") if it.get(k) is not None and it.get(k) is not False]
            if len(targets) > 1:
                raise _invalid("an outline item has at most one of page, uri and other")
            if targets == ["page"]:
                o.target = _page_target(it["page"], it.get("view"), "outline item")
            elif it.get("view") is not None:
                raise _invalid("outline item view needs page")
            elif targets == ["uri"]:
                o.target.kind = _lib.TARGET_URI
                o.target.uri = _str(it["uri"], "outline item uri")
            elif targets == ["other"]:
                if it["other"] is not True:
                    raise _invalid("outline item other must be True")
                o.target.kind = _lib.TARGET_OTHER
            flat.append(o)
            kids = it.get("children") or []
            if not isinstance(kids, list):
                raise _invalid("outline item children must be a list")
            stack.extend((k, level + 1) for k in reversed(kids))
        arr = (_lib.OutlineItem * len(flat))(*flat)
        with self._lock:
            _check(lib.quire_set_outline(self._handle(), arr, len(flat)))

    # ---- Links ----

    def links(self, page: int) -> list[dict]:
        """The links of page ``page``, in annotation order: ``{"id", "rect",
        ...}`` with ``rect`` ``[x0, y0, x1, y1]`` in PDF points (default user
        space) and the target fields of :attr:`outline` items. ``id`` is
        there when the link can be deleted; named destinations are resolved
        to their page."""
        return self._json(lib.quire_links_json, page)

    def add_link(
        self,
        page: int,
        rect: Sequence[float],
        *,
        to_page: int | None = None,
        view: dict | None = None,
        uri: str | None = None,
    ) -> int:
        """Add a borderless link over ``rect`` (``[x0, y0, x1, y1]`` in PDF
        points) on page ``page``, to ``uri`` or to page ``to_page`` shown as
        ``view`` (default ``{"type": "Fit"}``). Returns its id."""
        if (uri is None) == (to_page is None):
            raise _invalid("a link has exactly one of to_page and uri")
        r = [float(v) for v in rect]
        if len(r) != 4 or not all(math.isfinite(v) for v in r):
            raise _invalid("rect must be [x0, y0, x1, y1] of finite numbers")
        if uri is not None:
            if view is not None:
                raise _invalid("view needs to_page")
            t = _lib.Target()
            t.kind = _lib.TARGET_URI
            t.uri = _str(uri, "uri")
        else:
            t = _page_target(to_page, view, "link")
        out = ctypes.c_uint32()
        with self._lock:
            _check(
                lib.quire_add_link(
                    self._handle(), page, (ctypes.c_double * 4)(*r), ctypes.byref(t), ctypes.byref(out)
                )
            )
        return out.value

    def delete_link(self, page: int, id: int) -> None:
        """Delete link ``id`` (from :meth:`links`) from page ``page``."""
        with self._lock:
            _check(lib.quire_delete_link(self._handle(), page, _u32(id, "id")))

    def destination(self, name: str) -> dict | None:
        """The named destination ``name`` as ``{"page", "view"}``, or None
        when the document has no such name or it leads to no page."""
        return self._json(lib.quire_destination_json, _str(name, "name"))

    # ---- Page labels ----

    @property
    def page_labels(self) -> list[dict]:
        """The page label ranges, by first page: ``{"page", "style",
        "prefix", "start"}``. ``style`` is ``"D"`` (1, 2), ``"R"`` (I, II),
        ``"r"`` (i, ii), ``"A"`` (A … Z, AA) or ``"a"``, or absent for the
        prefix alone; ``start`` is the number of the range's first page.
        ``[]`` when the document has none."""
        return self._json(lib.quire_page_labels_json)

    def page_label(self, page: int) -> str:
        """The label of page ``page`` (``"iv"``, ``"A-3"``). Without page
        labels it is the page number; pages before the first range have an
        empty label."""
        return self._buffer(lib.quire_page_label, page).decode("utf-8")

    def set_page_labels(self, ranges: Sequence[dict]) -> None:
        """Replace the page labels with ``ranges``, shaped like
        :attr:`page_labels` (``start`` defaults to 1); ``[]`` removes them.
        The first range starts at page 1 and the pages increase."""
        out = []
        for g in ranges:
            _check_keys(g, ("page", "style", "prefix", "start"), "page label range")
            r = _lib.PageLabelRange()
            page = g.get("page")
            if isinstance(page, bool) or not isinstance(page, int) or not 1 <= page <= 0xFFFFFFFF:
                raise _invalid("page label range page must be a page number (1-based)")
            r.page = page
            style = g.get("style")
            if style is not None and style not in ("D", "R", "r", "A", "a"):
                raise _invalid('page label style must be "D", "R", "r", "A" or "a"')
            r.style = style.encode() if style else b"\0"
            r.prefix = _str(g.get("prefix"), "page label prefix")
            start = g.get("start", 1)
            if isinstance(start, bool) or not isinstance(start, int) or not 1 <= start <= 0xFFFFFFFF:
                raise _invalid("page label start must be a positive integer")
            r.start = start
            out.append(r)
        arr = (_lib.PageLabelRange * len(out))(*out)
        with self._lock:
            _check(lib.quire_set_page_labels(self._handle(), arr, len(out)))

    # ---- Attachments ----

    @property
    def attachments(self) -> list[dict]:
        """Attached files: ``{"kind", "name", "fileName", ...}`` where
        ``kind`` is ``"embedded"`` (the document's embedded files, by
        ``name``), ``"annotation"`` (a file attachment annotation: ``page``,
        ``id``) or ``"associated"`` (listed only in the catalog's ``/AF``:
        ``id``). Also ``description``, ``mime``, ``size``, ``created``,
        ``modified`` (ISO 8601) and ``relationship`` when the file has them,
        and ``embedded`` (False for a reference to an outside file)."""
        return self._json(lib.quire_attachments_json)

    def attachment(self, ref: str | dict) -> bytes:
        """An attachment's bytes: pass an embedded file's ``name``, or an
        entry from :attr:`attachments`."""
        if isinstance(ref, str):
            return self._buffer(lib.quire_attachment_data, ref.encode(), 0, 0)
        if not isinstance(ref, dict):
            raise _invalid("attachment takes a name or an entry from attachments")
        if ref.get("kind") == "embedded" and isinstance(ref.get("name"), str):
            return self._buffer(lib.quire_attachment_data, ref["name"].encode(), 0, 0)
        ident = ref.get("id")
        if isinstance(ident, bool) or not isinstance(ident, int) or not 1 <= ident <= 0xFFFFFFFF:
            raise _invalid("attachment id must be a positive integer")
        page = ref.get("page", 0)
        if isinstance(page, bool) or not isinstance(page, int) or not 0 <= page <= 0xFFFFFFFF:
            raise _invalid("attachment page must be a page number (1-based)")
        return self._buffer(lib.quire_attachment_data, None, page, ident)

    def add_attachment(
        self,
        name: str,
        data: bytes | bytearray | memoryview,
        *,
        description: str | None = None,
        mime: str | None = None,
        modified: str | datetime.datetime | None = None,
        relationship: str | None = None,
    ) -> None:
        """Embed ``data`` as the file ``name``, replacing an embedded file of
        that name. ``mime`` is a MIME type (``"text/csv"``); ``relationship``
        (``"Source"``, ``"Data"``, ``"Alternative"``, ``"Supplement"``,
        ``"Unspecified"``) also lists the file in the catalog's ``/AF``, as
        PDF/A-3 asks."""
        data = bytes(data)
        o = _lib.AttachOptions()
        o.description = _str(description, "description")
        o.mime = _str(mime, "mime")
        o.modified = _date(modified, "modified")
        o.relationship = _str(relationship, "relationship")
        with self._lock:
            _check(lib.quire_add_attachment(self._handle(), _str(name, "name"), data, len(data), ctypes.byref(o)))

    def remove_attachment(self, name: str) -> None:
        """Remove the embedded file ``name`` (and its ``/AF`` entry)."""
        with self._lock:
            _check(lib.quire_remove_attachment(self._handle(), _str(name, "name")))

    # ---- Editing ----

    def rotate(self, pages: Iterable[int], degrees: int) -> None:
        """Rotate ``pages`` clockwise by ``degrees``, a multiple of 90."""
        arr, n = _pages(pages)
        with self._lock:
            _check(lib.quire_rotate_pages(self._handle(), arr, n, degrees))

    def delete_pages(self, pages: Iterable[int]) -> None:
        arr, n = _pages(pages)
        with self._lock:
            _check(lib.quire_delete_pages(self._handle(), arr, n))

    def reorder(self, order: Sequence[int]) -> None:
        """Put the pages in ``order``, which names every page once."""
        arr, n = _pages(order)
        with self._lock:
            _check(lib.quire_reorder_pages(self._handle(), arr, n))

    def insert_blank_page(self, at: int, width: float | None = None, height: float | None = None) -> None:
        """Insert a blank page so it becomes page ``at`` (``page_count + 1``
        appends). Without ``width`` and ``height`` (points) it takes the
        displayed size of the page it goes before, or of the last page when
        appending."""
        if (width is None) != (height is None):
            raise _invalid("give both width and height, or neither")
        with self._lock:
            _check(lib.quire_insert_blank_page(self._handle(), at, width or 0.0, height or 0.0))

    def insert_pages(self, at: int, source: Document, pages: Pages = None) -> None:
        """Copy pages of ``source`` (a selection; every page by default) so
        the first becomes page ``at`` (``page_count + 1`` appends).
        ``source`` may be this document: the copies then share the
        originals' content. Content, fonts and images are copied once per
        call; each copy gets its own annotations. Links to pages not copied,
        and form widgets, are left out (see :attr:`warnings`)."""
        if not isinstance(source, Document):
            raise _invalid("source must be a Document")
        arr, n, spec = _selection(pages)
        with _locked([self, source]):
            _check(lib.quire_insert_pages(self._handle(), at, source._handle(), arr, n, spec))

    # ---- Saving ----

    def save(
        self,
        *,
        compress_level: int = 0,
        classic_xref: bool = False,
        image_quality: int = 0,
        max_dpi: int = 150,
        grayscale_images: bool = False,
        grayscale_content: bool = False,
        clean: bool = False,
        subset_fonts: bool = False,
        incremental: bool = False,
    ) -> bytes:
        """The document as PDF bytes. ``compress_level`` 1–9 compresses
        losslessly; ``image_quality`` 1–100 re-encodes photos, downsampled
        above ``max_dpi`` (0 keeps resolution); ``subset_fonts`` needs
        ``compress_level``; ``classic_xref`` writes a table without object
        streams."""
        o = _lib.SaveOptions()
        lib.quire_save_options_init(ctypes.byref(o))
        o.compress_level = _u8(compress_level, "compress_level")
        o.classic_xref = classic_xref
        o.image_quality = _u8(image_quality, "image_quality")
        o.max_dpi = _u32(max_dpi, "max_dpi")
        o.grayscale_images = grayscale_images
        o.grayscale_content = grayscale_content
        o.clean = clean
        o.subset_fonts = subset_fonts
        o.incremental = incremental
        buf = _lib.Buffer()
        with self._lock:
            _check(lib.quire_save(self._handle(), ctypes.byref(o), ctypes.byref(buf)))
        return _take(buf)

    # ---- Rendering ----

    def render(
        self,
        page: int,
        *,
        scale: float = 1.0,
        dpi: float | None = None,
        width: int | None = None,
        height: int | None = None,
        format: str = "rgba",
        background: tuple[float, float, float] = (1.0, 1.0, 1.0),
        transparent: bool = False,
        annotations: bool = True,
    ) -> Pixmap:
        """Render page ``page`` to pixels. ``dpi`` overrides ``scale``
        (pixels per point); ``width`` and/or ``height`` fit the page into
        that many pixels and override both."""
        o = self._render_options(scale, dpi, width, height, format, background, transparent, annotations)
        pm = _lib.Pixmap()
        with self._lock:
            _check(lib.quire_render_page(self._handle(), page, ctypes.byref(o), ctypes.byref(pm)))
        samples = _take(pm.pixels)
        return Pixmap(pm.width, pm.height, pm.stride, pm.channels, format, samples)

    def render_png(self, page: int, **options: object) -> bytes:
        """Render page ``page`` as a PNG file; options as for :meth:`render`."""
        o = self._render_options(**_render_kwargs(options))
        buf = _lib.Buffer()
        with self._lock:
            _check(lib.quire_render_page_png(self._handle(), page, ctypes.byref(o), ctypes.byref(buf)))
        return _take(buf)

    def render_svg(self, page: int, *, annotations: bool = True, raster_dpi: float = 150.0) -> str:
        """Page ``page`` as an SVG document: paths as vectors, text as glyph
        shapes, images as embedded PNGs, and shadings and soft masks as
        images at ``raster_dpi``."""
        buf = _lib.Buffer()
        with self._lock:
            _check(lib.quire_render_page_svg(self._handle(), page, annotations, raster_dpi, ctypes.byref(buf)))
        return _take(buf).decode("utf-8")

    def to_vector_pdf(
        self, pages: Iterable[int] | None = None, *, annotations: bool = True, raster_dpi: float = 150.0
    ) -> Document:
        """``pages`` (every page by default) drawn into a new document as
        plain drawing commands, each upright at its displayed size. Fonts,
        annotations, forms and links aren't carried; text becomes glyph
        shapes."""
        if pages is None:
            arr, n = None, 0
        else:
            arr, n = _pages(pages)
        out = _lib.Doc()
        with self._lock:
            _check(lib.quire_pages_to_pdf(self._handle(), arr, n, annotations, raster_dpi, ctypes.byref(out)))
        return Document(out.value)

    def render_jpeg(self, page: int, quality: int = 85, **options: object) -> bytes:
        """Render page ``page`` as a JPEG file at ``quality`` 1–100; options
        as for :meth:`render`, except ``transparent``. The gray formats give
        a grayscale JPEG, the others RGB."""
        o = self._render_options(**_render_kwargs(options))
        if not 1 <= quality <= 100:
            raise _invalid("quality must be 1-100")
        buf = _lib.Buffer()
        with self._lock:
            _check(lib.quire_render_page_jpeg(self._handle(), page, ctypes.byref(o), quality, ctypes.byref(buf)))
        return _take(buf)

    @staticmethod
    def _render_options(
        scale: float = 1.0,
        dpi: float | None = None,
        width: int | None = None,
        height: int | None = None,
        format: str = "rgba",
        background: tuple[float, float, float] = (1.0, 1.0, 1.0),
        transparent: bool = False,
        annotations: bool = True,
    ) -> _lib.RenderOptions:
        o = _lib.RenderOptions()
        lib.quire_render_options_init(ctypes.byref(o))
        if format not in _lib.PIXELS:
            raise _invalid('format is "rgba", "rgb", "gray" or "graya"')
        o.scale = scale
        o.dpi = dpi or 0.0
        o.width = _u32(width or 0, "width")
        o.height = _u32(height or 0, "height")
        o.format = _lib.PIXELS[format]
        r, g, b = background
        o.background[:] = (r, g, b)
        o.transparent = transparent
        o.annotations = annotations
        return o


_RENDER_KEYS = ("scale", "dpi", "width", "height", "format", "background", "transparent", "annotations")


def _render_kwargs(options: dict) -> dict:
    unknown = set(options) - set(_RENDER_KEYS)
    if unknown:
        raise TypeError(f"unexpected render options: {', '.join(sorted(unknown))}")
    return options


def _u8(v: int, name: str) -> int:
    if not 0 <= v <= 0xFF:
        raise _invalid(f"{name} is out of range")
    return v


def _u32(v: int, name: str) -> int:
    if not 0 <= v <= 0xFFFFFFFF:
        raise _invalid(f"{name} is out of range")
    return v


def open(
    source: bytes | bytearray | memoryview | str | os.PathLike,
    password: str | None = None,
    *,
    strict: bool = False,
    format: str = "auto",
    limits: dict[str, int] | None = None,
) -> Document:
    """Open a PDF, a comic book archive (CBZ, CBT) or an image, from bytes
    or a path. ``password`` is the user or owner password of an encrypted
    PDF. The bytes are copied.

    ``strict`` fails on the first problem a lenient read would repair, with
    the warning's code as the error's ``code``. ``format`` is ``"auto"``
    (detected from the bytes), ``"pdf"``, ``"cbz"``, ``"cbt"`` or
    ``"image"``. ``limits`` overrides resource limits by name:
    ``max_file_size``, ``max_objects``, ``max_decoded_per_stream``,
    ``max_decoded_per_document``, ``max_nesting_depth``,
    ``max_ref_chain_depth``, ``max_xref_sections``,
    ``max_warnings_per_code``."""
    if isinstance(source, (str, os.PathLike)):
        with builtins.open(source, "rb") as f:
            data = f.read()
    else:
        data = bytes(source)
    o = _lib.OpenOptions()
    lib.quire_open_options_init(ctypes.byref(o))
    o.strict = strict
    if format not in _lib.FORMATS:
        raise _invalid('format is "auto", "pdf", "cbz", "cbt" or "image"')
    o.format = _lib.FORMATS[format]
    o.password = _str(password, "password")
    if limits is not None:
        _check_keys(limits, _lib.LIMITS, "limit")
        for k, v in limits.items():
            bits = 32 if k in ("max_nesting_depth", "max_ref_chain_depth", "max_xref_sections") else 64
            if isinstance(v, bool) or not isinstance(v, int) or not 0 <= v < 1 << bits:
                raise _invalid(f"limit {k} must be a non-negative integer below 2**{bits}")
            setattr(o, k, v)
    out = _lib.Doc()
    _check(lib.quire_open_with(data, len(data), ctypes.byref(o), ctypes.byref(out)))
    return Document(out.value)


class _locked:
    """Hold the locks of ``docs``, each distinct one once, in a fixed order."""

    def __init__(self, docs: Sequence[Document]):
        self._locks = sorted({id(d._lock): d._lock for d in docs}.values(), key=id)

    def __enter__(self) -> None:
        for lk in self._locks:
            lk.acquire()

    def __exit__(self, *exc: object) -> None:
        for lk in reversed(self._locks):
            lk.release()


MergeInput = Union[Document, dict]


def merge(inputs: Sequence[MergeInput], *, bookmarks: bool = False) -> Document:
    """The pages of ``inputs``, in order, as a new document. Each input is a
    :class:`Document` (every page) or a dict ``{"doc", "pages", "title"}``:
    ``pages`` a selection (a range string such as ``"1, 3-5"`` or page
    numbers, repeats allowed), ``title`` the input's bookmark title. With
    ``bookmarks``, one outline item per input. The inputs are unchanged;
    a document may be given more than once."""
    docs: list[Document] = []
    structs = []
    for item in inputs:
        if isinstance(item, Document):
            doc, pages, title = item, None, None
        else:
            _check_keys(item, ("doc", "pages", "title"), "merge input")
            doc, pages, title = item.get("doc"), item.get("pages"), item.get("title")
            if not isinstance(doc, Document):
                raise _invalid("merge input doc must be a Document")
        arr, n, spec = _selection(pages)
        m = _lib.MergeInput()
        m.pages = ctypes.cast(arr, ctypes.POINTER(ctypes.c_uint32)) if arr is not None else None
        m.page_count = n
        m.spec = spec
        m.title = _str(title, "title")
        # `arr` must outlive the call: the struct holds a bare pointer.
        structs.append((m, arr))
        docs.append(doc)
    if not docs:
        raise _invalid("no documents to merge")
    out = _lib.Doc()
    with _locked(docs):
        for (m, _), d in zip(structs, docs):
            m.doc = d._handle().value
        arr = (_lib.MergeInput * len(structs))(*[m for m, _ in structs])
        _check(lib.quire_merge_with(arr, len(structs), bookmarks, ctypes.byref(out)))
    return Document(out.value)
