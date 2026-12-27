//! Annotations (#135, #136) and redaction (#52), D156.

use std::ffi::c_char;
use std::fmt::Write as _;

use quire_pdf::{AnnotKind, Annotation, ImageFit, LineEnd, ObjId, Point, Rect, RedactOptions};

use crate::{
    QuireBuffer, QuireDoc, QuireStatus, Result, bad, doc_mut, doc_ref, guard, json_num, json_str,
    opt_str, out_ptr, page_index,
};

/// A sticky note at one point.
pub const QUIRE_ANNOT_NOTE: u32 = 0;
/// Highlighted text: quads or rects.
pub const QUIRE_ANNOT_HIGHLIGHT: u32 = 1;
/// Underlined text: quads or rects.
pub const QUIRE_ANNOT_UNDERLINE: u32 = 2;
/// Struck-out text: quads or rects.
pub const QUIRE_ANNOT_STRIKEOUT: u32 = 3;
/// Freehand strokes.
pub const QUIRE_ANNOT_INK: u32 = 4;
/// A rectangle.
pub const QUIRE_ANNOT_SQUARE: u32 = 5;
/// An ellipse in a rectangle.
pub const QUIRE_ANNOT_CIRCLE: u32 = 6;
/// A line between two points.
pub const QUIRE_ANNOT_LINE: u32 = 7;
/// A closed polygon.
pub const QUIRE_ANNOT_POLYGON: u32 = 8;
/// An open polyline.
pub const QUIRE_ANNOT_POLYLINE: u32 = 9;
/// Text in a box (Helvetica, wrapped); with `points` (2 or 3) a callout.
pub const QUIRE_ANNOT_FREETEXT: u32 = 10;
/// A stamp in `rect`: a standard `name` ("Approved", "Draft", …), or an
/// image (JPEG or PNG bytes in `data`).
pub const QUIRE_ANNOT_STAMP: u32 = 11;
/// A caret in `rect`.
pub const QUIRE_ANNOT_CARET: u32 = 12;
/// The pop-up of annotation `parent`, in `rect`.
pub const QUIRE_ANNOT_POPUP: u32 = 13;
/// A reply to annotation `parent`; its words are `contents`.
pub const QUIRE_ANNOT_REPLY: u32 = 14;
/// A file attachment: `data` embedded as `text`, icon `name` at the point.
pub const QUIRE_ANNOT_ATTACHMENT: u32 = 15;
/// Text with a zigzag underline (D301): quads or rects.
pub const QUIRE_ANNOT_SQUIGGLY: u32 = 16;

/// `flags`: a pop-up starts open.
pub const QUIRE_ANNOT_FLAG_OPEN: u32 = 1;
/// `flags`: a reply is grouped with its parent (`/RT /Group`).
pub const QUIRE_ANNOT_FLAG_GROUP: u32 = 2;
/// `flags`: a caret has the paragraph symbol.
pub const QUIRE_ANNOT_FLAG_PARAGRAPH: u32 = 4;
/// `flags`: an image stamp is stretched to `rect` instead of fitted.
pub const QUIRE_ANNOT_FLAG_FILL: u32 = 8;

/// `line_ends` values: none, square, circle, diamond, open arrow, closed
/// arrow, butt, reversed open arrow, reversed closed arrow, slash.
pub const QUIRE_LINE_END_NONE: u32 = 0;
pub const QUIRE_LINE_END_SQUARE: u32 = 1;
pub const QUIRE_LINE_END_CIRCLE: u32 = 2;
pub const QUIRE_LINE_END_DIAMOND: u32 = 3;
pub const QUIRE_LINE_END_OPEN_ARROW: u32 = 4;
pub const QUIRE_LINE_END_CLOSED_ARROW: u32 = 5;
pub const QUIRE_LINE_END_BUTT: u32 = 6;
pub const QUIRE_LINE_END_ROPEN_ARROW: u32 = 7;
pub const QUIRE_LINE_END_RCLOSED_ARROW: u32 = 8;
pub const QUIRE_LINE_END_SLASH: u32 = 9;

const TYPES: [&str; 17] = [
    "note",
    "highlight",
    "underline",
    "strikeout",
    "ink",
    "square",
    "circle",
    "line",
    "polygon",
    "polyline",
    "freetext",
    "stamp",
    "caret",
    "popup",
    "reply",
    "attachment",
    "squiggly",
];

