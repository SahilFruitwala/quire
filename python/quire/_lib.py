"""ctypes bindings to libquire, the C ABI (D148). Internal: use `quire`.

Every function in ``crates/ffi/include/quire.h`` is declared here with its
argument and result types; ``tests/test_quire.py`` checks the two lists
match, and loading checks the option structs' sizes against the library's
own, so a header change that isn't mirrored here fails loudly.
"""

from __future__ import annotations

import ctypes
import ctypes.util
import os
import sys
from ctypes import (
    POINTER,
    Structure,
    c_bool,
    c_char_p,
    c_double,
    c_int,
    c_int32,
    c_size_t,
    c_uint8,
    c_uint32,
    c_void_p,
)
from pathlib import Path

# ---- Types (quire.h) ----

Status = c_int  # enum QuireStatus: C enums are int-sized

STATUS_NAMES = {
    0: "ok",
    1: "syntax",
    2: "xref",
    3: "unsupported",
    4: "encrypted",
    5: "password",
    6: "limit",
    7: "invalid-argument",
    8: "internal",
}

PIXELS = {"rgba": 0, "rgb": 1, "gray": 2, "graya": 3}


class Buffer(Structure):
    _fields_ = [("data", POINTER(c_uint8)), ("len", c_size_t)]


class SaveOptions(Structure):
    _fields_ = [
        ("struct_size", c_size_t),
        ("compress_level", c_uint8),
        ("classic_xref", c_bool),
        ("image_quality", c_uint8),
        ("max_dpi", c_uint32),
        ("grayscale_images", c_bool),
        ("grayscale_content", c_bool),
        ("clean", c_bool),
        ("subset_fonts", c_bool),
        ("incremental", c_bool),
    ]


class RenderOptions(Structure):
    _fields_ = [
        ("struct_size", c_size_t),
        ("scale", c_double),
        ("dpi", c_double),
        ("width", c_uint32),
        ("height", c_uint32),
        ("format", c_uint32),
        ("background", c_double * 3),
        ("transparent", c_bool),
        ("annotations", c_bool),
    ]


class Pixmap(Structure):
    _fields_ = [
        ("pixels", Buffer),
        ("width", c_uint32),
        ("height", c_uint32),
        ("stride", c_size_t),
        ("channels", c_uint32),
    ]


Doc = c_void_p  # QuireDoc *, opaque

# name: (result, argument types)
FUNCTIONS: dict[str, tuple[object, list[object]]] = {
    "quire_last_error_message": (c_char_p, []),
    "quire_last_error_code": (c_char_p, []),
    "quire_version": (c_char_p, []),
    "quire_buffer_free": (None, [POINTER(Buffer)]),
    "quire_register_font": (Status, [c_char_p, c_void_p, c_size_t]),
    "quire_clear_fonts": (None, []),
    "quire_open": (Status, [c_void_p, c_size_t, c_char_p, POINTER(Doc)]),
    "quire_create": (Status, [POINTER(Doc)]),
    "quire_free": (None, [Doc]),
    "quire_page_count": (Status, [Doc, POINTER(c_uint32)]),
    "quire_page_size": (Status, [Doc, c_uint32, POINTER(c_double), POINTER(c_double)]),
    "quire_warnings_json": (Status, [Doc, POINTER(Buffer)]),
    "quire_rotate_pages": (Status, [Doc, POINTER(c_uint32), c_size_t, c_int32]),
    "quire_delete_pages": (Status, [Doc, POINTER(c_uint32), c_size_t]),
    "quire_reorder_pages": (Status, [Doc, POINTER(c_uint32), c_size_t]),
    "quire_merge": (Status, [POINTER(Doc), c_size_t, c_bool, POINTER(Doc)]),
    "quire_save_options_init": (None, [POINTER(SaveOptions)]),
    "quire_save": (Status, [Doc, POINTER(SaveOptions), POINTER(Buffer)]),
    "quire_render_options_init": (None, [POINTER(RenderOptions)]),
    "quire_render_page": (Status, [Doc, c_uint32, POINTER(RenderOptions), POINTER(Pixmap)]),
    "quire_render_page_png": (Status, [Doc, c_uint32, POINTER(RenderOptions), POINTER(Buffer)]),
    "quire_page_text": (Status, [Doc, c_uint32, POINTER(Buffer)]),
    "quire_render_page_svg": (Status, [Doc, c_uint32, c_bool, c_double, POINTER(Buffer)]),
    "quire_pages_to_pdf": (Status, [Doc, POINTER(c_uint32), c_size_t, c_bool, c_double, POINTER(Doc)]),
}

# ---- Loading ----


def _library_names() -> list[str]:
    if sys.platform == "win32":
        return ["quire.dll"]
    if sys.platform == "darwin":
        return ["libquire.dylib"]
    return ["libquire.so"]


def _find() -> str:
    """``QUIRE_LIBRARY``, else a copy next to this file (as a wheel ships
    it), else the system's search path."""
    env = os.environ.get("QUIRE_LIBRARY")
    if env:
        return env
    here = Path(__file__).resolve().parent
    for name in _library_names():
        if (here / name).is_file():
            return str(here / name)
    found = ctypes.util.find_library("quire")
    if found:
        return found
    raise ImportError(
        "libquire not found: set QUIRE_LIBRARY to its path, or put it next to "
        f"{here / _library_names()[0]} (cargo build --release -p quire-ffi)"
    )


def _load() -> ctypes.CDLL:
    lib = ctypes.CDLL(_find())
    for name, (restype, argtypes) in FUNCTIONS.items():
        fn = getattr(lib, name)
        fn.restype = restype
        fn.argtypes = argtypes
    # The option structs must match the library's: their init functions
    # write the library's own sizeof.
    for struct, init in (
        (SaveOptions, lib.quire_save_options_init),
        (RenderOptions, lib.quire_render_options_init),
    ):
        probe = struct()
        init(ctypes.byref(probe))
        if probe.struct_size != ctypes.sizeof(struct):
            raise ImportError(
                f"libquire's {struct.__name__} is {probe.struct_size} bytes, "
                f"these bindings' {ctypes.sizeof(struct)}: mismatched versions"
            )
    return lib


lib = _load()
