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
    c_char,
    c_char_p,
    c_double,
    c_int,
    c_int32,
    c_size_t,
    c_uint8,
    c_uint32,
    c_uint64,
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
FORMATS = {"auto": 0, "pdf": 1, "cbz": 2, "cbt": 3, "image": 4}
TEXT_FORMATS = {"text": 0, "html": 1}
TARGET_NONE, TARGET_PAGE, TARGET_URI, TARGET_OTHER = 0, 1, 2, 3
# QUIRE_VIEW_* in order, with the numbers each view takes.
VIEWS = {
    "Fit": (),
    "XYZ": ("left", "top", "zoom"),
    "FitH": ("top",),
    "FitV": ("left",),
    "FitR": ("left", "bottom", "right", "top"),
    "FitB": (),
    "FitBH": ("top",),
    "FitBV": ("left",),
}
VIEW_KINDS = {name: i for i, name in enumerate(VIEWS)}
LIMITS = (
    "max_file_size",
    "max_objects",
    "max_decoded_per_stream",
    "max_decoded_per_document",
    "max_nesting_depth",
    "max_ref_chain_depth",
    "max_xref_sections",
    "max_warnings_per_code",
)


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


class OpenOptions(Structure):
    _fields_ = [
        ("struct_size", c_size_t),
        ("strict", c_bool),
        ("format", c_uint32),
        ("password", c_char_p),
        ("max_file_size", c_uint64),
        ("max_objects", c_uint64),
        ("max_decoded_per_stream", c_uint64),
        ("max_decoded_per_document", c_uint64),
        ("max_nesting_depth", c_uint32),
        ("max_ref_chain_depth", c_uint32),
        ("max_xref_sections", c_uint32),
        ("max_warnings_per_code", c_uint64),
    ]


class TextOptions(Structure):
    _fields_ = [
        ("struct_size", c_size_t),
        ("dedupe", c_bool),
        ("ligatures", c_bool),
        ("reading_order", c_bool),
        ("dehyphenate", c_bool),
        ("format", c_uint32),
    ]


class MergeInput(Structure):
    _fields_ = [
        ("doc", c_void_p),
        ("pages", POINTER(c_uint32)),
        ("page_count", c_size_t),
        ("spec", c_char_p),
        ("title", c_char_p),
    ]


class Metadata(Structure):
    _fields_ = [
        (name, c_char_p)
        for name in (
            "title",
            "author",
            "subject",
            "keywords",
            "creator",
            "producer",
            "creation_date",
            "mod_date",
        )
    ]


class Target(Structure):
    _fields_ = [
        ("kind", c_uint32),
        ("page", c_uint32),
        ("view", c_uint32),
        ("view_nums", c_double * 4),
        ("uri", c_char_p),
    ]


class OutlineItem(Structure):
    _fields_ = [
        ("title", c_char_p),
        ("level", c_uint32),
        ("id", c_uint32),
        ("open", c_bool),
        ("bold", c_bool),
        ("italic", c_bool),
        ("has_color", c_bool),
        ("color", c_double * 3),
        ("target", Target),
    ]


class PageLabelRange(Structure):
    _fields_ = [
        ("page", c_uint32),
        ("style", c_char),
        ("prefix", c_char_p),
        ("start", c_uint32),
    ]


class AttachOptions(Structure):
    _fields_ = [(name, c_char_p) for name in ("description", "mime", "modified", "relationship")]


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
    # Slice 2 (D151)
    "quire_open_options_init": (None, [POINTER(OpenOptions)]),
    "quire_open_with": (Status, [c_void_p, c_size_t, POINTER(OpenOptions), POINTER(Doc)]),
    "quire_merge_with": (Status, [POINTER(MergeInput), c_size_t, c_bool, POINTER(Doc)]),
    "quire_insert_blank_page": (Status, [Doc, c_uint32, c_double, c_double]),
    "quire_insert_pages": (Status, [Doc, c_uint32, Doc, POINTER(c_uint32), c_size_t, c_char_p]),
    "quire_metadata_json": (Status, [Doc, POINTER(Buffer)]),
    "quire_set_metadata": (Status, [Doc, POINTER(Metadata)]),
    "quire_outline_json": (Status, [Doc, POINTER(Buffer)]),
    "quire_set_outline": (Status, [Doc, POINTER(OutlineItem), c_size_t]),
    "quire_links_json": (Status, [Doc, c_uint32, POINTER(Buffer)]),
    "quire_add_link": (Status, [Doc, c_uint32, POINTER(c_double), POINTER(Target), POINTER(c_uint32)]),
    "quire_delete_link": (Status, [Doc, c_uint32, c_uint32]),
    "quire_destination_json": (Status, [Doc, c_char_p, POINTER(Buffer)]),
    "quire_page_labels_json": (Status, [Doc, POINTER(Buffer)]),
    "quire_page_label": (Status, [Doc, c_uint32, POINTER(Buffer)]),
    "quire_set_page_labels": (Status, [Doc, POINTER(PageLabelRange), c_size_t]),
    "quire_attachments_json": (Status, [Doc, POINTER(Buffer)]),
    "quire_attachment_data": (Status, [Doc, c_char_p, c_uint32, c_uint32, POINTER(Buffer)]),
    "quire_add_attachment": (Status, [Doc, c_char_p, c_void_p, c_size_t, POINTER(AttachOptions)]),
    "quire_remove_attachment": (Status, [Doc, c_char_p]),
    "quire_text_options_init": (None, [POINTER(TextOptions)]),
    "quire_page_text_with": (Status, [Doc, c_uint32, POINTER(TextOptions), POINTER(Buffer)]),
    "quire_page_text_json": (Status, [Doc, c_uint32, POINTER(TextOptions), c_bool, POINTER(Buffer)]),
    "quire_search": (Status, [Doc, c_char_p, c_uint32, c_bool, POINTER(Buffer)]),
    "quire_render_page_jpeg": (Status, [Doc, c_uint32, POINTER(RenderOptions), c_uint8, POINTER(Buffer)]),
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
        (OpenOptions, lib.quire_open_options_init),
        (TextOptions, lib.quire_text_options_init),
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
