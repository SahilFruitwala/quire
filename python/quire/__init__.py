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

import base64
import builtins
import contextlib
import ctypes
import datetime
import json
import math
import os
import re
import struct
import threading
from dataclasses import dataclass
from typing import Any, Iterable, Iterator, Sequence, Union

from . import _lib, _search, _wire
from ._lib import lib
from ._wire import PdfName, PdfRef, PdfStream, PdfString

__all__ = [
    "Document",
    "Drawing",
    "PdfName",
    "PdfRef",
    "PdfStream",
    "PdfString",
    "Pixmap",
    "PixmapView",
    "PreparedSignature",
    "QuireError",
    "barcode",
    "clear_fonts",
    "from_images",
    "merge",
    "open",
    "read_barcodes",
    "register_font",
    "target_ladder",
    "verify_signatures",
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


def _strs(values: Any, name: str) -> tuple[Any, int]:
    """A C array of UTF-8 strings and its length; ``(None, 0)`` for None."""
    if values is None:
        return None, 0
    if isinstance(values, (str, bytes)) or not isinstance(values, (list, tuple)):
        raise _invalid(f"{name} must be a list of strings")
    enc = [_str(v, name) for v in values]
    if any(v is None for v in enc):
        raise _invalid(f"{name} must be a list of strings")
    return (ctypes.c_char_p * len(enc))(*enc), len(enc)


def _nums(values: Sequence[Any], n: int | None, name: str) -> list[float]:
    """``values`` as finite floats, ``n`` of them when given."""
    if isinstance(values, (str, bytes)) or not isinstance(values, (list, tuple)):
        raise _invalid(f"{name} must be a list of numbers")
    if n is not None and len(values) != n:
        raise _invalid(f"{name} must have {n} numbers")
    out = []
    for v in values:
        if isinstance(v, bool) or not isinstance(v, (int, float)) or not math.isfinite(v):
            raise _invalid(f"{name} must be finite numbers")
        out.append(float(v))
    return out


def _doubles(values: list[float]) -> Any:
    return (ctypes.c_double * len(values))(*values) if values else None


def _pdf_date(v: Any, name: str) -> bytes | None:
    """An annotation date as a PDF date string; datetimes in UTC (naive
    ones as they are)."""
    if isinstance(v, datetime.datetime):
        if v.tzinfo is not None:
            v = v.astimezone(datetime.timezone.utc)
            return v.strftime("D:%Y%m%d%H%M%SZ").encode()
        return v.strftime("D:%Y%m%d%H%M%S").encode()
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


def _c_text(v: Any, name: str) -> bytes:
    """``v`` as a C string, which a NUL would cut short."""
    if not isinstance(v, str) or "\0" in v:
        raise _invalid(f"{name} must be a string without NUL characters")
    return v.encode()


def _barcode_options(correction: str | None, quiet_zone: int | None) -> _lib.BarcodeOptions:
    o = _lib.BarcodeOptions()
    lib.quire_barcode_options_init(ctypes.byref(o))
    if correction is not None:
        if correction not in _lib.BARCODE_CORRECTIONS:
            raise _invalid('correction is "low", "medium", "quartile" or "high"')
        o.correction = _lib.BARCODE_CORRECTIONS[correction]
    if quiet_zone is not None:
        if isinstance(quiet_zone, bool) or not isinstance(quiet_zone, int) or not 0 <= quiet_zone <= 100:
            raise _invalid("quiet_zone is 0 to 100 modules")
        o.quiet_zone = quiet_zone
    return o


def _barcode_read_options(
    kinds: Sequence[str] | None, max: int, keep: list[Any], dpi: float | None = None
) -> _lib.BarcodeReadOptions:
    o = _lib.BarcodeReadOptions()
    lib.quire_barcode_read_options_init(ctypes.byref(o))
    arr, count = _strs(kinds, "kinds")
    if count:
        if any("\0" in k for k in kinds):
            raise _invalid("kinds must be barcode kind names")
        keep.append(arr)
        o.kinds, o.kind_count = arr, count
    if isinstance(max, bool) or not isinstance(max, int) or not 0 <= max <= 0xFFFFFFFF:
        raise _invalid("max must be a non-negative integer")
    o.max = max
    if dpi is not None:
        if isinstance(dpi, bool) or not isinstance(dpi, (int, float)):
            raise _invalid("dpi must be a number")
        o.dpi = dpi
    return o


def barcode(kind: str, text: str, *, correction: str | None = None, quiet_zone: int | None = None) -> dict:
    """The modules of a barcode, to draw it yourself (to put one on a page,
    use :meth:`Drawing.barcode`): ``{"kind", "text", "width", "height",
    "modules"}``. ``modules`` is ``width * height`` characters, row by row,
    ``"1"`` for dark and ``"0"`` for light, quiet zone included; ``height``
    is 1 for linear kinds. ``text`` is as encoded, with any check digit or
    start and stop letters added. Arguments are as for
    :meth:`Drawing.barcode`."""
    o = _barcode_options(correction, quiet_zone)
    buf = _lib.Buffer()
    _check(lib.quire_barcode_json(_c_text(kind, "kind"), _c_text(text, "text"), ctypes.byref(o), ctypes.byref(buf)))
    return json.loads(_take(buf))


def read_barcodes(
    gray: bytes | bytearray | memoryview,
    width: int,
    height: int,
    *,
    kinds: Sequence[str] | None = None,
    max: int = 256,
) -> list[dict]:
    """The barcodes in a gray image of ``width * height`` bytes, row by row,
    0 for black. Returns ``[{"kind", "text", "rect"}]`` top to bottom, then
    left to right, with ``rect`` ``[x0, y0, x1, y1]`` in pixels and
    approximate. ``kinds`` names the kinds to look for (default: all) and
    ``max`` is the most returned."""
    if not isinstance(gray, (bytes, bytearray, memoryview)):
        raise _invalid("gray must be bytes")
    data = bytes(gray)
    width, height = _u32(width, "width"), _u32(height, "height")
    if len(data) != width * height:
        raise _invalid("gray must be width * height bytes")
    keep: list[Any] = []
    o = _barcode_read_options(kinds, max, keep)
    buf = _lib.Buffer()
    _check(lib.quire_read_barcodes_json(data, width, height, ctypes.byref(o), ctypes.byref(buf)))
    return json.loads(_take(buf))


def version() -> str:
    """The engine version, such as ``1.28.0``."""
    return lib.quire_version().decode()


def target_ladder() -> list[dict]:
    """The lossy steps ``save_to_target`` tries, as the JS ``targetLadder()``."""
    buf = _lib.Buffer()
    _check(lib.quire_target_ladder_json(ctypes.byref(buf)))
    return json.loads(_take(buf))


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


class PixmapView:
    """A zero-copy view of a rendered page in its :class:`Document`'s pixel
    buffer (D159). Access :attr:`data` as a :class:`memoryview`; it stays
    valid until the next :meth:`Document.render_page_view` on that document
    or :meth:`Document.close`, after which reading :attr:`data` raises
    :class:`QuireError` with code ``"stale"``."""

    __slots__ = ("width", "height", "stride", "channels", "format", "_doc", "_gen", "_ptr", "_len")

    def __init__(
        self,
        doc: Document,
        gen: int,
        ptr: int | None,
        length: int,
        width: int,
        height: int,
        stride: int,
        channels: int,
        format: str,
    ):
        self.width = width
        self.height = height
        self.stride = stride
        self.channels = channels
        self.format = format
        self._doc = doc
        self._gen = gen
        self._ptr = ptr
        self._len = length

    @property
    def data(self) -> memoryview:
        if not self._doc._doc or self._doc._renders != self._gen:
            raise QuireError(
                "stale",
                "stale",
                "these pixels were replaced by a later render_page_view of this Document, or it was closed",
            )
        if not self._ptr or self._len == 0:
            return memoryview(b"")
        buf = (ctypes.c_uint8 * self._len).from_address(self._ptr)
        return memoryview(buf)


class Drawing:
    """A chainable sequence of vector, text and image commands (#139, D128).
    Apply to a page with :meth:`Document.draw`."""

    __slots__ = ("_ptr",)

    def __init__(self) -> None:
        self._ptr: Any = _lib.DrawingPtr(lib.quire_drawing_new())

    def close_handle(self) -> None:
        if self._ptr:
            lib.quire_drawing_free(self._ptr)
            self._ptr = None

    def __enter__(self) -> Drawing:
        return self

    def __exit__(self, *exc: object) -> None:
        self.close_handle()

    def __del__(self) -> None:
        if getattr(self, "_ptr", None):
            lib.quire_drawing_free(self._ptr)
            self._ptr = None

    def _handle(self) -> Any:
        if not self._ptr:
            raise ValueError("drawing is closed")
        return self._ptr

    def move_to(self, x: float, y: float) -> Drawing:
        _check(lib.quire_drawing_move_to(self._handle(), float(x), float(y)))
        return self

    def line_to(self, x: float, y: float) -> Drawing:
        _check(lib.quire_drawing_line_to(self._handle(), float(x), float(y)))
        return self

    def curve_to(self, x1: float, y1: float, x2: float, y2: float, x3: float, y3: float) -> Drawing:
        _check(lib.quire_drawing_curve_to(self._handle(), float(x1), float(y1), float(x2), float(y2), float(x3), float(y3)))
        return self

    def close(self) -> Drawing:
        _check(lib.quire_drawing_close(self._handle()))
        return self

    def rect(self, x: float, y: float, w: float, h: float) -> Drawing:
        _check(lib.quire_drawing_rect(self._handle(), float(x), float(y), float(w), float(h)))
        return self

    def fill(self, rule: str = "nonzero") -> Drawing:
        if rule not in _lib.FILL_RULES:
            raise _invalid('rule must be "nonzero" or "evenodd"')
        _check(lib.quire_drawing_fill(self._handle(), _lib.FILL_RULES[rule]))
        return self

    def stroke(self) -> Drawing:
        _check(lib.quire_drawing_stroke(self._handle()))
        return self

    def fill_stroke(self, rule: str = "nonzero") -> Drawing:
        if rule not in _lib.FILL_RULES:
            raise _invalid('rule must be "nonzero" or "evenodd"')
        _check(lib.quire_drawing_fill_stroke(self._handle(), _lib.FILL_RULES[rule]))
        return self

    def clip(self, rule: str = "nonzero") -> Drawing:
        if rule not in _lib.FILL_RULES:
            raise _invalid('rule must be "nonzero" or "evenodd"')
        _check(lib.quire_drawing_clip(self._handle(), _lib.FILL_RULES[rule]))
        return self

    def save(self) -> Drawing:
        _check(lib.quire_drawing_save(self._handle()))
        return self

    def restore(self) -> Drawing:
        _check(lib.quire_drawing_restore(self._handle()))
        return self

    def transform(self, matrix: Sequence[float]) -> Drawing:
        nums = _nums(matrix, 6, "matrix")
        m = (ctypes.c_double * 6)(*nums)
        _check(lib.quire_drawing_transform(self._handle(), ctypes.byref(m)))
        return self

    @staticmethod
    def _color_args(color: float | Sequence[float]) -> tuple[int, float, float, float, float]:
        if isinstance(color, (int, float)) and not isinstance(color, bool):
            return 1, float(color), 0.0, 0.0, 0.0
        if isinstance(color, (list, tuple)) and len(color) in (1, 3, 4):
            nums = _nums(color, len(color), "color")
            padded = list(nums) + [0.0] * (4 - len(nums))
            return len(nums), padded[0], padded[1], padded[2], padded[3]
        raise _invalid("color must be a gray number or a sequence of 1, 3 or 4 numbers")

    def fill_color(self, color: float | Sequence[float]) -> Drawing:
        n, c0, c1, c2, c3 = self._color_args(color)
        _check(lib.quire_drawing_fill_color(self._handle(), n, c0, c1, c2, c3))
        return self

    def stroke_color(self, color: float | Sequence[float]) -> Drawing:
        n, c0, c1, c2, c3 = self._color_args(color)
        _check(lib.quire_drawing_stroke_color(self._handle(), n, c0, c1, c2, c3))
        return self

    def line_width(self, width: float) -> Drawing:
        _check(lib.quire_drawing_line_width(self._handle(), float(width)))
        return self

    def line_cap(self, cap: int) -> Drawing:
        _check(lib.quire_drawing_line_cap(self._handle(), _u8(cap, "cap")))
        return self

    def line_join(self, join: int) -> Drawing:
        _check(lib.quire_drawing_line_join(self._handle(), _u8(join, "join")))
        return self

    def miter_limit(self, limit: float) -> Drawing:
        _check(lib.quire_drawing_miter_limit(self._handle(), float(limit)))
        return self

    def dash(self, pattern: Sequence[float] = (), phase: float = 0.0) -> Drawing:
        vals = [float(x) for x in pattern]
        arr = (ctypes.c_double * len(vals))(*vals) if vals else None
        _check(lib.quire_drawing_dash(self._handle(), arr, len(vals), float(phase)))
        return self

    def opacity(self, fill: float, stroke: float | None = None) -> Drawing:
        s = fill if stroke is None else stroke
        _check(lib.quire_drawing_opacity(self._handle(), float(fill), float(s)))
        return self

    def blend_mode(self, mode: str) -> Drawing:
        _check(lib.quire_drawing_blend_mode(self._handle(), _str(mode, "mode")))
        return self

    def image(self, data: bytes | bytearray | memoryview, rect: Sequence[float], *, fit: str = "contain") -> Drawing:
        if fit not in _lib.IMAGE_FITS:
            raise _invalid('fit must be "contain" or "fill"')
        raw = bytes(data)
        nums = _nums(rect, 4, "rect")
        r = (ctypes.c_double * 4)(*nums)
        _check(lib.quire_drawing_image(self._handle(), raw, len(raw), ctypes.byref(r), _lib.IMAGE_FITS[fit]))
        return self

    def barcode(
        self,
        kind: str,
        text: str,
        rect: Sequence[float],
        *,
        correction: str | None = None,
        quiet_zone: int | None = None,
    ) -> Drawing:
        """A barcode holding ``text``, as black bars in ``rect`` ``[x0, y0,
        x1, y1]``. 2D kinds keep square modules and are centred in it; linear
        kinds fill it. No background is painted. ``kind`` is ``"qrcode"``,
        ``"datamatrix"``, ``"aztec"``, ``"pdf417"``, ``"code128"``,
        ``"code93"``, ``"code39"``, ``"codabar"``, ``"itf"``, ``"ean13"``,
        ``"ean8"``, ``"upca"`` or ``"upce"``. ``correction`` (``"low"``,
        ``"medium"``, ``"quartile"`` or ``"high"``) is for QR, Aztec and
        PDF417; ``quiet_zone`` is the margin in modules, 0 to 100. Both
        default to what suits the kind."""
        o = _barcode_options(correction, quiet_zone)
        r = (ctypes.c_double * 4)(*_nums(rect, 4, "rect"))
        _check(
            lib.quire_drawing_barcode(
                self._handle(), _c_text(kind, "kind"), _c_text(text, "text"), ctypes.byref(r), ctypes.byref(o)
            )
        )
        return self

    def text(
        self,
        x: float,
        y: float,
        text: str,
        *,
        font: str | int = "Helvetica",
        size: float = 12.0,
    ) -> Drawing:
        if isinstance(font, int) and not isinstance(font, bool):
            has_id, fid, std = True, _u32(font, "font"), None
        elif isinstance(font, str):
            has_id, fid, std = False, 0, font.encode()
        else:
            raise _invalid("font must be a font id from add_font or a standard font name")
        _check(lib.quire_drawing_text(self._handle(), float(x), float(y), _str(text, "text"), has_id, fid, std, float(size)))
        return self


class PreparedSignature:
    """A prepared PAdES signature waiting for signature bytes (D38)."""

    __slots__ = ("_ptr",)

    def __init__(self, handle: int) -> None:
        self._ptr: Any = _lib.PreparedSigPtr(handle)

    def close(self) -> None:
        if self._ptr:
            lib.quire_signature_free(self._ptr)
            self._ptr = None

    def __enter__(self) -> PreparedSignature:
        return self

    def __exit__(self, *exc: object) -> None:
        self.close()

    def __del__(self) -> None:
        if getattr(self, "_ptr", None):
            lib.quire_signature_free(self._ptr)
            self._ptr = None

    def _handle(self) -> Any:
        if not self._ptr:
            raise ValueError("prepared signature is closed")
        return self._ptr

    @property
    def signed_attributes(self) -> bytes:
        buf = _lib.Buffer()
        _check(lib.quire_signature_signed_attributes(self._handle(), ctypes.byref(buf)))
        return _take(buf)

    @property
    def digest_algorithm(self) -> str:
        raw = lib.quire_signature_digest_algorithm(self._handle())
        return raw.decode("utf-8") if raw else ""

    @property
    def key_type(self) -> str:
        raw = lib.quire_signature_key_type(self._handle())
        return raw.decode("utf-8") if raw else ""

    def timestamp_request(self, signature: bytes | bytearray | memoryview) -> bytes:
        raw = bytes(signature)
        buf = _lib.Buffer()
        _check(lib.quire_signature_timestamp_request(self._handle(), raw, len(raw), ctypes.byref(buf)))
        return _take(buf)

    def finish(
        self,
        signature: bytes | bytearray | memoryview,
        timestamp_response: bytes | bytearray | memoryview | None = None,
    ) -> bytes:
        raw = bytes(signature)
        ts = bytes(timestamp_response) if timestamp_response is not None else b""
        buf = _lib.Buffer()
        _check(
            lib.quire_signature_finish(
                self._handle(),
                raw,
                len(raw),
                ts if ts else None,
                len(ts),
                ctypes.byref(buf),
            )
        )
        return _take(buf)


class Document:
    """An open document. Use :func:`open`, :meth:`create`, :func:`merge` or
    :func:`from_images`.

    Close it with :meth:`close` or a ``with`` block; it is also freed when
    garbage-collected.
    """

    __slots__ = ("_doc", "_lock", "_renders", "_recording", "_grouped", "__weakref__")

    def __init__(self, handle: int):
        # Internal: wraps a QuireDoc * the library made.
        self._doc = _lib.Doc(handle)
        # Reentrant: :meth:`edit` holds it while its block calls methods.
        self._lock = threading.RLock()
        self._renders = 0
        self._recording = False  # undo is on
        self._grouped = False  # inside :meth:`edit`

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

    @contextlib.contextmanager
    def _choosing(self, layers: dict[int, bool] | None) -> Iterator[None]:
        """``layers`` chosen on the handle for the renders inside, then
        reset. Enter it with the lock held."""
        if layers is None:
            yield
            return
        ids, shown, n = _layer_arrays(layers, "layers")
        _check(lib.quire_set_render_layers(self._handle(), ids, shown, n))
        try:
            yield
        finally:
            lib.quire_set_render_layers(self._handle(), None, None, 0)

    # ---- Undo (D297) ----

    def enable_undo(self, max_steps: int = 100) -> None:
        """Record edits from now on so they can be undone, keeping at most
        ``max_steps`` steps; the oldest are dropped. Edits made before can't
        be undone. Called again, it changes the limit and keeps the newest
        steps; 0 turns undo off and forgets all steps.

        Each editing method call is one step, and :meth:`edit` makes several
        calls one. What a step replaced, redacted content included, stays in
        memory while the step does. :meth:`add_font` and signing are not
        steps, and :attr:`warnings` are not undone."""
        with self._lock:
            _check(lib.quire_enable_undo(self._handle(), _u32(max_steps, "max_steps")))
            self._recording = max_steps > 0

    def undo(self) -> bool:
        """Undo the last step; False when there is none or undo is off."""
        done = ctypes.c_bool()
        with self._lock:
            _check(lib.quire_undo(self._handle(), ctypes.byref(done)))
        return done.value

    def redo(self) -> bool:
        """Redo the step last undone; False when there is none (a new edit
        forgets the undone steps)."""
        done = ctypes.c_bool()
        with self._lock:
            _check(lib.quire_redo(self._handle(), ctypes.byref(done)))
        return done.value

    def _steps(self) -> tuple[int, int]:
        undo, redo = ctypes.c_size_t(), ctypes.c_size_t()
        with self._lock:
            _check(lib.quire_undo_steps(self._handle(), ctypes.byref(undo), ctypes.byref(redo)))
        return undo.value, redo.value

    @property
    def undo_steps(self) -> int:
        """How many steps :meth:`undo` can undo."""
        return self._steps()[0]

    @property
    def redo_steps(self) -> int:
        """How many steps :meth:`redo` can redo."""
        return self._steps()[1]

    @contextlib.contextmanager
    def edit(self) -> Iterator[Document]:
        """Make every edit in the ``with`` block one undo step::

            with doc.edit():
                doc.rotate([1], 90)
                doc.delete_pages([2])

        When the block raises, its edits are reverted and the exception goes
        on. Needs :meth:`enable_undo`. Blocks don't nest, and ``undo``,
        ``redo`` and ``enable_undo`` raise inside one. Other threads using
        this document wait until the block ends."""
        with self._lock:
            _check(lib.quire_begin_edit(self._handle()))
            self._grouped = True
            keep = False
            try:
                yield self
                keep = True
            finally:
                self._grouped = False
                # Closed in the block: nothing is left to end.
                if self._doc:
                    _check(lib.quire_end_edit(self._doc, keep))

    @contextlib.contextmanager
    def _one_step(self) -> Iterator[None]:
        """The edits inside as one undo step; what they did before failing
        stays, as without undo. Enter it with the lock held."""
        if not self._recording or self._grouped:
            yield
            return
        _check(lib.quire_begin_edit(self._handle()))
        try:
            yield
        finally:
            _check(lib.quire_end_edit(self._handle(), True))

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

    def tables(
        self,
        page: int,
        *,
        dedupe: bool = True,
        ligatures: bool = False,
        borderless: bool = False,
    ) -> list[dict]:
        """Page ``page``'s tables, top to bottom: ruled grids and tables with
        horizontal rules only, and with ``borderless`` also columns set apart
        by space alone. Each is ``{"bbox", "borders", "columnCount", "rows",
        "cells"}``: ``borders`` is ``"grid"``, ``"rows"`` or ``"none"``;
        ``rows`` holds the text of every position (a merged cell's at its top
        left, ``""`` at the others); and each cell is ``{"row", "column",
        "rowSpan", "columnSpan", "bbox", "text"}``, 0-based, its lines joined
        by ``"\n"``. Boxes are in displayed-page coordinates, as
        :meth:`text_page` gives them. ``dedupe`` and ``ligatures`` as for
        :meth:`text`."""
        o = _lib.TableOptions()
        lib.quire_table_options_init(ctypes.byref(o))
        o.dedupe = dedupe
        o.ligatures = ligatures
        o.borderless = borderless
        return self._json(lib.quire_page_tables_json, page, ctypes.byref(o))

    def markdown(
        self,
        page: int,
        *,
        dedupe: bool = True,
        ligatures: bool = False,
        reading_order: bool = True,
        borderless: bool = False,
        tables: bool = True,
    ) -> str:
        """Page ``page`` as GitHub Flavored Markdown: headings, paragraphs,
        lists, tables, code blocks, bold, italic, and web and mail links.
        Text is escaped so that it can't add markup. ``""`` for a page with
        no text, else ending in one newline. ``borderless`` as for
        :meth:`tables`; ``tables=False`` leaves the text of tables as
        paragraphs; other options as for :meth:`text`."""
        o = _lib.MarkdownOptions()
        lib.quire_markdown_options_init(ctypes.byref(o))
        o.dedupe = dedupe
        o.ligatures = ligatures
        o.reading_order = reading_order
        o.borderless = borderless
        o.tables = tables
        return self._buffer(lib.quire_page_markdown, page, ctypes.byref(o)).decode("utf-8")

    def to_docx(
        self,
        pages: Iterable[int] | None = None,
        *,
        mode: str = "auto",
        page_breaks: bool = True,
        headers: bool = True,
        borderless: bool = False,
        picture_dpi: float = 200.0,
        keep_fonts: bool = False,
        layers: dict[int, bool] | None = None,
    ) -> dict:
        """``pages`` (every page by default) as a Word document: ``{"data",
        "warnings"}``, ``data`` the ``.docx`` file and each warning a dict
        with ``code``, ``msg`` and ``page``. ``mode`` is ``"flow"`` for
        paragraphs, lists, tables and columns to edit, ``"fixed"`` for a
        picture of all but the text with the text in boxes at its places, or
        ``"auto"`` to choose for each page. ``page_breaks=False`` lets the
        text run on; ``headers=False`` leaves page headers and footers in the
        text; ``borderless`` as for :meth:`tables`. Charts and drawings become
        pictures at ``picture_dpi`` (36-600). A font that is not common on
        computers is replaced unless ``keep_fonts``. ``layers`` as for
        :meth:`render`.

        A scanned page has no text and becomes a picture, with the warning
        ``"page-as-picture"``: run OCR first. The other codes are
        ``"unreadable-text"``, ``"hidden-text"`` and ``"page-failed"``."""
        o = _lib.DocxOptions()
        lib.quire_docx_options_init(ctypes.byref(o))
        if mode not in _lib.DOCX_MODES:
            raise _invalid('mode is "auto", "flow" or "fixed"')
        o.mode = _lib.DOCX_MODES[mode]
        o.page_breaks = page_breaks
        o.headers = headers
        o.borderless = borderless
        o.picture_dpi = picture_dpi
        o.keep_fonts = keep_fonts
        if pages is not None:
            arr, n = _pages(pages)
            if n == 0:
                raise _invalid("no pages selected")
            o.pages = arr
            o.page_count = n
        out, warnings = _lib.Buffer(), _lib.Buffer()
        with self._lock, self._choosing(layers):
            _check(
                lib.quire_to_docx(self._handle(), ctypes.byref(o), ctypes.byref(out), ctypes.byref(warnings))
            )
        return {"data": _take(out), "warnings": json.loads(_take(warnings))}

    def search(
        self,
        query: str | re.Pattern,
        *,
        page: int | None = None,
        case_sensitive: bool = False,
        ignore_accents: bool = False,
    ) -> list[dict]:
        """Find ``query``: case-insensitive unless ``case_sensitive``,
        whitespace and line breaks matching a space, and a hyphen that ends a
        line optional. Searches every page, or only ``page``. Returns
        ``[{"page", "quads"}]`` in page and reading order, one quad
        (``[x0, y0, x1, y1, x2, y2, x3, y3]``, as :meth:`text_page` gives
        them) per line a match touches, or more where a line mixes directions
        and other text stands between its parts. ``ignore_accents`` lets "cafe" find
        "Café". ``query`` may be a compiled pattern, which sees the page as
        :meth:`text` with ``dehyphenate`` gives it, whitespace runs as one
        space, and none after another line-end hyphen (with ``re.MULTILINE``,
        line breaks stay); its flags, not
        ``case_sensitive``, set its case."""
        if page is not None and not 1 <= page <= 0xFFFFFFFF:
            raise _invalid("page numbers are 1-based")
        if not isinstance(ignore_accents, bool):
            raise _invalid("ignore_accents must be a bool")
        if isinstance(query, re.Pattern):
            if not isinstance(query.pattern, str):
                raise _invalid("a pattern must be of str, not bytes")
            if case_sensitive:
                raise _invalid("a pattern takes its case from re.IGNORECASE, not case_sensitive")
        elif not isinstance(query, str):
            raise _invalid("query must be a string or a compiled pattern")
        elif not ignore_accents:
            return self._json(lib.quire_search, query.encode(), page or 0, case_sensitive)
        count = self.page_count
        if page is not None and page > count:
            raise _invalid("page number out of range")
        try:
            dehyphenate, find = _search.text_search(query, case_sensitive, ignore_accents)
        except re.error as e:
            raise _invalid(f"the pattern can't be compiled without its accents: {e}") from None
        out = []
        for n in range(1, count + 1) if page is None else [page]:
            quads = find(self.text(n, dehyphenate=dehyphenate), lambda: self.text_page(n, chars=True))
            out += [{"page": n, "quads": q} for q in quads]
        return out

    # ---- Barcodes ----

    def barcodes(
        self,
        page: int,
        *,
        kinds: Sequence[str] | None = None,
        dpi: float = 200,
        max: int = 256,
        layers: dict[int, bool] | None = None,
    ) -> list[dict]:
        """The barcodes on page ``page``, annotations included, found by
        rendering it in gray at ``dpi`` (36 to 600). Returns ``[{"kind",
        "text", "rect"}]`` top to bottom, then left to right, with ``rect``
        ``[x0, y0, x1, y1]`` approximate, in points of the page as shown,
        origin top left. ``kinds`` names the kinds to look for (default: all)
        and ``max`` is the most returned. ``layers`` is as for
        :meth:`render`."""
        keep: list[Any] = []
        o = _barcode_read_options(kinds, max, keep, dpi)
        n, buf = _u32(page, "page"), _lib.Buffer()
        with self._lock, self._choosing(layers):
            _check(lib.quire_page_barcodes_json(self._handle(), n, ctypes.byref(o), ctypes.byref(buf)))
        return json.loads(_take(buf))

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

    # ---- Layers ----

    @property
    def layers(self) -> list[dict]:
        """The document's layers (optional content groups), in the order
        ``/OCProperties`` lists them: ``{"id", "name", "visible",
        "locked"}``, with ``visible`` as the default configuration shows
        it. The ``layers`` argument of the render methods chooses for one
        render; :meth:`set_default_layers` changes the default."""
        return self._json(lib.quire_layers_json)

    def set_default_layers(self, choices: dict[int, bool]) -> None:
        """Make ``choices`` (layer id to shown) the default the document
        opens with, for :meth:`save` to keep. A layer chosen on turns off
        the other members of its radio button groups that aren't named."""
        ids, shown, n = _layer_arrays(choices, "choices")
        with self._lock:
            _check(lib.quire_set_default_layers(self._handle(), ids, shown, n))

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

    # ---- Forms (D156) ----

    @property
    def fields(self) -> list[dict]:
        """The form fields: ``{"name", "kind", "value", "options",
        "readOnly", "required"}`` and ``"maxLen"`` when set, as in JS."""
        return self._json(lib.quire_fields_json)

    def set_field(self, name: str, value: str | bool | Sequence[str]) -> None:
        """Set a field and regenerate its appearance: text fields and combo
        boxes take a string, check boxes a bool, radio groups the option
        name (or ``False`` to clear), list boxes a string or a list."""
        n = _str(name, "name")
        with self._lock:
            if isinstance(value, bool):
                _check(lib.quire_set_field_checked(self._handle(), n, value))
            elif isinstance(value, str):
                _check(lib.quire_set_field_text(self._handle(), n, value.encode()))
            else:
                arr, count = _strs(value, "field value")
                _check(lib.quire_set_field_choices(self._handle(), n, arr, count))

    def fill(self, values: dict[str, str | bool | Sequence[str]]) -> None:
        """``set_field`` for each entry, as one undo step."""
        if not isinstance(values, dict):
            raise _invalid("values must be a dict")
        with self._lock, self._one_step():
            for k, v in values.items():
                self.set_field(k, v)

    def reset_fields(self, names: Sequence[str] | None = None) -> int:
        """Reset the named fields (all when None) to their defaults; how
        many were reset."""
        arr, count = _strs(names, "names")
        n = ctypes.c_uint32()
        with self._lock:
            _check(lib.quire_reset_fields(self._handle(), arr, count, ctypes.byref(n)))
        return n.value

    @property
    def calculation_order(self) -> list[str]:
        """Field names in the form's calculation order (``/CO``)."""
        return self._json(lib.quire_calculation_order_json)

    def flatten(
        self, *, fields: Sequence[str] | None = None, annotations: bool | Sequence[str] = False
    ) -> dict:
        """Draw widgets into the page content and remove them with their
        fields: all, or those named in ``fields`` (``[]`` for none).
        ``annotations`` also flattens other annotations: ``True`` for all,
        or a list of subtypes (``["Square", "Ink"]``). Returns ``{"drawn",
        "removed", "annotations": {"drawn", "removed"}}``."""
        farr, fcount = _strs(fields, "fields")
        if fields is not None and fcount == 0:
            farr = (ctypes.c_char_p * 1)()  # non-NULL: none
        if isinstance(annotations, bool):
            mode, sarr, scount = (_lib.FLATTEN_ALL if annotations else _lib.FLATTEN_NONE), None, 0
        else:
            sarr, scount = _strs(annotations, "annotations")
            if scount == 0:
                raise _invalid("annotations must be a bool or a non-empty list of subtypes")
            mode = _lib.FLATTEN_SUBTYPES
        return self._json(lib.quire_flatten, farr, fcount, mode, sarr, scount)

    def add_field(self, page: int, spec: dict) -> None:
        """Add a form field with generated appearances to page ``page``
        (1-based), as the JS ``addField`` takes it: ``type``, ``name``,
        ``rect`` (``[x0, y0, x1, y1]``, displayed-page coordinates) and
        optional ``value``, ``checked``, ``options`` (strings; for
        ``"radio"``, ``{"value", "rect"}`` dicts), ``selected``,
        ``caption``, ``multiline``, ``password``, ``maxLength``, ``comb``,
        ``editable``, ``multiSelect``, ``fontSize``, ``color``,
        ``borderColor`` (None for no border), ``backgroundColor``,
        ``borderWidth``, ``align``, ``readOnly``, ``required``,
        ``tooltip``."""
        keys = (
            "type", "name", "rect", "value", "checked", "options", "selected", "caption", "multiline",
            "password", "maxLength", "comb", "editable", "multiSelect", "fontSize", "color", "borderColor",
            "backgroundColor", "borderWidth", "align", "readOnly", "required", "tooltip",
        )
        _check_keys(spec, keys, "field")
        f = _lib.NewField()
        kind = spec.get("type", "text")
        if kind not in _lib.FIELD_KINDS:
            raise _invalid(f"unknown field type: {kind!r}")
        f.kind = _lib.FIELD_KINDS[kind]
        f.name = _str(spec.get("name"), "name")
        keep: list[Any] = []
        if kind != "radio":
            if "rect" not in spec:
                raise _invalid("field rect is required")
            f.rect[:] = _nums(spec["rect"], 4, "rect")
        if spec.get("caption") is not None and spec.get("value") is not None:
            raise _invalid("give value or caption, not both")
        f.value = _str(spec.get("caption", spec.get("value")), "value")
        opts = spec.get("options")
        if opts is not None:
            if kind == "radio":
                if not isinstance(opts, list) or not all(isinstance(o, dict) for o in opts):
                    raise _invalid("radio options are {value, rect} dicts")
                names = [o.get("value") for o in opts]
                rects = [n for o in opts for n in _nums(o.get("rect", ()), 4, "option rect")]
                r = _doubles(rects)
                keep.append(r)
                f.option_rects = ctypes.cast(r, ctypes.POINTER(ctypes.c_double))
            else:
                names = opts
            arr, n = _strs(names, "options")
            keep.append(arr)
            f.options = ctypes.cast(arr, ctypes.POINTER(ctypes.c_char_p))
            f.option_count = n
        sel = spec.get("selected")
        if sel is not None:
            arr, n = _strs(sel, "selected")
            keep.append(arr)
            f.selected = ctypes.cast(arr, ctypes.POINTER(ctypes.c_char_p)) if n else None
            f.selected_count = n
        for js, c in (
            ("checked", "checked"), ("multiline", "multiline"), ("password", "password"), ("comb", "comb"),
            ("editable", "editable"), ("multiSelect", "multi_select"), ("readOnly", "read_only"),
            ("required", "required"),
        ):
            v = spec.get(js)
            if v is not None and not isinstance(v, bool):
                raise _invalid(f"{js} must be a bool")
            setattr(f, c, bool(v))
        if spec.get("maxLength") is not None:
            f.max_length = _u32(spec["maxLength"], "maxLength")
        if spec.get("fontSize") is not None:
            f.font_size = _nums([spec["fontSize"]], 1, "fontSize")[0]
        if spec.get("borderWidth") is not None:
            f.border_width = _nums([spec["borderWidth"]], 1, "borderWidth")[0]
        if spec.get("color") is not None:
            f.color[:] = _nums(spec["color"], 3, "color")
        if "borderColor" in spec:
            if spec["borderColor"] is None:
                f.border = _lib.BORDER_NONE
            else:
                f.border = _lib.BORDER_COLOR
                f.border_color[:] = _nums(spec["borderColor"], 3, "borderColor")
        if spec.get("backgroundColor") is not None:
            f.has_background = True
            f.background_color[:] = _nums(spec["backgroundColor"], 3, "backgroundColor")
        align = spec.get("align", "left")
        if align not in _lib.ALIGNS:
            raise _invalid('align is "left", "center" or "right"')
        f.align = _lib.ALIGNS[align]
        f.tooltip = _str(spec.get("tooltip"), "tooltip")
        with self._lock:
            _check(lib.quire_add_field(self._handle(), _u32(page, "page"), ctypes.byref(f)))

    # ---- Annotations and redaction (D156) ----

    def annotations(self, page: int) -> list[dict]:
        """Page ``page``'s annotations (1-based), as the JS ``annotations``
        gives them. Types Quire draws carry their spec fields, so an entry
        can be edited and passed to ``update_annotation``."""
        return self._json(lib.quire_annotations_json, _u32(page, "page"))

    _ANNOT_KEYS = (
        "type", "at", "quads", "rects", "paths", "rect", "from", "to", "points", "text", "fontSize",
        "color", "fill", "opacity", "width", "author", "contents", "date",
        # D186
        "name", "image", "fit", "paragraph", "parent", "open", "replyTo", "group", "file", "fileName", "icon",
        "mime", "lineEnds", "callout", "cloud",
        # D301
        "dash",
    )

    @staticmethod
    def _dash(spec: dict) -> tuple[Any, int]:
        """``spec``'s dash lengths as the C array and count."""
        dash = spec.get("dash")
        if dash is None:
            return None, 0
        values = _nums(dash, None, "dash")
        return _doubles(values), len(values)

    @staticmethod
    def _annotation(spec: dict, keep: list[Any]) -> _lib.Annotation:
        a = _lib.Annotation()
        kind = spec.get("type")
        if kind not in _lib.ANNOT_KINDS:
            raise _invalid(f"unknown annotation type {kind!r}")
        a.kind = _lib.ANNOT_KINDS[kind]

        def points(pts: Any, name: str) -> list[float]:
            if not isinstance(pts, (list, tuple)):
                raise _invalid(f"{name} must be a list of [x, y]")
            return [n for p in pts for n in _nums(p, 2, name)]

        flat: list[float] = []
        lens: list[int] = []
        if kind == "note":
            flat = _nums(spec.get("at", ()), 2, "at")
        elif kind in ("highlight", "underline", "strikeout", "squiggly"):
            if spec.get("quads") is not None and spec.get("rects") is not None:
                raise _invalid(f"{kind} takes quads or rects, not both")
            if spec.get("quads") is not None:
                flat = [n for q in spec["quads"] for n in _nums(q, 8, "quad")]
            elif spec.get("rects") is not None:
                r = _doubles([n for q in spec["rects"] for n in _nums(q, 4, "rect")])
                keep.append(r)
                a.rects = ctypes.cast(r, ctypes.POINTER(ctypes.c_double))
                a.rect_count = len(spec["rects"])
            else:
                raise _invalid(f"{kind} needs quads or rects")
        elif kind == "ink":
            for path in spec.get("paths") or []:
                p = points(path, "paths")
                flat += p
                lens.append(len(p) // 2)
        elif kind in ("square", "circle", "freetext", "stamp", "caret", "popup"):
            a.rect[:] = _nums(spec.get("rect", ()), 4, "rect")
            if kind == "freetext" and spec.get("callout"):
                flat = points(spec["callout"], "callout")
        elif kind == "attachment":
            flat = _nums(spec.get("at", ()), 2, "at")
        elif kind == "line":
            flat = _nums(spec.get("from", ()), 2, "from") + _nums(spec.get("to", ()), 2, "to")
        elif kind != "reply":
            flat = points(spec.get("points", ()), "points")
        if flat:
            arr = _doubles(flat)
            keep.append(arr)
            a.points = ctypes.cast(arr, ctypes.POINTER(ctypes.c_double))
            a.point_count = len(flat) // 2
        if lens:
            la = (ctypes.c_uint32 * len(lens))(*lens)
            keep.append(la)
            a.stroke_lens = ctypes.cast(la, ctypes.POINTER(ctypes.c_uint32))
            a.stroke_count = len(lens)
        if spec.get("color") is not None:
            a.has_color = True
            a.color[:] = _nums(spec["color"], 3, "color")
        if spec.get("fill") is not None:
            a.has_fill = True
            a.fill[:] = _nums(spec["fill"], 3, "fill")
        for k, c in (("opacity", "opacity"), ("width", "width"), ("fontSize", "font_size")):
            if spec.get(k) is not None:
                setattr(a, c, _nums([spec[k]], 1, k)[0])
        a.text = _str(spec.get("text"), "text")
        flags = 0
        raw = None
        if kind == "stamp":
            if spec.get("image") is not None:
                if spec.get("name") is not None:
                    raise _invalid("a stamp takes a name or an image, not both")
                raw = bytes(spec["image"])
                if spec.get("fit") not in (None, "contain", "fill"):
                    raise _invalid('fit is "contain" or "fill"')
                flags |= _lib.ANNOT_FLAG_FILL if spec.get("fit") == "fill" else 0
            elif spec.get("name") is None:
                raise _invalid("a stamp needs a standard name or an image")
        elif kind == "caret":
            flags |= _lib.ANNOT_FLAG_PARAGRAPH if spec.get("paragraph") else 0
        elif kind == "popup":
            flags |= _lib.ANNOT_FLAG_OPEN if spec.get("open") else 0
            a.parent = _u32(spec.get("parent") or 0, "parent")
        elif kind == "reply":
            flags |= _lib.ANNOT_FLAG_GROUP if spec.get("group") else 0
            a.parent = _u32(spec.get("replyTo") or 0, "replyTo")
        elif kind == "attachment":
            if spec.get("file") is None or not spec.get("fileName"):
                raise _invalid("attachment needs file and fileName")
            raw = bytes(spec["file"])
            a.text = _str(spec["fileName"], "fileName")
            a.mime = _str(spec.get("mime"), "mime")
            a.name = _str(spec.get("icon"), "icon")
        if kind == "stamp":
            a.name = _str(spec.get("name"), "name")
        if raw is not None:
            buf = ctypes.create_string_buffer(raw, len(raw))
            keep.append(buf)
            a.data = ctypes.cast(buf, ctypes.POINTER(ctypes.c_uint8))
            a.data_len = len(raw)
        a.flags = flags
        ends = spec.get("lineEnds")
        if ends is not None:
            if not isinstance(ends, (list, tuple)) or len(ends) > 2:
                raise _invalid("lineEnds is [start, end]")
            for i, e in enumerate(ends):
                if e is None:
                    continue
                if e not in _lib.LINE_ENDS:
                    raise _invalid(f"unknown line ending {e!r}")
                a.line_ends[i] = _lib.LINE_ENDS.index(e)
        if spec.get("cloud") is not None:
            if spec["cloud"] not in (0, 1, 2) or isinstance(spec["cloud"], bool):
                raise _invalid("cloud is 1 or 2")
            a.cloud = spec["cloud"]
        a.author = _str(spec.get("author"), "author")
        a.contents = _str(spec.get("contents"), "contents")
        a.date = _pdf_date(spec.get("date"), "date")
        return a

    def add_annotation(self, page: int, spec: dict, *, mode: str = "annotation") -> int:
        """Add a markup annotation with a generated appearance to page
        ``page`` (1-based), as the JS ``addAnnotation`` spec (default user
        space, origin bottom-left). Returns its id; with ``mode="content"``
        it is drawn into the page instead and 0 is returned. ``dash`` is
        a list of border dash lengths."""
        _check_keys(spec, self._ANNOT_KEYS, "annotation")
        if mode not in ("annotation", "content"):
            raise _invalid('mode is "annotation" or "content"')
        keep: list[Any] = []
        a = self._annotation(spec, keep)
        dash, count = self._dash(spec)
        ident = ctypes.c_uint32()
        with self._lock:
            _check(
                lib.quire_add_annotation_with_dash(
                    self._handle(), _u32(page, "page"), ctypes.byref(a), dash, count, mode == "content",
                    ctypes.byref(ident),
                )
            )
        return ident.value

    def update_annotation(self, page: int, id: int, changes: dict) -> None:
        """Change annotation ``id``, as the JS ``updateAnnotation``:
        ``contents``, ``author`` and ``date`` work on any annotation (an
        empty string removes contents or author); geometry, colours,
        opacity, width, ``dash`` (empty for solid) and a free text's
        ``text`` and ``fontSize`` work on the types Quire draws, and
        regenerate the appearance."""
        _check_keys(changes, self._ANNOT_KEYS[1:], "annotation change")
        ident = _u32(id, "id")
        cur = next((a for a in self.annotations(page) if a["id"] == ident), None)
        if cur is None:
            raise _invalid("no annotation with that id on this page")
        text_keys = {"contents", "author", "date"}
        if set(changes) <= text_keys and cur.get("type") != "freetext":
            with self._lock:
                _check(
                    lib.quire_set_annotation_text(
                        self._handle(), _u32(page, "page"), ident,
                        _str(changes.get("contents"), "contents"), _str(changes.get("author"), "author"),
                        _pdf_date(changes.get("date"), "date"),
                    )
                )
            return
        if "type" not in cur:
            raise _invalid(f"only contents, author and date can change on a {cur['subtype']} annotation")
        spec = {k: v for k, v in cur.items() if k in self._ANNOT_KEYS}
        spec.update(changes)
        if "rects" in changes:
            spec.pop("quads", None)
        if cur["type"] == "freetext":
            if "text" not in changes and "contents" in changes:
                spec["text"] = changes["contents"]
            if "contents" not in changes:
                spec["contents"] = spec.get("text")
        if spec.get("author") == "":
            del spec["author"]
        keep: list[Any] = []
        a = self._annotation(spec, keep)
        dash, count = self._dash(spec)
        with self._lock:
            _check(
                lib.quire_update_annotation_with_dash(
                    self._handle(), _u32(page, "page"), ident, ctypes.byref(a), dash, count
                )
            )

    def delete_annotation(self, page: int, id: int) -> None:
        """Delete annotation ``id`` with its pop-up and replies."""
        with self._lock:
            _check(lib.quire_delete_annotation(self._handle(), _u32(page, "page"), _u32(id, "id")))

    def redact(
        self, page: int, rects: Sequence[Sequence[float]], *, fill: Sequence[float] | None = (0.0, 0.0, 0.0)
    ) -> dict:
        """Redact page ``page`` (1-based) under ``rects`` (``[x0, y0, x1,
        y1]`` in displayed-page coordinates, y down): text, image pixels
        and line art are removed, with annotations and widgets touching
        them, then a box is drawn over each rect in ``fill`` (None for
        none). Returns the report, as the JS ``redact``."""
        if isinstance(rects, (str, bytes)) or not isinstance(rects, (list, tuple)):
            raise _invalid("rects must be a list of [x0, y0, x1, y1]")
        flat = [n for r in rects for n in _nums(r, 4, "rect")]
        f = None if fill is None else _doubles(_nums(fill, 3, "fill"))
        return self._json(lib.quire_redact, _u32(page, "page"), _doubles(flat), len(rects), f, fill is None)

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

    def set_page_box(self, pages: Pages, box: str, rect: Sequence[float] | None) -> None:
        """Set one of the five page boxes (``"media"``, ``"crop"``,
        ``"bleed"``, ``"trim"`` or ``"art"``) on ``pages`` (1-based) to
        ``rect`` (``[x0, y0, x1, y1]`` in default user space), or remove it
        when ``rect`` is ``None`` (not allowed for ``"media"``) (D121)."""
        if box not in _lib.BOX_KINDS:
            raise _invalid('box must be "media", "crop", "bleed", "trim" or "art"')
        if pages is None:
            raise _invalid("no pages selected")
        arr, n, spec = _selection(pages)
        if rect is None:
            r_ptr = None
        else:
            nums = _nums(rect, 4, "rect")
            r_arr = (ctypes.c_double * 4)(*nums)
            r_ptr = ctypes.byref(r_arr)
        with self._lock:
            _check(lib.quire_set_page_box(self._handle(), arr, n, spec, _lib.BOX_KINDS[box], r_ptr))

    def resize_pages(
        self,
        pages: Pages,
        *,
        width: float | None = None,
        height: float | None = None,
        scale: float | None = None,
    ) -> None:
        """Resize ``pages`` (1-based) along with their content (D121): pass
        ``scale`` (a positive factor) or both ``width`` and ``height`` in
        points as shown."""
        if pages is None:
            raise _invalid("no pages selected")
        if scale is not None:
            if width is not None or height is not None:
                raise _invalid("give width and height, or scale, not both")
            if isinstance(scale, bool) or not isinstance(scale, (int, float)) or not math.isfinite(scale) or scale <= 0:
                raise _invalid("scale must be a positive number")
            w, h, sc = 0.0, 0.0, float(scale)
        else:
            if width is None or height is None:
                raise _invalid("give both width and height, or scale")
            w, h, sc = float(width), float(height), 0.0
        arr, n, spec = _selection(pages)
        with self._lock:
            _check(lib.quire_resize_pages(self._handle(), arr, n, spec, w, h, sc))

    def impose(
        self,
        pages: Pages = None,
        *,
        cols: int = 2,
        rows: int = 1,
        width: float | None = None,
        height: float | None = None,
        margin: float = 0.0,
        gap: float = 0.0,
    ) -> Document:
        """Impose ``pages`` (every page by default) onto ``cols`` × ``rows``
        N-up sheets and return a new :class:`Document` (D121). Without
        ``width`` and ``height``, each sheet is sized to fit the first page's
        displayed size into every cell."""
        if (width is None) != (height is None):
            raise _invalid("give both width and height, or neither")
        arr, n, spec = _selection(pages)
        o = _lib.ImposeOptions()
        lib.quire_impose_options_init(ctypes.byref(o))
        o.cols = _u32(cols, "cols")
        o.rows = _u32(rows, "rows")
        if width is not None and height is not None:
            o.sheet_width = float(width)
            o.sheet_height = float(height)
        o.margin = float(margin)
        o.gap = float(gap)
        out = _lib.Doc()
        with self._lock:
            _check(lib.quire_impose(self._handle(), arr, n, spec, ctypes.byref(o), ctypes.byref(out)))
        return Document(out.value)

    # ---- Writing & Signing (Slice 4b) ----

    def place_image(
        self,
        page: int,
        image: bytes | bytearray | memoryview,
        rect: Sequence[float],
        *,
        fit: str = "contain",
        mode: str = "content",
        opacity: float = 1.0,
    ) -> None:
        """Place a JPEG or PNG image on page ``page`` (1-based) in ``rect``
        (``[x0, y0, x1, y1]``, displayed-page coordinates, D53)."""
        if fit not in _lib.IMAGE_FITS:
            raise _invalid('fit must be "contain" or "fill"')
        if mode not in _lib.STAMP_MODES:
            raise _invalid('mode must be "content" or "annotation"')
        raw = bytes(image)
        nums = _nums(rect, 4, "rect")
        r = (ctypes.c_double * 4)(*nums)
        with self._lock:
            _check(
                lib.quire_place_image(
                    self._handle(),
                    _u32(page, "page"),
                    raw,
                    len(raw),
                    ctypes.byref(r),
                    _lib.IMAGE_FITS[fit],
                    _lib.STAMP_MODES[mode],
                    float(opacity),
                )
            )

    def add_font(self, data: bytes | bytearray | memoryview, *, index: int = 0) -> int:
        """Embed TrueType or OpenType font ``data`` (collection member ``index``) for
        :meth:`draw_text` and :meth:`Drawing.text` (#138); returns its font id."""
        raw = bytes(data)
        out_id = ctypes.c_uint32()
        with self._lock:
            _check(lib.quire_add_font(self._handle(), raw, len(raw), _u32(index, "index"), ctypes.byref(out_id)))
        return out_id.value

    def draw_text(
        self,
        page: int,
        text: str,
        rect: Sequence[float],
        *,
        font: str | int = "Helvetica",
        size: float = 12.0,
        color: Sequence[float] = (0.0, 0.0, 0.0),
        align: str = "left",
        line_height: float = 1.2,
        opacity: float = 1.0,
    ) -> dict[str, Any]:
        """Write ``text`` on page ``page`` (1-based) in ``rect``, wrapped
        (#138). Returns ``{"lines", "fits", "missing"}``."""
        if align not in _lib.ALIGNS:
            raise _invalid('align must be "left", "center" or "right"')
        nums = _nums(rect, 4, "rect")
        r = (ctypes.c_double * 4)(*nums)
        c = _nums(color, 3, "color")
        o = _lib.DrawTextOptions()
        lib.quire_draw_text_options_init(ctypes.byref(o))
        if isinstance(font, int) and not isinstance(font, bool):
            o.has_font_id = True
            o.font_id = _u32(font, "font")
        elif isinstance(font, str):
            o.has_font_id = False
            o.standard_font = font.encode()
        else:
            raise _invalid("font must be a font id from add_font or a standard font name")
        o.size = float(size)
        o.color[:] = c
        o.align = _lib.ALIGNS[align]
        o.line_height = float(line_height)
        o.opacity = float(opacity)
        layout = _lib.TextLayout()
        with self._lock:
            _check(
                lib.quire_draw_text(
                    self._handle(),
                    _u32(page, "page"),
                    _str(text, "text"),
                    ctypes.byref(r),
                    ctypes.byref(o),
                    ctypes.byref(layout),
                )
            )
        return {"lines": layout.lines, "fits": layout.fits, "missing": layout.missing}

    def draw(self, page: int, drawing: Drawing, *, mode: str = "append") -> dict[str, int]:
        """Apply ``drawing`` to page ``page`` (1-based) (#139). ``mode`` is
        ``"append"``, ``"behind"`` or ``"replace"``. Returns ``{"missing"}``."""
        if not isinstance(drawing, Drawing):
            raise _invalid("drawing must be a Drawing")
        if mode not in _lib.DRAW_MODES:
            raise _invalid('mode must be "append", "behind" or "replace"')
        missing = ctypes.c_uint32()
        with self._lock:
            _check(
                lib.quire_draw(
                    self._handle(),
                    _u32(page, "page"),
                    drawing._handle(),
                    _lib.DRAW_MODES[mode],
                    ctypes.byref(missing),
                )
            )
        return {"missing": missing.value}

    def prepare_signature(
        self,
        certificate: bytes | bytearray | memoryview,
        *,
        chain: Sequence[bytes | bytearray | memoryview] = (),
        field: str | None = None,
        new_field_name: str | None = None,
        page: int = 1,
        rect: Sequence[float] | None = None,
        digest: str = "SHA-256",
        time: str | datetime.datetime | None = None,
        name: str | None = None,
        reason: str | None = None,
        location: str | None = None,
        contact_info: str | None = None,
        contents_size: int = 0,
        timestamp: bool = False,
    ) -> PreparedSignature:
        """Step 1 of PAdES signing (D38): returns a :class:`PreparedSignature`."""
        if digest not in _lib.DIGESTS:
            raise _invalid('digest must be "SHA-256", "SHA-384" or "SHA-512"')
        cert_raw = bytes(certificate)
        cert_buf = ctypes.create_string_buffer(cert_raw, len(cert_raw))
        keep: list[Any] = [cert_buf]
        o = _lib.SignOptions()
        lib.quire_sign_options_init(ctypes.byref(o))
        o.field = _str(field, "field")
        o.new_field_name = _str(new_field_name, "new_field_name")
        o.page = _u32(page, "page")
        if rect is not None:
            o.has_rect = True
            o.rect[:] = _nums(rect, 4, "rect")
        o.certificate = ctypes.cast(cert_buf, ctypes.c_void_p)
        o.certificate_len = len(cert_raw)
        if chain:
            c_items = []
            for item in chain:
                b = bytes(item)
                cbuf = ctypes.create_string_buffer(b, len(b))
                keep.append(cbuf)
                c = _lib.CertBytes()
                c.data = ctypes.cast(cbuf, ctypes.c_void_p)
                c.len = len(b)
                c_items.append(c)
            c_arr = (_lib.CertBytes * len(c_items))(*c_items)
            keep.append(c_arr)
            o.chain = c_arr
            o.chain_count = len(c_items)
        o.digest = _lib.DIGESTS[digest]
        o.time = _pdf_date(time, "time")
        o.name = _str(name, "name")
        o.reason = _str(reason, "reason")
        o.location = _str(location, "location")
        o.contact_info = _str(contact_info, "contact_info")
        o.contents_size = contents_size
        o.timestamp = timestamp
        out = _lib.PreparedSigPtr()
        with self._lock:
            _check(lib.quire_prepare_signature(self._handle(), ctypes.byref(o), ctypes.byref(out)))
        return PreparedSignature(out.value)

    def sign(
        self,
        signer: Any,
        certificate: bytes | bytearray | memoryview,
        *,
        timestamp_callback: Any | None = None,
        **options: Any,
    ) -> bytes:
        """Sign the document in one call (D38): calls
        ``signer(signed_attributes, digest_algorithm, key_type) -> bytes``
        (and optional ``timestamp_callback(tsq_bytes) -> bytes``) and returns
        the signed PDF bytes."""
        if not callable(signer):
            raise _invalid("signer must be callable")
        if timestamp_callback is not None and not callable(timestamp_callback):
            raise _invalid("timestamp_callback must be callable")
        options.setdefault("timestamp", timestamp_callback is not None)
        with self.prepare_signature(certificate, **options) as prep:
            sig = signer(prep.signed_attributes, prep.digest_algorithm, prep.key_type)
            ts_resp = None
            if timestamp_callback is not None:
                ts_resp = timestamp_callback(prep.timestamp_request(sig))
            return prep.finish(sig, ts_resp)

    # ---- Images and fonts (D296) ----

    def images(self, page: int | None = None) -> list[dict]:
        """The image XObjects the pages' resources lead to, or page
        ``page``'s, in the order first met: ``{"ref", "width", "height",
        "bitsPerComponent", "colorSpace", "filter", "stencil", "mask",
        "pages"}``, ``ref`` and ``mask`` as :class:`PdfRef` (``mask`` None
        without one). Page content isn't read, so an image that nothing
        draws is listed and an inline image isn't. Too many to list at once
        raises ``limit:objects``; one page at a time still lists."""
        out = self._json(lib.quire_images_json, _listed_page(page))
        for e in out:
            e["ref"] = PdfRef(e.pop("num"), e.pop("gen"))
            e["mask"] = None if e["mask"] is None else PdfRef(*e["mask"])
        return [{"ref": e.pop("ref"), **e} for e in out]

    def fonts(self, page: int | None = None) -> list[dict]:
        """The fonts the pages' resources lead to, or page ``page``'s, in the
        order first met: ``{"ref", "name", "subset", "type", "encoding",
        "format", "file", "pages"}``. ``ref`` is None for a font written
        directly in the resources; ``file``, the :class:`PdfRef` of the
        embedded program, and ``format`` (``"pfb"``, ``"ttf"``, ``"otf"``,
        ``"cff"``) are None for a font that isn't embedded."""
        out = self._json(lib.quire_fonts_json, _listed_page(page))
        for e in out:
            num, gen = e.pop("num"), e.pop("gen")
            e["file"] = None if e["file"] is None else PdfRef(*e["file"])
            e["ref"] = None if num is None else PdfRef(num, gen)
        return [{"ref": e.pop("ref"), **e} for e in out]

    def extract_image(
        self,
        image: dict | PdfRef | tuple[int, int] | int,
        *,
        type: str = "auto",
        max_bytes: int = 256 * 1024 * 1024,
    ) -> dict:
        """An image (an entry of :meth:`images`, or a ref) as a file:
        ``{"type", "ext", "width", "height", "data", "warnings"}``, ``type``
        the MIME type. With ``type="auto"`` it is the stored JPEG or JPEG
        2000 file when that alone shows the picture; else, and with
        ``type="png"``, a PNG of the samples, a soft or explicit mask as
        alpha and a stencil black where it paints. ``warnings`` are dicts
        with ``code`` and ``msg``. An image that can't be decoded raises
        ``unsupported``; one over ``max_bytes`` (at 4 bytes a pixel) is
        refused, never scaled down."""
        if isinstance(image, dict):
            image = image.get("ref")
            if not isinstance(image, PdfRef):
                raise _invalid("expected an entry of images(), a PdfRef or an object number")
        num, gen = self._unpack_ref(image)
        if type not in ("auto", "png"):
            raise _invalid('type must be "auto" or "png"')
        if isinstance(max_bytes, bool) or not isinstance(max_bytes, int) or not 1 <= max_bytes <= 0xFFFFFFFF:
            raise _invalid("max_bytes must be a whole number of bytes, 1–4294967295")
        o = _lib.ExtractImageOptions()
        lib.quire_extract_image_options_init(ctypes.byref(o))
        o.png = type == "png"
        o.max_bytes = max_bytes
        out = _lib.ExtractedImage()
        with self._lock:
            _check(lib.quire_extract_image(self._handle(), num, gen, ctypes.byref(o), ctypes.byref(out)))
        data, warnings = _take(out.data), json.loads(_take(out.warnings))
        mime, ext = _lib.IMAGE_FILES[out.format]
        return {
            "type": mime,
            "ext": ext,
            "width": out.width,
            "height": out.height,
            "data": data,
            "warnings": warnings,
        }

    def extract_font(self, font: dict | PdfRef | tuple[int, int] | int) -> dict:
        """An embedded font's program as ``{"name", "ext", "data"}``, Type 1
        programs as PFB files. ``font`` is an entry of :meth:`fonts` (one
        without a ``ref`` is read from its ``file``) or a ref: a font
        dictionary, or a font program stream, which gives an empty name."""
        name = None
        if isinstance(font, dict):
            ref = font.get("ref")
            if ref is None:
                if "file" not in font or not (font["file"] is None or isinstance(font["file"], PdfRef)):
                    raise _invalid("expected an entry of fonts(), a PdfRef or an object number")
                name = str(font.get("name") or "")
                ref = font["file"]
                if ref is None:
                    message = f'font "{name}" is not embedded in this PDF'
                    raise QuireError("unsupported", "unsupported", message)
            font = ref
        num, gen = self._unpack_ref(font)
        out = _lib.ExtractedFont()
        try:
            with self._lock:
                _check(lib.quire_extract_font(self._handle(), num, gen, ctypes.byref(out)))
        except QuireError as e:
            if name is None:
                raise
            message = e.message.replace('font ""', f'font "{name}"', 1)
            raise QuireError(e.status, e.code, message) from None
        data, own, ext = _take(out.data), _take(out.name), _take(out.ext)
        return {
            "name": own.decode("utf-8") if name is None else name,
            "ext": ext.decode("ascii"),
            "data": data,
        }

    # ---- Low-level object API (D143) ----

    @staticmethod
    def _unpack_ref(ref: PdfRef | tuple[int, int] | int) -> tuple[int, int]:
        if isinstance(ref, PdfRef):
            return _u32(ref.num, "num"), _u32(ref.generation, "generation")
        if isinstance(ref, tuple) and len(ref) == 2:
            return _u32(ref[0], "num"), _u32(ref[1], "generation")
        if isinstance(ref, int) and not isinstance(ref, bool):
            return _u32(ref, "num"), 0
        raise _invalid("ref must be a PdfRef, (num, gen) tuple or object number")

    def object(self, ref: PdfRef | tuple[int, int] | int) -> Any:
        """Read indirect object ``ref`` without following references (D143)."""
        num, gen = self._unpack_ref(ref)
        raw = self._buffer(lib.quire_object_wire, num, gen)
        return _wire.decode(raw)

    @property
    def trailer(self) -> dict[str, Any]:
        """The trailer dictionary (D143)."""
        raw = self._buffer(lib.quire_trailer_wire)
        return _wire.decode(raw)

    @property
    def object_refs(self) -> list[PdfRef]:
        """Every existing indirect object reference in the document (D143)."""
        raw = self._buffer(lib.quire_object_refs)
        return [PdfRef(n, g) for n, g in struct.iter_unpack("<II", raw)]

    def page_ref(self, page: int) -> PdfRef:
        """Page ``page`` (1-based)'s indirect object reference (D143)."""
        num, gen = ctypes.c_uint32(), ctypes.c_uint32()
        with self._lock:
            _check(lib.quire_page_ref(self._handle(), _u32(page, "page"), ctypes.byref(num), ctypes.byref(gen)))
        return PdfRef(num.value, gen.value)

    def set_object(self, ref: PdfRef | tuple[int, int] | int, value: Any) -> None:
        """Replace existing indirect object ``ref`` with ``value`` (D143)."""
        num, gen = self._unpack_ref(ref)
        encoded = _wire.encode(value)
        with self._lock:
            _check(lib.quire_set_object_wire(self._handle(), num, gen, encoded, len(encoded)))

    def add_object(self, value: Any) -> PdfRef:
        """Add a new indirect object (generation 0) and return its :class:`PdfRef` (D143)."""
        encoded = _wire.encode(value)
        out_num = ctypes.c_uint32()
        with self._lock:
            _check(lib.quire_add_object_wire(self._handle(), encoded, len(encoded), ctypes.byref(out_num)))
        return PdfRef(out_num.value, 0)

    def stream_data(self, ref: PdfRef | tuple[int, int] | int, *, decoded: bool = True) -> bytes:
        """Stream ``ref``'s bytes: decoded (filters undone) by default, or
        raw when ``decoded=False`` (D143)."""
        num, gen = self._unpack_ref(ref)
        return self._buffer(lib.quire_stream_data, num, gen, bool(decoded))

    def set_stream(
        self,
        ref: PdfRef | tuple[int, int] | int | None,
        dict: dict[str, Any],
        data: bytes | bytearray | memoryview | None = None,
        *,
        encode: bool = False,
    ) -> PdfRef:
        """Replace an existing stream (``ref`` given) or add a new stream
        (``ref=None``) (D143). Returns its :class:`PdfRef`."""
        if not isinstance(dict, builtins.dict):
            raise _invalid("dict must be a dict")
        num, gen = (0, 0) if ref is None else self._unpack_ref(ref)
        d_wire = _wire.encode(dict)
        has_data = data is not None
        raw = bytes(data) if has_data else b""
        out_num = ctypes.c_uint32()
        with self._lock:
            _check(
                lib.quire_set_stream_wire(
                    self._handle(),
                    num,
                    gen,
                    d_wire,
                    len(d_wire),
                    raw if has_data else None,
                    len(raw),
                    has_data,
                    bool(encode),
                    ctypes.byref(out_num),
                )
            )
        return PdfRef(out_num.value, gen if ref is not None else 0)

    def set_trailer_entry(self, key: str, value: Any | None) -> None:
        """Set or remove (``value=None``) a caller-owned trailer entry:
        ``"Root"``, ``"Info"`` or ``"ID"`` (D143)."""
        encoded = b"" if value is None else _wire.encode(value)
        with self._lock:
            _check(
                lib.quire_set_trailer_entry(
                    self._handle(),
                    _str(key, "key"),
                    encoded if encoded else None,
                    len(encoded),
                )
            )

    # ---- Saving ----

    @staticmethod
    def _encrypt_options(encrypt: dict, keep: list[Any]) -> _lib.EncryptOptions:
        _check_keys(encrypt, ("userPassword", "ownerPassword", "method", "permissions"), "encrypt")
        e = _lib.EncryptOptions()
        lib.quire_encrypt_options_init(ctypes.byref(e))
        method = encrypt.get("method", "aes-256")
        if method not in _lib.ENCRYPT_METHODS:
            raise _invalid('encrypt method is "aes-256" or "aes-128"')
        e.method = _lib.ENCRYPT_METHODS[method]
        e.user_password = _str(encrypt.get("userPassword"), "userPassword")
        e.owner_password = _str(encrypt.get("ownerPassword"), "ownerPassword")
        perms = encrypt.get("permissions") or {}
        camel = {
            "print": "print", "printHighQuality": "print_high_quality", "modify": "modify", "copy": "copy",
            "annotate": "annotate", "fillForms": "fill_forms", "accessibility": "accessibility",
            "assemble": "assemble",
        }
        _check_keys(perms, tuple(camel), "permission")
        for k, c in camel.items():
            v = perms.get(k, True)
            if not isinstance(v, bool):
                raise _invalid(f"permission {k} must be a bool")
            setattr(e, c, v)
        keep.append(e)
        return e

    def _save_options(
        self,
        keep: list[Any],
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
        trim_vectors: bool = False,
        encrypt: dict | None = None,
        bilevel: int | bool = False,
        min_ssim: float | None = None,
        min_quality: int = 30,
        min_palette_psnr: float | None = None,
        recompress_flate: bool = True,
    ) -> _lib.SaveOptions:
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
        o.trim_vectors = trim_vectors
        if encrypt is not None:
            o.encrypt = ctypes.pointer(self._encrypt_options(encrypt, keep))
        if bilevel is False or bilevel is None or bilevel == 0:
            o.bilevel_dpi = 0
        elif isinstance(bilevel, bool) or not isinstance(bilevel, int) or bilevel < 0:
            raise _invalid("bilevel must be False or a positive dpi integer")
        else:
            o.bilevel_dpi = _u32(bilevel, "bilevel")
        if min_ssim is not None:
            if isinstance(min_ssim, bool) or not isinstance(min_ssim, (int, float)) or not (0.0 < min_ssim <= 1.0):
                raise _invalid("min_ssim must be in (0, 1]")
            o.min_ssim = max(1, min(1000, round(min_ssim * 1000)))
        o.min_quality = _u8(min_quality, "min_quality")
        if min_palette_psnr is not None:
            if (
                isinstance(min_palette_psnr, bool)
                or not isinstance(min_palette_psnr, (int, float))
                or not math.isfinite(min_palette_psnr)
                or min_palette_psnr <= 0.0
            ):
                raise _invalid("min_palette_psnr must be a positive number (dB)")
            tenths = round(min_palette_psnr * 10)
            if not 1 <= tenths <= 0xFFFF:
                raise _invalid("min_palette_psnr is out of range")
            o.min_palette_psnr = tenths
        if not isinstance(recompress_flate, bool):
            raise _invalid("recompress_flate must be a bool")
        o.recompress_flate = recompress_flate
        return o

    def save(self, **options: Any) -> bytes:
        """The document as PDF bytes. ``compress_level`` 1–9 compresses
        losslessly; ``image_quality`` 1–100 re-encodes photos, downsampled
        above ``max_dpi`` (0 keeps resolution); ``subset_fonts`` needs
        ``compress_level``; ``classic_xref`` writes a table without object
        streams; ``trim_vectors`` rounds page-content numbers to 0.01 pt.
        Also ``grayscale_images``, ``grayscale_content``, ``clean`` and
        ``incremental``. ``encrypt`` takes the JS ``EncryptOptions`` as a
        dict: ``userPassword``, ``ownerPassword``, ``method``
        (``"aes-256"`` or ``"aes-128"``) and ``permissions`` (``print``,
        ``printHighQuality``, ``modify``, ``copy``, ``annotate``,
        ``fillForms``, ``accessibility``, ``assemble``; all True by
        default)."""
        keep: list[Any] = []
        o = self._save_options(keep, **options)
        buf = _lib.Buffer()
        with self._lock:
            _check(lib.quire_save(self._handle(), ctypes.byref(o), ctypes.byref(buf)))
        return _take(buf)

    def save_to_target(self, target: int, *, grayscale: bool = False, **options: Any) -> dict:
        """Save with the gentlest compress settings whose output fits
        ``target`` bytes: ``{"bytes", "fit", "step", "tries"}``, as the JS
        ``saveToTarget``. ``options`` are ``save``'s, without the image
        options, which each step sets."""
        if isinstance(target, bool) or not isinstance(target, int) or not 0 < target < 1 << 64:
            raise _invalid("target must be a size in bytes above 0")
        keep: list[Any] = []
        o = self._save_options(keep, **options)
        buf = _lib.Buffer()
        r = _lib.TargetResult()
        with self._lock:
            _check(
                lib.quire_save_to_target(
                    self._handle(), target, grayscale, ctypes.byref(o), ctypes.byref(buf), ctypes.byref(r)
                )
            )
        return {"bytes": _take(buf), "fit": r.fit, "step": r.step, "tries": r.tries}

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
        region: tuple[int, int, int, int] | None = None,
        layers: dict[int, bool] | None = None,
        text: bool = True,
    ) -> Pixmap:
        """Render page ``page`` to pixels. ``dpi`` overrides ``scale``
        (pixels per point); ``width`` and/or ``height`` fit the page into
        that many pixels and override both. ``region`` ``(x, y, width,
        height)``, in pixels of the whole page at that size from its top
        left, draws only that part: exactly the whole page's pixels there
        (D174). ``layers`` (layer id to shown, ids from :attr:`layers`)
        overrides the document's default for this render only; a layer
        chosen on turns off the other members of its radio button groups
        that aren't named (D283). ``text=False`` leaves the page's text
        out."""
        o = self._render_options(
            scale, dpi, width, height, format, background, transparent, annotations, region, text
        )
        pm = _lib.Pixmap()
        with self._lock, self._choosing(layers):
            _check(lib.quire_render_page(self._handle(), page, ctypes.byref(o), ctypes.byref(pm)))
        samples = _take(pm.pixels)
        return Pixmap(pm.width, pm.height, pm.stride, pm.channels, format, samples)

    def render_page_view(self, page: int, **options: object) -> PixmapView:
        """Render page ``page`` without copying the pixels out of engine
        memory (D159): returns a :class:`PixmapView` whose ``data`` is a
        :class:`memoryview` valid until the next ``render_page_view`` on this
        document or :meth:`close`. Options as for :meth:`render`."""
        layers = options.pop("layers", None)
        kw = _render_kwargs(options)
        fmt = kw.get("format", "rgba")
        o = self._render_options(**kw)
        pv = _lib.PixmapView()
        with self._lock, self._choosing(layers):
            self._renders += 1
            gen = self._renders
            _check(lib.quire_render_page_view(self._handle(), page, ctypes.byref(o), ctypes.byref(pv)))
        return PixmapView(self, gen, pv.data, pv.len, pv.width, pv.height, pv.stride, pv.channels, fmt)

    def render_png(self, page: int, **options: object) -> bytes:
        """Render page ``page`` as a PNG file; options as for :meth:`render`."""
        layers = options.pop("layers", None)
        o = self._render_options(**_render_kwargs(options))
        buf = _lib.Buffer()
        with self._lock, self._choosing(layers):
            _check(lib.quire_render_page_png(self._handle(), page, ctypes.byref(o), ctypes.byref(buf)))
        return _take(buf)

    def render_pnm(self, page: int, **options: object) -> bytes:
        """Render page ``page`` as a binary PNM file, uncompressed, which
        command-line image tools read directly: PGM for the gray formats,
        else PPM. Options as for :meth:`render`, except ``transparent``;
        PNM has no transparency, so alpha goes over white."""
        # PNM and PAM files (D294).
        layers = options.pop("layers", None)
        o = self._render_options(**_render_kwargs(options))
        buf = _lib.Buffer()
        with self._lock, self._choosing(layers):
            _check(lib.quire_render_page_pnm(self._handle(), page, ctypes.byref(o), ctypes.byref(buf)))
        return _take(buf)

    def render_pam(self, page: int, **options: object) -> bytes:
        """Render page ``page`` as a PAM file, uncompressed like PNM, with
        the channels of ``format``, so it keeps transparency. Options as for
        :meth:`render`."""
        layers = options.pop("layers", None)
        o = self._render_options(**_render_kwargs(options))
        buf = _lib.Buffer()
        with self._lock, self._choosing(layers):
            _check(lib.quire_render_page_pam(self._handle(), page, ctypes.byref(o), ctypes.byref(buf)))
        return _take(buf)

    def render_svg(
        self,
        page: int,
        *,
        annotations: bool = True,
        raster_dpi: float = 150.0,
        layers: dict[int, bool] | None = None,
        selectable_text: bool = False,
    ) -> str:
        """Page ``page`` as an SVG document: paths as vectors, text as glyph
        shapes, images as embedded PNGs, and shadings and soft masks as
        images at ``raster_dpi``. ``layers`` as for :meth:`render`.
        ``selectable_text`` adds the page's text, invisible, over the
        drawing, so it can be selected, searched and read aloud."""
        render = lib.quire_render_page_svg_selectable if selectable_text else lib.quire_render_page_svg
        buf = _lib.Buffer()
        with self._lock, self._choosing(layers):
            _check(render(self._handle(), page, annotations, raster_dpi, ctypes.byref(buf)))
        return _take(buf).decode("utf-8")

    def to_vector_pdf(
        self,
        pages: Iterable[int] | None = None,
        *,
        annotations: bool = True,
        raster_dpi: float = 150.0,
        layers: dict[int, bool] | None = None,
    ) -> Document:
        """``pages`` (every page by default) drawn into a new document as
        plain drawing commands, each upright at its displayed size. Fonts,
        annotations, forms and links aren't carried; text becomes glyph
        shapes. ``layers`` as for :meth:`render`."""
        if pages is None:
            arr, n = None, 0
        else:
            arr, n = _pages(pages)
        out = _lib.Doc()
        with self._lock, self._choosing(layers):
            _check(lib.quire_pages_to_pdf(self._handle(), arr, n, annotations, raster_dpi, ctypes.byref(out)))
        return Document(out.value)

    def render_jpeg(self, page: int, quality: int = 85, **options: object) -> bytes:
        """Render page ``page`` as a JPEG file at ``quality`` 1–100; options
        as for :meth:`render`, except ``transparent``. The gray formats give
        a grayscale JPEG, the others RGB."""
        layers = options.pop("layers", None)
        o = self._render_options(**_render_kwargs(options))
        if not 1 <= quality <= 100:
            raise _invalid("quality must be 1-100")
        buf = _lib.Buffer()
        with self._lock, self._choosing(layers):
            _check(lib.quire_render_page_jpeg(self._handle(), page, ctypes.byref(o), quality, ctypes.byref(buf)))
        return _take(buf)

    def render_cbz(
        self, pages: Iterable[int] | None = None, *, quality: int | None = None, **options: object
    ) -> bytes:
        """``pages`` (every page by default) as a comic book archive (CBZ):
        a ZIP of one image a page, PNG, or JPEG at ``quality`` 1–100. Each
        image records its resolution, so the pages open at their original
        size. The default ``scale`` of 1 is 72 dpi: give ``dpi`` for a
        readable archive. Options as for :meth:`render`, except ``region``,
        and ``transparent`` with JPEG."""
        # D294. The C call takes quality 0 as PNG.
        layers = options.pop("layers", None)
        o = self._render_options(**_render_kwargs(options))
        if quality is not None and not 1 <= quality <= 100:
            raise _invalid("quality must be 1-100")
        if pages is None:
            arr, n = None, 0
        else:
            arr, n = _pages(pages)
        buf = _lib.Buffer()
        with self._lock, self._choosing(layers):
            _check(
                lib.quire_render_cbz(self._handle(), arr, n, ctypes.byref(o), quality or 0, ctypes.byref(buf))
            )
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
        region: tuple[int, int, int, int] | None = None,
        text: bool = True,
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
        o.text = text
        if region is not None:
            if len(region) != 4 or region[2] == 0 or region[3] == 0:
                raise _invalid("region is (x, y, width, height), width and height above 0")
            o.region[:] = tuple(_u32(v, "region") for v in region)
        return o


_RENDER_KEYS = (
    "scale", "dpi", "width", "height", "format", "background", "transparent", "annotations", "region", "text"
)


def _render_kwargs(options: dict) -> dict:
    unknown = set(options) - set(_RENDER_KEYS)
    if unknown:
        raise TypeError(f"unexpected render options: {', '.join(sorted(unknown))}")
    return options


def _layer_arrays(choices: dict[int, bool], name: str) -> tuple[ctypes.Array, ctypes.Array, int]:
    """``choices`` as the C arrays of layer ids and whether each is shown."""
    if not isinstance(choices, dict):
        raise _invalid(f"{name} must be a dict of layer id to bool")
    for k, v in choices.items():
        if isinstance(k, bool) or not isinstance(k, int) or not 1 <= k <= 0xFFFFFFFF:
            raise _invalid(f"{name} keys must be layer ids")
        if not isinstance(v, bool):
            raise _invalid(f"{name}[{k}] must be True or False")
    n = len(choices)
    return (ctypes.c_uint32 * n)(*choices.keys()), (ctypes.c_bool * n)(*choices.values()), n


def _listed_page(page: int | None) -> int:
    """The page ``images`` and ``fonts`` take, 0 for every page."""
    if page is None:
        return 0
    if isinstance(page, bool) or not isinstance(page, int) or not 1 <= page <= 0xFFFFFFFF:
        raise _invalid("page numbers are 1-based")
    return page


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


def from_images(
    images: Sequence[bytes | bytearray | memoryview | str | os.PathLike],
    *,
    width: float | None = None,
    height: float | None = None,
    margin: float = 0.0,
    dpi: float = 72.0,
    strict: bool = False,
    limits: dict[str, int] | None = None,
) -> Document:
    """Build a new PDF with one page per image (JPEG, PNG, WebP, GIF, BMP,
    TIFF) from bytes or paths (D27). Without ``width`` and ``height``, each
    page is sized to its image using its metadata or ``dpi``."""
    if not images:
        raise _invalid("no images")
    if (width is None) != (height is None):
        raise _invalid("give both width and height, or neither")
    raws: list[bytes] = []
    bufs: list[Any] = []
    items: list[_lib.ImageInput] = []
    for src in images:
        if isinstance(src, (str, os.PathLike)):
            with builtins.open(src, "rb") as f:
                data = f.read()
        else:
            data = bytes(src)
        raws.append(data)
        buf = ctypes.create_string_buffer(data, len(data))
        bufs.append(buf)
        item = _lib.ImageInput()
        item.data = ctypes.cast(buf, ctypes.c_void_p)
        item.len = len(data)
        items.append(item)
    io = _lib.ImagesOptions()
    lib.quire_images_options_init(ctypes.byref(io))
    if width is not None and height is not None:
        io.page_width = float(width)
        io.page_height = float(height)
    io.margin = float(margin)
    io.dpi = float(dpi)
    oo = _lib.OpenOptions()
    lib.quire_open_options_init(ctypes.byref(oo))
    oo.strict = strict
    if limits is not None:
        _check_keys(limits, _lib.LIMITS, "limit")
        for k, v in limits.items():
            bits = 32 if k in ("max_nesting_depth", "max_ref_chain_depth", "max_xref_sections") else 64
            if isinstance(v, bool) or not isinstance(v, int) or not 0 <= v < 1 << bits:
                raise _invalid(f"limit {k} must be a non-negative integer below 2**{bits}")
            setattr(oo, k, v)
    arr = (_lib.ImageInput * len(items))(*items)
    out = _lib.Doc()
    _check(lib.quire_from_images(arr, len(items), ctypes.byref(io), ctypes.byref(oo), ctypes.byref(out)))
    return Document(out.value)


_EPOCH = datetime.datetime(1970, 1, 1, tzinfo=datetime.timezone.utc)


def _utc(seconds: int) -> datetime.datetime:
    """Unix seconds as an aware datetime. A file can claim a time outside
    what datetime holds (year 0): that is the nearest one it holds."""
    try:
        return _EPOCH + datetime.timedelta(seconds=seconds)
    except OverflowError:
        end = datetime.datetime.max if seconds > 0 else datetime.datetime.min
        return end.replace(tzinfo=datetime.timezone.utc)


def _certs(value: Any, name: str, keep: list[Any]) -> tuple[Any, int]:
    """One certificate or a sequence of them as a C array and its length."""
    one = (str, bytes, bytearray, memoryview)
    if isinstance(value, one):
        value = [value]
    elif not isinstance(value, (list, tuple)):
        raise _invalid(f"{name} must be bytes, a PEM string or a sequence of them")
    items = []
    for cert in value:
        if not isinstance(cert, one):
            raise _invalid(f"{name} must be bytes, a PEM string or a sequence of them")
        raw = cert.encode() if isinstance(cert, str) else bytes(cert)
        buf = ctypes.create_string_buffer(raw, len(raw))
        keep.append(buf)
        items.append(_lib.CertBytes(ctypes.cast(buf, ctypes.c_void_p), len(raw)))
    if not items:
        return None, 0
    return (_lib.CertBytes * len(items))(*items), len(items)


def _revive_signer(signer: dict) -> None:
    signer["notBefore"] = _utc(signer["notBefore"])
    signer["notAfter"] = _utc(signer["notAfter"])
    signer["certificate"] = base64.b64decode(signer["certificate"])


def _revive_report(report: dict) -> None:
    """Times to datetimes and the certificate to bytes. ``claims["time"]``
    is the signer's own string and stays one."""
    timestamp = report.get("timestamp")
    for part in (report, timestamp):
        if part is None:
            continue
        if "signer" in part:
            _revive_signer(part["signer"])
        trust = part["trust"]
        if "checkedAt" in trust:
            trust["checkedAt"] = _utc(trust["checkedAt"])
    if timestamp is not None and "time" in timestamp:
        timestamp["time"] = _utc(timestamp["time"])
    if "timestampTime" in report:
        report["timestampTime"] = _utc(report["timestampTime"])


def verify_signatures(
    data: bytes | bytearray | memoryview,
    *,
    password: str | None = None,
    trusted_roots: bytes | str | Sequence[bytes | str] = (),
    intermediates: bytes | str | Sequence[bytes | str] = (),
    at: datetime.datetime | None = None,
) -> list[dict]:
    """Verify every signed signature field of a PDF file (D279), in field
    order; an unsigned document gives ``[]``. It takes the file's bytes, not a
    :class:`Document`, because signatures cover bytes.

    Each report is a dict with the keys of the JS API's ``SignatureReport``
    (``field``, ``integrity``, ``laterChanges``, ``trust``, ``signer``, ...);
    absent values have no key. Times are aware datetimes in UTC and
    ``signer["certificate"]`` is DER bytes.

    There is no single "valid" answer: read ``integrity``, ``laterChanges``
    and ``trust`` separately. ``integrity["status"] == "intact"`` says nothing
    about who signed, ``trust["status"] == "trusted"`` nothing about what was
    changed later, and revocation is never checked.

    ``trusted_roots`` and ``intermediates`` take DER or PEM certificates.
    Quire ships no roots: without any, trust is not checked. ``at`` is the
    aware datetime at which certificates must be valid (default: now)."""
    if not isinstance(data, (bytes, bytearray, memoryview)):
        raise _invalid("data must be bytes")
    data = bytes(data)
    keep: list[Any] = []
    o = _lib.VerifyOptions()
    lib.quire_verify_options_init(ctypes.byref(o))
    o.password = _str(password, "password")
    roots, count = _certs(trusted_roots, "trusted_roots", keep)
    if count:
        o.roots, o.root_count = roots, count
    others, count = _certs(intermediates, "intermediates", keep)
    if count:
        o.intermediates, o.intermediate_count = others, count
    if at is not None:
        if not isinstance(at, datetime.datetime) or at.utcoffset() is None:
            raise _invalid("at must be a datetime with a time zone")
        o.at = (at - _EPOCH) // datetime.timedelta(seconds=1)
        o.has_at = True
    buf = _lib.Buffer()
    _check(lib.quire_verify_signatures_json(data, len(data), ctypes.byref(o), ctypes.byref(buf)))
    reports = json.loads(_take(buf))
    for report in reports:
        _revive_report(report)
    return reports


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


def merge(
    inputs: Sequence[MergeInput], *, bookmarks: bool = False, drop_structure_tree: bool = False
) -> Document:
    """The pages of ``inputs``, in order, as a new document. Each input is a
    :class:`Document` (every page) or a dict ``{"doc", "pages", "title"}``:
    ``pages`` a selection (a range string such as ``"1, 3-5"`` or page
    numbers, repeats allowed), ``title`` the input's bookmark title. With
    ``bookmarks``, one outline item per input. With ``drop_structure_tree``,
    the output has no tagging (structure tree), as if the inputs were
    untagged: faster, and smaller on tagged files, but no longer tagged;
    by default the tree is kept, pruned to the pages in the output. The
    inputs are unchanged; a document may be given more than once."""
    if not isinstance(drop_structure_tree, bool):
        raise _invalid("drop_structure_tree must be a bool")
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
    opts = _lib.MergeOptions()
    lib.quire_merge_options_init(ctypes.byref(opts))
    opts.bookmarks = bookmarks
    opts.drop_structure_tree = drop_structure_tree
    out = _lib.Doc()
    with _locked(docs):
        for (m, _), d in zip(structs, docs):
            m.doc = d._handle().value
        arr = (_lib.MergeInput * len(structs))(*[m for m, _ in structs])
        _check(lib.quire_merge_with_options(arr, len(structs), ctypes.byref(opts), ctypes.byref(out)))
    return Document(out.value)