/// A markup annotation for `quire_add_annotation` and
/// `quire_update_annotation`, as the JS `AnnotationSpec`. Coordinates are
/// PDF points in the page's default user space. Zeroed style fields are
/// the JS defaults: yellow, no fill, opaque, 1 pt wide, 12 pt text.
///
/// Geometry by `kind`:
/// - note: `points` holds 1 point; line: 2 (from, to); polygon and
///   polyline: the vertices.
/// - highlight, underline, strikeout, squiggly: `points` holds quads, 4
///   points each (upper-left, upper-right, lower-left, lower-right), or
///   `rects` holds axis-aligned rects, `x0 y0 x1 y1` each; not both.
/// - ink: `points` holds every stroke's points in turn, `stroke_lens` the
///   point count of each stroke.
/// - square, circle, freetext, stamp, caret, popup: `rect`.
/// - freetext callout: `rect` is the text box, `points` the callout line
///   (2 points, or 3 with a knee).
/// - attachment: `points` holds 1 point, the icon's lower-left corner.
/// - popup and reply: `parent` is the annotation's id (on the same page).
///
/// A dashed border (D301) is not a field here: pass it to
/// `quire_add_annotation_with_dash`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct QuireAnnotation {
    /// A `QUIRE_ANNOT_*` value.
    pub kind: u32,
    /// `point_count` points, 2 numbers each.
    pub points: *const f64,
    pub point_count: usize,
    /// `rect_count` rects, 4 numbers each.
    pub rects: *const f64,
    pub rect_count: usize,
    /// Ink strokes' point counts.
    pub stroke_lens: *const u32,
    pub stroke_count: usize,
    pub rect: [f64; 4],
    /// Use `color` (stroke and text colour, RGB 0–1) instead of yellow.
    pub has_color: bool,
    pub color: [f64; 3],
    /// Use `fill` (interior colour; a free text's background).
    pub has_fill: bool,
    pub fill: [f64; 3],
    /// 0–1; 0 for the default, 1.
    pub opacity: f64,
    /// Border width in points; 0 for the default, 1.
    pub width: f64,
    /// A free text's text (required for free text, else NULL).
    pub text: *const c_char,
    /// A free text's size; 0 for the default, 12.
    pub font_size: f64,
    /// NULL for none.
    pub author: *const c_char,
    /// Comment text shown in the viewer's pop-up; NULL for none.
    pub contents: *const c_char,
    /// Modification date as a PDF date string (`D:20261204120000Z`); NULL
    /// for none.
    pub date: *const c_char,
    /// Line, polyline: the endings at the start and end; a callout's
    /// first. `QUIRE_LINE_END_*`, 0 for none.
    pub line_ends: [u32; 2],
    /// Cloudy border intensity (square, circle, polygon): 1 or 2; 0 for
    /// none.
    pub cloud: u32,
    /// The annotation a pop-up or reply belongs to (its id).
    pub parent: u32,
    /// A stamp's standard name, an attachment's icon ("PushPin" when NULL).
    pub name: *const c_char,
    /// An attachment's MIME type; NULL for none.
    pub mime: *const c_char,
    /// An image stamp's JPEG or PNG bytes, or an attachment's file.
    pub data: *const u8,
    pub data_len: usize,
    /// `QUIRE_ANNOT_FLAG_*`.
    pub flags: u32,
}

/// `n` items of `k` numbers each from `p`.
unsafe fn nums<'a>(p: *const f64, n: usize, k: usize, what: &str) -> Result<&'a [f64]> {
    if n == 0 {
        return Ok(&[]);
    }
    if p.is_null() {
        return Err(bad(&format!("{what} is NULL with a count")));
    }
    let len = n
        .checked_mul(k)
        .ok_or_else(|| bad(&format!("{what} count overflows")))?;
    // SAFETY: non-null, and the caller vouches for `len` numbers.
    let v = unsafe { std::slice::from_raw_parts(p, len) };
    if v.iter().any(|x| !x.is_finite()) {
        return Err(bad(&format!("{what} must be finite")));
    }
    Ok(v)
}

fn pairs(v: &[f64]) -> Vec<Point> {
    v.as_chunks::<2>().0.iter().map(|[x, y]| (*x, *y)).collect()
}

