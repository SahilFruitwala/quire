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
    c_int64,
    c_size_t,
    c_uint8,
    c_uint16,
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
BOX_KINDS = {"media": 0, "crop": 1, "bleed": 2, "trim": 3, "art": 4}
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


class EncryptOptions(Structure):
    _fields_ = [
        ("struct_size", c_size_t),
        ("method", c_uint32),
        ("user_password", c_char_p),
        ("owner_password", c_char_p),
        ("print", c_bool),
        ("print_high_quality", c_bool),
        ("modify", c_bool),
        ("copy", c_bool),
        ("annotate", c_bool),
        ("fill_forms", c_bool),
        ("accessibility", c_bool),
        ("assemble", c_bool),
    ]


PERMISSIONS = ("print", "print_high_quality", "modify", "copy", "annotate", "fill_forms", "accessibility", "assemble")
ENCRYPT_METHODS = {"aes-256": 0, "aes-128": 1}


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
        ("trim_vectors", c_bool),
        ("encrypt", POINTER(EncryptOptions)),
        ("bilevel_dpi", c_uint32),
        ("min_ssim", c_uint16),
        ("min_quality", c_uint8),
        ("min_palette_psnr", c_uint16),
        ("recompress_flate", c_bool),
    ]


class TargetResult(Structure):
    _fields_ = [("fit", c_bool), ("step", c_uint32), ("tries", c_uint32)]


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
        ("region", c_uint32 * 4),
        ("reserved", c_uint32),
        ("text", c_bool),
    ]


class DocxOptions(Structure):
    _fields_ = [
        ("struct_size", c_size_t),
        ("mode", c_uint32),
        ("page_breaks", c_bool),
        ("headers", c_bool),
        ("borderless", c_bool),
        ("keep_fonts", c_bool),
        ("picture_dpi", c_double),
        ("pages", POINTER(c_uint32)),
        ("page_count", c_size_t),
        ("max_bytes", c_size_t),
    ]


# QUIRE_DOCX_*
DOCX_MODES = {"auto": 0, "flow": 1, "fixed": 2}


class Pixmap(Structure):
    _fields_ = [
        ("pixels", Buffer),
        ("width", c_uint32),
        ("height", c_uint32),
        ("stride", c_size_t),
        ("channels", c_uint32),
    ]


class PixmapView(Structure):
    _fields_ = [
        ("data", c_void_p),
        ("len", c_size_t),
        ("width", c_uint32),
        ("height", c_uint32),
        ("stride", c_size_t),
        ("channels", c_uint32),
    ]


class ImposeOptions(Structure):
    _fields_ = [
        ("struct_size", c_size_t),
        ("cols", c_uint32),
        ("rows", c_uint32),
        ("sheet_width", c_double),
        ("sheet_height", c_double),
        ("margin", c_double),
        ("gap", c_double),
    ]


class ImageInput(Structure):
    _fields_ = [("data", c_void_p), ("len", c_size_t)]


