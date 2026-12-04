"""Quire: the Quire PDF engine for Python (#146, D149).

A thin layer over libquire, the C ABI (D148)::

    import quire

    with quire.open("in.pdf") as doc:
        doc.rotate([1], 90)
        doc.delete_pages([3])
        open("out.pdf", "wb").write(doc.save(compress_level=6))
        png = doc.render_png(1, dpi=150)
        text = doc.text(1)

Pages are numbered from 1. Errors raise :class:`QuireError`, whose ``code``
is the JS API's (``syntax``, ``password``, ``limit:objects``, ...). Calls
release the GIL, so documents can be worked on in parallel threads; each
document serialises its own calls with a lock.
"""

from __future__ import annotations

import builtins
import ctypes
import json
import os
import threading
from dataclasses import dataclass
from typing import Iterable, Sequence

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


def _pages(pages: Iterable[int]) -> tuple[ctypes.Array, int]:
    values = [int(p) for p in pages]
    for p in values:
        if not 1 <= p <= 0xFFFFFFFF:
            raise QuireError("invalid-argument", "invalid-argument", "page numbers are 1-based")
    return (ctypes.c_uint32 * len(values))(*values), len(values)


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

    def text(self, page: int) -> str:
        """Page ``page``'s text in reading order."""
        buf = _lib.Buffer()
        with self._lock:
            _check(lib.quire_page_text(self._handle(), page, ctypes.byref(buf)))
        return _take(buf).decode("utf-8")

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
            raise QuireError(
                "invalid-argument", "invalid-argument", 'format is "rgba", "rgb", "gray" or "graya"'
            )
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
        raise QuireError("invalid-argument", "invalid-argument", f"{name} is out of range")
    return v


def _u32(v: int, name: str) -> int:
    if not 0 <= v <= 0xFFFFFFFF:
        raise QuireError("invalid-argument", "invalid-argument", f"{name} is out of range")
    return v


def open(source: bytes | bytearray | memoryview | str | os.PathLike, password: str | None = None) -> Document:
    """Open a PDF, a comic book archive (CBZ, CBT) or an image, from bytes
    or a path. ``password`` is the user or owner password of an encrypted
    PDF. The bytes are copied."""
    if isinstance(source, (str, os.PathLike)):
        with builtins.open(source, "rb") as f:
            data = f.read()
    else:
        data = bytes(source)
    out = _lib.Doc()
    pw = password.encode() if password is not None else None
    _check(lib.quire_open(data, len(data), pw, ctypes.byref(out)))
    return Document(out.value)


def merge(docs: Sequence[Document], *, bookmarks: bool = False) -> Document:
    """Every page of ``docs``, in order, as a new document; with
    ``bookmarks``, one outline item per input. The inputs are unchanged."""
    docs = list(docs)
    locks = [d._lock for d in docs]
    # Lock each distinct input once, in a fixed order.
    ordered = sorted({id(lk): lk for lk in locks}.values(), key=id)
    for lk in ordered:
        lk.acquire()
    try:
        handles = (_lib.Doc * len(docs))(*[d._handle() for d in docs])
        out = _lib.Doc()
        _check(lib.quire_merge(handles, len(docs), bookmarks, ctypes.byref(out)))
    finally:
        for lk in reversed(ordered):
            lk.release()
    return Document(out.value)