unsafe fn annotation(a: &QuireAnnotation) -> Result<Annotation> {
    // SAFETY: per the callers' contracts.
    let pts = pairs(unsafe { nums(a.points, a.point_count, 2, "points") }?);
    // SAFETY: per the callers' contracts.
    let rects = unsafe { nums(a.rects, a.rect_count, 4, "rects") }?;
    let lens: &[u32] = if a.stroke_count == 0 {
        &[]
    } else if a.stroke_lens.is_null() {
        return Err(bad("stroke_lens is NULL with a count"));
    } else {
        // SAFETY: non-null, `stroke_count` entries per the contract.
        unsafe { std::slice::from_raw_parts(a.stroke_lens, a.stroke_count) }
    };
    // SAFETY: per the callers' contracts.
    let text = unsafe { opt_str(a.text, "text") }?;
    let k = a.kind;
    let ty = TYPES
        .get(k as usize)
        .copied()
        .ok_or_else(|| bad("kind is a QUIRE_ANNOT_* value"))?;
    let only = |ok: bool, what: &str| {
        if ok {
            Ok(())
        } else {
            Err(bad(&format!("{ty}: {what}")))
        }
    };
    let markup = matches!(
        k,
        QUIRE_ANNOT_HIGHLIGHT
            | QUIRE_ANNOT_UNDERLINE
            | QUIRE_ANNOT_STRIKEOUT
            | QUIRE_ANNOT_SQUIGGLY
    );
    let boxed = matches!(
        k,
        QUIRE_ANNOT_SQUARE
            | QUIRE_ANNOT_CIRCLE
            | QUIRE_ANNOT_FREETEXT
            | QUIRE_ANNOT_STAMP
            | QUIRE_ANNOT_CARET
            | QUIRE_ANNOT_POPUP
    );
    // SAFETY: per the callers' contracts.
    let name = unsafe { opt_str(a.name, "name") }?;
    // SAFETY: per the callers' contracts.
    let mime = unsafe { opt_str(a.mime, "mime") }?;
    let data: &[u8] = if a.data.is_null() {
        only(a.data_len == 0, "data_len is for data")?;
        &[]
    } else {
        // SAFETY: non-null, and the caller vouches for `data_len` bytes.
        unsafe { std::slice::from_raw_parts(a.data, a.data_len) }
    };
    let flags = a.flags;
    let flag = |bit: u32, ok: bool, what: &str| -> Result<bool> {
        if flags & bit != 0 && !ok {
            return Err(bad(&format!("{ty}: {what}")));
        }
        Ok(flags & bit != 0)
    };
    let known = QUIRE_ANNOT_FLAG_OPEN
        | QUIRE_ANNOT_FLAG_GROUP
        | QUIRE_ANNOT_FLAG_PARAGRAPH
        | QUIRE_ANNOT_FLAG_FILL;
    only(flags & !known == 0, "unknown flags")?;
    let open = flag(
        QUIRE_ANNOT_FLAG_OPEN,
        k == QUIRE_ANNOT_POPUP,
        "OPEN is for popup",
    )?;
    let group = flag(
        QUIRE_ANNOT_FLAG_GROUP,
        k == QUIRE_ANNOT_REPLY,
        "GROUP is for reply",
    )?;
    let paragraph = flag(
        QUIRE_ANNOT_FLAG_PARAGRAPH,
        k == QUIRE_ANNOT_CARET,
        "PARAGRAPH is for caret",
    )?;
    let fill_fit = flag(
        QUIRE_ANNOT_FLAG_FILL,
        k == QUIRE_ANNOT_STAMP,
        "FILL is for image stamps",
    )?;
    only(
        a.parent == 0 || matches!(k, QUIRE_ANNOT_POPUP | QUIRE_ANNOT_REPLY),
        "parent is for popup and reply",
    )?;
    only(
        mime.is_none() || k == QUIRE_ANNOT_ATTACHMENT,
        "mime is for attachment",
    )?;
    only(
        name.is_none() || matches!(k, QUIRE_ANNOT_STAMP | QUIRE_ANNOT_ATTACHMENT),
        "name is for stamp and attachment",
    )?;
    only(
        data.is_empty() || matches!(k, QUIRE_ANNOT_STAMP | QUIRE_ANNOT_ATTACHMENT),
        "data is for stamp and attachment",
    )?;
    only(
        a.cloud == 0
            || (matches!(
                k,
                QUIRE_ANNOT_SQUARE | QUIRE_ANNOT_CIRCLE | QUIRE_ANNOT_POLYGON
            ) && a.cloud <= 2),
        "cloud is 1 or 2, for square, circle and polygon",
    )?;
    only(
        a.line_ends == [0, 0]
            || matches!(
                k,
                QUIRE_ANNOT_LINE | QUIRE_ANNOT_POLYLINE | QUIRE_ANNOT_FREETEXT
            ),
        "line_ends are for line, polyline and freetext",
    )?;
    let object = |id: u32| {
        if id == 0 {
            Err(bad(&format!("{ty} needs parent")))
        } else {
            Ok(ObjId {
                num: id,
                generation: 0,
            })
        }
    };
    only(
        rects.is_empty() || markup,
        "rects are for highlight, underline, strikeout and squiggly",
    )?;
    only(
        lens.is_empty() || k == QUIRE_ANNOT_INK,
        "stroke_lens are for ink",
    )?;
    only(
        pts.is_empty() || !boxed || k == QUIRE_ANNOT_FREETEXT,
        "takes rect, not points",
    )?;
    only(a.rect == [0.0; 4] || boxed, "takes points, not rect")?;
    only(
        text.is_none() || matches!(k, QUIRE_ANNOT_FREETEXT | QUIRE_ANNOT_ATTACHMENT),
        "text is for freetext and attachment",
    )?;
    only(
        a.font_size == 0.0 || k == QUIRE_ANNOT_FREETEXT,
        "font_size is for freetext",
    )?;
    let quads = || -> Result<Vec<[Point; 4]>> {
        match (pts.is_empty(), rects.is_empty()) {
            (false, true) if pts.len().is_multiple_of(4) => Ok(pts.as_chunks::<4>().0.to_vec()),
            (false, true) => Err(bad("quads take 4 points each")),
            (true, false) => Ok(rects
                .as_chunks::<4>()
                .0
                .iter()
                .map(|[x0, y0, x1, y1]| [(*x0, *y1), (*x1, *y1), (*x0, *y0), (*x1, *y0)])
                .collect()),
            (true, true) => Err(bad(&format!("{ty} needs quads or rects"))),
            (false, false) => Err(bad(&format!("{ty} takes quads or rects, not both"))),
        }
    };
    let callout = if k == QUIRE_ANNOT_FREETEXT {
        pts.clone()
    } else {
        Vec::new()
    };
    let kind = match k {
        QUIRE_ANNOT_NOTE => match pts.as_slice() {
            [p] => AnnotKind::Note(*p),
            _ => return Err(bad("note takes 1 point")),
        },
        QUIRE_ANNOT_HIGHLIGHT => AnnotKind::Highlight(quads()?),
        QUIRE_ANNOT_UNDERLINE => AnnotKind::Underline(quads()?),
        QUIRE_ANNOT_STRIKEOUT => AnnotKind::StrikeOut(quads()?),
        QUIRE_ANNOT_SQUIGGLY => AnnotKind::Squiggly(quads()?),
        QUIRE_ANNOT_INK => {
            let mut strokes = Vec::with_capacity(lens.len());
            let mut at = 0usize;
            for n in lens {
                let end = at.saturating_add(*n as usize);
                strokes.push(
                    pts.get(at..end)
                        .ok_or_else(|| bad("stroke_lens add up to more than point_count"))?
                        .to_vec(),
                );
                at = end;
            }
            if at != pts.len() || strokes.is_empty() {
                return Err(bad("stroke_lens must add up to point_count"));
            }
            AnnotKind::Ink(strokes)
        }
        QUIRE_ANNOT_SQUARE => AnnotKind::Square(a.rect),
        QUIRE_ANNOT_CIRCLE => AnnotKind::Circle(a.rect),
        QUIRE_ANNOT_LINE => match pts.as_slice() {
            [p, q] => AnnotKind::Line(*p, *q),
            _ => return Err(bad("line takes 2 points")),
        },
        QUIRE_ANNOT_POLYGON => AnnotKind::Polygon(pts),
        QUIRE_ANNOT_POLYLINE => AnnotKind::PolyLine(pts),
        QUIRE_ANNOT_FREETEXT => AnnotKind::FreeText {
            rect: a.rect,
            text: text.ok_or_else(|| bad("freetext needs text"))?,
            size: if a.font_size == 0.0 {
                12.0
            } else {
                a.font_size
            },
        },
        QUIRE_ANNOT_STAMP => match (name, data.is_empty()) {
            (Some(name), true) => AnnotKind::Stamp { rect: a.rect, name },
            (None, false) => AnnotKind::ImageStamp {
                rect: a.rect,
                image: data.to_vec(),
                fit: if fill_fit {
                    ImageFit::Fill
                } else {
                    ImageFit::Contain
                },
            },
            _ => return Err(bad("stamp takes a name or data (an image), not both")),
        },
        QUIRE_ANNOT_CARET => AnnotKind::Caret {
            rect: a.rect,
            paragraph,
        },
        QUIRE_ANNOT_POPUP => AnnotKind::Popup {
            parent: object(a.parent)?,
            rect: a.rect,
            open,
        },
        QUIRE_ANNOT_REPLY => AnnotKind::Reply {
            to: object(a.parent)?,
            group,
        },
        _ => match pts.as_slice() {
            [p] => AnnotKind::FileAttachment {
                at: *p,
                file_name: text.ok_or_else(|| bad("attachment needs text (the file name)"))?,
                data: data.to_vec(),
                icon: name.unwrap_or_else(|| "PushPin".to_owned()),
                mime,
            },
            _ => return Err(bad("attachment takes 1 point")),
        },
    };
    let mut out = Annotation::new(kind);
    for (e, i) in out.line_ends.iter_mut().zip(a.line_ends) {
        *e = LineEnd::from_index(i as usize).ok_or_else(|| bad("unknown line ending"))?;
    }
    out.cloud = a.cloud as u8;
    out.callout = callout;
    if a.has_color {
        out.color = a.color;
    }
    out.fill = a.has_fill.then_some(a.fill);
    if a.opacity != 0.0 {
        out.opacity = a.opacity;
    }
    if a.width != 0.0 {
        out.width = a.width;
    }
    // SAFETY: per the callers' contracts.
    out.author = unsafe { opt_str(a.author, "author") }?;
    // SAFETY: per the callers' contracts.
    out.contents = unsafe { opt_str(a.contents, "contents") }?;
    // SAFETY: per the callers' contracts.
    out.modified = unsafe { opt_str(a.date, "date") }?;
    Ok(out)
}

