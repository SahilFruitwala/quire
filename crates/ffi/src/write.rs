//! Writing on pages (#100, #138, #139): `place_image`, `add_font`,
//! `draw_text`, and the `QuireDrawing` vector/text/image builder.

use std::ffi::c_char;
use std::ptr;

use quire_pdf::{
    Color, DrawFont, DrawMode, DrawTextOptions, Drawing, FillRule, FontId, ImageFit, ImageStamp,
    Rect, StampMode, TextAlign,
};

use crate::{
    QUIRE_ALIGN_CENTER, QUIRE_ALIGN_LEFT, QUIRE_ALIGN_RIGHT, QuireDoc, QuireStatus, Result, bad,
    bytes, doc_mut, guard, opt_str, out_ptr, page_index, read_options,
};

/// `quire_place_image` and `quire_drawing_image` fit modes.
pub const QUIRE_IMAGE_FIT_CONTAIN: u32 = 0;
pub const QUIRE_IMAGE_FIT_FILL: u32 = 1;

/// `quire_place_image` placement modes.
pub const QUIRE_STAMP_MODE_CONTENT: u32 = 0;
pub const QUIRE_STAMP_MODE_ANNOTATION: u32 = 1;

/// `quire_drawing_fill`, `quire_drawing_fill_stroke`, `quire_drawing_clip`
/// winding rules.
pub const QUIRE_FILL_NONZERO: u32 = 0;
pub const QUIRE_FILL_EVENODD: u32 = 1;

/// `quire_draw` modes.
pub const QUIRE_DRAW_MODE_APPEND: u32 = 0;
pub const QUIRE_DRAW_MODE_BEHIND: u32 = 1;
pub const QUIRE_DRAW_MODE_REPLACE: u32 = 2;

fn image_fit(v: u32) -> Result<ImageFit> {
    match v {
        QUIRE_IMAGE_FIT_CONTAIN => Ok(ImageFit::Contain),
        QUIRE_IMAGE_FIT_FILL => Ok(ImageFit::Fill),
        _ => Err(bad("fit is a QUIRE_IMAGE_FIT_* value")),
    }
}

fn fill_rule(v: u32) -> Result<FillRule> {
    match v {
        QUIRE_FILL_NONZERO => Ok(FillRule::NonZero),
        QUIRE_FILL_EVENODD => Ok(FillRule::EvenOdd),
        _ => Err(bad("rule is a QUIRE_FILL_* value")),
    }
}

/// Place a JPEG or PNG image on page `page` (1-based) in `rect`
/// (`[x0, y0, x1, y1]`, displayed-page coordinates, D53). `fit` is a
/// `QUIRE_IMAGE_FIT_*` value, `mode` is a `QUIRE_STAMP_MODE_*` value, and
/// `opacity` is 0–1.
///
/// # Safety
/// `doc` is a live handle; `image` is valid for `len` bytes; `rect` is
/// valid for 4 doubles.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_place_image(
    doc: *mut QuireDoc,
    page: u32,
    image: *const u8,
    len: usize,
    rect: *const [f64; 4],
    fit: u32,
    mode: u32,
    opacity: f64,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let d = unsafe { doc_mut(doc) }?;
        // SAFETY: per this function's contract.
        let img = unsafe { bytes(image, len) }?;
        // SAFETY: per this function's contract.
        let &[x0, y0, x1, y1] = unsafe { rect.as_ref() }.ok_or_else(|| bad("rect is NULL"))?;
        let fit = image_fit(fit)?;
        let mode = match mode {
            QUIRE_STAMP_MODE_CONTENT => StampMode::Content,
            QUIRE_STAMP_MODE_ANNOTATION => StampMode::Annotation,
            _ => return Err(bad("mode is a QUIRE_STAMP_MODE_* value")),
        };
        let opts = ImageStamp { fit, mode, opacity };
        d.doc
            .place_image(page_index(page)?, img, Rect::new(x0, y0, x1, y1), &opts)?;
        Ok(())
    })
}

/// Embed a TrueType or OpenType font (collection member `index`) for `quire_draw_text`
/// and `quire_drawing_text` (#138); writes its font id into `*out_id`.
///
/// # Safety
/// `doc` is a live handle; `data` is valid for `len` bytes; `out_id` is
/// valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_add_font(
    doc: *mut QuireDoc,
    data: *const u8,
    len: usize,
    index: u32,
    out_id: *mut u32,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out_id = unsafe { out_ptr(out_id, "out_id") }?;
        *out_id = 0;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_mut(doc) }?;
        // SAFETY: per this function's contract.
        let font = unsafe { bytes(data, len) }?;
        let id = d.doc.add_font(font, index)?;
        *out_id = id.0;
        Ok(())
    })
}

