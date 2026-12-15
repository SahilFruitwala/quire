"""Wire-format codec for Quire's low-level PDF object API (D143)."""

from __future__ import annotations

import math
import struct
from dataclasses import dataclass
from typing import Any

_NULL = 0
_FALSE = 1
_TRUE = 2
_INT = 3
_REAL = 4
_NAME = 5
_STRING = 6
_HEX = 7
_ARRAY = 8
_DICT = 9
_REF = 10
_STREAM = 11


@dataclass(frozen=True)
class PdfName:
    """A PDF name object (without leading ``/``)."""

    name: str


@dataclass(frozen=True)
class PdfRef:
    """An indirect object reference ``num generation R``."""

    num: int
    generation: int = 0


@dataclass(frozen=True)
class PdfString:
    """A PDF byte string, literal or hex."""

    data: bytes
    hex: bool = False


@dataclass(frozen=True)
class PdfStream:
    """A PDF stream's dictionary (read-only; stream bytes are fetched via
    :meth:`Document.stream_data`)."""

    dict: dict[str, Any]


def encode(value: Any) -> bytes:
    """Encode a Python value into ``quire_pdf::wire`` binary format."""
    out = bytearray()
    _encode_into(value, out)
    return bytes(out)


def _encode_bytes(data: bytes, out: bytearray) -> None:
    out.extend(struct.pack("<I", len(data)))
    out.extend(data)


def _encode_into(v: Any, out: bytearray) -> None:
    if v is None:
        out.append(_NULL)
    elif isinstance(v, bool):
        out.append(_TRUE if v else _FALSE)
    elif isinstance(v, int):
        out.append(_INT)
        out.extend(struct.pack("<q", v))
    elif isinstance(v, float):
        if not math.isfinite(v):
            raise ValueError("PDF real numbers must be finite")
        out.append(_REAL)
        out.extend(struct.pack("<d", v))
    elif isinstance(v, PdfName):
        out.append(_NAME)
        _encode_bytes(v.name.encode("utf-8"), out)
    elif isinstance(v, PdfString):
        out.append(_HEX if v.hex else _STRING)
        _encode_bytes(bytes(v.data), out)
    elif isinstance(v, (bytes, bytearray, memoryview)):
        out.append(_STRING)
        _encode_bytes(bytes(v), out)
    elif isinstance(v, str):
        out.append(_STRING)
        _encode_bytes(v.encode("utf-8"), out)
    elif isinstance(v, PdfRef):
        out.append(_REF)
        out.extend(struct.pack("<II", v.num, v.generation))
    elif isinstance(v, (list, tuple)):
        out.append(_ARRAY)
        out.extend(struct.pack("<I", len(v)))
        for item in v:
            _encode_into(item, out)
    elif isinstance(v, dict):
        out.append(_DICT)
        out.extend(struct.pack("<I", len(v)))
        for k, val in v.items():
            key = k.name if isinstance(k, PdfName) else str(k)
            _encode_bytes(key.encode("utf-8"), out)
            _encode_into(val, out)
    else:
        raise TypeError(f"cannot encode {type(v).__name__} as a PDF object")


def decode(data: bytes) -> Any:
    """Decode ``quire_pdf::wire`` bytes into Python / PDF value types."""
    val, pos = _decode_at(data, 0)
    if pos != len(data):
        raise ValueError("trailing bytes in wire object")
    return val


def _read_bytes(data: bytes, pos: int) -> tuple[bytes, int]:
    (n,) = struct.unpack_from("<I", data, pos)
    pos += 4
    end = pos + n
    if end > len(data):
        raise ValueError("truncated wire bytes")
    return data[pos:end], end


def _decode_dict(data: bytes, pos: int) -> tuple[dict[str, Any], int]:
    (count,) = struct.unpack_from("<I", data, pos)
    pos += 4
    out: dict[str, Any] = {}
    for _ in range(count):
        k_raw, pos = _read_bytes(data, pos)
        val, pos = _decode_at(data, pos)
        out[k_raw.decode("utf-8", "surrogateescape")] = val
    return out, pos


def _decode_at(data: bytes, pos: int) -> tuple[Any, int]:
    if pos >= len(data):
        raise ValueError("truncated wire value")
    tag = data[pos]
    pos += 1
    if tag == _NULL:
        return None, pos
    if tag == _FALSE:
        return False, pos
    if tag == _TRUE:
        return True, pos
    if tag == _INT:
        (v,) = struct.unpack_from("<q", data, pos)
        return v, pos + 8
    if tag == _REAL:
        (v,) = struct.unpack_from("<d", data, pos)
        return v, pos + 8
    if tag == _NAME:
        raw, pos = _read_bytes(data, pos)
        return PdfName(raw.decode("utf-8", "surrogateescape")), pos
    if tag == _STRING:
        raw, pos = _read_bytes(data, pos)
        return PdfString(raw, hex=False), pos
    if tag == _HEX:
        raw, pos = _read_bytes(data, pos)
        return PdfString(raw, hex=True), pos
    if tag == _ARRAY:
        (count,) = struct.unpack_from("<I", data, pos)
        pos += 4
        items = []
        for _ in range(count):
            item, pos = _decode_at(data, pos)
            items.append(item)
        return items, pos
    if tag == _DICT:
        return _decode_dict(data, pos)
    if tag == _REF:
        num, gen = struct.unpack_from("<II", data, pos)
        return PdfRef(num, gen), pos + 8
    if tag == _STREAM:
        d, pos = _decode_dict(data, pos)
        return PdfStream(d), pos
    raise ValueError(f"unknown wire tag {tag}")