/// `spec` with the dash pattern of `dash_count` lengths from `dash`.
///
/// # Safety
/// `spec` is NULL or points to a `QuireAnnotation` valid as its fields
/// describe; `dash` is valid for `dash_count` reads when that is not 0.
unsafe fn dashed(
    spec: *const QuireAnnotation,
    dash: *const f64,
    dash_count: usize,
) -> Result<Annotation> {
    // SAFETY: per this function's contract.
    let s = unsafe { spec.as_ref() }.ok_or_else(|| bad("spec is NULL"))?;
    // SAFETY: per this function's contract.
    let mut a = unsafe { annotation(s) }?;
    // SAFETY: per this function's contract.
    a.dash = unsafe { nums(dash, dash_count, 1, "dash") }?.to_vec();
    Ok(a)
}

/// Add a markup annotation with a generated appearance to page `page`
/// (1-based); its id goes to `*id` (which may be NULL). With `content`,
/// the same appearance is drawn into the page content instead and no
/// annotation is left (D61); `*id` is then 0.
///
/// # Safety
/// `doc` is a live handle; `spec` points to a `QuireAnnotation` whose
/// pointers are NULL or valid as its fields describe; `id` is NULL or
/// valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_add_annotation(
    doc: *mut QuireDoc,
    page: u32,
    spec: *const QuireAnnotation,
    content: bool,
    id: *mut u32,
) -> QuireStatus {
    // SAFETY: per this function's contract; no dash.
    unsafe { add(doc, page, spec, std::ptr::null(), 0, content, id) }
}