/// Options for `quire_draw_text`. Fill with `quire_draw_text_options_init`,
/// then set fields.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct QuireDrawTextOptions {
    /// `sizeof(QuireDrawTextOptions)`, set by `quire_draw_text_options_init`.
    pub struct_size: usize,
    /// When true, use `font_id` from `quire_add_font`; otherwise use
    /// `standard_font` (NULL = `"Helvetica"`).
    pub has_font_id: bool,
    pub font_id: u32,
    pub standard_font: *const c_char,
    /// Font size in points. Default 12.
    pub size: f64,
    /// Fill colour, RGB 0–1. Default black `[0, 0, 0]`.
    pub color: [f64; 3],
    /// A `QUIRE_ALIGN_*` value. Default `QUIRE_ALIGN_LEFT`.
    pub align: u32,
    /// Baseline-to-baseline distance as a multiple of `size`. Default 1.2.
    pub line_height: f64,
    /// Opacity 0–1. Default 1.0.
    pub opacity: f64,
}

impl Default for QuireDrawTextOptions {
    fn default() -> Self {
        let d = DrawTextOptions::default();
        QuireDrawTextOptions {
            struct_size: size_of::<QuireDrawTextOptions>(),
            has_font_id: false,
            font_id: 0,
            standard_font: ptr::null(),
            size: d.size,
            color: d.color,
            align: QUIRE_ALIGN_LEFT,
            line_height: d.line_height,
            opacity: d.opacity,
        }
    }
}

/// Fill `opts` with the defaults and its `struct_size`.
///
/// # Safety
/// `opts` is NULL or valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_draw_text_options_init(opts: *mut QuireDrawTextOptions) {
    // SAFETY: per this function's contract.
    if let Some(o) = unsafe { opts.as_mut() } {
        *o = QuireDrawTextOptions::default();
    }
}

/// What `quire_draw_text` drew.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct QuireTextLayout {
    /// Lines drawn.
    pub lines: u32,
    /// False when lines that did not fit the box's height were left out.
    pub fits: bool,
    /// Drawn characters the font had no glyph for.
    pub missing: u32,
}

/// Write UTF-8 `text` on page `page` (1-based) in `rect` (`[x0, y0, x1, y1]`,
/// displayed-page coordinates), wrapped (#138). `opts` may be NULL for the
/// defaults (12 pt Helvetica, black, left-aligned). `*out` may be NULL.
///
/// # Safety
/// `doc` is a live handle; `text` is a NUL-terminated UTF-8 string; `rect`
/// is valid for 4 doubles; `opts` is NULL or filled by
/// `quire_draw_text_options_init`; `out` is NULL or valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_draw_text(
    doc: *mut QuireDoc,
    page: u32,
    text: *const c_char,
    rect: *const [f64; 4],
    opts: *const QuireDrawTextOptions,
    out: *mut QuireTextLayout,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        if let Some(o) = unsafe { out.as_mut() } {
            *o = QuireTextLayout::default();
        }
        // SAFETY: per this function's contract.
        let d = unsafe { doc_mut(doc) }?;
        // SAFETY: per this function's contract.
        let text = unsafe { opt_str(text, "text") }?.ok_or_else(|| bad("text is NULL"))?;
        // SAFETY: per this function's contract.
        let &[x0, y0, x1, y1] = unsafe { rect.as_ref() }.ok_or_else(|| bad("rect is NULL"))?;
        // SAFETY: per this function's contract.
        let o = unsafe { read_options(opts, QuireDrawTextOptions::default()) }?;
        let font = if o.has_font_id {
            DrawFont::Embedded(FontId(o.font_id))
        } else {
            // SAFETY: per this function's contract.
            let name = unsafe { opt_str(o.standard_font, "standard_font") }?
                .unwrap_or_else(|| "Helvetica".to_owned());
            DrawFont::Standard(name)
        };
        let align = match o.align {
            QUIRE_ALIGN_LEFT => TextAlign::Left,
            QUIRE_ALIGN_CENTER => TextAlign::Center,
            QUIRE_ALIGN_RIGHT => TextAlign::Right,
            _ => return Err(bad("align is a QUIRE_ALIGN_* value")),
        };
        let eng = DrawTextOptions {
            font,
            size: o.size,
            color: o.color,
            align,
            line_height: o.line_height,
            opacity: o.opacity,
        };
        let layout = d
            .doc
            .draw_text(page_index(page)?, &text, Rect::new(x0, y0, x1, y1), &eng)?;
        // SAFETY: per this function's contract.
        if let Some(o) = unsafe { out.as_mut() } {
            *o = QuireTextLayout {
                lines: u32::try_from(layout.lines).unwrap_or(u32::MAX),
                fits: layout.fits,
                missing: u32::try_from(layout.missing).unwrap_or(u32::MAX),
            };
        }
        Ok(())
    })
}