class ImagesOptions(Structure):
    _fields_ = [
        ("struct_size", c_size_t),
        ("page_width", c_double),
        ("page_height", c_double),
        ("margin", c_double),
        ("dpi", c_double),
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


class TableOptions(Structure):
    _fields_ = [
        ("struct_size", c_size_t),
        ("dedupe", c_bool),
        ("ligatures", c_bool),
        ("borderless", c_bool),
    ]


class MarkdownOptions(Structure):
    _fields_ = [
        ("struct_size", c_size_t),
        ("dedupe", c_bool),
        ("ligatures", c_bool),
        ("reading_order", c_bool),
        ("borderless", c_bool),
        ("tables", c_bool),
    ]


class SearchOptions(Structure):
    _fields_ = [
        ("struct_size", c_size_t),
        ("pattern", c_bool),
        ("case_sensitive", c_bool),
        ("ignore_accents", c_bool),
        ("multi_line", c_bool),
    ]


class MergeInput(Structure):
    _fields_ = [
        ("doc", c_void_p),
        ("pages", POINTER(c_uint32)),
        ("page_count", c_size_t),
        ("spec", c_char_p),
        ("title", c_char_p),
    ]


class MergeOptions(Structure):
    _fields_ = [
        ("struct_size", c_size_t),
        ("bookmarks", c_bool),
        ("drop_structure_tree", c_bool),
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


FIELD_KINDS = {"text": 0, "checkbox": 1, "radio": 2, "combo": 3, "list": 4, "button": 5, "signature": 6}
ALIGNS = {"left": 0, "center": 1, "right": 2}
IMAGE_FITS = {"contain": 0, "fill": 1}
STAMP_MODES = {"content": 0, "annotation": 1}
FILL_RULES = {"nonzero": 0, "evenodd": 1}
DRAW_MODES = {"append": 0, "behind": 1, "replace": 2}
DIGESTS = {"SHA-256": 0, "SHA-384": 1, "SHA-512": 2}
BORDER_DEFAULT, BORDER_NONE, BORDER_COLOR = 0, 1, 2
FLATTEN_NONE, FLATTEN_ALL, FLATTEN_SUBTYPES = 0, 1, 2


class NewField(Structure):
    _fields_ = [
        ("kind", c_uint32),
        ("name", c_char_p),
        ("rect", c_double * 4),
        ("value", c_char_p),
        ("options", POINTER(c_char_p)),
        ("option_count", c_size_t),
        ("option_rects", POINTER(c_double)),
        ("selected", POINTER(c_char_p)),
        ("selected_count", c_size_t),
        ("checked", c_bool),
        ("multiline", c_bool),
        ("password", c_bool),
        ("max_length", c_uint32),
        ("comb", c_bool),
        ("editable", c_bool),
        ("multi_select", c_bool),
        ("read_only", c_bool),
        ("required", c_bool),
        ("font_size", c_double),
        ("color", c_double * 3),
        ("border", c_uint32),
        ("border_color", c_double * 3),
        ("border_width", c_double),
        ("has_background", c_bool),
        ("background_color", c_double * 3),
        ("align", c_uint32),
        ("tooltip", c_char_p),
    ]


ANNOT_KINDS = {
    name: i
    for i, name in enumerate(
        (
            "note", "highlight", "underline", "strikeout", "ink", "square", "circle", "line", "polygon", "polyline",
            "freetext", "stamp", "caret", "popup", "reply", "attachment", "squiggly",
        )
    )
}

ANNOT_FLAG_OPEN, ANNOT_FLAG_GROUP, ANNOT_FLAG_PARAGRAPH, ANNOT_FLAG_FILL = 1, 2, 4, 8

LINE_ENDS = (
    "None", "Square", "Circle", "Diamond", "OpenArrow", "ClosedArrow", "Butt", "ROpenArrow", "RClosedArrow", "Slash",
)


class Annotation(Structure):
    _fields_ = [
        ("kind", c_uint32),
        ("points", POINTER(c_double)),
        ("point_count", c_size_t),
        ("rects", POINTER(c_double)),
        ("rect_count", c_size_t),
        ("stroke_lens", POINTER(c_uint32)),
        ("stroke_count", c_size_t),
        ("rect", c_double * 4),
        ("has_color", c_bool),
        ("color", c_double * 3),
        ("has_fill", c_bool),
        ("fill", c_double * 3),
        ("opacity", c_double),
        ("width", c_double),
        ("text", c_char_p),
        ("font_size", c_double),
        ("author", c_char_p),
        ("contents", c_char_p),
        ("date", c_char_p),
        ("line_ends", c_uint32 * 2),
        ("cloud", c_uint32),
        ("parent", c_uint32),
        ("name", c_char_p),
        ("mime", c_char_p),
        ("data", POINTER(c_uint8)),
        ("data_len", c_size_t),
        ("flags", c_uint32),
    ]


Doc = c_void_p  # QuireDoc *, opaque
DrawingPtr = c_void_p  # QuireDrawing *, opaque
PreparedSigPtr = c_void_p  # QuirePreparedSignature *, opaque


class DrawTextOptions(Structure):
    _fields_ = [
        ("struct_size", c_size_t),
        ("has_font_id", c_bool),
        ("font_id", c_uint32),
        ("standard_font", c_char_p),
        ("size", c_double),
        ("color", c_double * 3),
        ("align", c_uint32),
        ("line_height", c_double),
        ("opacity", c_double),
    ]


class TextLayout(Structure):
    _fields_ = [("lines", c_uint32), ("fits", c_bool), ("missing", c_uint32)]


class CertBytes(Structure):
    _fields_ = [("data", c_void_p), ("len", c_size_t)]


class SignOptions(Structure):
    _fields_ = [
        ("struct_size", c_size_t),
        ("field", c_char_p),
        ("new_field_name", c_char_p),
        ("page", c_uint32),
        ("has_rect", c_bool),
        ("rect", c_double * 4),
        ("certificate", c_void_p),
        ("certificate_len", c_size_t),
        ("chain", POINTER(CertBytes)),
        ("chain_count", c_size_t),
        ("digest", c_uint32),
        ("time", c_char_p),
        ("name", c_char_p),
        ("reason", c_char_p),
        ("location", c_char_p),
        ("contact_info", c_char_p),
        ("contents_size", c_size_t),
        ("timestamp", c_bool),
    ]


class VerifyOptions(Structure):
    _fields_ = [
        ("struct_size", c_size_t),
        ("password", c_char_p),
        ("roots", POINTER(CertBytes)),
        ("root_count", c_size_t),
        ("intermediates", POINTER(CertBytes)),
        ("intermediate_count", c_size_t),
        ("at", c_int64),
        ("has_at", c_bool),
    ]


class BarcodeOptions(Structure):
    _fields_ = [("struct_size", c_size_t), ("correction", c_int32), ("quiet_zone", c_int32)]


class BarcodeReadOptions(Structure):
    _fields_ = [
        ("struct_size", c_size_t),
        ("dpi", c_double),
        ("kinds", POINTER(c_char_p)),
        ("kind_count", c_size_t),
        ("max", c_size_t),
    ]


BARCODE_CORRECTIONS = {"low": 0, "medium": 1, "quartile": 2, "high": 3}


class ExtractImageOptions(Structure):
    _fields_ = [("struct_size", c_size_t), ("png", c_bool), ("max_bytes", c_size_t)]


class ExtractedImage(Structure):
    _fields_ = [
        ("data", Buffer),
        ("format", c_uint32),
        ("width", c_uint32),
        ("height", c_uint32),
        ("warnings", Buffer),
    ]


class ExtractedFont(Structure):
    _fields_ = [("data", Buffer), ("name", Buffer), ("ext", Buffer)]


# QUIRE_IMAGE_FILE_*: the file's MIME type and extension.
IMAGE_FILES = (("image/jpeg", "jpg"), ("image/jp2", "jp2"), ("image/j2c", "j2k"), ("image/png", "png"))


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
    "quire_merge_options_init": (None, [POINTER(MergeOptions)]),
    "quire_merge_with_options": (Status, [POINTER(MergeInput), c_size_t, POINTER(MergeOptions), POINTER(Doc)]),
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
    "quire_layers_json": (Status, [Doc, POINTER(Buffer)]),
    "quire_set_render_layers": (Status, [Doc, POINTER(c_uint32), POINTER(c_bool), c_size_t]),
    "quire_set_default_layers": (Status, [Doc, POINTER(c_uint32), POINTER(c_bool), c_size_t]),
    "quire_add_attachment": (Status, [Doc, c_char_p, c_void_p, c_size_t, POINTER(AttachOptions)]),
    "quire_remove_attachment": (Status, [Doc, c_char_p]),
    # Slice 3 (D156)
    "quire_fields_json": (Status, [Doc, POINTER(Buffer)]),
    "quire_set_field_text": (Status, [Doc, c_char_p, c_char_p]),
    "quire_set_field_checked": (Status, [Doc, c_char_p, c_bool]),
    "quire_set_field_choices": (Status, [Doc, c_char_p, POINTER(c_char_p), c_size_t]),
    "quire_reset_fields": (Status, [Doc, POINTER(c_char_p), c_size_t, POINTER(c_uint32)]),
    "quire_calculation_order_json": (Status, [Doc, POINTER(Buffer)]),
    "quire_flatten": (
        Status,
        [Doc, POINTER(c_char_p), c_size_t, c_uint32, POINTER(c_char_p), c_size_t, POINTER(Buffer)],
    ),
    "quire_add_field": (Status, [Doc, c_uint32, POINTER(NewField)]),
    "quire_annotations_json": (Status, [Doc, c_uint32, POINTER(Buffer)]),
    "quire_add_annotation": (Status, [Doc, c_uint32, POINTER(Annotation), c_bool, POINTER(c_uint32)]),
    "quire_update_annotation": (Status, [Doc, c_uint32, c_uint32, POINTER(Annotation)]),
    "quire_add_annotation_with_dash": (
        Status,
        [Doc, c_uint32, POINTER(Annotation), POINTER(c_double), c_size_t, c_bool, POINTER(c_uint32)],
    ),
    "quire_update_annotation_with_dash": (
        Status,
        [Doc, c_uint32, c_uint32, POINTER(Annotation), POINTER(c_double), c_size_t],
    ),
    "quire_set_annotation_text": (Status, [Doc, c_uint32, c_uint32, c_char_p, c_char_p, c_char_p]),
    "quire_delete_annotation": (Status, [Doc, c_uint32, c_uint32]),
    "quire_redact": (Status, [Doc, c_uint32, POINTER(c_double), c_size_t, POINTER(c_double), c_bool, POINTER(Buffer)]),
    "quire_encrypt_options_init": (None, [POINTER(EncryptOptions)]),
    "quire_save_to_target": (
        Status,
        [Doc, c_uint64, c_bool, POINTER(SaveOptions), POINTER(Buffer), POINTER(TargetResult)],
    ),
    "quire_target_ladder_json": (Status, [POINTER(Buffer)]),
    "quire_text_options_init": (None, [POINTER(TextOptions)]),
    "quire_page_text_with": (Status, [Doc, c_uint32, POINTER(TextOptions), POINTER(Buffer)]),
    "quire_page_text_json": (Status, [Doc, c_uint32, POINTER(TextOptions), c_bool, POINTER(Buffer)]),
    "quire_search": (Status, [Doc, c_char_p, c_uint32, c_bool, POINTER(Buffer)]),
    "quire_table_options_init": (None, [POINTER(TableOptions)]),
    "quire_page_tables_json": (Status, [Doc, c_uint32, POINTER(TableOptions), POINTER(Buffer)]),
    "quire_markdown_options_init": (None, [POINTER(MarkdownOptions)]),
    "quire_docx_options_init": (None, [POINTER(DocxOptions)]),
    "quire_to_docx": (Status, [Doc, POINTER(DocxOptions), POINTER(Buffer), POINTER(Buffer)]),
    "quire_page_markdown": (Status, [Doc, c_uint32, POINTER(MarkdownOptions), POINTER(Buffer)]),
    "quire_search_options_init": (None, [POINTER(SearchOptions)]),
    "quire_search_with": (Status, [Doc, c_char_p, c_uint32, POINTER(SearchOptions), POINTER(Buffer)]),
    "quire_render_page_jpeg": (Status, [Doc, c_uint32, POINTER(RenderOptions), c_uint8, POINTER(Buffer)]),
    "quire_render_page_pnm": (Status, [Doc, c_uint32, POINTER(RenderOptions), POINTER(Buffer)]),
    "quire_render_page_pam": (Status, [Doc, c_uint32, POINTER(RenderOptions), POINTER(Buffer)]),
    "quire_render_cbz": (
        Status,
        [Doc, POINTER(c_uint32), c_size_t, POINTER(RenderOptions), c_uint8, POINTER(Buffer)],
    ),
    "quire_render_page_svg": (Status, [Doc, c_uint32, c_bool, c_double, POINTER(Buffer)]),
    "quire_render_page_svg_selectable": (Status, [Doc, c_uint32, c_bool, c_double, POINTER(Buffer)]),
    "quire_pages_to_pdf": (Status, [Doc, POINTER(c_uint32), c_size_t, c_bool, c_double, POINTER(Doc)]),
    # Slice 4a
    "quire_render_page_view": (Status, [Doc, c_uint32, POINTER(RenderOptions), POINTER(PixmapView)]),
    "quire_set_page_box": (
        Status,
        [Doc, POINTER(c_uint32), c_size_t, c_char_p, c_uint32, POINTER(c_double * 4)],
    ),
    "quire_resize_pages": (
        Status,
        [Doc, POINTER(c_uint32), c_size_t, c_char_p, c_double, c_double, c_double],
    ),
    "quire_impose_options_init": (None, [POINTER(ImposeOptions)]),
    "quire_impose": (
        Status,
        [Doc, POINTER(c_uint32), c_size_t, c_char_p, POINTER(ImposeOptions), POINTER(Doc)],
    ),
    "quire_images_options_init": (None, [POINTER(ImagesOptions)]),
    "quire_from_images": (
        Status,
        [POINTER(ImageInput), c_size_t, POINTER(ImagesOptions), POINTER(OpenOptions), POINTER(Doc)],
    ),
    # Slice 4b: writing, Drawing, signing
    "quire_place_image": (Status, [Doc, c_uint32, c_void_p, c_size_t, POINTER(c_double * 4), c_uint32, c_uint32, c_double]),
    "quire_add_font": (Status, [Doc, c_void_p, c_size_t, c_uint32, POINTER(c_uint32)]),
    "quire_draw_text_options_init": (None, [POINTER(DrawTextOptions)]),
    "quire_draw_text": (
        Status,
        [Doc, c_uint32, c_char_p, POINTER(c_double * 4), POINTER(DrawTextOptions), POINTER(TextLayout)],
    ),
    "quire_drawing_new": (DrawingPtr, []),
    "quire_drawing_free": (None, [DrawingPtr]),
    "quire_drawing_move_to": (Status, [DrawingPtr, c_double, c_double]),
    "quire_drawing_line_to": (Status, [DrawingPtr, c_double, c_double]),
    "quire_drawing_curve_to": (Status, [DrawingPtr, c_double, c_double, c_double, c_double, c_double, c_double]),
    "quire_drawing_close": (Status, [DrawingPtr]),
    "quire_drawing_rect": (Status, [DrawingPtr, c_double, c_double, c_double, c_double]),
    "quire_drawing_fill": (Status, [DrawingPtr, c_uint32]),
    "quire_drawing_stroke": (Status, [DrawingPtr]),
    "quire_drawing_fill_stroke": (Status, [DrawingPtr, c_uint32]),
    "quire_drawing_clip": (Status, [DrawingPtr, c_uint32]),
    "quire_drawing_save": (Status, [DrawingPtr]),
    "quire_drawing_restore": (Status, [DrawingPtr]),
    "quire_drawing_transform": (Status, [DrawingPtr, POINTER(c_double * 6)]),
    "quire_drawing_fill_color": (Status, [DrawingPtr, c_uint32, c_double, c_double, c_double, c_double]),
    "quire_drawing_stroke_color": (Status, [DrawingPtr, c_uint32, c_double, c_double, c_double, c_double]),
    "quire_drawing_line_width": (Status, [DrawingPtr, c_double]),
    "quire_drawing_line_cap": (Status, [DrawingPtr, c_uint8]),
    "quire_drawing_line_join": (Status, [DrawingPtr, c_uint8]),
    "quire_drawing_miter_limit": (Status, [DrawingPtr, c_double]),
    "quire_drawing_dash": (Status, [DrawingPtr, POINTER(c_double), c_size_t, c_double]),
    "quire_drawing_opacity": (Status, [DrawingPtr, c_double, c_double]),
    "quire_drawing_blend_mode": (Status, [DrawingPtr, c_char_p]),
    "quire_drawing_image": (Status, [DrawingPtr, c_void_p, c_size_t, POINTER(c_double * 4), c_uint32]),
    "quire_drawing_text": (
        Status,
        [DrawingPtr, c_double, c_double, c_char_p, c_bool, c_uint32, c_char_p, c_double],
    ),
    "quire_draw": (Status, [Doc, c_uint32, DrawingPtr, c_uint32, POINTER(c_uint32)]),
    "quire_sign_options_init": (None, [POINTER(SignOptions)]),
    "quire_prepare_signature": (Status, [Doc, POINTER(SignOptions), POINTER(PreparedSigPtr)]),
    "quire_signature_signed_attributes": (Status, [PreparedSigPtr, POINTER(Buffer)]),
    "quire_signature_digest_algorithm": (c_char_p, [PreparedSigPtr]),
    "quire_signature_key_type": (c_char_p, [PreparedSigPtr]),
    "quire_signature_timestamp_request": (Status, [PreparedSigPtr, c_void_p, c_size_t, POINTER(Buffer)]),
    "quire_signature_finish": (
        Status,
        [PreparedSigPtr, c_void_p, c_size_t, c_void_p, c_size_t, POINTER(Buffer)],
    ),
    "quire_signature_free": (None, [PreparedSigPtr]),
    "quire_verify_options_init": (None, [POINTER(VerifyOptions)]),
    "quire_verify_signatures_json": (Status, [c_void_p, c_size_t, POINTER(VerifyOptions), POINTER(Buffer)]),
    # Barcodes
    "quire_barcode_options_init": (None, [POINTER(BarcodeOptions)]),
    "quire_barcode_read_options_init": (None, [POINTER(BarcodeReadOptions)]),
    "quire_drawing_barcode": (
        Status,
        [DrawingPtr, c_char_p, c_char_p, POINTER(c_double * 4), POINTER(BarcodeOptions)],
    ),
    "quire_barcode_json": (Status, [c_char_p, c_char_p, POINTER(BarcodeOptions), POINTER(Buffer)]),
    "quire_page_barcodes_json": (Status, [Doc, c_uint32, POINTER(BarcodeReadOptions), POINTER(Buffer)]),
    "quire_read_barcodes_json": (
        Status,
        [c_void_p, c_uint32, c_uint32, POINTER(BarcodeReadOptions), POINTER(Buffer)],
    ),
    # Slice 4c: low-level object API (D143)
    "quire_object_wire": (Status, [Doc, c_uint32, c_uint32, POINTER(Buffer)]),
    "quire_trailer_wire": (Status, [Doc, POINTER(Buffer)]),
    "quire_object_refs": (Status, [Doc, POINTER(Buffer)]),
    "quire_page_ref": (Status, [Doc, c_uint32, POINTER(c_uint32), POINTER(c_uint32)]),
    "quire_set_object_wire": (Status, [Doc, c_uint32, c_uint32, c_void_p, c_size_t]),
    "quire_add_object_wire": (Status, [Doc, c_void_p, c_size_t, POINTER(c_uint32)]),
    "quire_stream_data": (Status, [Doc, c_uint32, c_uint32, c_bool, POINTER(Buffer)]),
    "quire_set_stream_wire": (
        Status,
        [Doc, c_uint32, c_uint32, c_void_p, c_size_t, c_void_p, c_size_t, c_bool, c_bool, POINTER(c_uint32)],
    ),
    "quire_set_trailer_entry": (Status, [Doc, c_char_p, c_void_p, c_size_t]),
    # Images and fonts (D296)
    "quire_images_json": (Status, [Doc, c_uint32, POINTER(Buffer)]),
    "quire_fonts_json": (Status, [Doc, c_uint32, POINTER(Buffer)]),
    "quire_extract_image_options_init": (None, [POINTER(ExtractImageOptions)]),
    "quire_extract_image": (
        Status,
        [Doc, c_uint32, c_uint32, POINTER(ExtractImageOptions), POINTER(ExtractedImage)],
    ),
    "quire_extract_font": (Status, [Doc, c_uint32, c_uint32, POINTER(ExtractedFont)]),
    # Undo (D297)
    "quire_enable_undo": (Status, [Doc, c_uint32]),
    "quire_undo": (Status, [Doc, POINTER(c_bool)]),
    "quire_redo": (Status, [Doc, POINTER(c_bool)]),
    "quire_undo_steps": (Status, [Doc, POINTER(c_size_t), POINTER(c_size_t)]),
    "quire_begin_edit": (Status, [Doc]),
    "quire_end_edit": (Status, [Doc, c_bool]),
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
        (TableOptions, lib.quire_table_options_init),
        (MarkdownOptions, lib.quire_markdown_options_init),
        (EncryptOptions, lib.quire_encrypt_options_init),
        (MergeOptions, lib.quire_merge_options_init),
        (ImposeOptions, lib.quire_impose_options_init),
        (ImagesOptions, lib.quire_images_options_init),
        (DrawTextOptions, lib.quire_draw_text_options_init),
        (SignOptions, lib.quire_sign_options_init),
        (VerifyOptions, lib.quire_verify_options_init),
        (BarcodeOptions, lib.quire_barcode_options_init),
        (BarcodeReadOptions, lib.quire_barcode_read_options_init),
        (ExtractImageOptions, lib.quire_extract_image_options_init),
        (TableOptions, lib.quire_table_options_init),
        (MarkdownOptions, lib.quire_markdown_options_init),
        (SearchOptions, lib.quire_search_options_init),
        (DocxOptions, lib.quire_docx_options_init),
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