/// As `quire_add_annotation`, with a dashed border (D301): `dash_count`
/// lengths in points from `dash`, on and off in turn (`/BS /D`), none
/// negative and not all zero; `dash_count` 0 is solid. For squares,
/// circles, lines, polygons, polylines, ink and free text callouts.
///
/// # Safety
/// As `quire_add_annotation`; `dash` is valid for `dash_count` reads when
/// that is not 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_add_annotation_with_dash(
    doc: *mut QuireDoc,
    page: u32,
    spec: *const QuireAnnotation,
    dash: *const f64,
    dash_count: usize,
    content: bool,
    id: *mut u32,
) -> QuireStatus {
    // SAFETY: per this function's contract.
    unsafe { add(doc, page, spec, dash, dash_count, content, id) }
}

/// The body of both `quire_add_annotation`s, with their contract.
unsafe fn add(
    doc: *mut QuireDoc,
    page: u32,
    spec: *const QuireAnnotation,
    dash: *const f64,
    dash_count: usize,
    content: bool,
    id: *mut u32,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        if let Some(i) = unsafe { id.as_mut() } {
            *i = 0;
        }
        // SAFETY: per this function's contract.
        let a = unsafe { dashed(spec, dash, dash_count) }?;
        let page = page_index(page)?;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_mut(doc) }?;
        if content {
            d.doc.draw_annotation(page, &a)?;
        } else {
            let new = d.doc.add_annotation(page, &a)?;
            // SAFETY: per this function's contract.
            if let Some(i) = unsafe { id.as_mut() } {
                *i = new.num;
            }
        }
        Ok(())
    })
}