// ---- Drawing builder (#139, D128) ----

/// A sequence of vector, text and image drawing commands (#139). Create
/// with `quire_drawing_new`, populate with `quire_drawing_*`, apply to a
/// page with `quire_draw`, and release with `quire_drawing_free`.
pub struct QuireDrawing(Drawing);

/// Create an empty `QuireDrawing`. Release with `quire_drawing_free`.
#[unsafe(no_mangle)]
pub extern "C" fn quire_drawing_new() -> *mut QuireDrawing {
    Box::into_raw(Box::new(QuireDrawing(Drawing::new())))
}

/// Free a `QuireDrawing`. NULL is a no-op.
///
/// # Safety
/// `drawing` is NULL or a live handle from `quire_drawing_new`, freed once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_drawing_free(drawing: *mut QuireDrawing) {
    if !drawing.is_null() {
        // SAFETY: came from `Box::into_raw` in `quire_drawing_new`.
        drop(unsafe { Box::from_raw(drawing) });
    }
}

/// # Safety
/// `drawing` is a live `QuireDrawing` handle.
pub(crate) unsafe fn drawing_mut<'a>(drawing: *mut QuireDrawing) -> Result<&'a mut Drawing> {
    // SAFETY: per the caller's contract.
    unsafe { drawing.as_mut() }
        .map(|d| &mut d.0)
        .ok_or_else(|| bad("drawing is NULL"))
}

/// # Safety
/// `drawing` is a live `QuireDrawing` handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_drawing_move_to(
    drawing: *mut QuireDrawing,
    x: f64,
    y: f64,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        unsafe { drawing_mut(drawing) }?.move_to(x, y);
        Ok(())
    })
}

/// # Safety
/// `drawing` is a live `QuireDrawing` handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_drawing_line_to(
    drawing: *mut QuireDrawing,
    x: f64,
    y: f64,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        unsafe { drawing_mut(drawing) }?.line_to(x, y);
        Ok(())
    })
}

/// # Safety
/// `drawing` is a live `QuireDrawing` handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_drawing_curve_to(
    drawing: *mut QuireDrawing,
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
    x3: f64,
    y3: f64,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        unsafe { drawing_mut(drawing) }?.curve_to(x1, y1, x2, y2, x3, y3);
        Ok(())
    })
}

/// # Safety
/// `drawing` is a live `QuireDrawing` handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_drawing_close(drawing: *mut QuireDrawing) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        unsafe { drawing_mut(drawing) }?.close();
        Ok(())
    })
}

/// # Safety
/// `drawing` is a live `QuireDrawing` handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_drawing_rect(
    drawing: *mut QuireDrawing,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        unsafe { drawing_mut(drawing) }?.rect(x, y, w, h);
        Ok(())
    })
}

/// # Safety
/// `drawing` is a live `QuireDrawing` handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_drawing_fill(drawing: *mut QuireDrawing, rule: u32) -> QuireStatus {
    guard(|| {
        let rule = fill_rule(rule)?;
        // SAFETY: per this function's contract.
        unsafe { drawing_mut(drawing) }?.fill(rule);
        Ok(())
    })
}

/// # Safety
/// `drawing` is a live `QuireDrawing` handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_drawing_stroke(drawing: *mut QuireDrawing) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        unsafe { drawing_mut(drawing) }?.stroke();
        Ok(())
    })
}

/// # Safety
/// `drawing` is a live `QuireDrawing` handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_drawing_fill_stroke(
    drawing: *mut QuireDrawing,
    rule: u32,
) -> QuireStatus {
    guard(|| {
        let rule = fill_rule(rule)?;
        // SAFETY: per this function's contract.
        unsafe { drawing_mut(drawing) }?.fill_stroke(rule);
        Ok(())
    })
}

/// # Safety
/// `drawing` is a live `QuireDrawing` handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_drawing_clip(drawing: *mut QuireDrawing, rule: u32) -> QuireStatus {
    guard(|| {
        let rule = fill_rule(rule)?;
        // SAFETY: per this function's contract.
        unsafe { drawing_mut(drawing) }?.clip(rule);
        Ok(())
    })
}