/// Replace annotation `id`'s geometry and style on page `page` with
/// `spec`, regenerating its appearance. Only for the types Quire draws
/// (those `quire_annotations_json` gives a `"type"`), and the type can't
/// change. `spec` is complete: read the annotation with
/// `quire_annotations_json`, change what you need and pass all of it. It
/// has no dash, so the border is drawn solid: to keep or set a dash, use
/// `quire_update_annotation_with_dash`.
///
/// # Safety
/// As `quire_add_annotation`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_update_annotation(
    doc: *mut QuireDoc,
    page: u32,
    id: u32,
    spec: *const QuireAnnotation,
) -> QuireStatus {
    // SAFETY: per this function's contract; no dash.
    unsafe { update(doc, page, id, spec, std::ptr::null(), 0) }
}

/// As `quire_update_annotation`, with the border dashed as
/// `quire_add_annotation_with_dash` takes it (D301); `dash_count` 0 makes
/// it solid.
///
/// # Safety
/// As `quire_add_annotation_with_dash`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_update_annotation_with_dash(
    doc: *mut QuireDoc,
    page: u32,
    id: u32,
    spec: *const QuireAnnotation,
    dash: *const f64,
    dash_count: usize,
) -> QuireStatus {
    // SAFETY: per this function's contract.
    unsafe { update(doc, page, id, spec, dash, dash_count) }
}

/// The body of both `quire_update_annotation`s, with their contract.
unsafe fn update(
    doc: *mut QuireDoc,
    page: u32,
    id: u32,
    spec: *const QuireAnnotation,
    dash: *const f64,
    dash_count: usize,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let a = unsafe { dashed(spec, dash, dash_count) }?;
        let page = page_index(page)?;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_mut(doc) }?;
        d.doc.update_annotation(page, obj(id)?, &a)?;
        Ok(())
    })
}

fn obj(id: u32) -> Result<ObjId> {
    if id == 0 {
        return Err(bad("annotation ids are positive"));
    }
    Ok(ObjId {
        num: id,
        generation: 0,
    })
}

/// Set annotation `id`'s contents, author and modification date (a PDF
/// date string), on any annotation type: NULL keeps a field, an empty
/// string removes it.
///
/// # Safety
/// `doc` is a live handle; the strings are NULL or NUL-terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_set_annotation_text(
    doc: *mut QuireDoc,
    page: u32,
    id: u32,
    contents: *const c_char,
    author: *const c_char,
    date: *const c_char,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let (c, a, m) = unsafe {
            (
                opt_str(contents, "contents")?,
                opt_str(author, "author")?,
                opt_str(date, "date")?,
            )
        };
        let page = page_index(page)?;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_mut(doc) }?;
        d.doc
            .set_annotation_text(page, obj(id)?, c.as_deref(), a.as_deref(), m.as_deref())?;
        Ok(())
    })
}

/// Delete annotation `id` from page `page` with its pop-up and replies.
/// Form widgets can't be deleted.
///
/// # Safety
/// `doc` is a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_delete_annotation(
    doc: *mut QuireDoc,
    page: u32,
    id: u32,
) -> QuireStatus {
    guard(|| {
        let page = page_index(page)?;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_mut(doc) }?;
        d.doc.delete_annotation(page, obj(id)?)?;
        Ok(())
    })
}

fn json_nums(s: &mut String, v: &[f64]) {
    s.push('[');
    for (i, x) in v.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        json_num(s, *x);
    }
    s.push(']');
}

fn json_points(s: &mut String, p: &[Point]) {
    s.push('[');
    for (i, (x, y)) in p.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        json_nums(s, &[*x, *y]);
    }
    s.push(']');
}