/// # Safety
/// `drawing` is a live `QuireDrawing` handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_drawing_save(drawing: *mut QuireDrawing) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        unsafe { drawing_mut(drawing) }?.save();
        Ok(())
    })
}

/// # Safety
/// `drawing` is a live `QuireDrawing` handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_drawing_restore(drawing: *mut QuireDrawing) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        unsafe { drawing_mut(drawing) }?.restore();
        Ok(())
    })
}

/// Concatenate a 6-element affine matrix `[a, b, c, d, e, f]`.
///
/// # Safety
/// `drawing` is a live `QuireDrawing` handle; `matrix` is valid for 6 doubles.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_drawing_transform(
    drawing: *mut QuireDrawing,
    matrix: *const [f64; 6],
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let m = unsafe { matrix.as_ref() }.ok_or_else(|| bad("matrix is NULL"))?;
        // SAFETY: per this function's contract.
        unsafe { drawing_mut(drawing) }?.transform(*m);
        Ok(())
    })
}

fn color_from(components: u32, c0: f64, c1: f64, c2: f64, c3: f64) -> Result<Color> {
    match components {
        1 => Ok(Color::Gray(c0)),
        3 => Ok(Color::Rgb(c0, c1, c2)),
        4 => Ok(Color::Cmyk(c0, c1, c2, c3)),
        _ => Err(bad("components is 1 (gray), 3 (rgb) or 4 (cmyk)")),
    }
}

/// Set the fill colour: `components` is 1 (gray `c0`), 3 (RGB `c0,c1,c2`)
/// or 4 (CMYK `c0,c1,c2,c3`).
///
/// # Safety
/// `drawing` is a live `QuireDrawing` handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_drawing_fill_color(
    drawing: *mut QuireDrawing,
    components: u32,
    c0: f64,
    c1: f64,
    c2: f64,
    c3: f64,
) -> QuireStatus {
    guard(|| {
        let col = color_from(components, c0, c1, c2, c3)?;
        // SAFETY: per this function's contract.
        unsafe { drawing_mut(drawing) }?.fill_color(col);
        Ok(())
    })
}

/// Set the stroke colour: `components` is 1 (gray), 3 (RGB) or 4 (CMYK).
///
/// # Safety
/// `drawing` is a live `QuireDrawing` handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_drawing_stroke_color(
    drawing: *mut QuireDrawing,
    components: u32,
    c0: f64,
    c1: f64,
    c2: f64,
    c3: f64,
) -> QuireStatus {
    guard(|| {
        let col = color_from(components, c0, c1, c2, c3)?;
        // SAFETY: per this function's contract.
        unsafe { drawing_mut(drawing) }?.stroke_color(col);
        Ok(())
    })
}

/// # Safety
/// `drawing` is a live `QuireDrawing` handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_drawing_line_width(
    drawing: *mut QuireDrawing,
    width: f64,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        unsafe { drawing_mut(drawing) }?.line_width(width);
        Ok(())
    })
}

/// # Safety
/// `drawing` is a live `QuireDrawing` handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_drawing_line_cap(
    drawing: *mut QuireDrawing,
    cap: u8,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        unsafe { drawing_mut(drawing) }?.line_cap(cap);
        Ok(())
    })
}

/// # Safety
/// `drawing` is a live `QuireDrawing` handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_drawing_line_join(
    drawing: *mut QuireDrawing,
    join: u8,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        unsafe { drawing_mut(drawing) }?.line_join(join);
        Ok(())
    })
}

/// # Safety
/// `drawing` is a live `QuireDrawing` handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_drawing_miter_limit(
    drawing: *mut QuireDrawing,
    limit: f64,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        unsafe { drawing_mut(drawing) }?.miter_limit(limit);
        Ok(())
    })
}

/// Set the dash pattern (`pattern[0..count]` and `phase`; `count == 0`
/// restores solid lines).
///
/// # Safety
/// `drawing` is a live `QuireDrawing` handle; `pattern` is NULL (when
/// `count == 0`) or valid for `count` doubles.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_drawing_dash(
    drawing: *mut QuireDrawing,
    pattern: *const f64,
    count: usize,
    phase: f64,
) -> QuireStatus {
    guard(|| {
        let pat: &[f64] = if count == 0 {
            &[]
        } else if pattern.is_null() {
            return Err(bad("pattern is NULL"));
        } else {
            // SAFETY: non-null and valid for `count` doubles per the contract.
            unsafe { std::slice::from_raw_parts(pattern, count) }
        };
        // SAFETY: per this function's contract.
        unsafe { drawing_mut(drawing) }?.dash(pat, phase);
        Ok(())
    })
}

/// # Safety
/// `drawing` is a live `QuireDrawing` handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_drawing_opacity(
    drawing: *mut QuireDrawing,
    fill: f64,
    stroke: f64,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        unsafe { drawing_mut(drawing) }?.opacity(fill, stroke);
        Ok(())
    })
}

/// Set the PDF blend mode name (e.g. `"Normal"`, `"Multiply"`).
///
/// # Safety
/// `drawing` is a live `QuireDrawing` handle; `mode` is a NUL-terminated
/// UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_drawing_blend_mode(
    drawing: *mut QuireDrawing,
    mode: *const c_char,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let mode = unsafe { opt_str(mode, "mode") }?.ok_or_else(|| bad("mode is NULL"))?;
        // SAFETY: per this function's contract.
        unsafe { drawing_mut(drawing) }?.blend_mode(&mode);
        Ok(())
    })
}

/// Draw a JPEG or PNG image into `rect` (`[x0, y0, x1, y1]`) with `fit`
/// (`QUIRE_IMAGE_FIT_*`).
///
/// # Safety
/// `drawing` is a live `QuireDrawing` handle; `data` is valid for `len`
/// bytes; `rect` is valid for 4 doubles.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_drawing_image(
    drawing: *mut QuireDrawing,
    data: *const u8,
    len: usize,
    rect: *const [f64; 4],
    fit: u32,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let img = unsafe { bytes(data, len) }?;
        // SAFETY: per this function's contract.
        let &[x0, y0, x1, y1] = unsafe { rect.as_ref() }.ok_or_else(|| bad("rect is NULL"))?;
        let fit = image_fit(fit)?;
        // SAFETY: per this function's contract.
        unsafe { drawing_mut(drawing) }?.image(img, Rect::new(x0, y0, x1, y1), fit);
        Ok(())
    })
}

/// Draw a single line of text at `(x, y)` with either an embedded `font_id`
/// (`has_font_id == true`) or a `standard_font` name (NULL = `"Helvetica"`).
///
/// # Safety
/// `drawing` is a live `QuireDrawing` handle; `text` is a NUL-terminated
/// UTF-8 string; `standard_font` is NULL or a NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_drawing_text(
    drawing: *mut QuireDrawing,
    x: f64,
    y: f64,
    text: *const c_char,
    has_font_id: bool,
    font_id: u32,
    standard_font: *const c_char,
    size: f64,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let text = unsafe { opt_str(text, "text") }?.ok_or_else(|| bad("text is NULL"))?;
        let font = if has_font_id {
            DrawFont::Embedded(FontId(font_id))
        } else {
            // SAFETY: per this function's contract.
            let name = unsafe { opt_str(standard_font, "standard_font") }?
                .unwrap_or_else(|| "Helvetica".to_owned());
            DrawFont::Standard(name)
        };
        // SAFETY: per this function's contract.
        unsafe { drawing_mut(drawing) }?.text(x, y, &text, font, size);
        Ok(())
    })
}

/// Apply `drawing` to page `page` (1-based) using `mode` (`QUIRE_DRAW_MODE_*`)
/// (#139). Writes the count of missing glyphs to `*out_missing` (may be NULL).
///
/// # Safety
/// `doc` and `drawing` are live handles; `out_missing` is NULL or valid for
/// writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_draw(
    doc: *mut QuireDoc,
    page: u32,
    drawing: *const QuireDrawing,
    mode: u32,
    out_missing: *mut u32,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        if let Some(m) = unsafe { out_missing.as_mut() } {
            *m = 0;
        }
        // SAFETY: per this function's contract.
        let d = unsafe { doc_mut(doc) }?;
        // SAFETY: per this function's contract.
        let dr = unsafe { drawing.as_ref() }.ok_or_else(|| bad("drawing is NULL"))?;
        let mode = match mode {
            QUIRE_DRAW_MODE_APPEND => DrawMode::Append,
            QUIRE_DRAW_MODE_BEHIND => DrawMode::Behind,
            QUIRE_DRAW_MODE_REPLACE => DrawMode::Replace,
            _ => return Err(bad("mode is a QUIRE_DRAW_MODE_* value")),
        };
        let rep = d.doc.draw(page_index(page)?, &dr.0, mode)?;
        // SAFETY: per this function's contract.
        if let Some(m) = unsafe { out_missing.as_mut() } {
            *m = u32::try_from(rep.missing).unwrap_or(u32::MAX);
        }
        Ok(())
    })
}