fn spec_json(s: &mut String, m: &Annotation) {
    // Already written as the annotation's `rect`.
    let rect = |_: &mut String, _: &[f64; 4]| {};
    let quads = |s: &mut String, q: &[[Point; 4]]| {
        s.push_str(",\"quads\":[");
        for (i, q) in q.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            let flat: Vec<f64> = q.iter().flat_map(|(x, y)| [*x, *y]).collect();
            json_nums(s, &flat);
        }
        s.push(']');
    };
    let ty = match &m.kind {
        AnnotKind::Note((x, y)) => {
            s.push_str(",\"at\":");
            json_nums(s, &[*x, *y]);
            "note"
        }
        AnnotKind::Highlight(q) => {
            quads(s, q);
            "highlight"
        }
        AnnotKind::Underline(q) => {
            quads(s, q);
            "underline"
        }
        AnnotKind::StrikeOut(q) => {
            quads(s, q);
            "strikeout"
        }
        AnnotKind::Squiggly(q) => {
            quads(s, q);
            "squiggly"
        }
        AnnotKind::Ink(paths) => {
            s.push_str(",\"paths\":[");
            for (i, p) in paths.iter().enumerate() {
                if i > 0 {
                    s.push(',');
                }
                json_points(s, p);
            }
            s.push(']');
            "ink"
        }
        AnnotKind::Square(r) => {
            rect(s, r);
            "square"
        }
        AnnotKind::Circle(r) => {
            rect(s, r);
            "circle"
        }
        AnnotKind::Line(a, b) => {
            s.push_str(",\"from\":");
            json_nums(s, &[a.0, a.1]);
            s.push_str(",\"to\":");
            json_nums(s, &[b.0, b.1]);
            "line"
        }
        AnnotKind::Polygon(p) => {
            s.push_str(",\"points\":");
            json_points(s, p);
            "polygon"
        }
        AnnotKind::PolyLine(p) => {
            s.push_str(",\"points\":");
            json_points(s, p);
            "polyline"
        }
        AnnotKind::FreeText {
            rect: r,
            text,
            size,
        } => {
            rect(s, r);
            s.push_str(",\"text\":");
            json_str(s, text);
            s.push_str(",\"fontSize\":");
            json_num(s, *size);
            "freetext"
        }
        AnnotKind::Stamp { rect: r, name } => {
            rect(s, r);
            s.push_str(",\"name\":");
            json_str(s, name);
            "stamp"
        }
        AnnotKind::Caret {
            rect: r, paragraph, ..
        } => {
            rect(s, r);
            let _ = write!(s, ",\"paragraph\":{paragraph}");
            "caret"
        }
        // Not read back as drawn types.
        _ => "",
    };
    let _ = write!(s, ",\"type\":\"{ty}\",\"color\":");
    json_nums(s, &m.color);
    if let Some(f) = m.fill {
        s.push_str(",\"fill\":");
        json_nums(s, &f);
    }
    s.push_str(",\"opacity\":");
    json_num(s, m.opacity);
    s.push_str(",\"width\":");
    json_num(s, m.width);
    if m.line_ends.iter().any(|e| *e != LineEnd::None) {
        let [a, b] = m.line_ends;
        let _ = write!(s, ",\"lineEnds\":[\"{}\",\"{}\"]", a.name(), b.name());
    }
    if !m.callout.is_empty() {
        s.push_str(",\"callout\":");
        json_points(s, &m.callout);
    }
    if m.cloud > 0 {
        let _ = write!(s, ",\"cloud\":{}", m.cloud);
    }
    if !m.dash.is_empty() {
        s.push_str(",\"dash\":");
        json_nums(s, &m.dash);
    }
}

/// Page `page`'s annotations (1-based) as a UTF-8 JSON array, as the JS
/// `annotations` gives them: `{"id", "subtype", "rect", "flags"}` and
/// `contents`, `author`, `modified`, `created`, `popup` and `replyTo` when
/// present. Types Quire draws also carry their spec fields (`type`, the
/// geometry as `at`, `quads`, `paths`, `rect` (which then replaces the
/// annotation's `/Rect`, as in the JS objects), `from` and `to` or
/// `points`, `color`, `fill`, `opacity`, `width`, a free text's `text`,
/// `fontSize` and `callout`, a stamp's `name`, a caret's `paragraph`, and
/// `lineEnds` (names), `cloud` and `dash`), in default user space as
/// `quire_add_annotation` (and, for `dash`,
/// `quire_add_annotation_with_dash`) takes them.
///
/// # Safety
/// `doc` is a live handle; `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_annotations_json(
    doc: *const QuireDoc,
    page: u32,
    out: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        let page = page_index(page)?;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_ref(doc) }?;
        let mut s = String::from("[");
        for (i, a) in d.doc.annotations(page)?.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            let _ = write!(s, "{{\"id\":{},\"subtype\":", a.id.num);
            json_str(&mut s, &a.subtype);
            // Square, circle and free text specs have a rect of their own,
            // which stands for `/Rect` here, as in the JS objects.
            let spec_rect = match a.annotation.as_ref().map(|m| &m.kind) {
                Some(
                    AnnotKind::Square(r)
                    | AnnotKind::Circle(r)
                    | AnnotKind::FreeText { rect: r, .. }
                    | AnnotKind::Stamp { rect: r, .. }
                    | AnnotKind::Caret { rect: r, .. },
                ) => *r,
                _ => a.rect,
            };
            s.push_str(",\"rect\":");
            json_nums(&mut s, &spec_rect);
            let _ = write!(s, ",\"flags\":{}", a.flags);
            for (k, v) in [
                ("contents", &a.contents),
                ("author", &a.author),
                ("modified", &a.modified),
                ("created", &a.created),
            ] {
                if let Some(v) = v {
                    let _ = write!(s, ",\"{k}\":");
                    json_str(&mut s, v);
                }
            }
            for (k, v) in [("popup", a.popup), ("replyTo", a.reply_to)] {
                if let Some(v) = v {
                    let _ = write!(s, ",\"{k}\":{}", v.num);
                }
            }
            if let Some(m) = &a.annotation {
                spec_json(&mut s, m);
            }
            s.push('}');
        }
        s.push(']');
        *out = QuireBuffer::from_vec(s.into_bytes());
        Ok(())
    })
}

/// Redact page `page` (1-based) under `rect_count` rects, `x0 y0 x1 y1`
/// each in displayed-page coordinates (PDF points, origin at the top left
/// of the page as shown, y down). Text, image pixels and line art under
/// them are removed, with annotations, links and widgets touching them;
/// then a box is drawn over each rect: black, or `fill` (RGB 0–1) when it
/// is not NULL, or none with `no_boxes`. The report goes to `*out` as
/// UTF-8 JSON, as the JS `redact` returns it.
///
/// # Safety
/// `doc` is a live handle; `rects` is valid for `4 * rect_count` reads;
/// `fill` is NULL or valid for 3 reads; `out` is valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quire_redact(
    doc: *mut QuireDoc,
    page: u32,
    rects: *const f64,
    rect_count: usize,
    fill: *const f64,
    no_boxes: bool,
    out: *mut QuireBuffer,
) -> QuireStatus {
    guard(|| {
        // SAFETY: per this function's contract.
        let out = unsafe { out_ptr(out, "out") }?;
        *out = QuireBuffer::EMPTY;
        // SAFETY: per this function's contract.
        let r = unsafe { nums(rects, rect_count, 4, "rects") }?;
        if r.is_empty() {
            return Err(bad("rects is empty"));
        }
        let rects: Vec<Rect> = r
            .as_chunks::<4>()
            .0
            .iter()
            .map(|[a, b, c, d]| Rect::new(*a, *b, *c, *d))
            .collect();
        // SAFETY: per this function's contract.
        let f = unsafe { nums(fill, usize::from(!fill.is_null()), 3, "fill") }?;
        let fill = match (f, no_boxes) {
            ([], false) => Some([0.0; 3]),
            ([], true) => None,
            ([r, g, b], false) => Some([*r, *g, *b]),
            _ => return Err(bad("fill and no_boxes can't both be given")),
        };
        let page = page_index(page)?;
        // SAFETY: per this function's contract.
        let d = unsafe { doc_mut(doc) }?;
        let r = d.doc.redact_with(page, &rects, &RedactOptions { fill })?;
        let s = format!(
            "{{\"text\":{{\"glyphs\":{},\"markedContent\":{}}},\"images\":{{\"painted\":{},\"removed\":{}}},\
             \"lineArt\":{{\"paths\":{},\"shadings\":{}}},\"forms\":{{\"copied\":{},\"removed\":{}}},\
             \"annotations\":{},\"fields\":{},\"unreadable\":{},\"keptUnreadable\":{}}}",
            r.text.glyphs,
            r.text.marked_content,
            r.images.painted,
            r.images.removed,
            r.line_art.paths,
            r.line_art.shadings,
            r.forms_copied,
            r.forms_removed,
            r.annotations,
            r.fields,
            r.unreadable,
            r.kept_unreadable
        );
        *out = QuireBuffer::from_vec(s.into_bytes());
        Ok(())
    })
}
